//! SQL Server via tiberius (TDS puro em Rust, TLS por rustls).
//!
//! Navegador: só o banco da conexão (`database`, padrão o do login);
//! `[]` -> schemas, `[schema]` -> pastas, `[schema, "tables", t]` -> colunas/índices.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use dbviwear_core::driver::{CancelHandle, Driver, Session};
use dbviwear_core::entity::{ConstraintKind, Entity, EntityColumn, EntityConstraint, EntityForeignKey, EntityIndex, EntityTrigger, prop};
use dbviwear_core::model::{Column, ConnectionConfig, DbObject, DriverKind, ObjectKind, ObjectPath, QueryResult, Value};
use dbviwear_core::{Error, Result};
use futures_util::TryStreamExt;
use tiberius::{AuthMethod, Client, ColumnData, ColumnType, Config, EncryptionLevel, FromSql, QueryItem, ToSql};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use crate::common::{base64, folder, folders, obj, wants_more};

type Conn = Client<Compat<TcpStream>>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Coluna extra que devolve o @@ROWCOUNT de INSERT/UPDATE/DELETE/MERGE.
const ROWCOUNT_COL: &str = "__dbviwear_rowcount";

pub struct MsDriver;

#[async_trait]
impl Driver for MsDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::MsSql
    }

    async fn connect(&self, cfg: &ConnectionConfig, password: Option<&str>) -> Result<Box<dyn Session>> {
        if cfg.user.is_empty() {
            return Err(Error::Database("SQL Server: informe o usuário (só autenticação SQL é suportada)".into()));
        }
        let Some(password) = password else { return Err(Error::PasswordRequired) };
        let prop = |k: &str| cfg.properties.get(k).map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
        let mut c = Config::new();
        c.host(&cfg.host);
        c.port(cfg.port.unwrap_or(1433));
        if !cfg.database.is_empty() {
            c.database(&cfg.database);
        }
        c.application_name("dbviwear");
        c.authentication(AuthMethod::sql_server(&cfg.user, password));
        // criptografia sempre; `encrypt=strict` usa o modo TDS 8.0
        c.encryption(if prop("encrypt") == "strict" { EncryptionLevel::Strict } else { EncryptionLevel::Required });
        // TrustServerCertificate: padrão true (certificado autoassinado é o normal no SQL Server)
        if !matches!(prop("trust_cert").as_str(), "false" | "0" | "no" | "nao" | "não") {
            c.trust_cert();
        }
        let client = match open(&c).await {
            // Azure SQL pode redirecionar para outro nó
            Err(Error::Database(m)) if m.starts_with("REDIRECT|") => {
                let (h, p) = m["REDIRECT|".len()..].rsplit_once(':').unwrap_or_default();
                c.host(h);
                c.port(p.parse().unwrap_or(1433));
                open(&c).await?
            }
            r => r?,
        };
        let cancel = Arc::new(MsCancel(Mutex::new(None)));
        Ok(Box::new(MsSession { client: Some(client), cancel, read_only: cfg.read_only, cfg: c }))
    }
}

async fn open(c: &Config) -> Result<Conn> {
    let addr = c.get_addr();
    let tcp = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr)).await {
        Err(_) => return Err(Error::Unreachable { target: addr, detail: format!("sem resposta em {} s", CONNECT_TIMEOUT.as_secs()) }),
        Ok(Err(e)) => return Err(Error::Unreachable { target: addr, detail: e.to_string() }),
        Ok(Ok(t)) => t,
    };
    tcp.set_nodelay(true)?;
    match Client::connect(c.clone(), tcp.compat_write()).await {
        Ok(cl) => Ok(cl),
        Err(tiberius::error::Error::Routing { host, port }) => Err(Error::Database(format!("REDIRECT|{host}:{port}"))),
        Err(e) => Err(ms_err(e)),
    }
}

/// Cancelamento: a consulta em andamento escuta este canal; ao receber,
/// a sessão manda o sinal de Attention do TDS (cancelamento real no servidor).
struct MsCancel(Mutex<Option<oneshot::Sender<()>>>);

#[async_trait]
impl CancelHandle for MsCancel {
    async fn cancel(&self) -> Result<()> {
        if let Some(tx) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(());
        }
        Ok(())
    }
}

pub struct MsSession {
    client: Option<Conn>,
    cancel: Arc<MsCancel>,
    read_only: bool,
    /// para reabrir a conexão se o cancelamento a deixar inconsistente
    cfg: Config,
}

fn ms_err(e: tiberius::error::Error) -> Error {
    match e {
        tiberius::error::Error::Server(t) => {
            let mut s = format!("Msg {}, Nível {}, Estado {}", t.code(), t.class(), t.state());
            if !t.procedure().is_empty() {
                s.push_str(&format!(", Procedimento {}", t.procedure()));
            }
            s.push_str(&format!(", Linha {}: {}", t.line(), t.message()));
            Error::Database(s)
        }
        e => Error::Database(e.to_string()),
    }
}

/// Manda Attention (cancelamento do TDS) e confere que a conexão ficou limpa.
/// Limite do tiberius 0.13: se o servidor já mandou parte da resposta, a
/// confirmação vem numa mensagem à parte que ele não lê; aí devolve false
/// e a sessão é reaberta.
async fn attention(c: &mut Conn) -> bool {
    matches!(tokio::time::timeout(Duration::from_secs(10), c.cancel_query()).await, Ok(Ok(()))) && ping(c).await
}

async fn ping(c: &mut Conn) -> bool {
    let r = tokio::time::timeout(Duration::from_secs(10), async {
        let row = c.simple_query("SELECT 1834 AS dbviwear_ping").await?.into_row().await?;
        Ok::<_, tiberius::error::Error>(row.and_then(|r| r.get::<i32, _>(0)))
    });
    matches!(r.await, Ok(Ok(Some(1834))))
}

const REOPENED: &str = "a conexão foi reaberta (banco atual, tabelas temporárias, transação aberta e SETs da sessão se perderam)";

impl MsSession {
    /// Reabre a conexão depois de um cancelamento que a deixou inconsistente.
    async fn reopen(&mut self) -> Error {
        self.client = None;
        match open(&self.cfg).await {
            Ok(c) => {
                self.client = Some(c);
                Error::Database(REOPENED.into())
            }
            Err(e) => Error::Database(format!("a conexão ficou inutilizável e não reabriu ({e}); reconecte")),
        }
    }

    fn c(&mut self) -> Result<&mut Conn> {
        self.client.as_mut().ok_or_else(|| Error::NotConnected("sqlserver".into()))
    }

    /// Consulta de catálogo com parâmetros @P1.. ; linhas como [`Value`].
    async fn rows(&mut self, sql: &str, params: &[&str]) -> Result<Vec<Vec<Value>>> {
        let p: Vec<&dyn ToSql> = params.iter().map(|s| s as &dyn ToSql).collect();
        let stream = self.c()?.query(sql, &p).await.map_err(ms_err)?;
        let rows = stream.into_first_result().await.map_err(ms_err)?;
        Ok(rows.into_iter().map(|r| {
            let types: Vec<ColumnType> = r.columns().iter().map(|c| c.column_type()).collect();
            r.into_iter().zip(types).map(|(d, t)| cell(d, t)).collect()
        }).collect())
    }

    async fn pairs(&mut self, sql: &str, params: &[&str]) -> Result<Vec<(String, Option<String>)>> {
        Ok(self.rows(sql, params).await?.iter().map(|r| (txt(&r[0]).unwrap_or_default(), r.get(1).and_then(txt))).collect())
    }

    /// object_id e tipo (U, V, P, FN…) de schema.nome.
    async fn object(&mut self, s: &str, n: &str) -> Result<(String, String)> {
        let r = self.rows(
            "SELECT CAST(o.object_id AS varchar(20)), RTRIM(o.type) FROM sys.all_objects o \
             JOIN sys.schemas s ON s.schema_id = o.schema_id WHERE s.name = @P1 AND o.name = @P2",
            &[s, n],
        ).await?;
        r.first().map(|r| (txt(&r[0]).unwrap_or_default(), txt(&r[1]).unwrap_or_default()))
            .ok_or_else(|| Error::Database(format!("objeto não encontrado: {s}.{n}")))
    }

    async fn table_ddl(&mut self, s: &str, t: &str) -> Result<String> {
        let (oid, ty) = self.object(s, t).await?;
        if ty != "U" {
            return Err(Error::Database(format!("{s}.{t} não é uma tabela")));
        }
        let oid = oid.as_str();
        let mut out = format!("CREATE TABLE {}.{} (\n", q(s), q(t));
        let mut lines = Vec::new();
        for r in self.rows(&DDL_COLS_SQL, &[oid]).await? {
            let name = txt(&r[0]).unwrap_or_default();
            let mut l = format!("    {}", q(&name));
            if let Some(expr) = txt(&r[5]) {
                l.push_str(&format!(" AS {expr}"));
                if r[6] == Value::Bool(true) {
                    l.push_str(" PERSISTED");
                }
            } else {
                l.push_str(&format!(" {}", txt(&r[1]).unwrap_or_default()));
                if let (Some(seed), Some(inc)) = (txt(&r[3]), txt(&r[4])) {
                    l.push_str(&format!(" IDENTITY({seed},{inc})"));
                }
                if let Some(d) = txt(&r[2]) {
                    l.push_str(&format!(" DEFAULT {d}"));
                }
                l.push_str(if r[7] == Value::Bool(true) { " NULL" } else { " NOT NULL" });
            }
            lines.push(l);
        }
        let keys = self.rows(DDL_KEYS_SQL, &[oid]).await?;
        for (name, rows) in group(&keys, 0) {
            let kind = if txt(&rows[0][1]).as_deref() == Some("PK") { "PRIMARY KEY" } else { "UNIQUE" };
            let cols: Vec<String> = rows.iter().map(|r| format!("{}{}", q(&txt(&r[3]).unwrap_or_default()), if r[4] == Value::Bool(true) { " DESC" } else { "" })).collect();
            lines.push(format!("    {}{kind} {} ({})", cons(&name, &rows[0][5]), txt(&rows[0][2]).unwrap_or_default(), cols.join(", ")));
        }
        let fks = self.rows(&format!("{FK_SQL} WHERE f.parent_object_id = @P1 ORDER BY f.name, fc.constraint_column_id"), &[oid]).await?;
        let generated: Vec<(String, Value)> = fks.iter().map(|r| (txt(&r[0]).unwrap_or_default(), r[9].clone())).collect();
        for fk in fks_of(&fks) {
            let sys = generated.iter().find(|g| g.0 == fk.name).map_or(Value::Null, |g| g.1.clone());
            let mut l = format!(
                "    {}FOREIGN KEY ({}) REFERENCES {}.{} ({})",
                cons(&fk.name, &sys), fk.columns.iter().map(|c| q(c)).collect::<Vec<_>>().join(", "),
                q(fk.ref_schema.as_deref().unwrap_or_default()), q(&fk.ref_table),
                fk.ref_columns.iter().map(|c| q(c)).collect::<Vec<_>>().join(", "),
            );
            for (w, a) in [("UPDATE", &fk.on_update), ("DELETE", &fk.on_delete)] {
                if let Some(a) = a.as_deref().filter(|a| *a != "NO ACTION") {
                    l.push_str(&format!(" ON {w} {a}"));
                }
            }
            lines.push(l);
        }
        for r in self.rows(CHECK_SQL, &[oid]).await? {
            lines.push(format!("    {}CHECK {}", cons(&txt(&r[0]).unwrap_or_default(), &r[3]), txt(&r[2]).unwrap_or_default()));
        }
        out.push_str(&lines.join(",\n"));
        out.push_str("\n);");
        // índices que não são PK/UNIQUE constraint
        let idx = self.rows(DDL_IDX_SQL, &[oid]).await?;
        for (name, rows) in group(&idx, 0) {
            let (keys, incl): (Vec<_>, Vec<_>) = rows.iter().partition(|r| r[4] != Value::Bool(true));
            let col = |r: &&Vec<Value>| format!("{}{}", q(&txt(&r[2]).unwrap_or_default()), if r[3] == Value::Bool(true) { " DESC" } else { "" });
            out.push_str(&format!(
                "\n\nCREATE {}{} INDEX {} ON {}.{} ({})",
                if rows[0][1] == Value::Bool(true) { "UNIQUE " } else { "" },
                txt(&rows[0][5]).unwrap_or_default(),
                q(&name), q(s), q(t),
                keys.iter().map(col).collect::<Vec<_>>().join(", "),
            ));
            if !incl.is_empty() {
                out.push_str(&format!(" INCLUDE ({})", incl.iter().map(|r| q(&txt(&r[2]).unwrap_or_default())).collect::<Vec<_>>().join(", ")));
            }
            if let Some(f) = txt(&rows[0][6]) {
                out.push_str(&format!(" WHERE {f}"));
            }
            out.push(';');
        }
        Ok(out)
    }
}

/// Executa o lote. Passado o limite, o resto da resposta é lido e descartado
/// (como no PostgreSQL/MySQL): Attention no meio da resposta não é confiável
/// no tiberius e SET ROWCOUNT mudaria o resultado de funções de tabela.
async fn run(c: &mut Conn, sql: &str, fetch: Option<usize>) -> Result<QueryResult> {
    let dml = is_dml(sql);
    // DML: o @@ROWCOUNT vem numa consulta extra no fim do lote (o tiberius
    // não expõe as linhas afetadas de um lote simples)
    let text = if dml { format!("{sql}\n;SELECT CAST(@@ROWCOUNT AS bigint) AS {ROWCOUNT_COL}") } else { sql.to_string() };
    let mut stream = c.simple_query(text).await.map_err(ms_err)?;
    let mut res = QueryResult::default();
    // 0 = antes do 1º resultado, 1 = lendo o 1º, 2 = outros (ignorados), 3 = rowcount
    let mut state = 0u8;
    let mut types = Vec::new();
    while let Some(item) = stream.try_next().await.map_err(ms_err)? {
        match item {
            QueryItem::Metadata(m) => {
                let cols = m.columns();
                state = if dml && cols.len() == 1 && cols[0].name() == ROWCOUNT_COL {
                    3
                } else if state == 0 {
                    types = cols.iter().map(|c| c.column_type()).collect();
                    res.columns = cols.iter().map(|c| Column { name: c.name().to_string(), type_name: type_name(c.column_type()).into() }).collect();
                    1
                } else {
                    2
                };
            }
            QueryItem::Row(r) if state == 1 => {
                if res.has_more {
                    continue;
                }
                res.rows.push(r.into_iter().zip(&types).map(|(d, t)| cell(d, *t)).collect());
                if wants_more(res.rows.len(), fetch) {
                    res.rows.pop();
                    res.has_more = true;
                }
            }
            QueryItem::Row(r) if state == 3 => {
                if let Some(ColumnData::I64(Some(n))) = r.into_iter().next() {
                    res.affected = Some(n.max(0) as u64);
                }
            }
            QueryItem::Row(_) => {}
        }
    }
    drop(stream);
    if state == 0 && res.affected.is_none() {
        res.affected = Some(0);
    }
    Ok(res)
}

#[async_trait]
impl Session for MsSession {
    async fn server_version(&mut self) -> Result<String> {
        let r = self.rows("SELECT @@VERSION", &[]).await?;
        let v = r.first().and_then(|r| txt(&r[0])).unwrap_or_default();
        Ok(v.lines().next().unwrap_or_default().trim().to_string())
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(self.cancel.clone())
    }

    async fn execute(&mut self, sql: &str, fetch_size: Option<usize>) -> Result<QueryResult> {
        if self.read_only {
            if let Err(w) = read_only_check(sql) {
                return Err(Error::Database(format!("conexão somente leitura: {w} não é permitido (só SELECT/WITH)")));
            }
        }
        let (tx, rx) = oneshot::channel();
        *self.cancel.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        let c = self.c()?;
        let out = tokio::select! {
            r = run(c, sql, fetch_size) => Some(r),
            Ok(()) = rx => None,
        };
        self.cancel.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        match out {
            Some(r) => r,
            None => {
                // a leitura foi abandonada: Attention + descarte da resposta
                if attention(self.c()?).await {
                    Err(Error::Cancelled)
                } else {
                    Err(match self.reopen().await {
                        Error::Database(m) if m == REOPENED => Error::Database(format!("consulta cancelada; {REOPENED}")),
                        e => e,
                    })
                }
            }
        }
    }

    async fn children(&mut self, parent: &ObjectPath) -> Result<Vec<DbObject>> {
        let p: Vec<&str> = parent.iter().map(String::as_str).collect();
        let to = |v: Vec<(String, Option<String>)>, kind, kids| v.into_iter().map(|(n, d)| obj(n, kind, kids, d)).collect::<Vec<_>>();
        Ok(match p.as_slice() {
            // schemas das roles fixas (db_owner…) só poluem a árvore
            [] => to(self.pairs("SELECT name, NULL FROM sys.schemas WHERE name NOT LIKE 'db[_]%' ORDER BY name", &[]).await?, ObjectKind::Schema, true),
            [_] => folders(&[folder::TABLES, folder::VIEWS, folder::FUNCTIONS, folder::PROCEDURES, folder::SEQUENCES]),
            [s, folder::TABLES] => to(self.pairs(TABLES_SQL, &[s]).await?, ObjectKind::Table, true),
            [s, folder::VIEWS] => to(self.pairs(&objs_sql("'V'"), &[s]).await?, ObjectKind::View, true),
            [s, folder::FUNCTIONS] => to(self.pairs(&objs_sql("'FN', 'IF', 'TF', 'FS', 'FT', 'AF'"), &[s]).await?, ObjectKind::Function, false),
            [s, folder::PROCEDURES] => to(self.pairs(&objs_sql("'P', 'PC', 'X'"), &[s]).await?, ObjectKind::Procedure, false),
            [s, folder::SEQUENCES] => to(self.pairs(&objs_sql("'SO'"), &[s]).await?, ObjectKind::Sequence, false),
            [_, folder::TABLES, _] => folders(&[folder::COLUMNS, folder::INDEXES]),
            [_, folder::VIEWS, _] => folders(&[folder::COLUMNS]),
            [s, _, t, folder::COLUMNS] => to(self.pairs(&COLS_SQL, &[s, t]).await?, ObjectKind::Column, false),
            [s, _, t, folder::INDEXES] => to(self.pairs(IDX_SQL, &[s, t]).await?, ObjectKind::Index, false),
            _ => Vec::new(),
        })
    }

    async fn ddl(&mut self, path: &ObjectPath) -> Result<String> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        match p.as_slice() {
            [s, folder::TABLES, t, ..] => self.table_ddl(s, t).await,
            [s, folder::VIEWS | folder::FUNCTIONS | folder::PROCEDURES, n, ..] => {
                let (oid, _) = self.object(s, n).await?;
                let r = self.rows("SELECT OBJECT_DEFINITION(CAST(@P1 AS int))", &[&oid]).await?;
                r.first().and_then(|r| txt(&r[0]))
                    .ok_or_else(|| Error::Database(format!("definição de {s}.{n} indisponível (criptografada ou sem permissão VIEW DEFINITION)")))
            }
            [s, folder::SEQUENCES, n] => {
                let r = self.rows(SEQ_SQL, &[s, n]).await?;
                let r = r.first().ok_or_else(|| Error::Database(format!("objeto não encontrado: {s}.{n}")))?;
                let v = |i: usize| txt(&r[i]).unwrap_or_default();
                Ok(format!(
                    "CREATE SEQUENCE {}.{}\n    AS {}\n    START WITH {}\n    INCREMENT BY {}\n    MINVALUE {}\n    MAXVALUE {}\n    {}\n    {};",
                    q(s), q(n), v(0), v(1), v(2), v(3), v(4),
                    if r[5] == Value::Bool(true) { "CYCLE" } else { "NO CYCLE" },
                    if r[6] == Value::Bool(true) { format!("CACHE {}", txt(&r[7]).unwrap_or_default()).trim().to_string() } else { "NO CACHE".into() },
                ))
            }
            [s] => Ok(format!("CREATE SCHEMA {};", q(s))),
            _ => Err(Error::Database("DDL indisponível para este objeto".into())),
        }
    }

    async fn entity(&mut self, path: &ObjectPath) -> Result<Entity> {
        let (s, t) = match path.as_slice() {
            [s, f, t, ..] if f == folder::TABLES || f == folder::VIEWS => (s.clone(), t.clone()),
            _ => return Err(Error::Database("editor de entidade só para tabelas e views".into())),
        };
        let (oid, ty) = self.object(&s, &t).await?;
        if ty != "U" && ty != "V" {
            return Err(Error::Database(format!("{s}.{t} não é tabela nem view")));
        }
        let oid = oid.as_str();
        let head = self.rows(ENT_HEAD_SQL, &[oid]).await?;
        let head = head.first().ok_or_else(|| Error::Database(format!("objeto não encontrado: {s}.{t}")))?;
        let mut e = Entity::new(if ty == "V" { ObjectKind::View } else { ObjectKind::Table }, Some(s), t);
        e.prop(prop::TYPE, Some(if ty == "V" { "view" } else { "table" }.into()));
        for (i, k) in [prop::OWNER, prop::ROWS, prop::SIZE, prop::CREATED, prop::ALTERED, prop::COMMENT].iter().enumerate() {
            e.prop(k, txt(&head[i]));
        }
        for r in self.rows(&ENT_COLS_SQL, &[oid]).await? {
            e.columns.push(EntityColumn {
                name: txt(&r[0]).unwrap_or_default(),
                data_type: txt(&r[1]).unwrap_or_default(),
                nullable: r[2] == Value::Bool(true),
                default: txt(&r[3]),
                comment: txt(&r[4]),
                position: match r[5] { Value::Int(n) => n as u32, _ => 0 },
                pk: r[6] == Value::Int(1),
                generated: r.get(7) == Some(&Value::Int(1)),
                extra: None,
            });
        }
        let idx = self.rows(ENT_IDX_SQL, &[oid]).await?;
        for (name, rows) in group(&idx, 0) {
            e.indexes.push(EntityIndex {
                name,
                unique: rows[0][1] == Value::Bool(true),
                columns: rows.iter().filter_map(|r| txt(&r[3])).collect(),
                kind: txt(&rows[0][2]),
            });
        }
        let keys = self.rows(DDL_KEYS_SQL, &[oid]).await?;
        for (name, rows) in group(&keys, 0) {
            let kind = if txt(&rows[0][1]).as_deref() == Some("PK") { ConstraintKind::Pk } else { ConstraintKind::Unique };
            let cols: Vec<String> = rows.iter().filter_map(|r| txt(&r[3])).collect();
            let def = format!("{} ({})", if kind == ConstraintKind::Pk { "PRIMARY KEY" } else { "UNIQUE" }, cols.join(", "));
            e.constraints.push(EntityConstraint { name, kind, columns: cols, definition: Some(def) });
        }
        let out = self.rows(&format!("{FK_SQL} WHERE f.parent_object_id = @P1 ORDER BY f.name, fc.constraint_column_id"), &[oid]).await?;
        e.foreign_keys = fks_of(&out);
        for fk in &e.foreign_keys {
            let def = format!("FOREIGN KEY ({}) REFERENCES {}.{} ({})", fk.columns.join(", "), fk.ref_schema.as_deref().unwrap_or_default(), fk.ref_table, fk.ref_columns.join(", "));
            e.constraints.push(EntityConstraint { name: fk.name.clone(), kind: ConstraintKind::Fk, columns: fk.columns.clone(), definition: Some(def) });
        }
        for r in self.rows(CHECK_SQL, &[oid]).await? {
            e.constraints.push(EntityConstraint {
                name: txt(&r[0]).unwrap_or_default(),
                kind: ConstraintKind::Check,
                columns: txt(&r[1]).into_iter().collect(),
                definition: txt(&r[2]),
            });
        }
        let inc = self.rows(&format!("{FK_SQL} WHERE f.referenced_object_id = @P1 ORDER BY f.name, fc.constraint_column_id"), &[oid]).await?;
        e.references = fks_of(&inc);
        let trg = self.rows(ENT_TRG_SQL, &[oid]).await?;
        for (name, rows) in group(&trg, 0) {
            e.triggers.push(EntityTrigger {
                name,
                timing: txt(&rows[0][1]).unwrap_or_default(),
                event: rows.iter().filter_map(|r| txt(&r[2])).collect::<Vec<_>>().join(" OR "),
                definition: txt(&rows[0][3]),
            });
        }
        Ok(e)
    }

    async fn close(&mut self) -> Result<()> {
        if let Some(c) = self.client.take() {
            c.close().await.map_err(ms_err)?;
        }
        Ok(())
    }
}

/// Agrupa linhas consecutivas pelo valor da coluna `k` (as consultas já vêm ordenadas).
fn group(rows: &[Vec<Value>], k: usize) -> Vec<(String, Vec<&Vec<Value>>)> {
    let mut out: Vec<(String, Vec<&Vec<Value>>)> = Vec::new();
    for r in rows {
        let key = txt(&r[k]).unwrap_or_default();
        match out.last_mut() {
            Some((n, v)) if *n == key => v.push(r),
            _ => out.push((key, vec![r])),
        }
    }
    out
}

/// Linhas de [`FK_SQL`] (uma por coluna) -> FKs.
fn fks_of(rows: &[Vec<Value>]) -> Vec<EntityForeignKey> {
    group(rows, 0)
        .into_iter()
        .map(|(name, rs)| {
            let f = rs[0];
            EntityForeignKey {
                name,
                schema: txt(&f[1]),
                table: txt(&f[2]).unwrap_or_default(),
                columns: rs.iter().filter_map(|r| txt(&r[3])).collect(),
                ref_schema: txt(&f[4]),
                ref_table: txt(&f[5]).unwrap_or_default(),
                ref_columns: rs.iter().filter_map(|r| txt(&r[6])).collect(),
                on_update: txt(&f[7]).map(|s| s.replace('_', " ")),
                on_delete: txt(&f[8]).map(|s| s.replace('_', " ")),
            }
        })
        .collect()
}

fn txt(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::Bool(b) => Some(b.to_string()),
        Value::Int(i) => Some(i.to_string()),
        Value::Float(f) => Some(f.to_string()),
        Value::Text(s) | Value::Bytes(s) => Some(s.clone()),
    }
}

/// `CONSTRAINT [nome] `, omitido quando o nome foi gerado pelo servidor.
fn cons(name: &str, system_named: &Value) -> String {
    if *system_named == Value::Bool(true) { String::new() } else { format!("CONSTRAINT {} ", q(name)) }
}

/// Identificador entre colchetes.
fn q(s: &str) -> String {
    format!("[{}]", s.replace(']', "]]"))
}

/// Tipo legível de uma coluna do catálogo (c = sys.all_columns, t = sys.types).
const TYPE_EXPR: &str = "CASE WHEN t.name IN ('varchar', 'char', 'varbinary', 'binary') \
       THEN t.name + '(' + CASE WHEN c.max_length = -1 THEN 'max' ELSE CAST(c.max_length AS varchar(10)) END + ')' \
     WHEN t.name IN ('nvarchar', 'nchar') \
       THEN t.name + '(' + CASE WHEN c.max_length = -1 THEN 'max' ELSE CAST(c.max_length / 2 AS varchar(10)) END + ')' \
     WHEN t.name IN ('decimal', 'numeric') THEN t.name + '(' + CAST(c.precision AS varchar(10)) + ',' + CAST(c.scale AS varchar(10)) + ')' \
     WHEN t.name IN ('datetime2', 'time', 'datetimeoffset') THEN t.name + '(' + CAST(c.scale AS varchar(10)) + ')' \
     ELSE t.name END";

const TABLES_SQL: &str = "SELECT o.name, CAST((SELECT SUM(p.rows) FROM sys.partitions p \
       WHERE p.object_id = o.object_id AND p.index_id IN (0, 1)) AS varchar(20)) \
     FROM sys.tables o JOIN sys.schemas s ON s.schema_id = o.schema_id WHERE s.name = @P1 ORDER BY o.name";

fn objs_sql(types: &str) -> String {
    format!(
        "SELECT o.name, NULL FROM sys.all_objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
         WHERE s.name = @P1 AND o.type IN ({types}) ORDER BY o.name"
    )
}

fn cols_from(cond: &str) -> String {
    format!("FROM sys.all_columns c JOIN sys.types t ON t.user_type_id = c.user_type_id {cond}")
}

static COLS_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "SELECT c.name, {TYPE_EXPR} + CASE WHEN c.is_nullable = 0 THEN ' not null' ELSE '' END \
         {} ORDER BY c.column_id",
        cols_from("JOIN sys.all_objects o ON o.object_id = c.object_id JOIN sys.schemas s ON s.schema_id = o.schema_id \
                   WHERE s.name = @P1 AND o.name = @P2")
    )
});

const IDX_SQL: &str = "SELECT i.name, CASE WHEN i.is_primary_key = 1 THEN 'pk' WHEN i.is_unique = 1 THEN 'unique' END \
     FROM sys.indexes i JOIN sys.all_objects o ON o.object_id = i.object_id JOIN sys.schemas s ON s.schema_id = o.schema_id \
     WHERE s.name = @P1 AND o.name = @P2 AND i.name IS NOT NULL ORDER BY i.name";

// 0 nome, 1 tipo, 2 default, 3 seed, 4 incremento, 5 computada, 6 persisted, 7 nullable
static DDL_COLS_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "SELECT c.name, {TYPE_EXPR}, d.definition, CAST(ic.seed_value AS varchar(40)), CAST(ic.increment_value AS varchar(40)), \
           cc.definition, cc.is_persisted, c.is_nullable \
         {} LEFT JOIN sys.default_constraints d ON d.object_id = c.default_object_id \
         LEFT JOIN sys.identity_columns ic ON ic.object_id = c.object_id AND ic.column_id = c.column_id \
         LEFT JOIN sys.computed_columns cc ON cc.object_id = c.object_id AND cc.column_id = c.column_id \
         WHERE c.object_id = CAST(@P1 AS int) ORDER BY c.column_id",
        cols_from("")
    )
});

// PK/UNIQUE: 0 nome, 1 tipo, 2 CLUSTERED/NONCLUSTERED, 3 coluna, 4 desc, 5 nome gerado
const DDL_KEYS_SQL: &str = "SELECT k.name, RTRIM(k.type), i.type_desc, c.name, ic.is_descending_key, k.is_system_named \
     FROM sys.key_constraints k JOIN sys.indexes i ON i.object_id = k.parent_object_id AND i.index_id = k.unique_index_id \
     JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
     JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
     WHERE k.parent_object_id = CAST(@P1 AS int) ORDER BY CASE k.type WHEN 'PK' THEN 0 ELSE 1 END, k.name, ic.key_ordinal";

// 0 nome, 1 unique, 2 coluna, 3 desc, 4 include, 5 tipo, 6 filtro
const DDL_IDX_SQL: &str = "SELECT i.name, i.is_unique, c.name, ic.is_descending_key, ic.is_included_column, \
       i.type_desc, i.filter_definition \
     FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
     JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
     WHERE i.object_id = CAST(@P1 AS int) AND i.is_primary_key = 0 AND i.is_unique_constraint = 0 AND i.type > 0 \
     ORDER BY i.name, ic.is_included_column, ic.key_ordinal, ic.index_column_id";

const FK_SQL: &str = "SELECT f.name, ps.name, po.name, pc.name, rs.name, ro.name, rc.name, \
       f.update_referential_action_desc, f.delete_referential_action_desc, f.is_system_named \
     FROM sys.foreign_keys f JOIN sys.foreign_key_columns fc ON fc.constraint_object_id = f.object_id \
     JOIN sys.objects po ON po.object_id = f.parent_object_id JOIN sys.schemas ps ON ps.schema_id = po.schema_id \
     JOIN sys.columns pc ON pc.object_id = fc.parent_object_id AND pc.column_id = fc.parent_column_id \
     JOIN sys.objects ro ON ro.object_id = f.referenced_object_id JOIN sys.schemas rs ON rs.schema_id = ro.schema_id \
     JOIN sys.columns rc ON rc.object_id = fc.referenced_object_id AND rc.column_id = fc.referenced_column_id";

const CHECK_SQL: &str = "SELECT k.name, c.name, k.definition, k.is_system_named FROM sys.check_constraints k \
     LEFT JOIN sys.columns c ON c.object_id = k.parent_object_id AND c.column_id = k.parent_column_id \
     WHERE k.parent_object_id = CAST(@P1 AS int) ORDER BY k.name";

const SEQ_SQL: &str = "SELECT TYPE_NAME(q.user_type_id), CAST(q.start_value AS varchar(40)), CAST(q.increment AS varchar(40)), \
       CAST(q.minimum_value AS varchar(40)), CAST(q.maximum_value AS varchar(40)), q.is_cycling, q.is_cached, CAST(q.cache_size AS varchar(20)) \
     FROM sys.sequences q JOIN sys.schemas s ON s.schema_id = q.schema_id WHERE s.name = @P1 AND q.name = @P2";

// 0 dono, 1 linhas, 2 tamanho, 3 criado, 4 alterado, 5 comentário
const ENT_HEAD_SQL: &str = "SELECT USER_NAME(COALESCE(o.principal_id, s.principal_id)), \
       CAST((SELECT SUM(p.rows) FROM sys.partitions p WHERE p.object_id = o.object_id AND p.index_id IN (0, 1)) AS varchar(20)), \
       (SELECT CAST(SUM(a.total_pages) * 8 AS varchar(20)) + ' KB' FROM sys.partitions p \
          JOIN sys.allocation_units a ON a.container_id = p.partition_id WHERE p.object_id = o.object_id), \
       CONVERT(varchar(19), o.create_date, 120), CONVERT(varchar(19), o.modify_date, 120), \
       CAST((SELECT value FROM sys.extended_properties WHERE major_id = o.object_id AND minor_id = 0 \
          AND class = 1 AND name = 'MS_Description') AS nvarchar(4000)) \
     FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id WHERE o.object_id = CAST(@P1 AS int)";

static ENT_COLS_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "SELECT c.name, {TYPE_EXPR} + CASE WHEN c.is_identity = 1 THEN ' identity' ELSE '' END, c.is_nullable, \
           COALESCE(d.definition, cc.definition), \
           CAST((SELECT value FROM sys.extended_properties WHERE major_id = c.object_id AND minor_id = c.column_id \
              AND class = 1 AND name = 'MS_Description') AS nvarchar(4000)), c.column_id, \
           (SELECT COUNT(*) FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
              WHERE i.object_id = c.object_id AND i.is_primary_key = 1 AND ic.column_id = c.column_id), \
           CAST(CASE WHEN c.is_identity = 1 OR c.is_computed = 1 THEN 1 ELSE 0 END AS int) \
         {} LEFT JOIN sys.default_constraints d ON d.object_id = c.default_object_id \
         LEFT JOIN sys.computed_columns cc ON cc.object_id = c.object_id AND cc.column_id = c.column_id \
         WHERE c.object_id = CAST(@P1 AS int) ORDER BY c.column_id",
        cols_from("")
    )
});

// 0 nome, 1 unique, 2 tipo, 3 coluna (só chaves; INCLUDE fica de fora)
const ENT_IDX_SQL: &str = "SELECT i.name, i.is_unique, LOWER(i.type_desc) + CASE WHEN i.is_primary_key = 1 THEN ' (pk)' ELSE '' END, c.name \
     FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
     JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
     WHERE i.object_id = CAST(@P1 AS int) AND i.type > 0 AND ic.is_included_column = 0 ORDER BY i.name, ic.key_ordinal";

const ENT_TRG_SQL: &str = "SELECT t.name, CASE WHEN t.is_instead_of_trigger = 1 THEN 'INSTEAD OF' ELSE 'AFTER' END, \
       e.type_desc, OBJECT_DEFINITION(t.object_id) \
     FROM sys.triggers t LEFT JOIN sys.trigger_events e ON e.object_id = t.object_id \
     WHERE t.parent_id = CAST(@P1 AS int) ORDER BY t.name, e.type";

/// Nome legível do tipo de coluna de um resultado (o TDS não traz o nome exato).
fn type_name(t: ColumnType) -> &'static str {
    use ColumnType::*;
    match t {
        Null => "null",
        Bit | Bitn => "bit",
        Int1 => "tinyint",
        Int2 => "smallint",
        Int4 | Intn => "int",
        Int8 => "bigint",
        Float4 => "real",
        Float8 | Floatn => "float",
        Money => "money",
        Money4 => "smallmoney",
        Datetime4 => "smalldatetime",
        Datetime | Datetimen => "datetime",
        Daten => "date",
        Timen => "time",
        Datetime2 => "datetime2",
        DatetimeOffsetn => "datetimeoffset",
        Guid => "uniqueidentifier",
        Decimaln => "decimal",
        Numericn => "numeric",
        BigVarBin => "varbinary",
        BigBinary => "binary",
        Image => "image",
        BigVarChar => "varchar",
        BigChar => "char",
        NVarchar => "nvarchar",
        NChar => "nchar",
        Text => "text",
        NText => "ntext",
        Xml => "xml",
        Udt => "udt",
        SSVariant => "sql_variant",
    }
}

fn cell(d: ColumnData<'static>, t: ColumnType) -> Value {
    use Value::*;
    let opt = |v: Option<Value>| v.unwrap_or(Null);
    let chrono_err = |e: tiberius::error::Error| Text(format!("[{e}]"));
    match d {
        ColumnData::U8(v) => opt(v.map(|x| Int(x as i64))),
        ColumnData::I16(v) => opt(v.map(|x| Int(x as i64))),
        ColumnData::I32(v) => opt(v.map(|x| Int(x as i64))),
        ColumnData::I64(v) => opt(v.map(Int)),
        ColumnData::F32(v) => opt(v.map(|x| Float(x as f64))),
        // money chega como f64 (valor/10⁴); com 4 casas o texto é exato até ~9·10¹¹
        ColumnData::F64(v) if matches!(t, ColumnType::Money | ColumnType::Money4) => opt(v.map(|x| Text(format!("{x:.4}")))),
        ColumnData::F64(v) => opt(v.map(Float)),
        ColumnData::Bit(v) => opt(v.map(Bool)),
        ColumnData::String(v) => opt(v.map(|s| Text(s.into_owned()))),
        ColumnData::Guid(v) => opt(v.map(|g| Text(g.to_string().to_uppercase()))),
        ColumnData::Binary(v) => opt(v.map(|b| Bytes(base64(&b)))),
        ColumnData::Numeric(v) => opt(v.map(|n| Text(numeric(n.value(), n.scale())))),
        ColumnData::Xml(v) => opt(v.map(|x| Text(x.to_string()))),
        // datas como o SSMS: casas decimais pela escala da coluna
        ref d @ (ColumnData::DateTime(_) | ColumnData::SmallDateTime(_) | ColumnData::DateTime2(_)) => {
            let scale = match d {
                ColumnData::DateTime(_) => 3,
                ColumnData::DateTime2(Some(x)) => x.time().scale(),
                _ => 0,
            };
            match chrono::NaiveDateTime::from_sql(d) {
                Ok(v) => opt(v.map(|x| Text(fmt_dt(x, scale)))),
                Err(e) => chrono_err(e),
            }
        }
        ref d @ ColumnData::Date(_) => match chrono::NaiveDate::from_sql(d) {
            Ok(v) => opt(v.map(|x| Text(x.to_string()))),
            Err(e) => chrono_err(e),
        },
        ref d @ ColumnData::Time(t) => match chrono::NaiveTime::from_sql(d) {
            Ok(v) => opt(v.map(|x| Text(fmt_time(x, t.map_or(7, |t| t.scale()))))),
            Err(e) => chrono_err(e),
        },
        ref d @ ColumnData::DateTimeOffset(o) => match chrono::DateTime::<chrono::FixedOffset>::from_sql(d) {
            Ok(v) => {
                let scale = o.map_or(7, |o| o.datetime2().time().scale());
                opt(v.map(|x| Text(format!("{} {}", fmt_dt(x.naive_local(), scale), x.format("%:z")))))
            }
            Err(e) => chrono_err(e),
        },
    }
}

/// `AAAA-MM-DD hh:mm:ss[.f…]` com `scale` casas; datetime (1/300 s) arredonda para ms.
fn fmt_dt(x: chrono::NaiveDateTime, scale: u8) -> String {
    let x = if scale == 3 { x + chrono::Duration::nanoseconds(500_000) } else { x };
    format!("{} {}", x.date(), fmt_time(x.time(), scale))
}

fn fmt_time(t: chrono::NaiveTime, scale: u8) -> String {
    use chrono::Timelike;
    let base = t.format("%H:%M:%S").to_string();
    if scale == 0 {
        return base;
    }
    let ns = format!("{:09}", t.nanosecond().min(999_999_999));
    format!("{base}.{}", &ns[..(scale as usize).min(9)])
}

/// decimal/numeric exato: inteiro escalado -> texto com `scale` casas.
fn numeric(v: i128, scale: u8) -> String {
    let neg = v < 0;
    let digits = v.unsigned_abs().to_string();
    let s = scale as usize;
    let body = if s == 0 {
        digits
    } else {
        let padded = format!("{digits:0>w$}", w = s + 1);
        let (i, f) = padded.split_at(padded.len() - s);
        format!("{i}.{f}")
    };
    if neg { format!("-{body}") } else { body }
}

/// Palavras do lote fora de strings, comentários e identificadores entre [] ou "".
fn words(sql: &str) -> Vec<String> {
    let b: Vec<char> = sql.chars().collect();
    let (mut i, mut out) = (0, Vec::new());
    while i < b.len() {
        let c = b[i];
        if c == '\'' || c == '"' || c == '[' {
            let end = if c == '[' { ']' } else { c };
            i += 1;
            while i < b.len() {
                if b[i] == end {
                    if b.get(i + 1) == Some(&end) { i += 2; continue; }
                    break;
                }
                i += 1;
            }
            i += 1;
        } else if c == '-' && b.get(i + 1) == Some(&'-') {
            while i < b.len() && b[i] != '\n' { i += 1; }
        } else if c == '/' && b.get(i + 1) == Some(&'*') {
            // comentários de bloco aninham no T-SQL
            let mut depth = 0;
            while i < b.len() {
                if b[i] == '/' && b.get(i + 1) == Some(&'*') { depth += 1; i += 2; }
                else if b[i] == '*' && b.get(i + 1) == Some(&'/') { depth -= 1; i += 2; if depth == 0 { break; } }
                else { i += 1; }
            }
        } else if c.is_alphabetic() || c == '_' || c == '@' || c == '#' {
            let st = i;
            while i < b.len() && (b[i].is_alphanumeric() || "_@#$".contains(b[i])) { i += 1; }
            out.push(b[st..i].iter().collect::<String>().to_ascii_uppercase());
        } else {
            i += 1;
        }
    }
    out
}

fn is_dml(sql: &str) -> bool {
    let w = words(sql);
    let dml = |x: &String| matches!(x.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE");
    match w.first().map(String::as_str) {
        Some("WITH") => w.iter().any(dml),
        Some(_) => dml(&w[0]),
        None => false,
    }
}

/// Somente leitura é checado aqui (o SQL Server não tem sessão read-only):
/// o lote tem de começar com SELECT/WITH e não conter palavras que alteram
/// dados ou executam código. Conservador: pode recusar lotes inofensivos.
fn read_only_check(sql: &str) -> std::result::Result<(), String> {
    const DENY: [&str; 25] = [
        "INSERT", "UPDATE", "DELETE", "MERGE", "INTO", "CREATE", "ALTER", "DROP", "TRUNCATE", "EXEC", "EXECUTE",
        "GRANT", "REVOKE", "DENY", "BULK", "DBCC", "BACKUP", "RESTORE", "KILL", "SHUTDOWN", "RECONFIGURE",
        "OPENQUERY", "OPENROWSET", "OPENDATASOURCE", "USE",
    ];
    let w = words(sql);
    match w.first().map(String::as_str) {
        Some("SELECT" | "WITH") => {}
        Some(x) => return Err(x.to_string()),
        None => return Ok(()),
    }
    match w.iter().find(|x| DENY.contains(&x.as_str())) {
        Some(x) => Err(x.clone()),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_text() {
        assert_eq!(numeric(12345678, 3), "12345.678");
        assert_eq!(numeric(-7, 2), "-0.07");
        assert_eq!(numeric(1, 4), "0.0001");
        assert_eq!(numeric(42, 0), "42");
        assert_eq!(numeric(0, 2), "0.00");
    }

    #[test]
    fn words_skip_literals() {
        assert_eq!(words("select 'drop' as [delete], \"x y\" -- update\n/* a /* b */ c */ from t"), ["SELECT", "AS", "FROM", "T"]);
        assert!(is_dml("  /* x */ update t set a = 1"));
        assert!(!is_dml("with x as (select 1 a) select * from x"));
        assert!(is_dml("with x as (select 1 a) delete from t where a in (select a from x)"));
    }

    #[test]
    fn read_only_rules() {
        assert!(read_only_check("select * from t where nome = 'insert'").is_ok());
        assert!(read_only_check("WITH c AS (SELECT 1 a) SELECT a FROM c").is_ok());
        assert_eq!(read_only_check("select 1 drop table t"), Err("DROP".into()));
        assert_eq!(read_only_check("select * into t2 from t"), Err("INTO".into()));
        assert_eq!(read_only_check("exec sp_who"), Err("EXEC".into()));
        assert_eq!(read_only_check("sp_who"), Err("SP_WHO".into()));
        assert_eq!(read_only_check("with c as (select 1 a) delete from t"), Err("DELETE".into()));
    }
}
