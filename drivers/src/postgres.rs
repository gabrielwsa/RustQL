use std::error::Error as StdError;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use dbviwear_core::driver::{CancelHandle, Driver, Session};
use dbviwear_core::entity::{ConstraintKind, Entity, EntityColumn, EntityConstraint, EntityForeignKey, EntityIndex, EntityTrigger, prop};
use dbviwear_core::model::{Column, ConnectionConfig, DbObject, DriverKind, ObjectKind, ObjectPath, QueryResult, Value};
use dbviwear_core::{Error, Result};
use futures_util::{StreamExt, pin_mut};
use tokio_postgres::types::{FromSql, Kind, ToSql, Type};
use tokio_postgres::{CancelToken, Client, NoTls};

use crate::common::{base64, folder, folders, obj, wants_more};

pub struct PgDriver;

#[async_trait]
impl Driver for PgDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Postgres
    }

    async fn connect(&self, cfg: &ConnectionConfig, password: Option<&str>) -> Result<Box<dyn Session>> {
        let mut pg = tokio_postgres::Config::new();
        pg.host(&cfg.host)
            .port(cfg.port.unwrap_or(5432))
            .user(&cfg.user)
            .dbname(if cfg.database.is_empty() { "postgres" } else { &cfg.database })
            .application_name("dbviwear")
            .connect_timeout(Duration::from_secs(15));
        if let Some(p) = password {
            pg.password(p);
        }
        // TODO(F2): TLS (sslmode) e túnel SSH
        let (client, conn) = pg.connect(NoTls).await.map_err(pg_err)?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        if cfg.read_only {
            client
                .batch_execute("SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY")
                .await
                .map_err(pg_err)?;
        }
        let cancel = Arc::new(PgCancel(client.cancel_token()));
        Ok(Box::new(PgSession { client: Some(client), cancel }))
    }
}

struct PgCancel(CancelToken);

#[async_trait]
impl CancelHandle for PgCancel {
    async fn cancel(&self) -> Result<()> {
        self.0.cancel_query(NoTls).await.map_err(pg_err)
    }
}

pub struct PgSession {
    client: Option<Client>,
    cancel: Arc<PgCancel>,
}

impl PgSession {
    fn c(&self) -> Result<&Client> {
        self.client.as_ref().ok_or_else(|| Error::NotConnected("postgres".into()))
    }

    async fn names(&self, sql: &str, params: &[&(dyn ToSql + Sync)]) -> Result<Vec<(String, Option<String>)>> {
        let rows = self.c()?.query(sql, params).await.map_err(pg_err)?;
        Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
    }
}

fn pg_err(e: tokio_postgres::Error) -> Error {
    if let Some(db) = e.as_db_error() {
        if db.code().code() == "57014" {
            return Error::Cancelled;
        }
        let mut s = format!("{}: {} [{}]", db.severity(), db.message(), db.code().code());
        if let Some(d) = db.detail() {
            s.push_str(&format!("\nDetalhe: {d}"));
        }
        if let Some(h) = db.hint() {
            s.push_str(&format!("\nDica: {h}"));
        }
        if let Some(tokio_postgres::error::ErrorPosition::Original(p)) = db.position() {
            s.push_str(&format!("\nPosição: {p}"));
        }
        return Error::Database(s);
    }
    // erros de conexão: a causa raiz é mais útil que "error connecting to server"
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(x) = src {
        s = format!("{s}: {x}");
        src = x.source();
    }
    Error::Database(s)
}

const SCHEMA_SQL: &str = "select nspname::text, null::text from pg_namespace \
     where nspname not like 'pg\\_toast%' and nspname not like 'pg\\_temp%' order by nspname";

const REL_SQL: &str = "select c.relname::text, case when c.reltuples >= 0 then c.reltuples::bigint::text end \
     from pg_class c join pg_namespace n on n.oid = c.relnamespace \
     where n.nspname = $1 and c.relkind::text = any($2) order by 1";

const FUNC_SQL: &str = "select p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')', \
     pg_get_function_result(p.oid) \
     from pg_proc p join pg_namespace n on n.oid = p.pronamespace \
     where n.nspname = $1 and p.prokind::text = $2 order by 1";

const COL_SQL: &str = "select a.attname::text, format_type(a.atttypid, a.atttypmod) || case when a.attnotnull then ' not null' else '' end \
     from pg_attribute a join pg_class c on c.oid = a.attrelid join pg_namespace n on n.oid = c.relnamespace \
     where n.nspname = $1 and c.relname = $2 and a.attnum > 0 and not a.attisdropped order by a.attnum";

const IDX_SQL: &str = "select i.relname::text, case when x.indisprimary then 'pk' when x.indisunique then 'unique' end \
     from pg_index x join pg_class i on i.oid = x.indexrelid join pg_class c on c.oid = x.indrelid \
     join pg_namespace n on n.oid = c.relnamespace where n.nspname = $1 and c.relname = $2 order by 1";

#[async_trait]
impl Session for PgSession {
    async fn server_version(&mut self) -> Result<String> {
        let r = self.c()?.query_one("select version()", &[]).await.map_err(pg_err)?;
        Ok(r.get(0))
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(self.cancel.clone())
    }

    async fn execute(&mut self, sql: &str, fetch_size: Option<usize>) -> Result<QueryResult> {
        let c = self.c()?;
        let stmt = match c.prepare(sql).await {
            Ok(s) => s,
            // várias instruções num texto só (ex.: corpo copiado do psql): roda sem resultado
            Err(e) if e.to_string().contains("multiple commands") => {
                c.batch_execute(sql).await.map_err(pg_err)?;
                return Ok(QueryResult::default());
            }
            Err(e) => return Err(pg_err(e)),
        };
        if stmt.columns().is_empty() {
            let n = c.execute_raw(&stmt, std::iter::empty::<&dyn ToSql>()).await.map_err(pg_err)?;
            return Ok(QueryResult { affected: Some(n), ..Default::default() });
        }
        let columns = stmt
            .columns()
            .iter()
            .map(|col| Column { name: col.name().to_string(), type_name: col.type_().name().to_string() })
            .collect::<Vec<_>>();
        let stream = c.query_raw(&stmt, std::iter::empty::<&dyn ToSql>()).await.map_err(pg_err)?;
        pin_mut!(stream);
        let mut rows = Vec::new();
        while let Some(row) = stream.next().await {
            let row = row.map_err(pg_err)?;
            rows.push((0..row.len()).map(|i| row.try_get::<_, Cell>(i).map(|c| c.0)).collect::<std::result::Result<Vec<_>, _>>().map_err(pg_err)?);
            if wants_more(rows.len(), fetch_size) {
                break;
            }
        }
        let has_more = wants_more(rows.len(), fetch_size);
        if has_more {
            rows.pop();
        }
        Ok(QueryResult { columns, rows, affected: None, has_more, elapsed_ms: 0 })
    }

    async fn children(&mut self, parent: &ObjectPath) -> Result<Vec<DbObject>> {
        let p: Vec<&str> = parent.iter().map(String::as_str).collect();
        let to = |v: Vec<(String, Option<String>)>, kind, kids| {
            v.into_iter().map(|(n, d)| obj(n, kind, kids, d)).collect::<Vec<_>>()
        };
        Ok(match p.as_slice() {
            [] => to(self.names(SCHEMA_SQL, &[]).await?, ObjectKind::Schema, true),
            [_] => folders(&[folder::TABLES, folder::VIEWS, folder::FUNCTIONS, folder::PROCEDURES, folder::SEQUENCES]),
            [s, folder::TABLES] => {
                let kinds = vec!["r", "p", "f"];
                to(self.names(REL_SQL, &[s, &kinds]).await?, ObjectKind::Table, true)
            }
            [s, folder::VIEWS] => {
                let kinds = vec!["v", "m"];
                to(self.names(REL_SQL, &[s, &kinds]).await?, ObjectKind::View, true)
            }
            [s, folder::SEQUENCES] => {
                let kinds = vec!["S"];
                to(self.names(REL_SQL, &[s, &kinds]).await?, ObjectKind::Sequence, false)
            }
            [s, folder::FUNCTIONS] => to(self.names(FUNC_SQL, &[s, &"f"]).await?, ObjectKind::Function, false),
            [s, folder::PROCEDURES] => to(self.names(FUNC_SQL, &[s, &"p"]).await?, ObjectKind::Procedure, false),
            [_, folder::TABLES, _] => folders(&[folder::COLUMNS, folder::INDEXES]),
            [_, folder::VIEWS, _] => folders(&[folder::COLUMNS]),
            [s, _, t, folder::COLUMNS] => to(self.names(COL_SQL, &[s, t]).await?, ObjectKind::Column, false),
            [s, _, t, folder::INDEXES] => to(self.names(IDX_SQL, &[s, t]).await?, ObjectKind::Index, false),
            _ => Vec::new(),
        })
    }

    async fn ddl(&mut self, path: &ObjectPath) -> Result<String> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let c = self.c()?;
        let one = |sql: &'static str, a: &str, b: &str| {
            let (a, b) = (a.to_string(), b.to_string());
            async move {
                let r = c.query_opt(sql, &[&a, &b]).await.map_err(pg_err)?;
                r.map(|r| r.get::<_, String>(0)).ok_or_else(|| Error::Database(format!("objeto não encontrado: {a}.{b}")))
            }
        };
        match p.as_slice() {
            [s, folder::TABLES, t, ..] => one(TABLE_DDL_SQL, s, t).await,
            [s, folder::VIEWS, v, ..] => one(
                "select 'CREATE OR REPLACE ' || case c.relkind when 'm' then 'MATERIALIZED VIEW ' else 'VIEW ' end \
                 || quote_ident(n.nspname) || '.' || quote_ident(c.relname) || E' AS\n' || pg_get_viewdef(c.oid, true) \
                 from pg_class c join pg_namespace n on n.oid = c.relnamespace where n.nspname = $1 and c.relname = $2",
                s, v,
            ).await,
            [s, folder::FUNCTIONS | folder::PROCEDURES, f] => one(
                "select pg_get_functiondef(p.oid) from pg_proc p join pg_namespace n on n.oid = p.pronamespace \
                 where n.nspname = $1 and p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')' = $2",
                s, f,
            ).await,
            [s, folder::SEQUENCES, q] => one(
                "select format(E'CREATE SEQUENCE %I.%I\n  AS %s\n  INCREMENT BY %s\n  MINVALUE %s\n  MAXVALUE %s\n  START WITH %s%s;', \
                 schemaname, sequencename, data_type, increment_by, min_value, max_value, start_value, \
                 case when cycle then E'\n  CYCLE' else '' end) from pg_sequences where schemaname = $1 and sequencename = $2",
                s, q,
            ).await,
            [s] => Ok(format!("CREATE SCHEMA {};", quote_ident(s))),
            _ => Err(Error::Database("DDL indisponível para este objeto".into())),
        }
    }

    async fn entity(&mut self, path: &ObjectPath) -> Result<Entity> {
        let (s, t) = match path.as_slice() {
            [s, f, t, ..] if f == folder::TABLES || f == folder::VIEWS => (s.clone(), t.clone()),
            _ => return Err(Error::Database("editor de entidade só para tabelas e views".into())),
        };
        let c = self.c()?;
        let head = c.query_opt(ENT_HEAD_SQL, &[&s, &t]).await.map_err(pg_err)?
            .ok_or_else(|| Error::Database(format!("objeto não encontrado: {s}.{t}")))?;
        let oid: u32 = head.get(0);
        let relkind: String = head.get(1);
        let kind = if matches!(relkind.as_str(), "v" | "m") { ObjectKind::View } else { ObjectKind::Table };
        let mut e = Entity::new(kind, Some(s), t);
        e.prop(prop::TYPE, Some(relkind_label(&relkind).into()));
        for (i, k) in [prop::OWNER, prop::ROWS, prop::SIZE, prop::TABLESPACE, prop::COMMENT].iter().enumerate() {
            e.prop(k, head.get(i + 2));
        }
        for r in c.query(ENT_COLS_SQL, &[&oid]).await.map_err(pg_err)? {
            e.columns.push(EntityColumn {
                name: r.get(0),
                data_type: r.get(1),
                nullable: r.get(2),
                default: r.get(3),
                comment: r.get(4),
                position: r.get::<_, i16>(5) as u32,
                pk: r.get(6),
                generated: r.get(7),
                extra: None,
            });
        }
        for r in c.query(ENT_IDX_SQL, &[&oid]).await.map_err(pg_err)? {
            e.indexes.push(EntityIndex { name: r.get(0), unique: r.get(1), columns: r.get(2), kind: r.get(3) });
        }
        for r in c.query(ENT_CONS_SQL, &[&oid]).await.map_err(pg_err)? {
            let kind = match r.get::<_, String>(1).as_str() {
                "p" => ConstraintKind::Pk,
                "u" => ConstraintKind::Unique,
                "f" => ConstraintKind::Fk,
                _ => ConstraintKind::Check,
            };
            e.constraints.push(EntityConstraint { name: r.get(0), kind, columns: r.get(2), definition: r.get(3) });
        }
        let fk = |r: &tokio_postgres::Row| EntityForeignKey {
            name: r.get(0),
            schema: r.get(1),
            table: r.get(2),
            columns: r.get(3),
            ref_schema: r.get(4),
            ref_table: r.get(5),
            ref_columns: r.get(6),
            on_update: r.get(7),
            on_delete: r.get(8),
        };
        let fk_sql = |side: &str| format!("{ENT_FK_SQL} where k.contype = 'f' and k.{side} = $1 order by 1");
        e.foreign_keys = c.query(&fk_sql("conrelid"), &[&oid]).await.map_err(pg_err)?.iter().map(fk).collect();
        e.references = c.query(&fk_sql("confrelid"), &[&oid]).await.map_err(pg_err)?.iter().map(fk).collect();
        for r in c.query(ENT_TRG_SQL, &[&oid]).await.map_err(pg_err)? {
            e.triggers.push(EntityTrigger { name: r.get(0), timing: r.get(1), event: r.get(2), definition: r.get(3) });
        }
        Ok(e)
    }

    async fn close(&mut self) -> Result<()> {
        self.client = None; // derrubar o Client encerra a task da conexão
        Ok(())
    }
}

fn quote_ident(s: &str) -> String {
    if s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_') && !s.starts_with(|c: char| c.is_ascii_digit()) {
        s.to_string()
    } else {
        format!("\"{}\"", s.replace('"', "\"\""))
    }
}

/// CREATE TABLE montado do catálogo: colunas, constraints e índices avulsos.
const TABLE_DDL_SQL: &str = r#"
with t as (
  select c.oid, quote_ident(n.nspname) || '.' || quote_ident(c.relname) as qname
  from pg_class c join pg_namespace n on n.oid = c.relnamespace
  where n.nspname = $1 and c.relname = $2
), cols as (
  select string_agg('    ' || quote_ident(a.attname) || ' ' || format_type(a.atttypid, a.atttypmod)
           || coalesce(' DEFAULT ' || pg_get_expr(d.adbin, d.adrelid), '')
           || case when a.attnotnull then ' NOT NULL' else '' end, E',\n' order by a.attnum) as body
  from t join pg_attribute a on a.attrelid = t.oid and a.attnum > 0 and not a.attisdropped
  left join pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum
), cons as (
  select string_agg(E',\n    CONSTRAINT ' || quote_ident(k.conname) || ' ' || pg_get_constraintdef(k.oid), '' order by k.contype desc, k.conname) as body
  from t join pg_constraint k on k.conrelid = t.oid
), idx as (
  select string_agg(pg_get_indexdef(x.indexrelid) || ';', E'\n' order by x.indexrelid) as body
  from t join pg_index x on x.indrelid = t.oid
  where not exists (select 1 from pg_constraint k where k.conindid = x.indexrelid)
)
select 'CREATE TABLE ' || t.qname || E' (\n' || coalesce(cols.body, '') || coalesce(cons.body, '') || E'\n);'
       || coalesce(E'\n\n' || idx.body, '')
from t, cols, cons, idx
"#;

fn relkind_label(k: &str) -> &'static str {
    match k {
        "r" => "table",
        "p" => "partitioned table",
        "f" => "foreign table",
        "v" => "view",
        "m" => "materialized view",
        _ => "relation",
    }
}

// editor de entidade: tudo pelo pg_catalog, chaveado pelo oid
const ENT_HEAD_SQL: &str = "select c.oid, c.relkind::text, pg_get_userbyid(c.relowner)::text, \
     case when c.reltuples >= 0 then c.reltuples::bigint::text end, \
     case when c.relkind in ('r', 'p', 'm') then pg_size_pretty(pg_total_relation_size(c.oid)) end, \
     (select spcname::text from pg_tablespace where oid = c.reltablespace), obj_description(c.oid, 'pg_class') \
     from pg_class c join pg_namespace n on n.oid = c.relnamespace \
     where n.nspname = $1 and c.relname = $2 and c.relkind in ('r', 'p', 'f', 'v', 'm')";

const ENT_COLS_SQL: &str = "select a.attname::text, format_type(a.atttypid, a.atttypmod), not a.attnotnull, \
     pg_get_expr(d.adbin, d.adrelid), col_description(a.attrelid, a.attnum), a.attnum, \
     exists (select 1 from pg_index x where x.indrelid = a.attrelid and x.indisprimary and a.attnum = any(x.indkey)), \
     (a.attidentity = 'a' or a.attgenerated = 's') \
     from pg_attribute a left join pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum \
     where a.attrelid = $1 and a.attnum > 0 and not a.attisdropped order by a.attnum";

const ENT_IDX_SQL: &str = "select i.relname::text, x.indisunique, \
     array(select pg_get_indexdef(x.indexrelid, k, true) from generate_series(1, x.indnatts::int) k order by k), \
     am.amname::text || case when x.indisprimary then ' (pk)' else '' end \
     from pg_index x join pg_class i on i.oid = x.indexrelid join pg_am am on am.oid = i.relam \
     where x.indrelid = $1 order by 1";

const ENT_CONS_SQL: &str = "select k.conname::text, k.contype::text, \
     array(select a.attname::text from unnest(k.conkey) with ordinality u(n, o) \
           join pg_attribute a on a.attrelid = k.conrelid and a.attnum = u.n order by u.o), \
     pg_get_constraintdef(k.oid, true) \
     from pg_constraint k where k.conrelid = $1 and k.contype in ('p', 'u', 'c', 'f') \
     order by case k.contype when 'p' then 0 when 'u' then 1 when 'f' then 2 else 3 end, 1";

const ENT_FK_SQL: &str = "select k.conname::text, sn.nspname::text, sc.relname::text, \
     array(select a.attname::text from unnest(k.conkey) with ordinality u(n, o) \
           join pg_attribute a on a.attrelid = k.conrelid and a.attnum = u.n order by u.o), \
     rn.nspname::text, rc.relname::text, \
     array(select a.attname::text from unnest(k.confkey) with ordinality u(n, o) \
           join pg_attribute a on a.attrelid = k.confrelid and a.attnum = u.n order by u.o), \
     case k.confupdtype when 'a' then 'NO ACTION' when 'r' then 'RESTRICT' when 'c' then 'CASCADE' when 'n' then 'SET NULL' when 'd' then 'SET DEFAULT' end, \
     case k.confdeltype when 'a' then 'NO ACTION' when 'r' then 'RESTRICT' when 'c' then 'CASCADE' when 'n' then 'SET NULL' when 'd' then 'SET DEFAULT' end \
     from pg_constraint k join pg_class sc on sc.oid = k.conrelid join pg_namespace sn on sn.oid = sc.relnamespace \
     join pg_class rc on rc.oid = k.confrelid join pg_namespace rn on rn.oid = rc.relnamespace";

// tgtype: bit 1 = row, 2 = before, 64 = instead of; 4/8/16/32 = insert/delete/update/truncate
const ENT_TRG_SQL: &str = "select t.tgname::text, \
     case when t.tgtype & 2 <> 0 then 'BEFORE' when t.tgtype & 64 <> 0 then 'INSTEAD OF' else 'AFTER' end \
       || case when t.tgtype & 1 <> 0 then ' ROW' else ' STATEMENT' end, \
     concat_ws(' OR ', case when t.tgtype & 4 <> 0 then 'INSERT' end, case when t.tgtype & 16 <> 0 then 'UPDATE' end, \
       case when t.tgtype & 8 <> 0 then 'DELETE' end, case when t.tgtype & 32 <> 0 then 'TRUNCATE' end), \
     pg_get_triggerdef(t.oid, true) \
     from pg_trigger t where t.tgrelid = $1 and not t.tgisinternal order by 1";

/// Aceita qualquer tipo do PostgreSQL e converte para [`Value`].
struct Cell(Value);

type BoxErr = Box<dyn StdError + Sync + Send>;

impl<'a> FromSql<'a> for Cell {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> std::result::Result<Self, BoxErr> {
        use Value::*;
        let v = match *ty {
            Type::BOOL => Bool(bool::from_sql(ty, raw)?),
            Type::INT2 => Int(i16::from_sql(ty, raw)? as i64),
            Type::INT4 => Int(i32::from_sql(ty, raw)? as i64),
            Type::INT8 => Int(i64::from_sql(ty, raw)?),
            Type::OID => Int(u32::from_sql(ty, raw)? as i64),
            Type::FLOAT4 => Float(f32::from_sql(ty, raw)? as f64),
            Type::FLOAT8 => Float(f64::from_sql(ty, raw)?),
            Type::NUMERIC => Text(numeric(raw)?),
            Type::BYTEA => Bytes(base64(raw)),
            Type::JSON | Type::JSONB => Text(serde_json::Value::from_sql(ty, raw)?.to_string()),
            Type::UUID => Text(uuid::Uuid::from_sql(ty, raw)?.to_string()),
            Type::TIMESTAMP => Text(chrono::NaiveDateTime::from_sql(ty, raw)?.to_string()),
            Type::TIMESTAMPTZ => Text(chrono::DateTime::<chrono::Utc>::from_sql(ty, raw)?.to_rfc3339()),
            Type::DATE => Text(chrono::NaiveDate::from_sql(ty, raw)?.to_string()),
            Type::TIME => Text(chrono::NaiveTime::from_sql(ty, raw)?.to_string()),
            _ => match ty.kind() {
                Kind::Array(_) => {
                    let items = Vec::<Cell>::from_sql(ty, raw)?;
                    Text(format!("{{{}}}", items.iter().map(|c| display(&c.0)).collect::<Vec<_>>().join(",")))
                }
                Kind::Domain(inner) => return Cell::from_sql(inner, raw),
                // texto, enum, citext, char, name… vêm como UTF-8 no formato binário
                _ => match std::str::from_utf8(raw) {
                    Ok(s) if is_textual(ty) => Text(s.to_string()),
                    _ => Text(format!("[{}]", ty.name())),
                },
            },
        };
        Ok(Cell(v))
    }

    fn from_sql_null(_: &Type) -> std::result::Result<Self, BoxErr> {
        Ok(Cell(Value::Null))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

fn is_textual(ty: &Type) -> bool {
    matches!(*ty, Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::CHAR | Type::UNKNOWN | Type::XML)
        || matches!(ty.kind(), Kind::Enum(_))
        || ty.name() == "citext"
}

fn display(v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Text(s) | Value::Bytes(s) => s.clone(),
    }
}

/// NUMERIC binário: ndigits, weight, sign, dscale e dígitos em base 10000.
fn numeric(raw: &[u8]) -> std::result::Result<String, BoxErr> {
    let rd = |i: usize| -> std::result::Result<i16, BoxErr> {
        raw.get(i..i + 2).map(|b| i16::from_be_bytes([b[0], b[1]])).ok_or_else(|| "numeric truncado".into())
    };
    let (ndigits, weight, sign, dscale) = (rd(0)? as usize, rd(2)? as i32, rd(4)? as u16, rd(6)? as usize);
    match sign {
        0xC000 => return Ok("NaN".into()),
        0xD000 => return Ok("Infinity".into()),
        0xF000 => return Ok("-Infinity".into()),
        _ => {}
    }
    let digits = (0..ndigits).map(|i| rd(8 + i * 2)).collect::<std::result::Result<Vec<_>, _>>()?;
    let mut int = String::new();
    for w in 0..=weight.max(-1) {
        let d = digits.get(w as usize).copied().unwrap_or(0);
        if int.is_empty() { int = d.to_string() } else { int.push_str(&format!("{d:04}")) }
    }
    if int.is_empty() {
        int.push('0');
    }
    let mut frac = String::new();
    let mut w = weight + 1;
    while frac.len() < dscale {
        let d = if w < 0 { 0 } else { digits.get(w as usize).copied().unwrap_or(0) };
        frac.push_str(&format!("{d:04}"));
        w += 1;
    }
    frac.truncate(dscale);
    let neg = if sign == 0x4000 { "-" } else { "" };
    Ok(if frac.is_empty() { format!("{neg}{int}") } else { format!("{neg}{int}.{frac}") })
}
