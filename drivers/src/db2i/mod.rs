//! Db2 for IBM i (AS/400) em Rust puro, falando o protocolo dos host servers
//! (o mesmo do JTOpen/jt400): port mapper, troca de sementes, start server e o
//! servidor de banco `as-database` (QZDASOINIT).
//!
//! Módulos: `ccsid`/`tables` (EBCDIC), `auth` (cifra da senha, QPWDLVL 0-4),
//! `ds` (datastreams), `types` (formatos e tipos SQL), `conn` (conexão).
//! Os testes usam vetores gerados executando o próprio jt400 (`vectors.rs`).

mod auth;
mod ccsid;
mod conn;
mod ds;
mod entity;
mod tables;
mod types;
#[cfg(test)]
mod vectors;

use std::sync::Arc;

use async_trait::async_trait;
use dbviwear_core::driver::{CancelHandle, Driver, Session};
use dbviwear_core::entity::{Entity, SchemaFilter};
use dbviwear_core::model::{ConnectionConfig, DbObject, DriverKind, ObjectKind, ObjectPath, QueryResult, Value};
use dbviwear_core::{Error, Result};

use crate::common::{folder, folders, obj};
use conn::{Conn, Options};

pub struct Db2iDriver;

#[async_trait]
impl Driver for Db2iDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Db2i
    }

    async fn connect(&self, cfg: &ConnectionConfig, password: Option<&str>) -> Result<Box<dyn Session>> {
        let prop = |k: &str| cfg.properties.get(k).map(|s| s.trim().to_string()).unwrap_or_default();
        let opts = Options {
            host: cfg.host.clone(),
            port: cfg.port,
            user: cfg.user.clone(),
            password: password.unwrap_or_default().to_string(),
            system_naming: prop("naming").eq_ignore_ascii_case("system"),
            // `database` não é usado no IBM i; se vier preenchido vale como biblioteca
            libraries: if prop("libraries").is_empty() { cfg.database.clone() } else { prop("libraries") },
        };
        if opts.user.is_empty() {
            return Err(Error::Database("Db2 for i exige usuário".into()));
        }
        if password.is_none() {
            return Err(Error::PasswordRequired);
        }
        // TODO(F2): túnel SSH e TLS (9471)
        let (conn, sock) = Conn::connect(&opts).await?;
        let cancel = Arc::new(Db2iCancel { opts, job_id: conn.attrs.job_id.clone(), level: conn.functional_level(), sock });
        Ok(Box::new(Db2iSession { conn: Some(conn), cancel, read_only: cfg.read_only }))
    }
}

/// Cancela abrindo outra conexão e mandando o pedido de cancelamento com o
/// identificador do job; servidores antigos (nível funcional < 5) ficam com o
/// recurso de derrubar o socket.
struct Db2iCancel {
    opts: Options,
    job_id: String,
    level: u32,
    sock: std::net::TcpStream,
}

#[async_trait]
impl CancelHandle for Db2iCancel {
    async fn cancel(&self) -> Result<()> {
        if self.can_server_cancel() {
            let mut opts = self.opts.clone();
            opts.libraries.clear();
            // se a segunda conexão abrir, vale a resposta do servidor ao cancelamento
            if let Ok((mut c, _)) = Conn::connect(&opts).await {
                let r = c.cancel_job(&self.job_id).await;
                c.close().await.ok();
                return r;
            }
        }
        // sem cancelamento pelo servidor: derruba o socket (a sessão fica inutilizável)
        self.sock.shutdown(std::net::Shutdown::Both).map_err(Error::Io)
    }
}

impl Db2iCancel {
    /// O servidor cancela só a instrução (a sessão continua usável).
    fn can_server_cancel(&self) -> bool {
        self.level >= 5 && !self.job_id.trim().is_empty()
    }
}

/// Espera máxima do GENERATE_SQL antes de cair no catálogo.
const GEN_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

pub struct Db2iSession {
    conn: Option<Conn>,
    cancel: Arc<Db2iCancel>,
    /// o IBM i não tem sessão read-only como o PG; barra no cliente o que não for consulta
    read_only: bool,
}

impl Db2iSession {
    fn c(&mut self) -> Result<&mut Conn> {
        self.conn.as_mut().ok_or_else(|| Error::NotConnected("db2i".into()))
    }

    /// Duas primeiras colunas como (nome, detalhe).
    async fn names(&mut self, sql: &str) -> Result<Vec<(String, Option<String>)>> {
        let rows = self.c()?.rows(sql).await?;
        Ok(rows.into_iter().map(|r| (text(r.first()).unwrap_or_default(), text(r.get(1)).filter(|s| !s.is_empty()))).collect())
    }

    /// Texto de todas as linhas, uma por linha: a coluna SRCDTA (fonte do
    /// GENERATE_SQL) se existir, senão a primeira.
    async fn lines(&mut self, sql: &str) -> Result<String> {
        let r = self.c()?.execute(sql, None).await?;
        let col = r.columns.iter().position(|c| c.name.eq_ignore_ascii_case("SRCDTA")).unwrap_or(0);
        Ok(r.rows.iter().filter_map(|row| text(row.get(col))).map(|s| s.trim_end().to_string()).collect::<Vec<_>>().join("\n"))
    }

    /// DDL pelo QSYS2.GENERATE_SQL (result set de um CALL). O GENERATE_SQL espera o lock
    /// do objeto: uma procedure em uso na produção prende a chamada por minutos. Depois de
    /// [`GEN_WAIT`] cancela no servidor e devolve erro (não `Cancelled`), e quem chama usa
    /// o catálogo.
    async fn generate_sql(&mut self, lib: &str, name: &str, kind: &str) -> Result<String> {
        let sql = format!("CALL QSYS2.GENERATE_SQL({}, {}, '{kind}')", lit(name), lit(lib));
        let cancel = self.cancel.clone();
        let mut timed_out = false;
        let r = {
            let fut = self.lines(&sql);
            tokio::pin!(fut);
            tokio::select! {
                r = &mut fut => r,
                _ = tokio::time::sleep(GEN_WAIT), if cancel.can_server_cancel() => {
                    timed_out = true;
                    cancel.cancel().await.ok();
                    fut.await
                }
            }
        };
        let s = match r {
            Err(_) if timed_out => {
                return Err(Error::Database(format!("GENERATE_SQL sem resposta em {} s (objeto em uso?)", GEN_WAIT.as_secs())));
            }
            r => r?,
        };
        if s.trim().is_empty() { Err(Error::Database(format!("GENERATE_SQL não devolveu DDL para {lib}.{name}"))) } else { Ok(s) }
    }

    /// Cabeçalho `CREATE OR REPLACE PROCEDURE lib.nome (parâmetros)` pelo SYSPARMS, para o
    /// corpo do catálogo. Se a consulta falhar, só o nome.
    async fn routine_head(&mut self, lib: &str, name: &str, spec: &str, kind: &str) -> String {
        let sql = format!(
            "SELECT COALESCE(PARAMETER_MODE, ''), COALESCE(PARAMETER_NAME, ''), DATA_TYPE, CHARACTER_MAXIMUM_LENGTH, \
             NUMERIC_PRECISION, NUMERIC_SCALE, ROW_TYPE FROM QSYS2.SYSPARMS \
             WHERE SPECIFIC_SCHEMA = {} AND SPECIFIC_NAME = {} ORDER BY ROW_TYPE, ORDINAL_POSITION",
            lit(lib),
            lit(spec)
        );
        let rows = match self.c() {
            Ok(c) => c.rows(&sql).await.unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let ty = |r: &Vec<Value>| {
            let t = text(r.get(2)).unwrap_or_default();
            let t = t.trim().to_string();
            match (text(r.get(3)), text(r.get(4)), text(r.get(5))) {
                (Some(l), _, _) if t.contains("CHAR") || t.contains("BINARY") || t.contains("GRAPHIC") => format!("{t}({l})"),
                (_, Some(p), Some(sc)) if t == "DECIMAL" || t == "NUMERIC" => format!("{t}({p}, {sc})"),
                _ => t,
            }
        };
        let params: Vec<String> = rows
            .iter()
            .filter(|r| text(r.get(6)).as_deref().map(str::trim) == Some("P"))
            .map(|r| {
                let mode = if kind == "PROCEDURE" { text(r.first()).unwrap_or_default().trim().to_string() } else { String::new() };
                let n = text(r.get(1)).unwrap_or_default();
                [mode, n.trim().to_string(), ty(r)].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ")
            })
            .collect();
        let ret = rows.iter().find(|r| text(r.get(6)).as_deref().map(str::trim) == Some("R")).map(|r| format!("\nRETURNS {}", ty(r)));
        let args = if params.is_empty() { "()".to_string() } else { format!("(\n    {}\n)", params.join(",\n    ")) };
        format!("CREATE OR REPLACE {kind} {}.{} {args}{}\n", ident(lib), ident(name), ret.unwrap_or_default())
    }

    /// CREATE TABLE montado do SYSCOLUMNS, quando o GENERATE_SQL não está disponível.
    async fn table_ddl_from_catalog(&mut self, lib: &str, table: &str) -> Result<String> {
        let rows = self.c()?.rows(&format!("{COL_SQL} WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {} ORDER BY ORDINAL_POSITION", lit(lib), lit(table))).await?;
        if rows.is_empty() {
            return Err(Error::Database(format!("objeto não encontrado: {lib}.{table}")));
        }
        let cols: Vec<String> = rows.iter().map(|r| format!("    {} {}", ident(&text(r.first()).unwrap_or_default()), text(r.get(1)).unwrap_or_default())).collect();
        Ok(format!("CREATE TABLE {}.{} (\n{}\n);", ident(lib), ident(table), cols.join(",\n")))
    }
}

fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::Null => None,
        Value::Text(s) | Value::Bytes(s) => Some(s.clone()),
        Value::Int(i) => Some(i.to_string()),
        Value::Float(f) => Some(f.to_string()),
        Value::Bool(b) => Some(b.to_string()),
    }
}

/// Primeira palavra (pulando comentários e parênteses) é SELECT/VALUES/WITH.
/// `SELECT ... FROM FINAL TABLE (UPDATE ...)` altera dados: também barrado.
fn is_query(sql: &str) -> bool {
    let mut rest = sql;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '(');
        if let Some(r) = rest.strip_prefix("--") {
            rest = r.split_once('\n').map_or("", |x| x.1);
        } else if let Some(r) = rest.strip_prefix("/*") {
            rest = r.split_once("*/").map_or("", |x| x.1);
        } else {
            break;
        }
    }
    let word: String = rest.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_uppercase();
    let up = sql.to_ascii_uppercase();
    matches!(word.as_str(), "SELECT" | "VALUES" | "WITH") && !up.contains("FINAL TABLE") && !up.contains("NEW TABLE") && !up.contains("OLD TABLE")
}

/// Literal SQL com aspas dobradas (sem marcadores de parâmetro).
fn lit(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

fn ident(s: &str) -> String {
    let simple = s.chars().next().is_some_and(|c| c.is_ascii_uppercase() || "$#@".contains(c))
        && s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || "_$#@".contains(c));
    if simple { s.to_string() } else { format!("\"{}\"", s.replace('"', "\"\"")) }
}

const COL_SQL: &str = "SELECT COLUMN_NAME, DATA_TYPE CONCAT \
     CASE WHEN DATA_TYPE IN ('CHAR', 'VARCHAR', 'GRAPHIC', 'VARGRAPHIC', 'BINARY', 'VARBINARY', 'CLOB', 'BLOB', 'DBCLOB') \
          THEN '(' CONCAT TRIM(CHAR(LENGTH)) CONCAT ')' \
          WHEN DATA_TYPE IN ('DECIMAL', 'NUMERIC') \
          THEN '(' CONCAT TRIM(CHAR(NUMERIC_PRECISION)) CONCAT ',' CONCAT TRIM(CHAR(NUMERIC_SCALE)) CONCAT ')' \
          ELSE '' END CONCAT \
     CASE WHEN IS_NULLABLE = 'N' THEN ' NOT NULL' ELSE '' END \
     FROM QSYS2.SYSCOLUMNS";

#[async_trait]
impl Session for Db2iSession {
    async fn server_version(&mut self) -> Result<String> {
        Ok(self.c()?.version())
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(self.cancel.clone())
    }

    async fn execute(&mut self, sql: &str, fetch_size: Option<usize>) -> Result<QueryResult> {
        let sql = sql.trim().trim_end_matches(';');
        if self.read_only && !is_query(sql) {
            return Err(Error::Database("conexão somente leitura: só SELECT, VALUES e WITH são permitidos".into()));
        }
        self.c()?.execute(sql, fetch_size).await
    }

    async fn fetch_more(&mut self, cursor: u64, n: usize) -> Result<Option<QueryResult>> {
        self.c()?.fetch_more(cursor, n).await
    }

    async fn close_cursor(&mut self, cursor: u64) -> Result<()> {
        self.c()?.close_open(cursor).await
    }

    async fn children(&mut self, parent: &ObjectPath) -> Result<Vec<DbObject>> {
        let p: Vec<&str> = parent.iter().map(String::as_str).collect();
        let to = |v: Vec<(String, Option<String>)>, kind, kids| v.into_iter().map(|(n, d)| obj(n, kind, kids, d)).collect::<Vec<_>>();
        Ok(match p.as_slice() {
            [] => to(self.names("SELECT SCHEMA_NAME, SCHEMA_TEXT FROM QSYS2.SYSSCHEMAS ORDER BY SCHEMA_NAME").await?, ObjectKind::Schema, true),
            [_] => folders(&[folder::TABLES, folder::VIEWS, folder::FUNCTIONS, folder::PROCEDURES, folder::SEQUENCES]),
            [s, f @ (folder::TABLES | folder::VIEWS)] => {
                let (types, kind) = if *f == folder::TABLES { ("'T', 'P'", ObjectKind::Table) } else { ("'V', 'L'", ObjectKind::View) };
                let sql = format!(
                    "SELECT TABLE_NAME, TABLE_TEXT FROM QSYS2.SYSTABLES WHERE TABLE_SCHEMA = {} AND TABLE_TYPE IN ({types}) ORDER BY TABLE_NAME",
                    lit(s)
                );
                to(self.names(&sql).await?, kind, true)
            }
            [s, f @ (folder::FUNCTIONS | folder::PROCEDURES)] => {
                let (rt, kind) = if *f == folder::FUNCTIONS { ("FUNCTION", ObjectKind::Function) } else { ("PROCEDURE", ObjectKind::Procedure) };
                let sql = format!(
                    "SELECT ROUTINE_NAME, NULLIF(SPECIFIC_NAME, ROUTINE_NAME) FROM QSYS2.SYSROUTINES \
                     WHERE ROUTINE_SCHEMA = {} AND ROUTINE_TYPE = '{rt}' ORDER BY ROUTINE_NAME, SPECIFIC_NAME",
                    lit(s)
                );
                to(self.names(&sql).await?, kind, false)
            }
            [s, folder::SEQUENCES] => {
                let sql = format!("SELECT SEQUENCE_NAME, DATA_TYPE FROM QSYS2.SYSSEQUENCES WHERE SEQUENCE_SCHEMA = {} ORDER BY SEQUENCE_NAME", lit(s));
                to(self.names(&sql).await?, ObjectKind::Sequence, false)
            }
            [_, folder::TABLES, _] => folders(&[folder::COLUMNS, folder::INDEXES]),
            [_, folder::VIEWS, _] => folders(&[folder::COLUMNS]),
            [s, _, t, folder::COLUMNS] => {
                let sql = format!("{COL_SQL} WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {} ORDER BY ORDINAL_POSITION", lit(s), lit(t));
                to(self.names(&sql).await?, ObjectKind::Column, false)
            }
            [s, _, t, folder::INDEXES] => {
                let sql = format!(
                    "SELECT INDEX_NAME, CASE IS_UNIQUE WHEN 'U' THEN 'unique' WHEN 'V' THEN 'unique where not null' END \
                     FROM QSYS2.SYSINDEXES WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {} ORDER BY INDEX_NAME",
                    lit(s),
                    lit(t)
                );
                to(self.names(&sql).await?, ObjectKind::Index, false)
            }
            _ => Vec::new(),
        })
    }

    async fn ddl(&mut self, path: &ObjectPath) -> Result<String> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        match p.as_slice() {
            [s, folder::TABLES, t, ..] => match self.generate_sql(s, t, "TABLE").await {
                Ok(d) => Ok(d),
                Err(Error::Cancelled) => Err(Error::Cancelled),
                // GENERATE_SQL indisponível (release/PTF): monta pelo catálogo
                Err(_) => self.table_ddl_from_catalog(s, t).await,
            },
            [s, folder::VIEWS, v, ..] => match self.generate_sql(s, v, "VIEW").await {
                Ok(d) => Ok(d),
                Err(Error::Cancelled) => Err(Error::Cancelled),
                Err(_) => {
                    let sql = format!("SELECT VIEW_DEFINITION FROM QSYS2.SYSVIEWS WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {}", lit(s), lit(v));
                    let body = self.lines(&sql).await?;
                    Ok(format!("CREATE VIEW {}.{} AS\n{body}", ident(s), ident(v)))
                }
            },
            [s, f @ (folder::FUNCTIONS | folder::PROCEDURES), r] => {
                // por nome de rotina: concatena as sobrecargas
                let sql = format!(
                    "SELECT SPECIFIC_NAME FROM QSYS2.SYSROUTINES WHERE ROUTINE_SCHEMA = {} AND ROUTINE_NAME = {} ORDER BY SPECIFIC_NAME",
                    lit(s),
                    lit(r)
                );
                let specs = self.names(&sql).await?;
                let kind = if *f == folder::FUNCTIONS { "FUNCTION" } else { "PROCEDURE" };
                let mut out = Vec::new();
                for (spec, _) in specs {
                    match self.generate_sql(s, &spec, kind).await {
                        Ok(d) => out.push(d),
                        Err(Error::Cancelled) => return Err(Error::Cancelled),
                        Err(e) => {
                            let sql = format!(
                                "SELECT ROUTINE_DEFINITION FROM QSYS2.SYSROUTINES WHERE SPECIFIC_SCHEMA = {} AND SPECIFIC_NAME = {}",
                                lit(s),
                                lit(&spec)
                            );
                            let body = self.lines(&sql).await?;
                            if !body.trim().is_empty() {
                                let head = self.routine_head(s, r, &spec, kind).await;
                                out.push(format!("-- montado pelo catálogo (SYSROUTINES); {e}\n{head}{body}"));
                                continue;
                            }
                            // rotina externa (RPG, CL, COBOL...): não há código SQL; mostra o programa
                            let sql = format!(
                                "SELECT COALESCE(EXTERNAL_LANGUAGE, ''), COALESCE(EXTERNAL_NAME, '') FROM QSYS2.SYSROUTINES \
                                 WHERE SPECIFIC_SCHEMA = {} AND SPECIFIC_NAME = {}",
                                lit(s),
                                lit(&spec)
                            );
                            let info = self.names(&sql).await?;
                            let (lang, ext) = info.into_iter().next().map(|(l, e)| (l, e.unwrap_or_default())).unwrap_or_default();
                            out.push(format!(
                                "-- {kind} {s}.{r} ({spec}): sem código SQL no catálogo\n-- rotina externa{}{}",
                                if lang.trim().is_empty() { String::new() } else { format!(" {}", lang.trim()) },
                                if ext.trim().is_empty() { String::new() } else { format!(", programa {}", ext.trim()) }
                            ));
                        }
                    }
                }
                if out.is_empty() { Err(Error::Database(format!("rotina não encontrada: {s}.{r}"))) } else { Ok(out.join("\n\n")) }
            }
            [s, folder::SEQUENCES, q] => self.generate_sql(s, q, "SEQUENCE").await,
            [s] => Ok(format!("CREATE SCHEMA {};", ident(s))),
            _ => Err(Error::Database("DDL indisponível para este objeto".into())),
        }
    }

    async fn root(&mut self, filter: &SchemaFilter) -> Result<Vec<DbObject>> {
        // centenas de bibliotecas: filtra no próprio SQL
        self.root_filtered(filter).await
    }

    async fn entity(&mut self, path: &ObjectPath) -> Result<Entity> {
        match path.as_slice() {
            [s, f, t, ..] if f == folder::TABLES || f == folder::VIEWS => self.load_entity(s, t).await,
            _ => Err(Error::Database("editor de entidade só para tabelas e views".into())),
        }
    }

    async fn tx_begin(&mut self) -> Result<bool> {
        if self.read_only {
            return Err(Error::Database("conexão somente leitura".into()));
        }
        self.c()?.begin().await?;
        Ok(true)
    }

    async fn tx_end(&mut self, commit: bool) -> Result<()> {
        self.c()?.end(commit).await
    }

    async fn close(&mut self) -> Result<()> {
        if let Some(mut c) = self.conn.take() {
            c.close().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
