use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use dbviwear_core::driver::{CancelHandle, Driver, Session};
use dbviwear_core::entity::{ConstraintKind, Entity, EntityColumn, EntityConstraint, EntityForeignKey, EntityIndex, EntityTrigger, prop};
use dbviwear_core::model::{Column, ConnectionConfig, DbObject, DriverKind, ObjectKind, ObjectPath, QueryResult, Value};
use dbviwear_core::{Error, Result};
use rusqlite::types::ValueRef;
use rusqlite::{Connection, InterruptHandle, OpenFlags, params};

use crate::common::{KeyType, Page, PageDialect, Pagers, base64, folder, folders, next_page, obj, page_size, page_text, pageable_sql, plan_page, simple_select, wants_more};

pub struct SqliteDriver;

fn lite_err(e: rusqlite::Error) -> Error {
    match e {
        rusqlite::Error::SqliteFailure(f, _) if f.code == rusqlite::ErrorCode::OperationInterrupted => Error::Cancelled,
        e => Error::Database(e.to_string()),
    }
}

#[async_trait]
impl Driver for SqliteDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Sqlite
    }

    async fn connect(&self, cfg: &ConnectionConfig, _password: Option<&str>) -> Result<Box<dyn Session>> {
        if cfg.database.trim().is_empty() {
            return Err(Error::Database("informe o caminho do arquivo .db".into()));
        }
        let flags = if cfg.read_only {
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_URI
        };
        let path = cfg.database.clone();
        let conn = tokio::task::spawn_blocking(move || Connection::open_with_flags(path, flags))
            .await
            .map_err(|e| Error::Database(e.to_string()))?
            .map_err(lite_err)?;
        let interrupt = Arc::new(LiteCancel(conn.get_interrupt_handle()));
        Ok(Box::new(LiteSession { conn: Some(Arc::new(Mutex::new(conn))), interrupt, pagers: Pagers::default() }))
    }
}

struct LiteCancel(InterruptHandle);

#[async_trait]
impl CancelHandle for LiteCancel {
    async fn cancel(&self) -> Result<()> {
        self.0.interrupt();
        Ok(())
    }
}

pub struct LiteSession {
    conn: Option<Arc<Mutex<Connection>>>,
    interrupt: Arc<LiteCancel>,
    /// "buscar mais" por LIMIT/OFFSET: o Statement do rusqlite empresta a conexão,
    /// não dá para deixá-lo aberto entre chamadas
    pagers: Pagers,
}

impl LiteSession {
    /// rusqlite é síncrono: roda fora do runtime async.
    async fn run<T: Send + 'static>(&self, f: impl FnOnce(&Connection) -> Result<T> + Send + 'static) -> Result<T> {
        let conn = self.conn.clone().ok_or_else(|| Error::NotConnected("sqlite".into()))?;
        tokio::task::spawn_blocking(move || f(&conn.lock().unwrap_or_else(|p| p.into_inner())))
            .await
            .map_err(|e| Error::Database(e.to_string()))?
    }

    async fn pairs(&self, sql: &'static str, arg: String) -> Result<Vec<(String, Option<String>)>> {
        self.run(move |c| {
            let mut st = c.prepare(sql).map_err(lite_err)?;
            let rows = st.query_map(params![arg], |r| Ok((r.get(0)?, r.get(1)?))).map_err(lite_err)?;
            rows.collect::<std::result::Result<Vec<_>, _>>().map_err(lite_err)
        })
        .await
    }
}

fn convert(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::Int(i),
        ValueRef::Real(f) => Value::Float(f),
        ValueRef::Text(t) => Value::Text(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => Value::Bytes(base64(b)),
    }
}

/// Lê até `fetch + 1` linhas do comando preparado (`has_more` se veio a mais).
fn read_rows(st: &mut rusqlite::Statement<'_>, fetch_size: Option<usize>) -> Result<QueryResult> {
    let columns = st
        .columns()
        .map(|c| Column { name: c.name().to_string(), type_name: c.decl_type().unwrap_or("").to_lowercase() })
        .collect::<Vec<_>>();
    let n = columns.len();
    let mut rows = Vec::new();
    let mut q = st.raw_query();
    while let Some(r) = q.next().map_err(lite_err)? {
        rows.push((0..n).map(|i| r.get_ref(i).map(convert)).collect::<std::result::Result<Vec<_>, _>>().map_err(lite_err)?);
        if wants_more(rows.len(), fetch_size) {
            break;
        }
    }
    let has_more = wants_more(rows.len(), fetch_size);
    if has_more {
        rows.pop();
    }
    Ok(QueryResult { columns, rows, affected: None, has_more, elapsed_ms: 0, notices: Vec::new(), cursor: None })
}

const LIST_SQL: &str = "SELECT name, NULL FROM sqlite_master WHERE type = ?1 AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY 1";
const COLS_SQL: &str = "SELECT name, trim(type || CASE WHEN pk > 0 THEN ' pk' ELSE '' END || CASE WHEN \"notnull\" THEN ' not null' ELSE '' END) \
     FROM pragma_table_info(?1) ORDER BY cid";
const IDX_SQL: &str = "SELECT name, CASE WHEN \"unique\" THEN 'unique' END FROM pragma_index_list(?1) ORDER BY 1";

impl LiteSession {
    /// Paginação de `q` pela chave primária (`None` = sem chave ou nada a mudar).
    async fn page_plan(&self, q: &str) -> Result<Option<Page>> {
        let Some(s) = simple_select(q, PageDialect::Sqlite) else { return Ok(None) };
        let (schema, table) = (s.schema.clone(), s.table.clone());
        let pk = self
            .run(move |c| {
                let sql = match &schema {
                    Some(_) => "SELECT name, type, \"notnull\" FROM pragma_table_info(?1, ?2) WHERE pk > 0 ORDER BY pk",
                    None => "SELECT name, type, \"notnull\" FROM pragma_table_info(?1) WHERE pk > 0 ORDER BY pk",
                };
                let mut st = c.prepare(sql).map_err(lite_err)?;
                let map = |r: &rusqlite::Row| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get::<_, i64>(2)? != 0));
                let rows = match &schema {
                    Some(sc) => st.query_map(params![table, sc], map),
                    None => st.query_map(params![table], map),
                }
                .map_err(lite_err)?;
                rows.collect::<rusqlite::Result<Vec<_>>>().map_err(lite_err)
            })
            .await
            .unwrap_or_default();
        let single = pk.len() == 1;
        let pk: Vec<(String, KeyType)> = pk
            .into_iter()
            .map(|(n, t, notnull)| {
                // afinidade do tipo declarado (regras do SQLite). A chave do SQLite aceita
                // NULL (fora do INTEGER PRIMARY KEY, que é o rowid): NULL fica fora do
                // `chave > x`, então só keyset com NOT NULL
                let t = t.to_ascii_uppercase();
                let kt = if !notnull && !(single && t == "INTEGER") {
                    KeyType::Other
                } else if t.contains("INT") {
                    KeyType::Int
                } else if t.contains("CHAR") || t.contains("CLOB") || t.contains("TEXT") {
                    KeyType::Text
                } else {
                    KeyType::Other
                };
                (n, kt)
            })
            .collect();
        Ok(plan_page(&s, &pk, |n| format!("\"{}\"", n.replace('"', "\"\""))))
    }
}

#[async_trait]
impl Session for LiteSession {
    async fn server_version(&mut self) -> Result<String> {
        Ok(format!("SQLite {}", rusqlite::version()))
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(self.interrupt.clone())
    }

    async fn execute(&mut self, sql: &str, fetch_size: Option<usize>) -> Result<QueryResult> {
        let sql_text = sql;
        // limite 0 = 1 linha (como "buscar mais"; ver `page_size`)
        let fetch_size = fetch_size.map(page_size);
        // SELECT simples de uma tabela com chave: keyset pela chave ou chave como desempate
        // (M6/M7/M8); a 1ª página já sai na mesma ordem das seguintes
        if let Some(f) = fetch_size
            && let Some(q) = pageable_sql(sql_text, PageDialect::Sqlite)
            && let Some(p) = self.page_plan(q).await?
        {
            let text = page_text(&p, f);
            let first = self.run(move |c| match c.prepare(&text) {
                Ok(mut st) => read_rows(&mut st, Some(f)).map(Some),
                Err(_) => Ok(None),
            });
            // a reescrita não serviu (erro de sintaxe/agregado): roda o original abaixo
            if let Ok(Some(mut out)) = first.await {
                if out.has_more {
                    out.cursor = Some(self.pagers.add(next_page(DriverKind::Sqlite, p, &out)));
                }
                return Ok(out);
            }
        }
        let sql = sql.to_string();
        let mut out = self.run(move |c| {
            // changes() é da última INSERT/UPDATE/DELETE, mesmo que a instrução atual
            // seja DDL/BEGIN/VACUUM: só vale se total_changes() andou
            let before = c.total_changes();
            let mut st = match c.prepare(&sql) {
                Ok(s) => s,
                Err(rusqlite::Error::MultipleStatement) => {
                    c.execute_batch(&sql).map_err(lite_err)?;
                    return Ok(QueryResult { affected: Some(c.total_changes() - before), ..Default::default() });
                }
                Err(e) => return Err(lite_err(e)),
            };
            if st.column_count() == 0 {
                st.raw_execute().map_err(lite_err)?;
                let n = if c.total_changes() != before { c.changes() } else { 0 };
                return Ok(QueryResult { affected: Some(n), ..Default::default() });
            }
            read_rows(&mut st, fetch_size)
        })
        .await?;
        // ler só fetch+1 linhas já basta aqui (o passo a passo do SQLite não baixa o
        // resto); a próxima página refaz a consulta com LIMIT/OFFSET
        if let Some(f) = fetch_size
            && out.has_more
            && let Some(q) = pageable_sql(sql_text, PageDialect::Sqlite)
        {
            out.cursor = Some(self.pagers.add(Page { sql: q.to_string(), offset: f, key: None }));
        }
        Ok(out)
    }

    async fn fetch_more(&mut self, cursor: u64, n: usize) -> Result<Option<QueryResult>> {
        let Some(page) = self.pagers.take(cursor) else { return Ok(None) };
        let n = page_size(n);
        let text = page_text(&page, n);
        let out = self
            .run(move |c| match c.prepare(&text) {
                Ok(mut st) => read_rows(&mut st, Some(n)).map(Some),
                // o teste de paginação errou (não aceita LIMIT): a tela refaz a consulta
                Err(_) => Ok(None),
            })
            .await?;
        Ok(out.map(|mut out| {
            if out.has_more {
                out.cursor = Some(self.pagers.add(next_page(DriverKind::Sqlite, page, &out)));
            }
            out
        }))
    }

    async fn close_cursor(&mut self, cursor: u64) -> Result<()> {
        self.pagers.take(cursor);
        Ok(())
    }

    async fn in_transaction(&mut self) -> Result<Option<bool>> {
        self.run(|c| Ok(Some(!c.is_autocommit()))).await
    }

    async fn children(&mut self, parent: &ObjectPath) -> Result<Vec<DbObject>> {
        let p: Vec<&str> = parent.iter().map(String::as_str).collect();
        let to = |v: Vec<(String, Option<String>)>, kind, kids| v.into_iter().map(|(n, d)| obj(n, kind, kids, d)).collect::<Vec<_>>();
        Ok(match p.as_slice() {
            [] => folders(&[folder::TABLES, folder::VIEWS]),
            [folder::TABLES] => to(self.pairs(LIST_SQL, "table".into()).await?, ObjectKind::Table, true),
            [folder::VIEWS] => to(self.pairs(LIST_SQL, "view".into()).await?, ObjectKind::View, true),
            [folder::TABLES, _] => folders(&[folder::COLUMNS, folder::INDEXES]),
            [folder::VIEWS, _] => folders(&[folder::COLUMNS]),
            [_, t, folder::COLUMNS] => to(self.pairs(COLS_SQL, t.to_string()).await?, ObjectKind::Column, false),
            [_, t, folder::INDEXES] => to(self.pairs(IDX_SQL, t.to_string()).await?, ObjectKind::Index, false),
            _ => Vec::new(),
        })
    }

    async fn ddl(&mut self, path: &ObjectPath) -> Result<String> {
        let name = match path.as_slice() {
            [_, n, ..] => n.clone(),
            _ => return Err(Error::Database("DDL indisponível para este objeto".into())),
        };
        self.run(move |c| {
            let mut st = c
                .prepare("SELECT sql FROM sqlite_master WHERE (name = ?1 OR (tbl_name = ?1 AND type = 'index')) AND sql IS NOT NULL ORDER BY type = 'index', name")
                .map_err(lite_err)?;
            let parts = st.query_map(params![name], |r| r.get::<_, String>(0)).map_err(lite_err)?
                .collect::<std::result::Result<Vec<_>, _>>().map_err(lite_err)?;
            if parts.is_empty() {
                return Err(Error::Database(format!("objeto não encontrado: {name}")));
            }
            Ok(parts.iter().map(|s| format!("{s};")).collect::<Vec<_>>().join("\n\n"))
        })
        .await
    }

    async fn entity(&mut self, path: &ObjectPath) -> Result<Entity> {
        let name = match path.as_slice() {
            [f, t, ..] if f == folder::TABLES || f == folder::VIEWS => t.clone(),
            _ => return Err(Error::Database("editor de entidade só para tabelas e views".into())),
        };
        self.run(move |c| lite_entity(c, &name).map_err(lite_err)?.ok_or_else(|| Error::Database(format!("objeto não encontrado: {name}"))))
            .await
    }

    async fn close(&mut self) -> Result<()> {
        self.conn = None;
        self.pagers = Pagers::default();
        Ok(())
    }
}

/// Estrutura pelas pragmas; `None` se o objeto não existe.
fn lite_entity(c: &Connection, name: &str) -> rusqlite::Result<Option<Entity>> {
    let head: Option<(String, Option<String>)> = c
        .query_row("SELECT type, sql FROM sqlite_master WHERE name = ?1 AND type IN ('table', 'view')", params![name], |r| Ok((r.get(0)?, r.get(1)?)))
        .map(Some)
        .or_else(|e| if matches!(e, rusqlite::Error::QueryReturnedNoRows) { Ok(None) } else { Err(e) })?;
    let Some((ty, sql)) = head else { return Ok(None) };
    let kind = if ty == "view" { ObjectKind::View } else { ObjectKind::Table };
    let mut e = Entity::new(kind, None, name);
    e.prop(prop::TYPE, Some(ty.clone()));
    if let Some(sql) = &sql {
        let up = sql.to_uppercase();
        if up.contains("WITHOUT ROWID") {
            e.prop("without_rowid", Some("true".into()));
        }
        if up.contains(" STRICT") {
            e.prop("strict", Some("true".into()));
        }
    }

    // colunas e PK (pk = posição na chave, 0 = fora)
    let mut pk: Vec<(i64, String)> = Vec::new();
    // table_xinfo: hidden 2/3 = coluna gerada (1 = oculta de tabela virtual, fica de fora)
    let mut st = c.prepare("SELECT cid, name, type, \"notnull\", dflt_value, pk, hidden FROM pragma_table_xinfo(?1) WHERE hidden <> 1 ORDER BY cid")?;
    let mut rows = st.query(params![name])?;
    while let Some(r) = rows.next()? {
        let (cid, col, pkpos): (i64, String, i64) = (r.get(0)?, r.get(1)?, r.get(5)?);
        if pkpos > 0 {
            pk.push((pkpos, col.clone()));
        }
        e.columns.push(EntityColumn {
            name: col,
            data_type: r.get(2)?,
            nullable: !r.get::<_, bool>(3)?,
            default: r.get(4)?,
            comment: None,
            position: cid as u32 + 1,
            pk: pkpos > 0,
            generated: r.get::<_, i64>(6)? >= 2,
            extra: None,
            charset: None,
            collation: None,
            generation_expr: None,
        });
    }
    pk.sort();
    if !pk.is_empty() {
        e.constraints.push(EntityConstraint {
            name: "PRIMARY KEY".into(),
            kind: ConstraintKind::Pk,
            columns: pk.into_iter().map(|p| p.1).collect(),
            definition: None,
        });
    }

    // índices: origin c = CREATE INDEX, u = UNIQUE, pk = PRIMARY KEY
    let idx: Vec<(String, bool, String, bool)> = c
        .prepare("SELECT name, \"unique\", origin, partial FROM pragma_index_list(?1) ORDER BY name")?
        .query_map(params![name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (iname, unique, origin, partial) in idx {
        let cols: Vec<String> = c
            .prepare("SELECT coalesce(name, '<expr>') FROM pragma_index_xinfo(?1) WHERE key ORDER BY seqno")?
            .query_map(params![iname], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        if origin == "u" {
            e.constraints.push(EntityConstraint { name: iname.clone(), kind: ConstraintKind::Unique, columns: cols.clone(), definition: None });
        }
        let kind = match origin.as_str() {
            "pk" => "primary key",
            "u" => "unique constraint",
            _ if partial => "partial",
            _ => "index",
        };
        e.indexes.push(EntityIndex { name: iname, unique, columns: cols, kind: Some(kind.into()) });
    }

    // FKs (sem nome no SQLite: usa o id da pragma)
    let fks = c
        .prepare("SELECT ?1, id, \"table\", \"from\", \"to\", on_update, on_delete FROM pragma_foreign_key_list(?1) ORDER BY id, seq")?
        .query_map(params![name], fk_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    e.foreign_keys = group_fks(fks);
    for f in &e.foreign_keys {
        e.constraints.push(EntityConstraint {
            name: f.name.clone(),
            kind: ConstraintKind::Fk,
            columns: f.columns.clone(),
            definition: Some(format!("REFERENCES {}({})", f.ref_table, f.ref_columns.join(", "))),
        });
    }
    let refs = c
        .prepare(
            "SELECT m.name, f.id, f.\"table\", f.\"from\", f.\"to\", f.on_update, f.on_delete \
             FROM sqlite_master m, pragma_foreign_key_list(m.name) f \
             WHERE m.type = 'table' AND f.\"table\" = ?1 COLLATE NOCASE ORDER BY m.name, f.id, f.seq",
        )?
        .query_map(params![name], fk_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    e.references = group_fks(refs);

    let trg: Vec<(String, Option<String>)> = c
        .prepare("SELECT name, sql FROM sqlite_master WHERE type = 'trigger' AND tbl_name = ?1 ORDER BY name")?
        .query_map(params![name], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (tname, sql) in trg {
        let (timing, event) = sql.as_deref().map(trigger_parts).unwrap_or_default();
        e.triggers.push(EntityTrigger { name: tname, timing, event, definition: sql });
    }
    Ok(Some(e))
}

type FkRow = (String, i64, String, String, Option<String>, Option<String>, Option<String>);

fn fk_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<FkRow> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
}

/// Uma linha por coluna -> uma FK por (tabela, id).
fn group_fks(rows: Vec<FkRow>) -> Vec<EntityForeignKey> {
    let mut out: Vec<(String, i64, EntityForeignKey)> = Vec::new();
    for (table, id, rtable, from, to, upd, del) in rows {
        let i = match out.iter().position(|(t, x, _)| *t == table && *x == id) {
            Some(i) => i,
            None => {
                out.push((table.clone(), id, EntityForeignKey {
                    name: format!("{table}#{id}"),
                    schema: None,
                    table: table.clone(),
                    ref_table: rtable,
                    on_update: upd,
                    on_delete: del,
                    ..Default::default()
                }));
                out.len() - 1
            }
        };
        out[i].2.columns.push(from);
        // `to` nulo: referencia a PK da tabela de destino
        out[i].2.ref_columns.push(to.unwrap_or_else(|| "<pk>".into()));
    }
    out.into_iter().map(|x| x.2).collect()
}

/// Momento e evento tirados do CREATE TRIGGER (o SQLite não os expõe em pragma).
fn trigger_parts(sql: &str) -> (String, String) {
    let up = sql.to_uppercase();
    let words: Vec<&str> = up.split_whitespace().collect();
    // pula CREATE [TEMP] TRIGGER [IF NOT EXISTS] nome; para no ON
    let mut i = words.iter().position(|w| *w == "TRIGGER").map_or(words.len(), |i| i + 1);
    if words.get(i..i + 3) == Some(&["IF", "NOT", "EXISTS"][..]) {
        i += 3;
    }
    let head: Vec<&str> = words.iter().skip(i + 1).take_while(|w| **w != "ON").copied().collect();
    let timing = if head.contains(&"INSTEAD") { "INSTEAD OF" } else if head.contains(&"AFTER") { "AFTER" } else { "BEFORE" };
    let event = ["INSERT", "UPDATE", "DELETE"].into_iter().find(|w| head.contains(w)).unwrap_or("");
    (timing.into(), event.into())
}

#[cfg(test)]
mod tests {
    use dbviwear_core::driver::Driver;
    use dbviwear_core::model::ConnectionConfig;

    /// `affected` de DDL/BEGIN/VACUUM não pode herdar o changes() da DML anterior.
    #[tokio::test]
    async fn affected_only_for_dml() {
        let file = std::env::temp_dir().join(format!("dbviwear-aff-{}.db", uuid::Uuid::new_v4()));
        let (cfg, _) = ConnectionConfig::from_url(&format!("sqlite://{}", file.display())).unwrap();
        let mut s = super::SqliteDriver.connect(&cfg, None).await.unwrap();
        let mut aff = async |sql: &str| s.execute(sql, None).await.unwrap().affected;
        assert_eq!(aff("create table t (a int)").await, Some(0));
        assert_eq!(aff("insert into t values (1), (2), (3)").await, Some(3));
        assert_eq!(aff("create table u (a int)").await, Some(0));
        assert_eq!(aff("begin").await, Some(0));
        assert_eq!(aff("update t set a = a where a > 1").await, Some(2));
        assert_eq!(aff("commit").await, Some(0));
        assert_eq!(aff("vacuum").await, Some(0));
        assert_eq!(aff("delete from t where a = 99").await, Some(0));
        assert_eq!(aff("create trigger tg after delete on t begin insert into u values (old.a); insert into u values (old.a); end").await, Some(0));
        // o gatilho grava 2 linhas; a instrução apagou 1
        assert_eq!(aff("delete from t where a = 1").await, Some(1));
        assert_eq!(aff("drop table u").await, Some(0));
        drop(aff);
        assert_eq!(s.in_transaction().await.unwrap(), Some(false));
        s.execute("begin", None).await.unwrap();
        assert_eq!(s.in_transaction().await.unwrap(), Some(true));
        s.execute("rollback", None).await.unwrap();
        assert_eq!(s.in_transaction().await.unwrap(), Some(false));
        s.close().await.unwrap();
        std::fs::remove_file(file).ok();
    }

    #[test]
    fn trigger_parts() {
        assert_eq!(super::trigger_parts("create trigger t after update of a on x begin select 1; end"), ("AFTER".into(), "UPDATE".into()));
        assert_eq!(super::trigger_parts("CREATE TRIGGER t INSTEAD OF DELETE ON v BEGIN SELECT 1; END"), ("INSTEAD OF".into(), "DELETE".into()));
        assert_eq!(super::trigger_parts("CREATE TRIGGER t INSERT ON v BEGIN SELECT 1; END"), ("BEFORE".into(), "INSERT".into()));
        assert_eq!(super::trigger_parts("CREATE TRIGGER IF NOT EXISTS after_insert_x\nAFTER DELETE ON v BEGIN SELECT 1; END"), ("AFTER".into(), "DELETE".into()));
    }
}
