//! SQL Server via tiberius (TDS puro em Rust, TLS por rustls).
//!
//! Navegador: o banco da conexão (`database`, padrão o do login) na raiz;
//! `[]` -> schemas + os outros bancos do servidor, `[schema]` -> pastas,
//! `[schema, "tables", t]` -> colunas/índices; `[banco, ...]` -> o mesmo dentro do
//! outro banco (`USE` só durante a leitura do catálogo, ver [`MsSession::other_db`]).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use dbviwear_core::driver::{CancelHandle, Driver, Session};
use dbviwear_core::entity::{ConstraintKind, Entity, EntityColumn, EntityConstraint, EntityForeignKey, EntityIndex, EntityTrigger, SchemaFilter, prop};
use dbviwear_core::model::{Column, ConnectionConfig, DbObject, DriverKind, ObjectKind, ObjectPath, QueryResult, Value};
use dbviwear_core::{Error, Result};
use futures_util::TryStreamExt;
use tracing::instrument::WithSubscriber;
use tiberius::{AuthMethod, Client, ColumnData, ColumnType, Config, EncryptionLevel, FromSql, QueryItem, ToSql};
use tokio::net::TcpStream;
use tokio::sync::oneshot;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use crate::common::{base64, folder, folders, obj, page_size, wants_more};

/// Nome de pasta do navegador (2º nível de `[schema, pasta, ...]`).
fn is_folder(x: &str) -> bool {
    [folder::TABLES, folder::VIEWS, folder::FUNCTIONS, folder::PROCEDURES, folder::SEQUENCES].contains(&x)
}

type Conn = Client<Compat<TcpStream>>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Cancelamento: quanto esperar a leitura chegar ao fim de um item antes de largá-la.
const CANCEL_GRACE: Duration = Duration::from_millis(300);
/// Coluna extra que devolve o @@ROWCOUNT de INSERT/UPDATE/DELETE/MERGE.
const ROWCOUNT_COL: &str = "__dbviwear_rowcount";
/// Coluna que devolve o handle do cursor de API aberto por [`open_cursor`].
const CURSOR_COL: &str = "__dbviwear_cursor";
/// Coluna oculta que o sp_cursorfetch/sp_cursoropen acrescenta no fim (status da linha).
const ROWSTAT_COL: &str = "ROWSTAT";
/// Cursores guardados por sessão para "buscar mais" (abas dividem a sessão); o mais
/// antigo é fechado quando passa disso.
const MAX_CURSORS: usize = 8;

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
        let log = Arc::new(Mutex::new(tds_log::Log::default()));
        let dispatch = tracing::Dispatch::new(tds_log::Capture(log.clone()));
        Ok(Box::new(MsSession {
            client: Some(client), cancel, read_only: cfg.read_only, cfg: c, log, dispatch, cursors: BTreeMap::new(), last_cursor: 0,
            schema_filter: SchemaFilter::default(),
        }))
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
    /// mensagens (PRINT) e contagens DONE capturadas dos eventos do tiberius
    log: Arc<Mutex<tds_log::Log>>,
    dispatch: tracing::Dispatch,
    /// cursores de API abertos para `fetch_more`, por id (crescente: o 1º é o mais antigo)
    cursors: BTreeMap<u64, Opened>,
    last_cursor: u64,
    /// filtro de schemas da conexão (último `root`): vale para os schemas embaixo do nó
    /// do banco da conexão (N6)
    schema_filter: SchemaFilter,
}

/// Cursor de API do servidor (sp_cursoropen) deixado aberto para "buscar mais".
struct Opened {
    handle: i32,
    columns: Vec<Column>,
    types: Vec<ColumnType>,
    /// linhas já lidas e ainda não entregues (a linha a mais que diz se há mais)
    extra: Vec<Vec<Value>>,
    /// o servidor já chegou ao fim (e o lote fechou o cursor)
    done: bool,
}

fn ms_err(e: tiberius::error::Error) -> Error {
    use tiberius::error::Error as E;
    match e {
        E::Server(t) => {
            let mut s = format!("Msg {}, Nível {}, Estado {}", t.code(), t.class(), t.state());
            if !t.procedure().is_empty() {
                s.push_str(&format!(", Procedimento {}", t.procedure()));
            }
            s.push_str(&format!(", Linha {}: {}", t.line(), t.message()));
            // nível 20+ é fatal: o servidor fecha a conexão (596 = sessão em KILL)
            if t.code() == 596 || t.class() >= 20 { Error::ConnectionLost(s) } else { Error::Database(s) }
        }
        // socket/TLS quebrado: a sessão acabou
        e @ (E::Io { .. } | E::Tls(_)) => Error::ConnectionLost(e.to_string()),
        e => Error::Database(e.to_string()),
    }
}

/// Manda Attention (cancelamento do TDS) e confere que a conexão ficou limpa.
/// Limite do tiberius 0.13: se o servidor já mandou parte da resposta, a
/// confirmação vem numa mensagem à parte que ele não lê; aí devolve false
/// e a sessão é reaberta.
async fn attention(c: &mut Conn) -> bool {
    let r = tokio::time::timeout(Duration::from_secs(10), c.cancel_query()).await;
    matches!(r, Ok(Ok(()))) && ping(c).await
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
        // os cursores morrem com a conexão
        self.cursors.clear();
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

    /// `[x, rest..]` é caminho do banco DA CONEXÃO na árvore (`[banco, schema, pasta,
    /// objeto]`, N6)? Caminho antigo `[schema, pasta, objeto]` continua valendo: com uma
    /// pasta logo depois, `x` é schema.
    async fn own_db(&mut self, x: &str, rest: &[String]) -> Result<bool> {
        if rest.first().is_some_and(|r| is_folder(r)) {
            return Ok(false);
        }
        let r = self.rows("SELECT CAST(CASE WHEN DB_ID(@P1) = DB_ID() THEN 1 ELSE 0 END AS int)", &[x]).await?;
        Ok(r.first().is_some_and(|r| r[0] == Value::Int(1)))
    }

    /// `x` (1º nível de um caminho do navegador) é OUTRO banco do servidor e não um
    /// schema do banco atual? (schema ganha no empate: os caminhos de sempre não mudam)
    async fn other_db(&mut self, x: &str) -> Result<bool> {
        let r = self.rows(
            "SELECT CAST(CASE WHEN SCHEMA_ID(@P1) IS NULL AND DB_ID(@P1) IS NOT NULL AND DB_ID(@P1) <> DB_ID() \
             THEN 1 ELSE 0 END AS int)",
            &[x],
        ).await?;
        Ok(r.first().is_some_and(|r| r[0] == Value::Int(1)))
    }

    /// Troca o banco da sessão (`USE`, em lote simples: dentro do sp_executesql o USE
    /// valeria só lá dentro). Devolve o banco de antes, para voltar com [`Self::use_db`].
    async fn use_db(&mut self, db: &str) -> Result<String> {
        let before = self.rows("SELECT DB_NAME()", &[]).await?.first().and_then(|r| txt(&r[0])).unwrap_or_default();
        let s = self.c()?.simple_query(format!("USE {}", q(db))).await.map_err(ms_err)?;
        s.into_results().await.map_err(ms_err)?;
        Ok(before)
    }

    /// Schemas do banco atual; schemas das roles fixas (db_owner…) só poluem a árvore.
    async fn schemas(&mut self) -> Result<Vec<DbObject>> {
        let v = self.pairs("SELECT name, NULL FROM sys.schemas WHERE name NOT LIKE 'db[_]%' ORDER BY name", &[]).await?;
        Ok(v.into_iter().map(|(n, d)| obj(n, ObjectKind::Schema, true, d)).collect())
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

    /// Roda `job` com o cancelamento: Attention, reabertura da conexão se ele a deixar
    /// inconsistente e o erro certo para cada caso.
    async fn guarded(&mut self, job: Job<'_>) -> Result<Ran> {
        let (tx, mut rx) = oneshot::channel();
        *self.cancel.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
        let (log, dispatch) = (self.log.clone(), self.dispatch.clone());
        let stop = AtomicBool::new(false);
        let c = self.c()?;
        let out = {
            let fut = run_job(c, job, &log, &stop).with_subscriber(dispatch);
            tokio::pin!(fut);
            tokio::select! {
                r = &mut fut => Some(r),
                Ok(()) = &mut rx => {
                    // linhas chegando: para no próximo item e manda Attention com a
                    // leitura alinhada; servidor calculando em silêncio: larga a leitura
                    stop.store(true, Ordering::SeqCst);
                    tokio::time::timeout(CANCEL_GRACE, &mut fut).await.ok()
                }
            }
        };
        self.cancel.0.lock().unwrap_or_else(|e| e.into_inner()).take();
        match out {
            Some(Ok(ran)) => {
                let (broken, stopped) = (ran.broken, ran.stopped);
                if broken {
                    // Attention sem confirmação: reabre (o aviso vai em res.notices ou no erro)
                    if let Error::Database(m) = self.reopen().await
                        && m != REOPENED
                    {
                        return Err(Error::Database(m));
                    }
                }
                match (stopped, broken) {
                    (false, _) => Ok(ran),
                    (true, false) => Err(Error::Cancelled),
                    (true, true) => Err(Error::Database(format!("consulta cancelada; {REOPENED}"))),
                }
            }
            Some(Err(e)) => Err(e),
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

    /// Guarda o cursor que ficou aberto (novo id em `res.cursor`); passando de
    /// [`MAX_CURSORS`], fecha o mais antigo.
    async fn keep(&mut self, ran: Ran) -> QueryResult {
        let mut res = ran.res;
        if let Some(o) = ran.cur {
            self.last_cursor += 1;
            self.cursors.insert(self.last_cursor, o);
            res.cursor = Some(self.last_cursor);
            while self.cursors.len() > MAX_CURSORS {
                if let Some((_, old)) = self.cursors.pop_first()
                    && !old.done
                    && let Some(c) = self.client.as_mut()
                {
                    close_handles(c, &[old.handle]).with_subscriber(self.dispatch.clone()).await;
                }
            }
        }
        res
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

/// Resultado de [`run`].
struct Ran {
    res: QueryResult,
    /// Attention sem confirmação: a conexão tem de ser reaberta
    broken: bool,
    /// parou por pedido de cancelamento
    stopped: bool,
    /// cursor de API que continua aberto (há mais linhas)
    cur: Option<Opened>,
    /// o caminho do cursor não serviu: o servidor recusou abrir (o lote segue pelo
    /// caminho normal) ou o handle já não existe (`fetch_more` devolve None)
    skip: bool,
}

impl Ran {
    fn new(res: QueryResult, broken: bool, stopped: bool) -> Self {
        Ran { res, broken, stopped, cur: None, skip: false }
    }

    fn skip() -> Self {
        Ran { skip: true, ..Ran::new(QueryResult::default(), false, false) }
    }
}

/// Trabalho feito sob o cancelamento de [`MsSession::guarded`].
enum Job<'a> {
    /// lote como veio, com o limite de linhas
    Run(&'a str, Option<usize>),
    /// SELECT por cursor de API, com o limite
    Open(&'a str, usize),
    /// próximas linhas de um cursor aberto
    Fetch(Opened, usize),
    /// (BT4) conta as linhas do 1º resultado sem guardá-las
    Count(&'a str),
}

async fn run_job(c: &mut Conn, job: Job<'_>, log: &Mutex<tds_log::Log>, stop: &AtomicBool) -> Result<Ran> {
    match job {
        Job::Run(sql, fetch) => run(c, sql, fetch, log, stop).await,
        Job::Open(sql, fetch) => open_cursor(c, sql, fetch, log, stop).await,
        Job::Fetch(o, n) => fetch_cursor(c, o, n, log, stop).await,
        Job::Count(sql) => count_run(c, sql, log, stop).await,
    }
}

/// (BT4) "Contar linhas" sem o embrulho em subconsulta: roda o lote e conta as linhas
/// do 1º resultado conforme chegam (nada fica na memória); total em `res.affected`.
/// O cancelamento é visto entre um item e outro, como em [`run`].
async fn count_run(c: &mut Conn, sql: &str, log: &Mutex<tds_log::Log>, stop: &AtomicBool) -> Result<Ran> {
    *log.lock().unwrap_or_else(|e| e.into_inner()) = tds_log::Log::default();
    let mut stream = c.simple_query(sql).await.map_err(ms_err)?;
    let (mut sets, mut n, mut finished) = (0u32, 0u64, false);
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Some(item) = stream.try_next().await.map_err(ms_err)? else {
            finished = true;
            break;
        };
        match item {
            QueryItem::Metadata(_) => sets = sets.saturating_add(1),
            QueryItem::Row(_) if sets == 1 => n += 1,
            QueryItem::Row(_) => {}
        }
    }
    drop(stream);
    let broken = !finished && !attention(c).await;
    let lg = std::mem::take(&mut *log.lock().unwrap_or_else(|e| e.into_inner()));
    let res = QueryResult { affected: Some(n), notices: lg.info, ..QueryResult::default() };
    Ok(Ran::new(res, broken, !finished))
}

/// Executa o lote. Com limite, um SELECT simples recebe `TOP (limite + 1)` (o servidor
/// para sozinho); nos demais o resto passado o limite é lido e descartado: o Attention
/// no meio da resposta termina com DONE(erro) e a confirmação vem numa mensagem à
/// parte, que o tiberius 0.13 não lê (a conexão teria de ser reaberta), e SET ROWCOUNT
/// mudaria o resultado de funções de tabela.
/// `stop` (cancelamento) é visto entre um item e outro: largar o stream no meio de
/// um token desalinha a leitura.
async fn run(c: &mut Conn, sql: &str, fetch: Option<usize>, log: &Mutex<tds_log::Log>, stop: &AtomicBool) -> Result<Ran> {
    // com SET NOCOUNT ON o DONE não traz a contagem: o @@ROWCOUNT vem numa
    // consulta extra no fim do lote (não em CREATE/ALTER, que têm de ser o lote todo)
    let rowcount = wants_rowcount(sql);
    let limited = fetch.and_then(|f| limit_select(sql, f as u64 + 1));
    let base = limited.as_deref().unwrap_or(sql);
    let text = if rowcount { format!("{base}\n;SELECT CAST(@@ROWCOUNT AS bigint) AS {ROWCOUNT_COL}") } else { base.to_string() };
    *log.lock().unwrap_or_else(|e| e.into_inner()) = tds_log::Log::default();
    let mut stream = c.simple_query(text).await.map_err(ms_err)?;
    let mut res = QueryResult::default();
    // 0 = antes do 1º resultado, 1 = lendo o 1º, 2 = outros (contados), 3 = rowcount
    let (mut state, mut extra, mut rc) = (0u8, 0usize, None);
    let mut types = Vec::new();
    let mut finished = false;
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Some(item) = stream.try_next().await.map_err(ms_err)? else {
            finished = true;
            break;
        };
        match item {
            QueryItem::Metadata(m) => {
                let cols = m.columns();
                state = if rowcount && cols.len() == 1 && cols[0].name() == ROWCOUNT_COL {
                    3
                } else if state == 0 {
                    types = cols.iter().map(|c| c.column_type()).collect();
                    res.columns = cols.iter().map(|c| Column { name: c.name().to_string(), type_name: type_name(c.column_type()).into() }).collect();
                    1
                } else {
                    extra += 1;
                    2
                };
            }
            QueryItem::Row(r) if state == 1 && !res.has_more => {
                res.rows.push(r.into_iter().zip(&types).map(|(d, t)| cell(d, *t)).collect());
                if wants_more(res.rows.len(), fetch) {
                    res.rows.pop();
                    res.has_more = true;
                }
            }
            QueryItem::Row(r) if state == 3 => {
                if let Some(ColumnData::I64(Some(n))) = r.into_iter().next() {
                    rc = Some(n.max(0) as u64);
                }
            }
            QueryItem::Row(_) => {}
        }
    }
    drop(stream);
    // cancelamento no meio da resposta: Attention
    let broken = !finished && !attention(c).await;
    let lg = std::mem::take(&mut *log.lock().unwrap_or_else(|e| e.into_inner()));
    res.notices = lg.info;
    if extra > 0 {
        res.notices.push(format!("o lote devolveu {} conjuntos de resultados; só o 1º aparece", extra + 1));
    }
    if broken {
        res.notices.push(REOPENED.into());
    }
    let dml = dml_words(sql);
    // EXEC de procedure ou SQL dinâmico pode escrever sem que o texto mostre
    let writes = dml > 0 || words(sql).iter().enumerate().any(|(i, x)| matches!(x.as_str(), "EXEC" | "EXECUTE") || (i == 0 && x.starts_with("SP_")));
    if state == 0 || rc.is_some() {
        // uma instrução de escrita: o @@ROWCOUNT dela (os DONE também contam DECLARE
        // @x = 1 e as linhas dos gatilhos); várias: a soma dos DONE; sem DONE com
        // contagem (NOCOUNT) o @@ROWCOUNT; lote sem escrita (DDL, SET): 0; escrita sem
        // contagem nenhuma: desconhecido (melhor que um 0 errado)
        res.affected = match (rc, lg.counted) {
            // PRINT/RAISERROR depois do DML zera o @@ROWCOUNT (R8: `UPDATE ...; PRINT 'x'`
            // mostrava 0 linhas): vale a contagem dos DONE
            (Some(0), true) if dml == 1 && lg.affected > 0 && msg_after_dml(sql) => Some(lg.affected),
            (Some(n), _) if dml == 1 => Some(n),
            (_, true) if writes => Some(lg.affected),
            (Some(n), _) => Some(n),
            _ if !writes => Some(0),
            _ => None,
        };
    }
    Ok(Ran::new(res, broken, !finished))
}

/// sp_cursoropen: DYNAMIC com CHECK_ACCEPTED_TYPES (só DYNAMIC/FORWARD_ONLY aceitos) e
/// READ_ONLY. Um FAST_FORWARD/STATIC sobre plano com ORDER BY sem índice, GROUP BY ou
/// DISTINCT calcula o resultado inteiro numa tabela de trabalho já no sp_cursoropen
/// (2 M de linhas: ~5 s contra ~0,5 s do TOP); o dinâmico não cabe nesses planos e o
/// servidor recusa na hora (Msg 16955, ~2 ms, nada calculado): aí vale o caminho do TOP.
const SCROLL_OPT: i32 = 0x2 | 0x8000 | 0x20000 | 0x40000;
const CC_OPT: i32 = 0x1;

/// Linhas de um lote de cursor (ver [`read_page`]).
#[derive(Default)]
struct Page {
    handle: i32,
    columns: Vec<Column>,
    types: Vec<ColumnType>,
    rows: Vec<Vec<Value>>,
}

/// Lê um lote de cursor de API: o resultado de uma coluna [`CURSOR_COL`] traz o handle;
/// os demais (o de sp_cursoropen, só metadados, e o de sp_cursorfetch) trazem as colunas
/// do SELECT mais a [`ROWSTAT_COL`] oculta no fim, que fica de fora. `Ok(false)`: parou
/// por cancelamento (entre um item e outro, como em [`run`]).
async fn read_page(c: &mut Conn, text: String, stop: &AtomicBool, p: &mut Page) -> std::result::Result<bool, tiberius::error::Error> {
    let mut stream = c.simple_query(text).await?;
    let mut handle_rs = false;
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(false);
        }
        let Some(item) = stream.try_next().await? else { return Ok(true) };
        match item {
            QueryItem::Metadata(m) => {
                let cols = m.columns();
                handle_rs = cols.len() == 1 && cols[0].name() == CURSOR_COL;
                if !handle_rs {
                    let k = cols.len() - usize::from(cols.last().is_some_and(|c| c.name() == ROWSTAT_COL));
                    p.types = cols[..k].iter().map(|c| c.column_type()).collect();
                    p.columns = cols[..k].iter().map(|c| Column { name: c.name().to_string(), type_name: type_name(c.column_type()).into() }).collect();
                }
            }
            QueryItem::Row(r) if handle_rs => {
                if let Some(ColumnData::I32(Some(h))) = r.into_iter().next() {
                    p.handle = h;
                }
            }
            // zip com os tipos: a ROWSTAT do fim fica de fora
            QueryItem::Row(r) => p.rows.push(r.into_iter().zip(&p.types).map(|(d, t)| cell(d, *t)).collect()),
        }
    }
}

/// Fecha cursores de API, ignorando os que já não existem.
async fn close_handles(c: &mut Conn, hs: &[i32]) {
    if hs.is_empty() {
        return;
    }
    let text: String = hs.iter().map(|h| format!("BEGIN TRY EXEC sp_cursorclose {h} END TRY BEGIN CATCH END CATCH;\n")).collect();
    if let Ok(s) = c.simple_query(text).await {
        let _ = s.into_results().await;
    }
}

/// Cancelamento no meio de um lote de cursor: Attention e, com a conexão limpa, fecha o cursor.
async fn stop_cursor(c: &mut Conn, handle: i32) -> Ran {
    let broken = !attention(c).await;
    if !broken && handle != 0 {
        close_handles(c, &[handle]).await;
    }
    Ran::new(QueryResult::default(), broken, true)
}

/// Entrega até `n` linhas de `rows`; com mais, o resto fica no cursor, que segue aberto.
fn deliver(mut o: Opened, mut rows: Vec<Vec<Value>>, n: usize, notices: Vec<String>) -> Ran {
    let has_more = rows.len() > n;
    let res = QueryResult { columns: o.columns.clone(), has_more, notices, ..QueryResult::default() };
    let mut ran = Ran::new(res, false, false);
    if has_more {
        o.extra = rows.split_off(n);
        ran.cur = Some(o);
    }
    ran.res.rows = rows;
    ran
}

/// SELECT com limite por cursor de API do servidor, para "buscar mais" continuar sem
/// refazer a consulta: num lote só abre o cursor (sp_cursoropen), devolve o handle e lê
/// `fetch + 1` linhas (sp_cursorfetch NEXT); vindo menos, o próprio lote fecha o cursor.
/// O cursor de API vale para a sessão (sem transação) e deixa rodar outras instruções
/// entre uma leitura e outra. Se o servidor recusar abrir (plano que exigiria materializar
/// tudo, ver [`SCROLL_OPT`]; erro de compilação; instrução que não cabe num cursor),
/// devolve [`Ran::skip`] e o lote segue pelo caminho normal, com a mensagem de erro dele.
async fn open_cursor(c: &mut Conn, sql: &str, fetch: usize, log: &Mutex<tds_log::Log>, stop: &AtomicBool) -> Result<Ran> {
    let n = fetch + 1;
    let text = format!(
        "DECLARE @h int, @so int = {SCROLL_OPT}, @cc int = {CC_OPT}, @rc int;\n\
         EXEC sp_cursoropen @h OUTPUT, N'{}', @so OUTPUT, @cc OUTPUT, @rc OUTPUT;\n\
         SELECT @h AS {CURSOR_COL};\n\
         IF @h <> 0 BEGIN EXEC sp_cursorfetch @h, 2, 0, {n}; IF @@ROWCOUNT < {n} EXEC sp_cursorclose @h END",
        sql.replace('\'', "''"),
    );
    *log.lock().unwrap_or_else(|e| e.into_inner()) = tds_log::Log::default();
    let mut p = Page::default();
    let r = read_page(c, text, stop, &mut p).await;
    let lg = std::mem::take(&mut *log.lock().unwrap_or_else(|e| e.into_inner()));
    match r {
        Err(_) | Ok(true) if p.handle == 0 => Ok(Ran::skip()),
        Err(e) => {
            close_handles(c, &[p.handle]).await;
            Err(ms_err(e))
        }
        Ok(false) => Ok(stop_cursor(c, p.handle).await),
        Ok(true) => {
            let o = Opened { handle: p.handle, columns: p.columns, types: p.types, extra: Vec::new(), done: false };
            Ok(deliver(o, p.rows, fetch, lg.info))
        }
    }
}

/// Erro de handle de cursor que não existe mais (fechado, conexão reaberta, ROLLBACK).
fn stale_cursor(e: &tiberius::error::Error) -> bool {
    matches!(e, tiberius::error::Error::Server(t) if matches!(t.code(), 16909 | 16917))
}

/// Próximas `n` linhas do cursor `o` (as guardadas primeiro); lê `n + 1` para saber se
/// há mais e, chegando ao fim, o lote fecha o cursor.
async fn fetch_cursor(c: &mut Conn, mut o: Opened, n: usize, log: &Mutex<tds_log::Log>, stop: &AtomicBool) -> Result<Ran> {
    let mut rows = std::mem::take(&mut o.extra);
    *log.lock().unwrap_or_else(|e| e.into_inner()) = tds_log::Log::default();
    if !o.done && rows.len() <= n {
        let (h, k) = (o.handle, n + 1 - rows.len());
        let text = format!("EXEC sp_cursorfetch {h}, 2, 0, {k}; IF @@ROWCOUNT < {k} EXEC sp_cursorclose {h}");
        let mut p = Page { handle: h, types: o.types.clone(), ..Page::default() };
        match read_page(c, text, stop, &mut p).await {
            Err(e) if stale_cursor(&e) => return Ok(Ran::skip()),
            Err(e) => {
                close_handles(c, &[h]).await;
                return Err(ms_err(e));
            }
            Ok(false) => return Ok(stop_cursor(c, h).await),
            Ok(true) => {}
        }
        o.done = p.rows.len() < k;
        rows.extend(p.rows);
    }
    let lg = std::mem::take(&mut *log.lock().unwrap_or_else(|e| e.into_inner()));
    Ok(deliver(o, rows, n, lg.info))
}

/// Captura dos eventos `tracing` do tiberius durante um lote: as mensagens INFO
/// do servidor (PRINT, RAISERROR nível <= 10) e as contagens dos tokens DONE, que
/// a API pública do tiberius 0.13 descarta.
mod tds_log {
    use std::fmt::{self, Write};
    use std::sync::{Arc, Mutex};

    use tracing::field::{Field, Visit};
    use tracing::level_filters::LevelFilter;
    use tracing::span::{Attributes, Id, Record};
    use tracing::subscriber::Interest;
    use tracing::{Event, Level, Metadata, Subscriber};

    #[derive(Default)]
    pub struct Log {
        pub info: Vec<String>,
        /// soma das linhas afetadas dos DONE com contagem que não fecham um resultado
        pub affected: u64,
        pub counted: bool,
        /// um COLMETADATA chegou e o DONE dele ainda não
        in_result: bool,
    }

    pub struct Capture(pub Arc<Mutex<Log>>);

    const DONE: &str = "Done with status ";

    /// Texto com teto e, nos eventos TRACE, só o que começa com [`DONE`]: o Debug de
    /// cada linha do resultado (também TRACE) para no primeiro pedaço.
    struct Cap<'a> {
        out: &'a mut String,
        limit: usize,
        done_only: bool,
    }

    impl Write for Cap<'_> {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            if self.out.len() + s.len() > self.limit {
                return Err(fmt::Error);
            }
            self.out.push_str(s);
            let n = self.out.len().min(DONE.len());
            if self.done_only && self.out.as_bytes()[..n] != DONE.as_bytes()[..n] {
                return Err(fmt::Error);
            }
            Ok(())
        }
    }

    struct Fields {
        message: String,
        meta: bool,
        trace: bool,
    }

    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
            match field.name() {
                "message" => {
                    let limit = if self.trace { 120 } else { 8000 };
                    let mut w = Cap { out: &mut self.message, limit, done_only: self.trace };
                    if write!(w, "{value:?}").is_err() && self.trace {
                        self.message.clear();
                    }
                }
                "meta" => self.meta = true,
                _ => {}
            }
        }
    }

    /// Textos do Display de TokenEnvChange (também DEBUG): não são mensagens do servidor.
    const ENV_CHANGE: [&str; 10] = [
        "Database change from ", "Packet size change from ", "SQL collation change", "Begin transaction",
        "Commit transaction", "Rollback transaction", "Defect transaction", "Server requested routing",
        "Fallback mirror server", "Ignored env change",
    ];

    impl Log {
        fn event(&mut self, level: Level, f: Fields) {
            if f.meta {
                self.in_result = true;
            } else if let Some(rest) = f.message.strip_prefix(DONE) {
                if self.in_result {
                    // DONE de um SELECT: são linhas lidas, não afetadas
                    self.in_result = false;
                } else if rest.contains("Count") && !rest.contains("Attention") {
                    let n = rest.rsplit_once('(').and_then(|(_, r)| r.split(' ').next()?.parse::<u64>().ok()).unwrap_or(0);
                    self.affected += n;
                    self.counted = true;
                }
            } else if level == Level::DEBUG && !f.message.is_empty() && !ENV_CHANGE.iter().any(|p| f.message.starts_with(p)) {
                self.info.push(f.message);
            }
        }
    }

    fn ours(m: &Metadata<'_>) -> bool {
        m.is_event() && m.target().starts_with("tiberius::tds::stream") && matches!(*m.level(), Level::DEBUG | Level::TRACE)
    }

    impl Subscriber for Capture {
        fn register_callsite(&self, m: &'static Metadata<'static>) -> Interest {
            if ours(m) { Interest::sometimes() } else { Interest::never() }
        }
        fn max_level_hint(&self) -> Option<LevelFilter> {
            Some(LevelFilter::TRACE)
        }
        fn enabled(&self, m: &Metadata<'_>) -> bool {
            ours(m)
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, e: &Event<'_>) {
            let level = *e.metadata().level();
            let mut f = Fields { message: String::new(), meta: false, trace: level == Level::TRACE };
            e.record(&mut f);
            if f.trace && !f.meta && f.message.is_empty() {
                return;
            }
            self.0.lock().unwrap_or_else(|e| e.into_inner()).event(level, f);
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }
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
        if self.read_only
            && let Err(w) = read_only_check(sql)
        {
            return Err(Error::Database(format!("conexão somente leitura: {w} não é permitido (só SELECT/WITH)")));
        }
        // limite 0 = 1 linha (ver `page_size`)
        let fetch_size = fetch_size.map(page_size);
        // SELECT com limite: cursor de API, para "buscar mais" continuar de onde parou
        // (TOP numérico dentro do limite já basta: o resultado cabe numa página)
        if let Some(f) = fetch_size
            && let Some(body) = cursor_select(sql)
            && limit_select(sql, f as u64 + 1).as_deref() != Some(sql)
        {
            let ran = self.guarded(Job::Open(body, f)).await?;
            if !ran.skip {
                return Ok(self.keep(ran).await);
            }
        }
        // UNION/EXCEPT/INTERSECT sem cursor: com o limite por fora o servidor para no
        // limite em vez de mandar tudo para ser lido e descartado. Se o servidor não aceitar
        // a tabela derivada (coluna sem nome ou repetida, ORDER BY por expressão), vale o
        // texto original
        if let Some(f) = fetch_size
            && let Some(u) = union_top(sql, f as u64 + 1)
        {
            match self.guarded(Job::Run(&u, fetch_size)).await {
                Err(Error::Database(m)) if m.starts_with("Msg ") => {}
                r => return Ok(r?.res),
            }
        }
        Ok(self.guarded(Job::Run(sql, fetch_size)).await?.res)
    }

    /// (BT4) CTE (`WITH ...`) não entra em subconsulta no T-SQL: conta direto.
    fn count_wrap_ok(&self, sql: &str) -> bool {
        words(sql).first().map(String::as_str) != Some("WITH")
    }

    /// (BT4) Lê o resultado em streaming e só conta (sem cursor de API nem memória).
    async fn count_scan(&mut self, sql: &str) -> Result<u64> {
        if self.read_only
            && let Err(w) = read_only_check(sql)
        {
            return Err(Error::Database(format!("conexão somente leitura: {w} não é permitido (só SELECT/WITH)")));
        }
        Ok(self.guarded(Job::Count(sql)).await?.res.affected.unwrap_or(0))
    }

    async fn fetch_more(&mut self, cursor: u64, n: usize) -> Result<Option<QueryResult>> {
        let Some(o) = self.cursors.remove(&cursor) else { return Ok(None) };
        let ran = self.guarded(Job::Fetch(o, page_size(n))).await?;
        if ran.skip {
            return Ok(None);
        }
        Ok(Some(self.keep(ran).await))
    }

    async fn close_cursor(&mut self, cursor: u64) -> Result<()> {
        if let Some(o) = self.cursors.remove(&cursor)
            && !o.done
            && let Some(c) = self.client.as_mut()
        {
            close_handles(c, &[o.handle]).with_subscriber(self.dispatch.clone()).await;
        }
        Ok(())
    }

    async fn in_transaction(&mut self) -> Result<Option<bool>> {
        let r = self.rows("SELECT CAST(@@TRANCOUNT AS int)", &[]).await?;
        Ok(r.first().and_then(|r| match r[0] { Value::Int(n) => Some(n > 0), _ => None }))
    }

    /// Raiz: os bancos (o da conexão primeiro, sempre); o filtro de schemas vale para
    /// os outros bancos (pelo nome, como antes) e para os schemas do banco da conexão.
    async fn root(&mut self, filter: &SchemaFilter) -> Result<Vec<DbObject>> {
        self.schema_filter = filter.clone();
        let mut v = self.children(&Vec::new()).await?;
        if v.is_empty() {
            return Ok(v);
        }
        let own = v.remove(0);
        let mut out = vec![own];
        out.extend(filter.apply(v));
        Ok(out)
    }

    async fn children(&mut self, parent: &ObjectPath) -> Result<Vec<DbObject>> {
        let p: Vec<&str> = parent.iter().map(String::as_str).collect();
        let to = |v: Vec<(String, Option<String>)>, kind, kids| v.into_iter().map(|(n, d)| obj(n, kind, kids, d)).collect::<Vec<_>>();
        // N6: o banco da conexão é um nó como os outros; embaixo, os schemas
        if let [db, rest @ ..] = parent.as_slice()
            && self.own_db(db, rest).await?
        {
            if rest.is_empty() {
                let v = self.schemas().await?;
                return Ok(self.schema_filter.apply(v));
            }
            return self.children(&rest.to_vec()).await;
        }
        // B13: os outros bancos do servidor, navegáveis dentro do mesmo caminho
        if let [db, rest @ ..] = parent.as_slice()
            && self.other_db(db).await?
        {
            let back = self.use_db(db).await?;
            let r = if rest.is_empty() { self.schemas().await } else { self.children(&rest.to_vec()).await };
            let restored = self.use_db(&back).await;
            return r.and_then(|v| restored.map(|_| v));
        }
        Ok(match p.as_slice() {
            // o banco da conexão (primeiro) e os outros que o login acessa, todos como nó
            // de banco com os schemas embaixo (N6): caminho `[banco, schema, pasta, objeto]`,
            // o mesmo do `qualifiedName` da tela (gui/src/api.ts)
            [] => {
                let dbs = self.pairs(
                    "SELECT name, NULL FROM sys.databases WHERE database_id = DB_ID() \
                     OR (state = 0 AND HAS_DBACCESS(name) = 1) \
                     ORDER BY CASE WHEN database_id = DB_ID() THEN 0 ELSE 1 END, name",
                    &[],
                ).await?;
                to(dbs, ObjectKind::Database, true)
            }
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
        if let [db, rest @ ..] = path.as_slice()
            && !rest.is_empty()
            && self.own_db(db, rest).await?
        {
            return self.ddl(&rest.to_vec()).await;
        }
        if let [db, rest @ ..] = path.as_slice()
            && !rest.is_empty()
            && self.other_db(db).await?
        {
            let back = self.use_db(db).await?;
            let r = self.ddl(&rest.to_vec()).await;
            let restored = self.use_db(&back).await;
            return r.and_then(|v| restored.map(|_| v));
        }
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
        if let [db, rest @ ..] = path.as_slice()
            && rest.len() >= 3
            && self.own_db(db, rest).await?
        {
            return self.entity(&rest.to_vec()).await;
        }
        if let [db, rest @ ..] = path.as_slice()
            && rest.len() >= 3
            && self.other_db(db).await?
        {
            let back = self.use_db(db).await?;
            let r = self.entity(&rest.to_vec()).await;
            let restored = self.use_db(&back).await;
            return r.and_then(|v| restored.map(|_| v));
        }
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
                charset: None,
                collation: None,
                generation_expr: None,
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
        let open: Vec<i32> = std::mem::take(&mut self.cursors).into_values().filter(|o| !o.done).map(|o| o.handle).collect();
        if let Some(mut c) = self.client.take() {
            close_handles(&mut c, &open).with_subscriber(self.dispatch.clone()).await;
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
        // real: pelo texto do f32 (0.1, não 0.10000000149011612)
        ColumnData::F32(v) => opt(v.map(|x| x.to_string().parse().map(Float).unwrap_or(Float(x as f64)))),
        // money/smallmoney vêm exatos como Numeric (vendor/tiberius); f64 só se um dia
        // vier da biblioteca original (exato até ~9·10¹¹ com 4 casas)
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

/// Token do lote para [`limit_select`]: palavra/número em maiúsculas ou um caractere
/// de pontuação; strings e identificadores delimitados viram "'" e "[]".
struct Tok {
    t: String,
    start: usize,
    end: usize,
    depth: i32,
}

fn tokens(sql: &str) -> Vec<Tok> {
    let b: Vec<(usize, char)> = sql.char_indices().collect();
    let at = |i: usize| b.get(i).map_or(sql.len(), |x| x.0);
    let ch = |i: usize| b.get(i).map(|x| x.1);
    let (mut i, mut depth, mut out) = (0, 0, Vec::new());
    while i < b.len() {
        let c = b[i].1;
        let st = i;
        if c == '\'' || c == '"' || c == '[' {
            let end = if c == '[' { ']' } else { c };
            i += 1;
            while i < b.len() {
                if b[i].1 == end {
                    if ch(i + 1) == Some(end) { i += 2; continue; }
                    break;
                }
                i += 1;
            }
            i += 1;
            out.push(Tok { t: if c == '\'' { "'".into() } else { "[]".into() }, start: at(st), end: at(i), depth });
        } else if c == '-' && ch(i + 1) == Some('-') {
            while i < b.len() && b[i].1 != '\n' { i += 1; }
        } else if c == '/' && ch(i + 1) == Some('*') {
            let mut d = 0;
            while i < b.len() {
                if b[i].1 == '/' && ch(i + 1) == Some('*') { d += 1; i += 2; }
                else if b[i].1 == '*' && ch(i + 1) == Some('/') { d -= 1; i += 2; if d == 0 { break; } }
                else { i += 1; }
            }
        } else if c.is_alphanumeric() || "_@#$.".contains(c) {
            while i < b.len() && (b[i].1.is_alphanumeric() || "_@#$.".contains(b[i].1)) { i += 1; }
            out.push(Tok { t: sql[at(st)..at(i)].to_uppercase(), start: at(st), end: at(i), depth });
        } else if c.is_whitespace() {
            i += 1;
        } else {
            if c == ')' { depth -= 1; }
            out.push(Tok { t: c.to_string(), start: at(st), end: at(st + 1), depth });
            if c == '(' { depth += 1; }
            i += 1;
        }
    }
    out
}

/// `SELECT` simples (uma instrução, sem UNION/INTO/FOR XML/OFFSET/atribuição a
/// variável) com no máximo `n` linhas: insere `TOP (n)` ou reduz um TOP numérico
/// maior. `None` quando não dá para limitar sem mudar o resultado.
fn limit_select(sql: &str, n: u64) -> Option<String> {
    let t = tokens(sql);
    let w = |i: usize| t.get(i).map_or("", |x| x.t.as_str());
    // uma instrução só (`;` final é aceito)
    if t.iter().position(|x| x.t == ";").is_some_and(|p| p + 1 != t.len()) {
        return None;
    }
    for (i, x) in t.iter().enumerate() {
        let deny = match x.t.as_str() {
            "INTO" | "OFFSET" | "PERCENT" | "TIES" | "COMPUTE" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "EXEC"
            | "EXECUTE" => true,
            "UNION" | "EXCEPT" | "INTERSECT" => x.depth == 0,
            "FOR" => matches!(w(i + 1), "XML" | "JSON" | "BROWSE"),
            v => v.starts_with('@') && w(i + 1) == "=" && x.depth == 0 && !matches!(w(i.wrapping_sub(1)), "=" | "<" | ">" | "!"),
        };
        if deny {
            return None;
        }
    }
    // SELECT principal: o 1º; depois de WITH, o 1º SELECT fora de parênteses
    let sel = match w(0) {
        "SELECT" => 0,
        "WITH" => t.iter().position(|x| x.t == "SELECT" && x.depth == 0)?,
        _ => return None,
    };
    let mut k = sel + 1;
    if matches!(w(k), "ALL" | "DISTINCT") {
        k += 1;
    }
    if w(k) == "TOP" {
        // TOP 10 / TOP (10): reduz se for maior; expressão: não mexe
        let (num, from, to) = if w(k + 1) == "(" && w(k + 3) == ")" { (w(k + 2), k + 1, k + 3) } else { (w(k + 1), k + 1, k + 1) };
        let m: u64 = num.parse().ok()?;
        if m <= n {
            return Some(sql.to_string());
        }
        return Some(format!("{}({n}){}", &sql[..t[from].start], &sql[t[to].end..]));
    }
    let at = t[k - 1].end;
    Some(format!("{} TOP ({n}){}", &sql[..at], &sql[at..]))
}

/// `SELECT`/`WITH` de uma instrução só, sem escrita, INTO, FOR XML/JSON/BROWSE, COMPUTE
/// nem atribuição a variável: candidato a cursor de API. Devolve o texto sem o `;` final.
/// UNION, OFFSET, TOP PERCENT/WITH TIES entram (o cursor não precisa mexer no texto);
/// o que o servidor ainda recusar volta ao caminho normal.
fn cursor_select(sql: &str) -> Option<&str> {
    let t = tokens(sql);
    let w = |i: usize| t.get(i).map_or("", |x| x.t.as_str());
    if !matches!(w(0), "SELECT" | "WITH") {
        return None;
    }
    let end = match t.iter().position(|x| x.t == ";") {
        Some(p) if p + 1 == t.len() => t[p].start,
        Some(_) => return None,
        None => sql.len(),
    };
    for (i, x) in t.iter().enumerate() {
        let deny = match x.t.as_str() {
            "INTO" | "COMPUTE" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "EXEC" | "EXECUTE" => true,
            "FOR" => matches!(w(i + 1), "XML" | "JSON" | "BROWSE"),
            v => v.starts_with('@') && w(i + 1) == "=" && x.depth == 0 && !matches!(w(i.wrapping_sub(1)), "=" | "<" | ">" | "!"),
        };
        if deny {
            return None;
        }
    }
    Some(sql[..end].trim_end())
}

/// SELECT com UNION/EXCEPT/INTERSECT no nível de cima (o cursor de API não aceita e
/// `TOP` num ramo só limitaria aquele ramo): `SELECT TOP (n) * FROM (<união>) AS x`,
/// com o ORDER BY final da união levado para fora e o WITH mantido na frente. `None`
/// sem operador de conjunto ou com OFFSET/OPTION/FOR no fim (não dá para mover).
fn union_top(sql: &str, n: u64) -> Option<String> {
    let body = cursor_select(sql)?;
    let t = tokens(body);
    let w = |i: usize| t.get(i).map_or("", |x| x.t.as_str());
    let top0 = |x: &Tok, ws: &[&str]| x.depth == 0 && ws.contains(&x.t.as_str());
    let last_set = t.iter().rposition(|x| top0(x, &["UNION", "EXCEPT", "INTERSECT"]))?;
    if t.iter().any(|x| top0(x, &["OFFSET", "OPTION", "FOR"])) {
        return None;
    }
    let sel = match w(0) {
        "SELECT" => 0,
        "WITH" => t.iter().position(|x| top0(x, &["SELECT"]))?,
        _ => return None,
    };
    let start = t[sel].start;
    let order = (last_set..t.len()).find(|&i| top0(&t[i], &["ORDER"]) && w(i + 1) == "BY").map(|i| t[i].start);
    let (core, tail) = match order {
        Some(o) => (&body[start..o], &body[o..]),
        None => (&body[start..], ""),
    };
    let tail = if tail.is_empty() { String::new() } else { format!(" {tail}") };
    Some(format!("{}SELECT TOP ({n}) * FROM (\n{}\n) AS __dbviwear_u{tail}", &body[..start], core.trim_end()))
}

/// O lote altera linhas (INSERT/UPDATE/DELETE/MERGE em qualquer ponto: `SET NOCOUNT ON;
/// UPDATE`, `IF ... UPDATE`) e pode receber um `SELECT @@ROWCOUNT` no fim? Não em
/// CREATE/ALTER (procedure, view, trigger e function têm de ser o lote inteiro).
fn wants_rowcount(sql: &str) -> bool {
    !matches!(words(sql).first().map(String::as_str), None | Some("CREATE" | "ALTER")) && dml_words(sql) > 0
}

/// PRINT/RAISERROR depois da última palavra de DML (fora de strings e comentários).
fn msg_after_dml(sql: &str) -> bool {
    let w = words(sql);
    let Some(last) = w.iter().rposition(|x| matches!(x.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE")) else { return false };
    w[last + 1..].iter().any(|x| matches!(x.as_str(), "PRINT" | "RAISERROR"))
}

fn dml_words(sql: &str) -> usize {
    words(sql).iter().filter(|x| matches!(x.as_str(), "INSERT" | "UPDATE" | "DELETE" | "MERGE")).count()
}

/// Somente leitura é checado aqui (o SQL Server não tem sessão read-only): o mesmo
/// classificador do perfil (`sql::write_word`): o lote tem de começar com SELECT/WITH
/// e não conter, em ponto nenhum fora de strings/comentários/[identificadores],
/// palavras que alteram dados, estado do servidor ou executam código, inclusive
/// coladas a literais (`1.e0delete`, `$1delete`). Conservador: pode recusar lotes inofensivos.
fn read_only_check(sql: &str) -> std::result::Result<(), String> {
    match dbviwear_core::sql::write_word(sql, Some(DriverKind::MsSql), &[]) {
        Some(w) => Err(w),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_after_dml() {
        assert!(msg_after_dml("UPDATE t SET a = 1; PRINT 'x'"));
        assert!(msg_after_dml("delete from t raiserror('x', 10, 1)"));
        assert!(!msg_after_dml("PRINT 'x'; UPDATE t SET a = 1"));
        assert!(!msg_after_dml("UPDATE t SET a = 'print'"));
        assert!(!msg_after_dml("PRINT 'update'"));
    }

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
        assert!(wants_rowcount("  /* x */ update t set a = 1"));
        assert!(!wants_rowcount("with x as (select 1 a) select * from x"));
        assert!(wants_rowcount("with x as (select 1 a) delete from t where a in (select a from x)"));
        assert!(wants_rowcount("set nocount on; update t set a = 1"));
        assert!(wants_rowcount("if 1 = 1 update t set a = 1"));
        assert!(!wants_rowcount("create procedure p as update t set a = 1"));
        assert!(!wants_rowcount("select 'update' from t"));
    }

    #[test]
    fn limit_select_rules() {
        let l = |s: &str| limit_select(s, 201);
        assert_eq!(l("select * from t where a = 'x;' order by 1").as_deref(), Some("select TOP (201) * from t where a = 'x;' order by 1"));
        assert_eq!(l("SELECT DISTINCT a FROM t;").as_deref(), Some("SELECT DISTINCT TOP (201) a FROM t;"));
        assert_eq!(l("select top 3000000 a.x from a").as_deref(), Some("select top (201) a.x from a"));
        assert_eq!(l("select top (5) x from a").as_deref(), Some("select top (5) x from a"));
        assert_eq!(l("with c as (select top 10 n from t union all select 1) select n from c order by n").as_deref(),
            Some("with c as (select top 10 n from t union all select 1) select TOP (201) n from c order by n"));
        assert_eq!(l("select * from t where x = @p"), Some("select TOP (201) * from t where x = @p".into()));
        for s in [
            "select 1 union select 2", "select * into x from t", "select * from t for xml auto", "select @a = 1 from t",
            "select * from t order by 1 offset 5 rows", "select top 10 percent * from t", "select top (@n) * from t",
            "select 1; select 2", "exec p", "update t set a = 1", "(select 1)", "select top 5 with ties a from t order by a",
        ] {
            assert_eq!(l(s), None, "{s}");
        }
    }

    #[test]
    fn union_top_rules() {
        let u = |s: &str| union_top(s, 201);
        assert_eq!(u("select a from t union all select a from u").as_deref(),
            Some("SELECT TOP (201) * FROM (\nselect a from t union all select a from u\n) AS __dbviwear_u"));
        // ORDER BY final da união vai para fora; o WITH fica na frente
        assert_eq!(u("with c as (select 1 a) select a from c union select a from t order by a desc;").as_deref(),
            Some("with c as (select 1 a) SELECT TOP (201) * FROM (\nselect a from c union select a from t\n) AS __dbviwear_u order by a desc"));
        // ORDER BY dentro de um ramo entre parênteses não é o da união
        assert_eq!(u("select a from (select top 5 a from t order by a) x except select 1").as_deref(),
            Some("SELECT TOP (201) * FROM (\nselect a from (select top 5 a from t order by a) x except select 1\n) AS __dbviwear_u"));
        for s in [
            "select a from t", "select a from t union select 1 order by 1 offset 0 rows", "select 1 union select 2 option (recompile)",
            "select 1 union select 2 for xml auto", "select * into x from t union select * from u", "exec p", "select 1; select 2 union select 3",
        ] {
            assert_eq!(u(s), None, "{s}");
        }
    }

    #[test]
    fn cursor_select_rules() {
        assert_eq!(cursor_select("select * from t where a = 'x;' order by 1 ; -- fim"), Some("select * from t where a = 'x;' order by 1"));
        assert_eq!(cursor_select("with c as (select 1 a) select a from c union all select 2"), Some("with c as (select 1 a) select a from c union all select 2"));
        assert_eq!(cursor_select("select * from t order by 1 offset 5 rows"), Some("select * from t order by 1 offset 5 rows"));
        for s in [
            "select * into x from t", "select * from t for xml auto", "select @a = 1 from t", "select 1; select 2", "exec p",
            "update t set a = 1", "with c as (select 1 a) delete from t", "(select 1)", "set nocount on; select 1",
        ] {
            assert_eq!(cursor_select(s), None, "{s}");
        }
    }

    #[test]
    fn read_only_rules() {
        assert!(read_only_check("select * from t where nome = 'insert'").is_ok());
        assert!(read_only_check("WITH c AS (SELECT 1 a) SELECT a FROM c").is_ok());
        assert_eq!(read_only_check("select 1 drop table t"), Err("DROP".into()));
        assert_eq!(read_only_check("select * into t2 from t"), Err("INTO".into()));
        assert_eq!(read_only_check("exec sp_configure 'x', 1"), Err("EXEC".into()));
        // (BT6c) EXEC de sp_help*/sp_who e DECLARE de variável liberados; o resto não
        assert!(read_only_check("exec sp_who").is_ok());
        assert!(read_only_check("declare @p int = 1; select @p").is_ok());
        assert_eq!(read_only_check("EXEC sp_helptext; DROP TABLE t"), Err("DROP".into()));
        assert_eq!(read_only_check("EXEC sp_executesql N'delete from t'"), Err("EXEC".into()));
        assert_eq!(read_only_check("sp_who"), Err("SP_WHO".into()));
        assert_eq!(read_only_check("with c as (select 1 a) delete from t"), Err("DELETE".into()));
        assert_eq!(read_only_check("select 1 disable trigger tr on t"), Err("DISABLE".into()));
        assert_eq!(read_only_check("select 1; enable trigger all on database"), Err("ENABLE".into()));
        assert_eq!(read_only_check("select 1 checkpoint"), Err("CHECKPOINT".into()));
        assert_eq!(read_only_check("select 1 updatetext t.c @p 0 null 'x'"), Err("UPDATETEXT".into()));
        assert_eq!(read_only_check("select 1 writetext t.c @p 'x'"), Err("WRITETEXT".into()));
        assert_eq!(read_only_check("select 1; receive top(1) * from q"), Err("RECEIVE".into()));
        assert_eq!(read_only_check("select 1; send on conversation @h ('x')"), Err("SEND".into()));
        assert_eq!(read_only_check("select 1 bulk insert t from 'f'"), Err("BULK".into()));
        assert_eq!(read_only_check("select 1 dbcc checkident('t', reseed, 0)"), Err("DBCC".into()));
        assert_eq!(read_only_check("select 1 kill 52"), Err("KILL".into()));
        assert!(read_only_check("select 'disable trigger' as [enable], dateadd(day, 1, getdate()) /* checkpoint */").is_ok());
        // K1: literal numérico/money colado à palavra
        for s in ["select 1.e0delete from dbo.t where id=1", "select 1e0delete from t", "select 1.e0update t set id=40", "select 1.e0drop table t", "select $1delete from t"] {
            assert!(read_only_check(s).is_err(), "{s}");
        }
        assert_eq!(read_only_check("select 1 commit"), Err("COMMIT".into()));
        assert_eq!(read_only_check("select next value for s"), Err("NEXT".into()));
    }
}
