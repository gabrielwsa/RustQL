use std::sync::Arc;

use async_trait::async_trait;
use dbviwear_core::driver::{CancelHandle, Driver, Session};
use dbviwear_core::entity::{ConstraintKind, Entity, EntityColumn, EntityConstraint, EntityForeignKey, EntityIndex, EntityTrigger, prop};
use dbviwear_core::model::{Column, ConnectionConfig, DbObject, DriverKind, ObjectKind, ObjectPath, QueryResult, Value};
use dbviwear_core::{Error, Result};
use mysql_async::consts::ColumnType as CT;
use mysql_async::prelude::*;
use mysql_async::{Conn, Opts, OptsBuilder};

use crate::common::{base64, folder, folders, obj, wants_more};

/// MySQL e MariaDB falam o mesmo protocolo; só muda o rótulo.
pub struct MyDriver(DriverKind);

impl MyDriver {
    pub fn mysql() -> Self {
        Self(DriverKind::MySql)
    }
    pub fn mariadb() -> Self {
        Self(DriverKind::MariaDb)
    }
}

fn my_err(e: mysql_async::Error) -> Error {
    match e {
        mysql_async::Error::Server(s) if s.code == 1317 => Error::Cancelled,
        mysql_async::Error::Server(s) => Error::Database(format!("ERRO {} ({}): {}", s.code, s.state, s.message)),
        e => Error::Database(e.to_string()),
    }
}

#[async_trait]
impl Driver for MyDriver {
    fn kind(&self) -> DriverKind {
        self.0
    }

    async fn connect(&self, cfg: &ConnectionConfig, password: Option<&str>) -> Result<Box<dyn Session>> {
        let opts: Opts = OptsBuilder::default()
            .ip_or_hostname(cfg.host.clone())
            .tcp_port(cfg.port.unwrap_or(3306))
            .user(Some(cfg.user.clone()).filter(|u| !u.is_empty()))
            .pass(password.map(str::to_string))
            .db_name(Some(cfg.database.clone()).filter(|d| !d.is_empty()))
            .into();
        let mut conn = Conn::new(opts.clone()).await.map_err(my_err)?;
        if cfg.read_only {
            conn.query_drop("SET SESSION TRANSACTION READ ONLY").await.map_err(my_err)?;
        }
        let cancel = Arc::new(MyCancel { opts, id: conn.id() });
        Ok(Box::new(MySession { conn: Some(conn), cancel }))
    }
}

/// Cancela abrindo outra conexão e mandando KILL QUERY no id da sessão.
struct MyCancel {
    opts: Opts,
    id: u32,
}

#[async_trait]
impl CancelHandle for MyCancel {
    async fn cancel(&self) -> Result<()> {
        let mut c = Conn::new(self.opts.clone()).await.map_err(my_err)?;
        c.query_drop(format!("KILL QUERY {}", self.id)).await.map_err(my_err)?;
        c.disconnect().await.map_err(my_err)
    }
}

pub struct MySession {
    conn: Option<Conn>,
    cancel: Arc<MyCancel>,
}

impl MySession {
    fn c(&mut self) -> Result<&mut Conn> {
        self.conn.as_mut().ok_or_else(|| Error::NotConnected("mysql".into()))
    }

    /// Linhas como texto (NULL = None), para o catálogo.
    async fn texts(&mut self, sql: &str, params: Vec<String>) -> Result<Vec<Vec<Option<String>>>> {
        let rows: Vec<mysql_async::Row> = self.c()?.exec(sql, params).await.map_err(my_err)?;
        Ok(rows.into_iter().map(|r| r.unwrap().into_iter().map(text).collect()).collect())
    }

    async fn pairs(&mut self, sql: &str, params: Vec<String>) -> Result<Vec<(String, Option<String>)>> {
        self.c()?.exec(sql, params).await.map_err(my_err)
    }
}

fn quote(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}

const TABLES_SQL: &str = "SELECT CAST(table_name AS CHAR), CAST(table_rows AS CHAR) FROM information_schema.tables \
     WHERE table_schema = ? AND table_type = ? ORDER BY 1";
const ROUTINES_SQL: &str = "SELECT CAST(routine_name AS CHAR), CAST(dtd_identifier AS CHAR) FROM information_schema.routines \
     WHERE routine_schema = ? AND routine_type = ? ORDER BY 1";
const COLS_SQL: &str = "SELECT CAST(column_name AS CHAR), CAST(CONCAT(column_type, IF(is_nullable = 'NO', ' not null', '')) AS CHAR) \
     FROM information_schema.columns WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position";
const IDX_SQL: &str = "SELECT CAST(index_name AS CHAR), CAST(CONCAT(IF(MAX(non_unique) = 0, 'unique ', ''), '(', \
     GROUP_CONCAT(column_name ORDER BY seq_in_index), ')') AS CHAR) FROM information_schema.statistics \
     WHERE table_schema = ? AND table_name = ? GROUP BY index_name ORDER BY 1";

#[async_trait]
impl Session for MySession {
    async fn server_version(&mut self) -> Result<String> {
        let v: Option<String> = self.c()?.query_first("SELECT VERSION()").await.map_err(my_err)?;
        Ok(v.unwrap_or_default())
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(self.cancel.clone())
    }

    async fn execute(&mut self, sql: &str, fetch_size: Option<usize>) -> Result<QueryResult> {
        let c = self.c()?;
        let mut res = c.query_iter(sql).await.map_err(my_err)?;
        let cols = res.columns().map(|c| c.to_vec()).unwrap_or_default();
        if cols.is_empty() {
            let n = res.affected_rows();
            res.drop_result().await.map_err(my_err)?;
            return Ok(QueryResult { affected: Some(n), ..Default::default() });
        }
        let columns = cols
            .iter()
            .map(|c| Column {
                name: c.name_str().into_owned(),
                type_name: format!("{:?}", c.column_type()).trim_start_matches("MYSQL_TYPE_").to_lowercase(),
            })
            .collect();
        let mut rows = Vec::new();
        while let Some(row) = res.next().await.map_err(my_err)? {
            let vals = row.unwrap();
            rows.push(vals.into_iter().zip(&cols).map(|(v, c)| convert(v, c)).collect());
            if wants_more(rows.len(), fetch_size) {
                break;
            }
        }
        // o protocolo exige ler o resto do resultado antes da próxima consulta
        res.drop_result().await.map_err(my_err)?;
        let has_more = wants_more(rows.len(), fetch_size);
        if has_more {
            rows.pop();
        }
        Ok(QueryResult { columns, rows, affected: None, has_more, elapsed_ms: 0 })
    }

    async fn children(&mut self, parent: &ObjectPath) -> Result<Vec<DbObject>> {
        let p: Vec<&str> = parent.iter().map(String::as_str).collect();
        let to = |v: Vec<(String, Option<String>)>, kind, kids| v.into_iter().map(|(n, d)| obj(n, kind, kids, d)).collect::<Vec<_>>();
        let s = |x: &str| x.to_string();
        Ok(match p.as_slice() {
            [] => {
                let dbs: Vec<String> = self.c()?.query("SELECT CAST(schema_name AS CHAR) FROM information_schema.schemata ORDER BY 1").await.map_err(my_err)?;
                dbs.into_iter().map(|d| obj(d, ObjectKind::Database, true, None)).collect()
            }
            [_] => folders(&[folder::TABLES, folder::VIEWS, folder::FUNCTIONS, folder::PROCEDURES]),
            [d, folder::TABLES] => to(self.pairs(TABLES_SQL, vec![s(d), s("BASE TABLE")]).await?, ObjectKind::Table, true),
            [d, folder::VIEWS] => to(self.pairs(TABLES_SQL, vec![s(d), s("VIEW")]).await?, ObjectKind::View, true),
            [d, folder::FUNCTIONS] => to(self.pairs(ROUTINES_SQL, vec![s(d), s("FUNCTION")]).await?, ObjectKind::Function, false),
            [d, folder::PROCEDURES] => to(self.pairs(ROUTINES_SQL, vec![s(d), s("PROCEDURE")]).await?, ObjectKind::Procedure, false),
            [_, folder::TABLES, _] => folders(&[folder::COLUMNS, folder::INDEXES]),
            [_, folder::VIEWS, _] => folders(&[folder::COLUMNS]),
            [d, _, t, folder::COLUMNS] => to(self.pairs(COLS_SQL, vec![s(d), s(t)]).await?, ObjectKind::Column, false),
            [d, _, t, folder::INDEXES] => to(self.pairs(IDX_SQL, vec![s(d), s(t)]).await?, ObjectKind::Index, false),
            _ => Vec::new(),
        })
    }

    async fn ddl(&mut self, path: &ObjectPath) -> Result<String> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let (what, col, name) = match p.as_slice() {
            [d, folder::TABLES, t, ..] => ("TABLE", 1, format!("{}.{}", quote(d), quote(t))),
            [d, folder::VIEWS, v, ..] => ("VIEW", 1, format!("{}.{}", quote(d), quote(v))),
            [d, folder::FUNCTIONS, f] => ("FUNCTION", 2, format!("{}.{}", quote(d), quote(f))),
            [d, folder::PROCEDURES, f] => ("PROCEDURE", 2, format!("{}.{}", quote(d), quote(f))),
            [d] => ("DATABASE", 1, quote(d)),
            _ => return Err(Error::Database("DDL indisponível para este objeto".into())),
        };
        let row: Option<mysql_async::Row> = self.c()?.query_first(format!("SHOW CREATE {what} {name}")).await.map_err(my_err)?;
        let row = row.ok_or_else(|| Error::Database(format!("objeto não encontrado: {name}")))?;
        let v: Option<Option<String>> = row.get_opt(col).and_then(|r| r.ok());
        Ok(format!("{};", v.flatten().unwrap_or_default()))
    }

    async fn entity(&mut self, path: &ObjectPath) -> Result<Entity> {
        let (d, t) = match path.as_slice() {
            [d, f, t, ..] if f == folder::TABLES || f == folder::VIEWS => (d.clone(), t.clone()),
            _ => return Err(Error::Database("editor de entidade só para tabelas e views".into())),
        };
        let dt = || vec![d.clone(), t.clone()];
        let head = self.texts(ENT_HEAD_SQL, dt()).await?.pop()
            .ok_or_else(|| Error::Database(format!("objeto não encontrado: {d}.{t}")))?;
        let ttype = head[0].clone().unwrap_or_default();
        let kind = if ttype.contains("VIEW") { ObjectKind::View } else { ObjectKind::Table };
        let mut e = Entity::new(kind, Some(d.clone()), t.clone());
        let keys = [prop::TYPE, prop::ENGINE, prop::ROWS, prop::SIZE, prop::COMMENT, prop::CREATED, prop::ALTERED, prop::COLLATION];
        for (k, v) in keys.iter().zip(head) {
            e.prop(k, v);
        }
        for r in self.texts(ENT_COLS_SQL, dt()).await? {
            e.columns.push(EntityColumn {
                name: col(&r, 0),
                data_type: col(&r, 1),
                nullable: col(&r, 2) == "YES",
                default: r[3].clone(),
                comment: r[4].clone().filter(|c| !c.is_empty()),
                position: col(&r, 5).parse().unwrap_or(0),
                pk: col(&r, 6) == "PRI",
                // VIRTUAL/STORED GENERATED; auto_increment continua gravável
                // (DEFAULT_GENERATED do MySQL 8 é só padrão por expressão, coluna gravável)
                generated: { let x = col(&r, 7).to_uppercase(); x.contains("VIRTUAL GENERATED") || x.contains("STORED GENERATED") },
                extra: r[7].clone().filter(|x| !x.is_empty()),
            });
        }
        for r in self.texts(ENT_IDX_SQL, dt()).await? {
            e.indexes.push(EntityIndex { name: col(&r, 0), unique: col(&r, 1) == "0", columns: list(&r, 2), kind: r[3].clone() });
        }
        // CHECK: MySQL 8.0.16+ e MariaDB 10.2+; MariaDB tem TABLE_NAME (nomes não são únicos no schema)
        let checks = match self.texts(&format!("{ENT_CHECK_SQL} AND table_name = ?"), dt()).await {
            Ok(v) => v,
            Err(_) => self.texts(ENT_CHECK_SQL, vec![d.clone()]).await.unwrap_or_default(),
        };
        for r in self.texts(ENT_CONS_SQL, dt()).await? {
            let name = col(&r, 0);
            let kind = match col(&r, 1).as_str() {
                "PRIMARY KEY" => ConstraintKind::Pk,
                "UNIQUE" => ConstraintKind::Unique,
                "FOREIGN KEY" => ConstraintKind::Fk,
                _ => ConstraintKind::Check,
            };
            let definition = if kind == ConstraintKind::Check {
                checks.iter().find(|c| c[0].as_deref() == Some(&name)).and_then(|c| c[1].clone())
            } else {
                None
            };
            e.constraints.push(EntityConstraint { name, kind, columns: list(&r, 2), definition });
        }
        let fk = |r: Vec<Option<String>>| EntityForeignKey {
            name: col(&r, 0),
            schema: r[1].clone(),
            table: col(&r, 2),
            columns: list(&r, 3),
            ref_schema: r[4].clone(),
            ref_table: col(&r, 5),
            ref_columns: list(&r, 6),
            on_update: r[7].clone(),
            on_delete: r[8].clone(),
        };
        let fk_sql = |side: &str| format!("{ENT_FK_SQL} WHERE k.{side}table_schema = ? AND k.{side}table_name = ? {ENT_FK_GROUP}");
        e.foreign_keys = self.texts(&fk_sql(""), dt()).await?.into_iter().map(fk).collect();
        e.references = self.texts(&fk_sql("referenced_"), dt()).await?.into_iter().map(fk).collect();
        for r in self.texts(ENT_TRG_SQL, dt()).await? {
            e.triggers.push(EntityTrigger { name: col(&r, 0), timing: col(&r, 1), event: col(&r, 2), definition: r[3].clone() });
        }
        Ok(e)
    }

    async fn close(&mut self) -> Result<()> {
        if let Some(c) = self.conn.take() {
            c.disconnect().await.map_err(my_err)?;
        }
        Ok(())
    }
}

fn text(v: mysql_async::Value) -> Option<String> {
    use mysql_async::Value as M;
    match v {
        M::NULL => None,
        M::Bytes(b) => Some(String::from_utf8_lossy(&b).into_owned()),
        M::Int(i) => Some(i.to_string()),
        M::UInt(u) => Some(u.to_string()),
        other => Some(other.as_sql(true).trim_matches('\'').to_string()),
    }
}

fn col(r: &[Option<String>], i: usize) -> String {
    r.get(i).cloned().flatten().unwrap_or_default()
}

/// Lista vinda de GROUP_CONCAT com separador TAB.
fn list(r: &[Option<String>], i: usize) -> Vec<String> {
    r.get(i).cloned().flatten().map(|s| s.split('\t').map(str::to_string).collect()).unwrap_or_default()
}

// editor de entidade: information_schema; CAST AS CHAR evita colunas binárias no MySQL 8
const ENT_HEAD_SQL: &str = "SELECT CAST(table_type AS CHAR), CAST(engine AS CHAR), CAST(table_rows AS CHAR), \
     CAST(data_length + index_length AS CHAR), CAST(table_comment AS CHAR), CAST(create_time AS CHAR), \
     CAST(update_time AS CHAR), CAST(table_collation AS CHAR) \
     FROM information_schema.tables WHERE table_schema = ? AND table_name = ?";
const ENT_COLS_SQL: &str = "SELECT CAST(column_name AS CHAR), CAST(column_type AS CHAR), CAST(is_nullable AS CHAR), \
     CAST(column_default AS CHAR), CAST(column_comment AS CHAR), CAST(ordinal_position AS CHAR), CAST(column_key AS CHAR), \
     CAST(extra AS CHAR) \
     FROM information_schema.columns WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position";
const ENT_IDX_SQL: &str = "SELECT CAST(index_name AS CHAR), CAST(MAX(non_unique) AS CHAR), \
     CAST(GROUP_CONCAT(column_name ORDER BY seq_in_index SEPARATOR '\t') AS CHAR), CAST(MAX(index_type) AS CHAR) \
     FROM information_schema.statistics WHERE table_schema = ? AND table_name = ? GROUP BY index_name \
     ORDER BY index_name <> 'PRIMARY', index_name";
const ENT_CONS_SQL: &str = "SELECT CAST(tc.constraint_name AS CHAR), CAST(tc.constraint_type AS CHAR), \
     CAST((SELECT GROUP_CONCAT(k.column_name ORDER BY k.ordinal_position SEPARATOR '\t') \
       FROM information_schema.key_column_usage k WHERE k.table_schema = tc.table_schema \
       AND k.table_name = tc.table_name AND k.constraint_name = tc.constraint_name) AS CHAR) \
     FROM information_schema.table_constraints tc WHERE tc.table_schema = ? AND tc.table_name = ? \
     ORDER BY FIELD(tc.constraint_type, 'PRIMARY KEY', 'UNIQUE', 'FOREIGN KEY', 'CHECK'), tc.constraint_name";
const ENT_CHECK_SQL: &str = "SELECT CAST(constraint_name AS CHAR), CAST(check_clause AS CHAR) \
     FROM information_schema.check_constraints WHERE constraint_schema = ?";
const ENT_FK_SQL: &str = "SELECT CAST(k.constraint_name AS CHAR), CAST(k.table_schema AS CHAR), CAST(k.table_name AS CHAR), \
     CAST(GROUP_CONCAT(k.column_name ORDER BY k.ordinal_position SEPARATOR '\t') AS CHAR), \
     CAST(k.referenced_table_schema AS CHAR), CAST(k.referenced_table_name AS CHAR), \
     CAST(GROUP_CONCAT(k.referenced_column_name ORDER BY k.ordinal_position SEPARATOR '\t') AS CHAR), \
     CAST(MAX(rc.update_rule) AS CHAR), CAST(MAX(rc.delete_rule) AS CHAR) \
     FROM information_schema.key_column_usage k JOIN information_schema.referential_constraints rc \
     ON rc.constraint_schema = k.constraint_schema AND rc.constraint_name = k.constraint_name AND rc.table_name = k.table_name";
const ENT_FK_GROUP: &str = "GROUP BY k.constraint_name, k.table_schema, k.table_name, k.referenced_table_schema, k.referenced_table_name ORDER BY 1";
const ENT_TRG_SQL: &str = "SELECT CAST(trigger_name AS CHAR), CAST(action_timing AS CHAR), CAST(event_manipulation AS CHAR), \
     CAST(action_statement AS CHAR) FROM information_schema.triggers \
     WHERE event_object_schema = ? AND event_object_table = ? ORDER BY action_order, trigger_name";

/// O protocolo texto devolve tudo como bytes; o tipo da coluna decide.
fn convert(v: mysql_async::Value, col: &mysql_async::Column) -> Value {
    use mysql_async::Value as M;
    match v {
        M::NULL => Value::Null,
        M::Int(i) => Value::Int(i),
        M::UInt(u) => i64::try_from(u).map(Value::Int).unwrap_or(Value::Text(u.to_string())),
        M::Float(f) => Value::Float(f as f64),
        M::Double(f) => Value::Float(f),
        M::Bytes(b) => {
            let binary = col.character_set() == 63
                && matches!(col.column_type(), CT::MYSQL_TYPE_BLOB | CT::MYSQL_TYPE_TINY_BLOB | CT::MYSQL_TYPE_MEDIUM_BLOB
                    | CT::MYSQL_TYPE_LONG_BLOB | CT::MYSQL_TYPE_STRING | CT::MYSQL_TYPE_VAR_STRING | CT::MYSQL_TYPE_VARCHAR
                    | CT::MYSQL_TYPE_BIT | CT::MYSQL_TYPE_GEOMETRY);
            if binary {
                return Value::Bytes(base64(&b));
            }
            let s = String::from_utf8_lossy(&b).into_owned();
            match col.column_type() {
                CT::MYSQL_TYPE_TINY | CT::MYSQL_TYPE_SHORT | CT::MYSQL_TYPE_LONG | CT::MYSQL_TYPE_INT24
                | CT::MYSQL_TYPE_LONGLONG | CT::MYSQL_TYPE_YEAR => s.parse().map(Value::Int).unwrap_or(Value::Text(s)),
                CT::MYSQL_TYPE_FLOAT | CT::MYSQL_TYPE_DOUBLE => s.parse().map(Value::Float).unwrap_or(Value::Text(s)),
                _ => Value::Text(s),
            }
        }
        other => Value::Text(other.as_sql(true).trim_matches('\'').to_string()),
    }
}
