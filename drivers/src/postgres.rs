use std::error::Error as StdError;
use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use dbviwear_core::driver::{CancelHandle, Driver, Session};
use dbviwear_core::entity::{ConstraintKind, Entity, EntityColumn, EntityConstraint, EntityForeignKey, EntityIndex, EntityTrigger, prop};
use dbviwear_core::model::{Column, ConnectionConfig, DbObject, DriverKind, ObjectKind, ObjectPath, QueryResult, Value};
use dbviwear_core::{Error, Result};
use futures_util::{StreamExt, pin_mut};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_postgres::config::SslMode;
use tokio_postgres::error::SqlState;
use tokio_postgres::types::{FromSql, Kind, ToSql, Type};
use tokio_postgres::{AsyncMessage, CancelToken, Client, NoTls, Portal, Row, SimpleQueryMessage, Statement, Transaction};

use crate::common::{base64, folder, folders, obj, page_size, wants_more};

pub struct PgDriver;

/// Somente leitura: padrão das transações da sessão. Reafirmado antes de cada
/// instrução (ver `PgSession::execute`).
const RO_SET: &str = "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY";

#[async_trait]
impl Driver for PgDriver {
    fn kind(&self) -> DriverKind {
        DriverKind::Postgres
    }

    async fn connect(&self, cfg: &ConnectionConfig, password: Option<&str>) -> Result<Box<dyn Session>> {
        let host = if cfg.host.is_empty() { "localhost".to_string() } else { cfg.host.clone() };
        let port = cfg.port.unwrap_or(5432);
        let mut pg = tokio_postgres::Config::new();
        pg.host(&host)
            .port(port)
            .user(&cfg.user)
            .dbname(if cfg.database.is_empty() { "postgres" } else { &cfg.database })
            .application_name("dbviwear")
            .ssl_mode(SslMode::Disable);
        if let Some(p) = password {
            pg.password(p);
        }
        // TODO(F2): TLS (sslmode). O socket é aberto aqui (connect_raw) para o
        // `Sniff` acompanhar o estado da transação no ReadyForQuery.
        let limit = Duration::from_secs(15);
        let timed_out = || Error::Database(format!("error connecting to server: timed out ({host}:{port})"));
        let sock = tokio::time::timeout(limit, open_socket(&host, port))
            .await
            .map_err(|_| timed_out())?
            .map_err(|e| Error::Database(format!("error connecting to server: {e}")))?;
        let tx = Arc::new(AtomicU8::new(b'I'));
        let (client, mut conn) = tokio::time::timeout(limit, pg.connect_raw(Sniff::new(sock, tx.clone()), NoTls))
            .await
            .map_err(|_| timed_out())?
            .map_err(pg_err)?;
        // a task da conexão guarda os avisos (RAISE NOTICE, WARNING) para o Log
        let notices: Notices = Arc::default();
        let sink = notices.clone();
        tokio::spawn(async move {
            let mut msgs = futures_util::stream::poll_fn(move |cx| conn.poll_message(cx));
            while let Some(m) = msgs.next().await {
                match m {
                    Ok(AsyncMessage::Notice(n)) => {
                        let mut v = sink.lock().unwrap_or_else(|e| e.into_inner());
                        if v.len() < 1000 {
                            v.push(format!("{}: {}", n.severity(), n.message()));
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });
        if cfg.read_only {
            client.batch_execute(RO_SET).await.map_err(pg_err)?;
        }
        let cancel = Arc::new(PgCancel { token: client.cancel_token(), busy: AtomicBool::new(false), host, port });
        Ok(Box::new(PgSession { client: Some(client), cancel, tx, notices, read_only: cfg.read_only, dirty: false, open: None, last_cursor: 0 }))
    }
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

async fn open_socket(host: &str, port: u16) -> io::Result<Box<dyn Io>> {
    #[cfg(unix)]
    {
        if host.starts_with('/') {
            return Ok(Box::new(tokio::net::UnixStream::connect(format!("{host}/.s.PGSQL.{port}")).await?));
        }
    }
    let s = tokio::net::TcpStream::connect((host, port)).await?;
    s.set_nodelay(true)?;
    Ok(Box::new(s))
}

/// Socket que lê o estado da transação em cada ReadyForQuery ('Z') vindo do
/// servidor: `I` livre, `T` em transação, `E` transação abortada. O tokio-postgres
/// não expõe esse byte; é o jeito exato (sem consulta extra) de saber se o usuário
/// abriu BEGIN no editor. Só conta bytes: mensagem = tipo (1) + tamanho (4) + corpo.
struct Sniff {
    io: Box<dyn Io>,
    st: Arc<AtomicU8>,
    hdr: [u8; 5],
    hlen: usize,
    skip: usize,
    z: bool,
}

impl Sniff {
    fn new(io: Box<dyn Io>, st: Arc<AtomicU8>) -> Self {
        Sniff { io, st, hdr: [0; 5], hlen: 0, skip: 0, z: false }
    }

    fn feed(&mut self, mut b: &[u8]) {
        while !b.is_empty() {
            if self.skip > 0 {
                if self.z {
                    self.st.store(b[0], Ordering::SeqCst);
                    self.z = false;
                }
                let n = self.skip.min(b.len());
                self.skip -= n;
                b = &b[n..];
            } else {
                self.hdr[self.hlen] = b[0];
                self.hlen += 1;
                b = &b[1..];
                if self.hlen == 5 {
                    self.hlen = 0;
                    let len = i32::from_be_bytes([self.hdr[1], self.hdr[2], self.hdr[3], self.hdr[4]]);
                    self.skip = (len.max(4) - 4) as usize;
                    self.z = self.hdr[0] == b'Z' && self.skip == 1;
                }
            }
        }
    }
}

impl AsyncRead for Sniff {
    fn poll_read(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let before = buf.filled().len();
        let r = Pin::new(&mut this.io).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = r {
            this.feed(&buf.filled()[before..]);
        }
        r
    }
}

impl AsyncWrite for Sniff {
    fn poll_write(self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().io).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

type Notices = Arc<Mutex<Vec<String>>>;

fn take(n: &Notices) -> Vec<String> {
    std::mem::take(&mut *n.lock().unwrap_or_else(|e| e.into_inner()))
}

struct PgCancel {
    token: CancelToken,
    /// há instrução do usuário rodando: cancelar com a sessão parada faria o
    /// servidor cancelar a PRÓXIMA instrução
    busy: AtomicBool,
    host: String,
    port: u16,
}

#[async_trait]
impl CancelHandle for PgCancel {
    async fn cancel(&self) -> Result<()> {
        if !self.busy.load(Ordering::SeqCst) {
            return Ok(());
        }
        let sock = open_socket(&self.host, self.port).await.map_err(|e| Error::Database(format!("cancelar: {e}")))?;
        self.token.cancel_query_raw(sock, NoTls).await.map_err(pg_err)
    }
}

/// Marca `busy` enquanto vive.
struct Busy<'a>(&'a AtomicBool);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub struct PgSession {
    client: Option<Client>,
    cancel: Arc<PgCancel>,
    /// último estado de transação visto pelo `Sniff`
    tx: Arc<AtomicU8>,
    notices: Notices,
    read_only: bool,
    /// a última instrução falhou: o ReadyForQuery dela pode ainda não ter sido lido
    dirty: bool,
    /// consulta com mais linhas: portal/cursor deixado aberto para "buscar mais"
    open: Option<PgOpen>,
    last_cursor: u64,
}

/// Cursor aberto entre "buscar mais". Vive numa transação (nossa, `own`, ou do
/// usuário); qualquer outra operação na sessão fecha antes (`release`).
struct PgOpen {
    id: u64,
    cur: PgCur,
    columns: Vec<Column>,
    /// linha já lida além da página entregue (começa a próxima)
    extra: Vec<Vec<Value>>,
    own: bool,
    /// SETs que devolvem DateStyle/extra_float_digits/bytea_output do usuário
    /// (cursor de texto: valem até fechar o cursor; ver [`text_formats`])
    restore: Option<String>,
}

enum PgCur {
    /// protocolo estendido (tipos que o driver decodifica)
    Portal(Portal),
    /// DECLARE dbviwear_cur (tipos lidos como texto), dentro do SAVEPOINT dbviwear_sp
    Text(Vec<Type>),
    /// resultado lido até o fim (leitura adiante, B11): cursor e transação já fechados,
    /// as páginas saem de `extra` sem nada aberto no servidor
    Done,
}

/// Leitura adiante: com cursor na transação NOSSA, lê até `AHEAD_PAGES` páginas a mais
/// (no máximo `AHEAD_ROWS` linhas / ~`AHEAD_BYTES`). Se o resultado acaba ali, fecha
/// cursor e transação na hora: a sessão não fica `idle in transaction` segurando o
/// AccessShareLock (ALTER de outra sessão esperava até o lock_timeout, B11).
const AHEAD_PAGES: usize = 4;
const AHEAD_ROWS: usize = 5000;
const AHEAD_BYTES: usize = 4 << 20;

/// Tamanho aproximado de uma linha (para limitar a leitura adiante).
fn row_bytes(r: &[Value]) -> usize {
    r.iter()
        .map(|v| match v {
            Value::Text(t) | Value::Bytes(t) => t.len() + 8,
            _ => 8,
        })
        .sum()
}

/// Próximas `want` linhas do portal/cursor guardado (`Done`: nenhuma).
async fn fetch_rows(client: &mut Client, cur: &PgCur, want: usize) -> Result<Vec<Vec<Value>>> {
    match cur {
        PgCur::Portal(p) => {
            // BEGIN dentro da transação aberta vira só um WARNING; o Transaction é
            // esquecido para não mandar COMMIT/ROLLBACK
            let tx = client.transaction().await.map_err(pg_err)?;
            let max = i32::try_from(want).unwrap_or(i32::MAX);
            let rows = tx.query_portal(p, max).await.map_err(pg_err);
            std::mem::forget(tx);
            rows.map(|rows| rows.iter().map(decode_row).collect())
        }
        PgCur::Text(types) => client
            .simple_query(&format!("FETCH FORWARD {want} FROM dbviwear_cur"))
            .await
            .map_err(pg_err)
            .map(|msgs| {
                msgs.iter()
                    .filter_map(|m| match m {
                        SimpleQueryMessage::Row(r) => Some((0..r.len()).map(|i| text_value(types.get(i), r.get(i))).collect()),
                        _ => None,
                    })
                    .collect()
            }),
        PgCur::Done => Ok(Vec::new()),
    }
}

/// Lê adiante (ver `AHEAD_PAGES`). `Ok((linhas, true))` = o resultado acabou.
async fn read_ahead(client: &mut Client, cur: &PgCur, fetch: usize) -> Result<(Vec<Vec<Value>>, bool)> {
    let total = fetch.saturating_mul(AHEAD_PAGES).min(AHEAD_ROWS);
    let chunk = fetch.max(50);
    let (mut rows, mut bytes) = (Vec::new(), 0usize);
    while rows.len() < total && bytes < AHEAD_BYTES {
        let want = chunk.min(total - rows.len());
        let got = fetch_rows(client, cur, want).await?;
        let n = got.len();
        bytes += got.iter().map(|r| row_bytes(r)).sum::<usize>();
        rows.extend(got);
        if n < want {
            return Ok((rows, true));
        }
    }
    Ok((rows, false))
}

impl PgSession {
    fn c(&self) -> Result<&Client> {
        self.client.as_ref().ok_or_else(|| Error::NotConnected("postgres".into()))
    }

    async fn names(&self, sql: &str, params: &[&(dyn ToSql + Sync)]) -> Result<Vec<(String, Option<String>)>> {
        let rows = self.c()?.query(sql, params).await.map_err(pg_err)?;
        Ok(rows.iter().map(|r| (r.get(0), r.get(1))).collect())
    }

    /// Estado da transação atualizado: uma consulta vazia garante que o ReadyForQuery
    /// da instrução anterior já passou pelo `Sniff`.
    async fn sync_state(&mut self) -> Result<u8> {
        self.c()?.batch_execute("").await.map_err(pg_err)?;
        self.dirty = false;
        Ok(self.tx.load(Ordering::SeqCst))
    }

    async fn run(&mut self, sql: &str, fetch: Option<usize>) -> Result<QueryResult> {
        let state = if self.dirty { self.sync_state().await? } else { self.tx.load(Ordering::SeqCst) };
        let (ro, notices) = (self.read_only, self.notices.clone());
        let client = self.client.as_mut().ok_or_else(|| Error::NotConnected("postgres".into()))?;
        let kw = first_keyword(sql);
        let tx_control = TX_CONTROL.contains(&kw.as_str());
        if ro {
            ro_guard(sql, &kw)?;
            // antes de toda instrução, também dentro de transação (vale para as próximas;
            // a atual já começou READ ONLY). Transação abortada recusaria o SET.
            if state != b'E' {
                client.batch_execute(RO_SET).await.map_err(pg_err)?;
            }
        }
        take(&notices);
        let stmt = match client.prepare(sql).await {
            Ok(s) => s,
            // várias instruções num texto só (ex.: corpo copiado do psql): protocolo simples
            Err(e) if is_multi(&e) => {
                if ro {
                    return Err(Error::Database(
                        "conexão somente leitura: execute uma instrução por vez (o texto tem várias)".into(),
                    ));
                }
                let mut r = multi(client, sql, fetch).await?;
                r.notices.splice(0..0, take(&notices));
                return Ok(r);
            }
            Err(e) => return Err(pg_err(e)),
        };
        let has_cols = !stmt.columns().is_empty();
        let native = stmt.columns().iter().all(|c| native(c.type_()));
        // com limite de linhas, consultas leem só fetch+1 linhas do servidor (portal ou
        // cursor), que exigem transação: a do usuário, se houver, ou uma nossa
        // SELECT ... FOR UPDATE/SHARE com cursor aberto seguraria os locks das linhas até
        // a próxima operação: lê sem cursor (o servidor solta tudo no fim da instrução)
        let limited = fetch.filter(|_| has_cols && CURSORABLE.contains(&kw.as_str()) && state != b'E' && !locks_rows(sql));
        let portal_path = limited.is_some() && native;
        // transação nossa (BEGIN/COMMIT em volta): somente leitura sempre (impede que um
        // DO/CALL faça COMMIT e continue numa transação de escrita) ou cursor de texto
        let own = state == b'I' && ((ro && !tx_control) || limited.is_some());
        if own && !portal_path {
            client.batch_execute(if ro { "BEGIN READ ONLY" } else { "BEGIN" }).await.map_err(pg_err)?;
            if limited.is_some() {
                client.batch_execute(IDLE_GUARD).await.map_err(pg_err)?;
            }
        }
        // caminho texto: mesmos formatos do binário (data ISO, float exato, bytea hex)
        let restore = if has_cols && !native && state != b'E' { text_formats(client).await? } else { None };
        let mut kept: Option<(PgCur, Vec<Value>)> = None;
        let res = if !has_cols {
            let zero = kw == "select" && !format!(" {} ", norm(sql, false)).contains(" into ");
            no_cols(client, &stmt, zero).await
        } else if let (Some(n), true) = (limited, native) {
            portal(client, &stmt, n, state == b'I', ro, &notices).await.map(|(r, p)| {
                kept = p.map(|(p, extra)| (PgCur::Portal(p), extra));
                r
            })
        } else if native {
            read_all(client, &stmt, fetch).await
        } else if let Some(n) = limited {
            match text_cursor(client, sql, &stmt, n).await {
                Ok(Some((r, extra))) => {
                    if let Some(extra) = extra {
                        kept = Some((PgCur::Text(stmt.columns().iter().map(|c| c.type_().clone()).collect()), extra));
                    }
                    Ok(r)
                }
                Ok(None) => text_all(client, sql, &stmt, fetch).await,
                Err(e) => Err(e),
            }
        } else {
            text_all(client, sql, &stmt, fetch).await
        };
        // B11: na transação nossa, lê adiante; se acabou, fecha cursor e transação já
        let mut ahead: Vec<Vec<Value>> = Vec::new();
        let mut rolled_back = false;
        if own && res.is_ok() {
            let got = match &kept {
                Some((cur, _)) => Some(read_ahead(client, cur, limited.unwrap_or(1)).await),
                None => None,
            };
            match got {
                Some(Ok((rows, true))) => {
                    ahead = rows;
                    if let Some((cur, _)) = &mut kept {
                        let close = match std::mem::replace(cur, PgCur::Done) {
                            PgCur::Portal(p) => {
                                drop(p); // manda o Close do portal
                                "COMMIT"
                            }
                            _ => "CLOSE dbviwear_cur; RELEASE SAVEPOINT dbviwear_sp; COMMIT",
                        };
                        client.batch_execute(close).await.map_err(pg_err)?;
                    }
                }
                Some(Ok((rows, false))) => ahead = rows,
                Some(Err(_)) => {
                    // erro adiante (ex.: divisão por zero numa linha à frente): entrega a
                    // 1ª página sem cursor; a tela refaz a consulta e mostra o erro então
                    kept = None;
                    let _ = client.batch_execute("ROLLBACK").await;
                    rolled_back = true;
                }
                None => {}
            }
        }
        let got = take(&notices);
        // cursor de texto guardado: os formatos voltam no release
        let restore = match (&kept, restore) {
            (Some((PgCur::Text(_), _)), r) => r,
            (_, Some(r)) => {
                let _ = client.batch_execute(&r).await;
                None
            }
            (_, None) => None,
        };
        // cursor guardado: a transação nossa fica aberta até o próximo pedido (release)
        if own && !portal_path && kept.is_none() && !rolled_back {
            match &res {
                Ok(_) => client.batch_execute("COMMIT").await.map_err(pg_err)?,
                Err(_) => {
                    let _ = client.batch_execute("ROLLBACK").await;
                }
            }
            take(&notices);
        }
        let mut r = res?;
        r.notices.splice(0..0, got);
        if let Some((cur, extra)) = kept {
            self.last_cursor += 1;
            r.cursor = Some(self.last_cursor);
            let mut buf = vec![extra];
            buf.extend(ahead);
            self.open = Some(PgOpen { id: self.last_cursor, cur, columns: r.columns.clone(), extra: buf, own: state == b'I', restore });
        }
        Ok(r)
    }

    /// Fecha o cursor guardado (e confirma a transação nossa) antes de outro pedido.
    async fn release(&mut self) -> Result<()> {
        let Some(o) = self.open.take() else { return Ok(()) };
        if matches!(o.cur, PgCur::Done) {
            // nada aberto no servidor: o resto já lido sobrevive a outros pedidos
            self.open = Some(o);
            return Ok(());
        }
        let c = self.c()?;
        let close = match o.cur {
            PgCur::Done => unreachable!("tratado acima"),
            PgCur::Portal(p) => {
                drop(p); // manda o Close do portal
                if o.own { "COMMIT" } else { "" }
            }
            PgCur::Text(_) if o.own => "CLOSE dbviwear_cur; RELEASE SAVEPOINT dbviwear_sp; COMMIT",
            PgCur::Text(_) => "CLOSE dbviwear_cur; RELEASE SAVEPOINT dbviwear_sp",
        };
        let r = if close.is_empty() { Ok(()) } else { c.batch_execute(close).await.map_err(pg_err) };
        if let Some(restore) = &o.restore {
            let _ = c.batch_execute(restore).await;
        }
        take(&self.notices);
        r
    }

    /// Próximas `n` linhas do cursor guardado. `None`: o cursor não é mais o aberto.
    async fn more(&mut self, id: u64, n: usize) -> Result<Option<QueryResult>> {
        if !self.open.as_ref().is_some_and(|o| o.id == id) {
            return Ok(None);
        }
        let mut o = self.open.take().expect("conferido acima");
        let notices = self.notices.clone();
        // as linhas já lidas (a mais da página anterior e a leitura adiante) estão aqui:
        // pede ao servidor só o que falta
        let need = (n + 1).saturating_sub(o.extra.len());
        let client = self.client.as_mut().ok_or_else(|| Error::NotConnected("postgres".into()))?;
        let rows = if need == 0 { Ok(Vec::new()) } else { fetch_rows(client, &o.cur, need).await };
        take(&notices);
        let rows = match rows {
            Ok(r) => r,
            Err(e) => {
                // falhou no meio: desfaz a transação nossa (ou só o savepoint na do usuário)
                let undo = match (&o.cur, o.own) {
                    (PgCur::Done, _) => "",
                    (_, true) => "ROLLBACK",
                    (PgCur::Text(_), false) => "ROLLBACK TO SAVEPOINT dbviwear_sp; RELEASE SAVEPOINT dbviwear_sp",
                    (PgCur::Portal(_), false) => "",
                };
                if !undo.is_empty() {
                    let _ = client.batch_execute(undo).await;
                }
                if let Some(restore) = &o.restore {
                    let _ = client.batch_execute(restore).await;
                }
                return Err(e);
            }
        };
        let mut all = std::mem::take(&mut o.extra);
        all.extend(rows);
        // página = n primeiras; o resto (>= 1 se há mais) começa a próxima
        let rest = if all.len() > n { all.split_off(n) } else { Vec::new() };
        let mut r = QueryResult { columns: o.columns.clone(), rows: all, has_more: !rest.is_empty(), ..Default::default() };
        if !rest.is_empty() {
            self.last_cursor += 1;
            r.cursor = Some(self.last_cursor);
            self.open = Some(PgOpen { id: self.last_cursor, extra: rest, ..o });
        } else if matches!(o.cur, PgCur::Done) {
            // acabou: nada a fechar no servidor
        } else {
            self.open = Some(o);
            self.release().await?;
        }
        Ok(Some(r))
    }
}

/// Primeiras palavras que só controlam transação: no modo somente leitura rodam
/// sem a transação READ ONLY em volta.
const TX_CONTROL: &[&str] = &["begin", "start", "commit", "end", "rollback", "abort"];
/// Instruções que aceitam portal/cursor com limite de linhas.
const CURSORABLE: &[&str] = &["select", "with", "values", "table"];

/// Transação nossa com cursor aberto entre páginas: um `idle_in_transaction_session_timeout`
/// curto do servidor derrubaria a CONEXÃO inteira enquanto o usuário olha a página. Só
/// nela (SET LOCAL, some no COMMIT) sobe para 30 s; a tela fecha o cursor ocioso antes
/// (`close_idle_cursor`, main.rs). 0 (desligado) ou valor maior ficam como estão.
const IDLE_GUARD: &str = "SELECT set_config('idle_in_transaction_session_timeout', '30s', true) \
     WHERE current_setting('idle_in_transaction_session_timeout')::interval BETWEEN '1 ms' AND '30 s'";

/// `SELECT ... FOR UPDATE / NO KEY UPDATE / SHARE / KEY SHARE` (em qualquer nível): trava linhas.
fn locks_rows(sql: &str) -> bool {
    let n = format!(" {} ", norm(sql, false));
    [" for update", " for no key update", " for share", " for key share"].iter().any(|w| n.contains(w))
}

/// O caminho texto (protocolo simples) sai no formato da sessão; o binário não depende
/// dela. Para as duas leituras mostrarem o mesmo, durante a leitura em texto a sessão usa
/// DateStyle ISO (mantendo a ordem DMY/MDY da entrada), extra_float_digits >= 1 (float
/// exato) e bytea_output hex. Devolve os SETs que voltam ao que o usuário tinha.
async fn text_formats(c: &Client) -> Result<Option<String>> {
    let r = c
        .query_one(
            "SELECT current_setting('DateStyle'), current_setting('extra_float_digits'), current_setting('bytea_output')",
            &[],
        )
        .await
        .map_err(pg_err)?;
    let (ds, efd, bo): (String, String, String) = (r.get(0), r.get(1), r.get(2));
    let lit = |v: &str| format!("'{}'", v.replace('\'', "''"));
    let (mut set, mut back) = (String::new(), String::new());
    if !ds.trim_start().to_ascii_uppercase().starts_with("ISO") {
        let order = ds.split(',').nth(1).map(str::trim).unwrap_or("MDY");
        set.push_str(&format!("SET DateStyle = {};", lit(&format!("ISO, {order}"))));
        back.push_str(&format!("SET DateStyle = {};", lit(&ds)));
    }
    if efd.trim().parse::<i32>().is_ok_and(|n| n < 1) {
        set.push_str("SET extra_float_digits = 3;");
        back.push_str(&format!("SET extra_float_digits = {};", lit(&efd)));
    }
    if bo != "hex" {
        set.push_str("SET bytea_output = hex;");
        back.push_str(&format!("SET bytea_output = {};", lit(&bo)));
    }
    if set.is_empty() {
        return Ok(None);
    }
    c.batch_execute(&set).await.map_err(pg_err)?;
    Ok(Some(back))
}

fn is_multi(e: &tokio_postgres::Error) -> bool {
    // o Display do erro é só "db error"; a mensagem está no DbError
    e.as_db_error()
        .is_some_and(|d| *d.code() == SqlState::SYNTAX_ERROR && d.message().contains("multiple commands"))
}

/// Somente leitura: recusa o que tentaria trocar a transação/sessão para escrita.
fn ro_guard(sql: &str, kw: &str) -> Result<()> {
    if kw == "show" {
        return Ok(());
    }
    let raw = sql.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let code = norm(sql, true);
    let bad = |s: &str| s.contains("read write") || s.contains("transaction_read_only");
    if bad(&raw) || bad(&code) {
        return Err(Error::Database("conexão somente leitura: não é permitido mudar a transação para leitura e escrita".into()));
    }
    // SET/RESET fora da lista segura (nome decodificado, `U&"..."`), set_config, DO,
    // DISCARD, dblink e funções com efeito fora da transação
    if let Some(w) = dbviwear_core::sql::pg_ro_violation(sql) {
        return Err(Error::Database(format!("conexão somente leitura: {w} não é permitido")));
    }
    Ok(())
}

fn cols(stmt: &Statement) -> Vec<Column> {
    stmt.columns()
        .iter()
        .map(|col| Column { name: col.name().to_string(), type_name: type_label(col.type_()) })
        .collect()
}

/// Nome do tipo como o usuário escreve: array `text[]` (o catálogo chama `_text`).
/// int2vector/oidvector ficam com o nome próprio.
fn type_label(ty: &Type) -> String {
    match ty.kind() {
        Kind::Array(e) if ty.name().starts_with('_') => format!("{}[]", e.name()),
        _ => ty.name().to_string(),
    }
}

fn finish(columns: Vec<Column>, rows: Vec<Vec<Value>>, fetch: Option<usize>) -> QueryResult {
    finish_keep(columns, rows, fetch).0
}

/// Igual a `finish`, devolvendo também a linha a mais (lida só para saber que há mais):
/// com cursor aberto ela é a primeira da próxima página.
fn finish_keep(columns: Vec<Column>, mut rows: Vec<Vec<Value>>, fetch: Option<usize>) -> (QueryResult, Option<Vec<Value>>) {
    let has_more = wants_more(rows.len(), fetch);
    let extra = if has_more { rows.pop() } else { None };
    (QueryResult { columns, rows, affected: None, has_more, elapsed_ms: 0, notices: Vec::new(), cursor: None }, extra)
}

fn decode_row(row: &Row) -> Vec<Value> {
    (0..row.len())
        .map(|i| match row.try_get::<_, Cell>(i) {
            Ok(c) => c.0,
            Err(e) => Value::Text(format!("[{}: {e}]", row.columns()[i].type_().name())),
        })
        .collect()
}

fn empty() -> std::iter::Empty<&'static dyn ToSql> {
    std::iter::empty()
}

async fn no_cols(c: &Client, stmt: &Statement, zero: bool) -> Result<QueryResult> {
    let n = c.execute_raw(stmt, empty()).await.map_err(pg_err)?;
    // `select;`/`select from t`: resultado sem colunas, não "1 linha afetada"
    Ok(QueryResult { affected: if zero { None } else { Some(n) }, ..Default::default() })
}

async fn read_all(c: &Client, stmt: &Statement, fetch: Option<usize>) -> Result<QueryResult> {
    let stream = c.query_raw(stmt, empty()).await.map_err(pg_err)?;
    pin_mut!(stream);
    let mut rows = Vec::new();
    while let Some(row) = stream.next().await {
        rows.push(decode_row(&row.map_err(pg_err)?));
        if wants_more(rows.len(), fetch) {
            break;
        }
    }
    Ok(finish(cols(stmt), rows, fetch))
}

/// Lê só fetch+1 linhas por um portal (Execute com limite): o servidor para ali.
/// `own`: sem transação do usuário, abre uma nossa. Com transação do usuário, o
/// BEGIN do tokio-postgres vira só um WARNING (25001) e o `Transaction` é esquecido,
/// para não mandar COMMIT/ROLLBACK no trabalho dele. Com mais linhas, devolve o
/// portal aberto (e a transação nossa continua aberta) para "buscar mais".
async fn portal(c: &mut Client, stmt: &Statement, fetch: usize, own: bool, ro: bool, notices: &Notices) -> Result<(QueryResult, Option<(Portal, Vec<Value>)>)> {
    let max = i32::try_from(fetch + 1).unwrap_or(i32::MAX);
    let tx = if own {
        let tx = c.build_transaction().read_only(ro).start().await.map_err(pg_err)?;
        tx.batch_execute(IDLE_GUARD).await.map_err(pg_err)?;
        tx
    } else {
        let tx = c.transaction().await.map_err(pg_err)?;
        take(notices);
        tx
    };
    let (portal, rows) = match portal_rows(&tx, stmt, max).await {
        Ok(x) => x,
        Err(e) => {
            // a nossa desfaz no drop; a do usuário fica como está
            if !own {
                std::mem::forget(tx);
            }
            return Err(e);
        }
    };
    let (r, extra) = finish_keep(cols(stmt), rows, Some(fetch));
    if let Some(extra) = extra {
        std::mem::forget(tx);
        return Ok((r, Some((portal, extra))));
    }
    drop(portal);
    if own {
        let got = take(notices);
        tx.commit().await.map_err(pg_err)?;
        take(notices);
        notices.lock().unwrap_or_else(|e| e.into_inner()).extend(got);
    } else {
        std::mem::forget(tx);
    }
    Ok((r, None))
}

async fn portal_rows(tx: &Transaction<'_>, stmt: &Statement, max: i32) -> Result<(Portal, Vec<Vec<Value>>)> {
    let portal = tx.bind(stmt, &[]).await.map_err(pg_err)?;
    let rows = tx.query_portal(&portal, max).await.map_err(pg_err)?;
    Ok((portal, rows.iter().map(decode_row).collect()))
}

/// Tipos que o driver não decodifica no formato binário (interval, money, inet,
/// ranges, compostos...): pede o texto do próprio servidor (protocolo simples).
async fn text_all(c: &Client, sql: &str, stmt: &Statement, fetch: Option<usize>) -> Result<QueryResult> {
    let types: Vec<Type> = stmt.columns().iter().map(|c| c.type_().clone()).collect();
    let stream = c.simple_query_raw(sql).await.map_err(pg_err)?;
    pin_mut!(stream);
    let mut rows = Vec::new();
    while let Some(m) = stream.next().await {
        if let SimpleQueryMessage::Row(r) = m.map_err(pg_err)? {
            rows.push((0..r.len()).map(|i| text_value(types.get(i), r.get(i))).collect());
            if wants_more(rows.len(), fetch) {
                break;
            }
        }
    }
    Ok(finish(cols(stmt), rows, fetch))
}

/// Igual a `text_all`, mas com cursor (DECLARE/FETCH fetch+1) para o servidor não
/// gerar o resto. Roda dentro de uma transação (nossa ou do usuário), protegido por
/// SAVEPOINT: se o DECLARE não aceitar a consulta (ex.: CTE que grava), desfaz só o
/// savepoint e devolve `None` para rodar sem cursor.
async fn text_cursor(c: &Client, sql: &str, stmt: &Statement, fetch: usize) -> Result<Option<(QueryResult, Option<Vec<Value>>)>> {
    c.batch_execute("SAVEPOINT dbviwear_sp").await.map_err(pg_err)?;
    if c.batch_execute(&format!("DECLARE dbviwear_cur NO SCROLL CURSOR FOR {sql}")).await.is_err() {
        c.batch_execute("ROLLBACK TO SAVEPOINT dbviwear_sp; RELEASE SAVEPOINT dbviwear_sp").await.map_err(pg_err)?;
        return Ok(None);
    }
    let msgs = c.simple_query(&format!("FETCH FORWARD {} FROM dbviwear_cur", fetch + 1)).await.map_err(pg_err)?;
    let types: Vec<Type> = stmt.columns().iter().map(|c| c.type_().clone()).collect();
    let rows = msgs
        .iter()
        .filter_map(|m| match m {
            SimpleQueryMessage::Row(r) => Some((0..r.len()).map(|i| text_value(types.get(i), r.get(i))).collect()),
            _ => None,
        })
        .collect();
    let (r, extra) = finish_keep(cols(stmt), rows, Some(fetch));
    // com mais linhas o cursor fica aberto para "buscar mais" (fecha no release)
    if extra.is_none() {
        c.batch_execute("CLOSE dbviwear_cur; RELEASE SAVEPOINT dbviwear_sp").await.map_err(pg_err)?;
    }
    Ok(Some((r, extra)))
}

/// Texto com várias instruções: roda tudo (protocolo simples, transação implícita
/// como no psql) e mostra o 1º conjunto de resultados; avisa se havia mais.
async fn multi(c: &Client, sql: &str, fetch: Option<usize>) -> Result<QueryResult> {
    let stream = c.simple_query_raw(sql).await.map_err(pg_err)?;
    pin_mut!(stream);
    let (mut sets, mut affected, mut in_first, mut has_rows) = (0usize, 0u64, false, false);
    let mut columns = Vec::new();
    let mut rows: Vec<Vec<Value>> = Vec::new();
    while let Some(m) = stream.next().await {
        match m.map_err(pg_err)? {
            SimpleQueryMessage::RowDescription(cs) => {
                sets += 1;
                in_first = sets == 1;
                has_rows = true;
                if in_first {
                    columns = cs.iter().map(|c| Column { name: c.name().to_string(), type_name: "text".into() }).collect();
                }
            }
            // as linhas além do limite são lidas e descartadas: as instruções seguintes
            // só rodam depois
            SimpleQueryMessage::Row(r) if in_first && !wants_more(rows.len(), fetch) => {
                rows.push((0..r.len()).map(|i| text_value(None, r.get(i))).collect());
            }
            SimpleQueryMessage::CommandComplete(n) => {
                if !has_rows {
                    affected += n;
                }
                (in_first, has_rows) = (false, false);
            }
            _ => {}
        }
    }
    if sets == 0 {
        return Ok(QueryResult { affected: Some(affected), ..Default::default() });
    }
    let mut r = finish(columns, rows, fetch);
    if sets > 1 {
        r.notices.push(format!("o texto devolveu {sets} conjuntos de resultados; só o primeiro aparece"));
    }
    Ok(r)
}

fn pg_err(e: tokio_postgres::Error) -> Error {
    if let Some(db) = e.as_db_error() {
        // 57014 serve para cancelamento e statement_timeout: só o pedido do usuário
        // vira "consulta cancelada"; o timeout segue como erro com a mensagem
        if *db.code() == SqlState::QUERY_CANCELED && !db.message().contains("statement timeout") {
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
        return if session_ended(db) { Error::ConnectionLost(s) } else { Error::Database(s) };
    }
    // erros de conexão: a causa raiz é mais útil que "error connecting to server"
    let mut s = e.to_string();
    let mut io = false;
    let mut src = e.source();
    while let Some(x) = src {
        s = format!("{s}: {x}");
        io |= x.is::<io::Error>();
        src = x.source();
    }
    // socket fechado/quebrado: a sessão acabou
    if e.is_closed() || io { Error::ConnectionLost(s) } else { Error::Database(s) }
}

/// O servidor encerrou a sessão: FATAL/PANIC (o backend sai depois de mandar; os 57P0x
/// de verdade, admin_shutdown/idle_session_timeout..., vêm sempre como FATAL).
/// Um 57P0x com severidade ERROR é `RAISE ... USING ERRCODE = '57P01'` de código do
/// usuário, e classe 08 com ERROR vem de FDW/dblink (conexão REMOTA): a nossa segue viva.
/// Sem severidade legível (servidor antigo), vale o código.
fn session_ended(db: &tokio_postgres::error::DbError) -> bool {
    use tokio_postgres::error::Severity;
    match db.parsed_severity() {
        Some(s) => matches!(s, Severity::Fatal | Severity::Panic),
        None => db.code().code().starts_with("57P0"),
    }
}

const SCHEMA_SQL: &str = "select nspname::text, null::text from pg_namespace \
     where nspname not like 'pg\\_toast%' and nspname not like 'pg\\_temp%' order by nspname";

// partições não aparecem como tabelas soltas (só a tabela particionada)
const REL_SQL: &str = "select c.relname::text, case when c.reltuples >= 0 then c.reltuples::bigint::text end \
     from pg_class c join pg_namespace n on n.oid = c.relnamespace \
     where n.nspname = $1 and c.relkind::text = any($2) and not c.relispartition order by 1";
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
        self.release().await?;
        let r = self.c()?.query_one("select version()", &[]).await.map_err(pg_err)?;
        Ok(r.get(0))
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(self.cancel.clone())
    }

    async fn execute(&mut self, sql: &str, fetch_size: Option<usize>) -> Result<QueryResult> {
        let cancel = self.cancel.clone();
        cancel.busy.store(true, Ordering::SeqCst);
        let _busy = Busy(&cancel.busy);
        self.release().await?;
        let r = self.run(sql, fetch_size.map(page_size)).await;
        self.dirty = r.is_err();
        r
    }

    async fn fetch_more(&mut self, cursor: u64, n: usize) -> Result<Option<QueryResult>> {
        let cancel = self.cancel.clone();
        cancel.busy.store(true, Ordering::SeqCst);
        let _busy = Busy(&cancel.busy);
        let r = self.more(cursor, page_size(n)).await;
        self.dirty = r.is_err();
        r
    }

    async fn close_cursor(&mut self, cursor: u64) -> Result<()> {
        if self.open.as_ref().is_some_and(|o| o.id == cursor) {
            if self.open.as_ref().is_some_and(|o| matches!(o.cur, PgCur::Done)) {
                self.open = None;
            } else {
                self.release().await?;
            }
        }
        Ok(())
    }

    /// Exato: vem do ReadyForQuery (`T`/`E` = transação aberta, mesmo abortada).
    async fn in_transaction(&mut self) -> Result<Option<bool>> {
        self.release().await?;
        Ok(Some(matches!(self.sync_state().await?, b'T' | b'E')))
    }

    async fn children(&mut self, parent: &ObjectPath) -> Result<Vec<DbObject>> {
        self.release().await?;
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
        self.release().await?;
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
                "select case c.relkind when 'm' then 'CREATE MATERIALIZED VIEW ' else 'CREATE OR REPLACE VIEW ' end \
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
        self.release().await?;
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
                charset: None,
                collation: None,
                generation_expr: None,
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
        let _ = self.release().await;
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

/// CREATE TABLE montado do catálogo: colunas (identity, gerada, COLLATE), constraints,
/// UNLOGGED, PARTITION BY / PARTITION OF ... FOR VALUES e índices avulsos.
const TABLE_DDL_SQL: &str = r#"
with t as (
  select c.oid, c.relkind, c.relpersistence, c.relispartition, c.relpartbound,
         quote_ident(n.nspname) || '.' || quote_ident(c.relname) as qname
  from pg_class c join pg_namespace n on n.oid = c.relnamespace
  where n.nspname = $1 and c.relname = $2
), cols as (
  select string_agg('    ' || quote_ident(a.attname) || ' ' || format_type(a.atttypid, a.atttypmod)
           || case when a.attcollation <> 0 and a.attcollation <> ty.typcollation then ' COLLATE '
                   || case when cn.nspname = 'pg_catalog' then '' else quote_ident(cn.nspname) || '.' end
                   || quote_ident(co.collname) else '' end
           || case when a.attgenerated = 's' then ' GENERATED ALWAYS AS (' || pg_get_expr(d.adbin, d.adrelid) || ') STORED'
                   else coalesce(' DEFAULT ' || pg_get_expr(d.adbin, d.adrelid), '') end
           || case a.attidentity when 'a' then ' GENERATED ALWAYS AS IDENTITY'
                                 when 'd' then ' GENERATED BY DEFAULT AS IDENTITY' else '' end
           || case when a.attnotnull then ' NOT NULL' else '' end, E',\n' order by a.attnum) as body
  from t join pg_attribute a on a.attrelid = t.oid and a.attnum > 0 and not a.attisdropped
  join pg_type ty on ty.oid = a.atttypid
  left join pg_collation co on co.oid = a.attcollation
  left join pg_namespace cn on cn.oid = co.collnamespace
  left join pg_attrdef d on d.adrelid = a.attrelid and d.adnum = a.attnum
), cons as (
  -- só as locais: as herdadas da tabela particionada vêm com a partição
  select string_agg('    CONSTRAINT ' || quote_ident(k.conname) || ' ' || pg_get_constraintdef(k.oid), E',\n'
           order by k.contype desc, k.conname) as body
  from t join pg_constraint k on k.conrelid = t.oid
  where k.contype in ('p', 'u', 'f', 'c', 'x') and k.conislocal and k.conparentid = 0
), idx as (
  select string_agg(pg_get_indexdef(x.indexrelid) || ';', E'\n' order by x.indexrelid) as body
  from t join pg_index x on x.indrelid = t.oid
  where not exists (select 1 from pg_constraint k where k.conindid = x.indexrelid and k.conrelid = t.oid)
    and not exists (select 1 from pg_inherits i where i.inhrelid = x.indexrelid)
)
select 'CREATE ' || case when t.relpersistence = 'u' then 'UNLOGGED ' else '' end || 'TABLE ' || t.qname
       || case when t.relispartition then
            ' PARTITION OF ' || (select quote_ident(pn.nspname) || '.' || quote_ident(pc.relname)
                                 from pg_inherits i join pg_class pc on pc.oid = i.inhparent
                                 join pg_namespace pn on pn.oid = pc.relnamespace where i.inhrelid = t.oid limit 1)
            || coalesce(E' (\n' || cons.body || E'\n)', '') || E'\n' || pg_get_expr(t.relpartbound, t.oid)
          else E' (\n' || concat_ws(E',\n', cols.body, cons.body) || E'\n)' end
       || case when t.relkind = 'p' then E'\nPARTITION BY ' || pg_get_partkeydef(t.oid) else '' end
       || ';' || coalesce(E'\n\n' || idx.body, '')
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

/// Aceita qualquer tipo do PostgreSQL e converte para [`Value`]. Nunca falha: uma
/// célula que não decodifica vira um marcador e o resto da linha segue.
struct Cell(Value);

type BoxErr = Box<dyn StdError + Sync + Send>;

impl<'a> FromSql<'a> for Cell {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> std::result::Result<Self, BoxErr> {
        Ok(Cell(decode(ty, raw).unwrap_or_else(|e| Value::Text(format!("[{}: {e}]", ty.name())))))
    }

    fn from_sql_null(_: &Type) -> std::result::Result<Self, BoxErr> {
        Ok(Cell(Value::Null))
    }

    fn accepts(_: &Type) -> bool {
        true
    }
}

fn base(mut ty: &Type) -> &Type {
    while let Kind::Domain(inner) = ty.kind() {
        ty = inner;
    }
    ty
}

/// Tipos que o driver decodifica do formato binário. Os demais (interval, money,
/// inet, bit, geométricos, tsvector, ranges, reg*, compostos...) vêm como o texto
/// do servidor (`text_all`/`text_cursor`), igual ao psql.
fn native(ty: &Type) -> bool {
    let ty = base(ty);
    match ty.kind() {
        Kind::Array(e) => !matches!(base(e).kind(), Kind::Array(_)) && native(e),
        Kind::Enum(_) => true,
        _ => {
            matches!(
                *ty,
                Type::BOOL
                    | Type::INT2
                    | Type::INT4
                    | Type::INT8
                    | Type::OID
                    | Type::FLOAT4
                    | Type::FLOAT8
                    | Type::NUMERIC
                    | Type::BYTEA
                    | Type::JSON
                    | Type::JSONB
                    | Type::UUID
                    | Type::DATE
                    | Type::TIME
                    | Type::TIMETZ
                    | Type::TIMESTAMP
                    | Type::TIMESTAMPTZ
            ) || is_textual(ty)
        }
    }
}

fn is_textual(ty: &Type) -> bool {
    matches!(*ty, Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::CHAR | Type::UNKNOWN | Type::XML)
        || matches!(ty.kind(), Kind::Enum(_))
        || ty.name() == "citext"
}

fn be_i32(raw: &[u8], at: usize) -> std::result::Result<i32, BoxErr> {
    let b = raw.get(at..at + 4).ok_or("valor truncado")?;
    Ok(i32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn be_i64(raw: &[u8], at: usize) -> std::result::Result<i64, BoxErr> {
    let b = raw.get(at..at + 8).ok_or("valor truncado")?;
    Ok(i64::from_be_bytes(b.try_into()?))
}

fn utf8(raw: &[u8]) -> String {
    String::from_utf8_lossy(raw).into_owned()
}

fn decode(ty: &Type, raw: &[u8]) -> std::result::Result<Value, BoxErr> {
    use Value::*;
    let ty = base(ty);
    if let Kind::Array(e) = ty.kind() {
        // int2vector/oidvector: como o servidor imprime (`1 2 3`), não `[0:2]={1,2,3}`
        if matches!(*ty, Type::INT2_VECTOR | Type::OID_VECTOR) {
            return Ok(Text(vector_text(e, raw)?));
        }
        return Ok(Text(array_text(e, raw)?));
    }
    Ok(match *ty {
        Type::BOOL => Bool(bool::from_sql(ty, raw)?),
        Type::INT2 => Int(i16::from_sql(ty, raw)? as i64),
        Type::INT4 => Int(i32::from_sql(ty, raw)? as i64),
        Type::INT8 => Int(i64::from_sql(ty, raw)?),
        Type::OID => Int(u32::from_sql(ty, raw)? as i64),
        // via texto do f32: 0.1::real chega como 0.1, não 0.10000000149011612
        Type::FLOAT4 => {
            let f = f32::from_sql(ty, raw)?;
            Float(f.to_string().parse::<f64>().unwrap_or(f as f64))
        }
        Type::FLOAT8 => Float(f64::from_sql(ty, raw)?),
        Type::NUMERIC => Text(numeric(raw)?),
        Type::BYTEA => Bytes(base64(raw)),
        // o texto exato do servidor: sem reordenar chaves nem arredondar números
        Type::JSON => Text(utf8(raw)),
        Type::JSONB => match raw.split_first() {
            Some((1, rest)) => Text(utf8(rest)),
            _ => return Err("jsonb: versão de formato desconhecida".into()),
        },
        Type::UUID => Text(uuid::Uuid::from_sql(ty, raw)?.to_string()),
        Type::DATE => Text(fmt_date(be_i32(raw, 0)?)),
        Type::TIME => Text(fmt_time(be_i64(raw, 0)?)),
        Type::TIMETZ => Text(format!("{}{}", fmt_time(be_i64(raw, 0)?), fmt_offset(-be_i32(raw, 8)?))),
        Type::TIMESTAMP => Text(fmt_ts(be_i64(raw, 0)?, "")),
        // em UTC, no formato do psql (`2026-12-04 12:05:26.271452+00`)
        Type::TIMESTAMPTZ => Text(fmt_ts(be_i64(raw, 0)?, "+00")),
        _ if is_textual(ty) => Text(utf8(raw)),
        // não deveria chegar aqui: fora de `native` a consulta vem em texto
        _ => Text(format!("[{}]", ty.name())),
    })
}

const DAY_US: i64 = 86_400_000_000;

/// Data civil (gregoriano proléptico) a partir de dias desde 2000-01-01, como o PG
/// imprime: ano com 4+ dígitos e " BC" antes do ano 1 (sem o limite do chrono).
fn ymd(days: i64) -> (String, bool) {
    let z = days + 10_957 + 719_468; // dias desde 0000-03-01
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    let (y, bc) = if y <= 0 { (1 - y, true) } else { (y, false) };
    (format!("{y:04}-{m:02}-{d:02}"), bc)
}

fn bc(b: bool) -> &'static str {
    if b { " BC" } else { "" }
}

fn fmt_date(d: i32) -> String {
    match d {
        i32::MAX => "infinity".into(),
        i32::MIN => "-infinity".into(),
        _ => {
            let (s, b) = ymd(d as i64);
            format!("{s}{}", bc(b))
        }
    }
}

/// HH:MM:SS[.ffffff sem zeros à direita]; 24:00:00 continua 24:00:00.
fn fmt_time(us: i64) -> String {
    let (s, f) = (us / 1_000_000, us % 1_000_000);
    let mut out = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    if f != 0 {
        out.push('.');
        out.push_str(format!("{f:06}").trim_end_matches('0'));
    }
    out
}

/// Deslocamento como o PG imprime: +03, -03:30, +05:30:15 (`east` em segundos a leste).
fn fmt_offset(east: i32) -> String {
    let a = east.unsigned_abs();
    let sign = if east >= 0 { '+' } else { '-' };
    let (h, m, s) = (a / 3600, a / 60 % 60, a % 60);
    match (m, s) {
        (0, 0) => format!("{sign}{h:02}"),
        (_, 0) => format!("{sign}{h:02}:{m:02}"),
        _ => format!("{sign}{h:02}:{m:02}:{s:02}"),
    }
}

fn fmt_ts(us: i64, tz: &str) -> String {
    match us {
        i64::MAX => "infinity".into(),
        i64::MIN => "-infinity".into(),
        _ => {
            let (d, b) = ymd(us.div_euclid(DAY_US));
            format!("{d} {}{tz}{}", fmt_time(us.rem_euclid(DAY_US)), bc(b))
        }
    }
}

/// float no texto do PG (float4out/float8out): dígitos mínimos, notação científica
/// fora de 1e-4..1e15 (1e6 no real), `NaN`, `Infinity`.
fn pg_float(f: f64, f4: bool) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0" } else { "0" }.into();
    }
    let s = if f4 { format!("{:e}", f as f32) } else { format!("{f:e}") };
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let exp: i32 = e.parse().unwrap_or(0);
    let (neg, m) = match m.strip_prefix('-') {
        Some(r) => ("-", r),
        None => ("", m),
    };
    let digits: String = m.chars().filter(|c| *c != '.').collect();
    let (nexp, len) = (exp + 1, digits.len() as i32);
    let body = if -4 < nexp && nexp <= if f4 { 6 } else { 15 } {
        if nexp <= 0 {
            format!("0.{}{digits}", "0".repeat((-nexp) as usize))
        } else if len <= nexp {
            format!("{digits}{}", "0".repeat((nexp - len) as usize))
        } else {
            format!("{}.{}", &digits[..nexp as usize], &digits[nexp as usize..])
        }
    } else {
        let mant = if len > 1 { format!("{}.{}", &digits[..1], &digits[1..]) } else { digits };
        format!("{mant}e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs())
    };
    format!("{neg}{body}")
}

/// Array binário -> texto de saída do PG: `{{1,2},{3,4}}`, `[0:1]={a,b}`, elementos
/// com aspas quando precisam (`{"com,virgula","x\"y",NULL}`).
fn array_text(elem: &Type, raw: &[u8]) -> std::result::Result<String, BoxErr> {
    let ndim = be_i32(raw, 0)?;
    if ndim <= 0 {
        return Ok("{}".into());
    }
    if ndim > 6 {
        return Err("array com dimensões demais".into());
    }
    let mut dims = Vec::new();
    for i in 0..ndim as usize {
        dims.push((be_i32(raw, 12 + i * 8)?, be_i32(raw, 16 + i * 8)?));
    }
    let mut out = String::new();
    if dims.iter().any(|&(_, lb)| lb != 1) {
        for &(len, lb) in &dims {
            out.push_str(&format!("[{lb}:{}]", lb as i64 + len as i64 - 1));
        }
        out.push('=');
    }
    let mut pos = 12 + dims.len() * 8;
    array_walk(&dims, elem, raw, &mut pos, &mut out)?;
    Ok(out)
}

/// int2vector/oidvector binário (array de 1 dimensão com limite 0) -> `1 2 3`.
fn vector_text(elem: &Type, raw: &[u8]) -> std::result::Result<String, BoxErr> {
    if be_i32(raw, 0)? <= 0 {
        return Ok(String::new());
    }
    let (len, mut pos) = (be_i32(raw, 12)?, 20usize);
    let mut out = Vec::new();
    for _ in 0..len {
        let n = be_i32(raw, pos)?;
        pos += 4;
        if n < 0 {
            out.push("NULL".to_string());
            continue;
        }
        let b = raw.get(pos..pos + n as usize).ok_or("vetor truncado")?;
        pos += n as usize;
        out.push(elem_text(elem, b)?);
    }
    Ok(out.join(" "))
}

fn array_walk(dims: &[(i32, i32)], elem: &Type, raw: &[u8], pos: &mut usize, out: &mut String) -> std::result::Result<(), BoxErr> {
    out.push('{');
    for i in 0..dims[0].0 {
        if i > 0 {
            out.push(',');
        }
        if dims.len() > 1 {
            array_walk(&dims[1..], elem, raw, pos, out)?;
            continue;
        }
        let n = be_i32(raw, *pos)?;
        *pos += 4;
        if n < 0 {
            out.push_str("NULL");
            continue;
        }
        let b = raw.get(*pos..*pos + n as usize).ok_or("array truncado")?;
        *pos += n as usize;
        out.push_str(&quote_elem(&elem_text(elem, b)?));
    }
    out.push('}');
    Ok(())
}

fn elem_text(elem: &Type, b: &[u8]) -> std::result::Result<String, BoxErr> {
    let ty = base(elem);
    Ok(match *ty {
        Type::BOOL => if bool::from_sql(ty, b)? { "t" } else { "f" }.into(),
        Type::FLOAT4 => pg_float(f32::from_sql(ty, b)? as f64, true),
        Type::FLOAT8 => pg_float(f64::from_sql(ty, b)?, false),
        Type::BYTEA => format!("\\x{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()),
        _ => display(&decode(ty, b)?),
    })
}

/// Aspas como no array_out do PG: vazio, NULL (texto), espaço, `,{}"\`.
fn quote_elem(s: &str) -> String {
    let needs = s.is_empty()
        || s.eq_ignore_ascii_case("null")
        || s.chars().any(|c| matches!(c, '"' | '\\' | '{' | '}' | ',' | ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c'));
    if !needs {
        return s.to_string();
    }
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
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

/// Célula do protocolo texto: números e booleanos voltam a ser números/booleanos;
/// bytea `\x..` vira bytes (base64, como no binário); o resto fica como o servidor
/// imprimiu.
fn text_value(ty: Option<&Type>, s: Option<&str>) -> Value {
    let Some(s) = s else { return Value::Null };
    let text = || Value::Text(s.to_string());
    let Some(ty) = ty.map(base) else { return text() };
    match *ty {
        Type::BOOL => Value::Bool(s == "t"),
        Type::INT2 | Type::INT4 | Type::INT8 | Type::OID => s.parse().map(Value::Int).unwrap_or_else(|_| text()),
        Type::FLOAT4 | Type::FLOAT8 => s.parse().map(Value::Float).unwrap_or_else(|_| text()),
        Type::BYTEA => match s.strip_prefix("\\x").map(unhex) {
            Some(Some(b)) => Value::Bytes(base64(&b)),
            _ => text(),
        },
        // o binário mostra em UTC (`+00`); o texto vem no TimeZone da sessão
        Type::TIMESTAMPTZ => tstz_utc(s).map(Value::Text).unwrap_or_else(text),
        _ => text(),
    }
}

/// Dias desde 2000-01-01 de uma data do calendário gregoriano proléptico (ano
/// astronômico: 1 BC = 0), inverso de [`ymd`].
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468 - 10_957
}

/// timestamptz no texto ISO do PG (`2024-01-02 10:00:00.5-03`, `-00:10:04`, ` BC`) ->
/// o mesmo instante em UTC, no formato do caminho binário. `None`: outro formato.
fn tstz_utc(s: &str) -> Option<String> {
    let (s, bc) = match s.strip_suffix(" BC") {
        Some(r) => (r, true),
        None => (s, false),
    };
    let (date, rest) = s.split_once(' ')?;
    let mut dp = date.splitn(3, '-');
    let (y, m, d): (i64, i64, i64) = (dp.next()?.parse().ok()?, dp.next()?.parse().ok()?, dp.next()?.parse().ok()?);
    let at = rest.find(['+', '-'])?;
    let (time, off) = rest.split_at(at);
    let mut tp = time.splitn(3, ':');
    let (hh, mi): (i64, i64) = (tp.next()?.parse().ok()?, tp.next()?.parse().ok()?);
    let secs = tp.next()?;
    let (sec, frac) = secs.split_once('.').unwrap_or((secs, ""));
    let sec: i64 = sec.parse().ok()?;
    if frac.len() > 6 || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let us_frac: i64 = if frac.is_empty() { 0 } else { format!("{frac:0<6}").parse().ok()? };
    let sign = if off.starts_with('-') { -1 } else { 1 };
    let mut op = off[1..].split(':');
    let mut east = 0i64;
    for mult in [3600, 60, 1] {
        if let Some(x) = op.next() {
            east += x.parse::<i64>().ok()? * mult;
        }
    }
    let y = if bc { 1 - y } else { y };
    let us = (days_from_civil(y, m, d) * 86_400 + hh * 3600 + mi * 60 + sec - sign * east) * 1_000_000 + us_frac;
    Some(fmt_ts(us, "+00"))
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    (0..s.len()).step_by(2).map(|i| s.get(i..i + 2).and_then(|h| u8::from_str_radix(h, 16).ok())).collect()
}

/// SQL em minúsculas, sem comentários (fora de aspas), espaços colapsados. Com
/// `strings = false` o conteúdo de '...' e $$...$$ some (fica '').
fn norm(sql: &str, strings: bool) -> String {
    let b: Vec<char> = sql.chars().collect();
    let mut out = String::new();
    let space = |out: &mut String| {
        if !out.ends_with(' ') {
            out.push(' ');
        }
    };
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == '-' && b.get(i + 1) == Some(&'-') {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            space(&mut out);
        } else if c == '/' && b.get(i + 1) == Some(&'*') {
            let mut depth = 0;
            while i < b.len() {
                if b[i] == '/' && b.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == '*' && b.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            space(&mut out);
        } else if c == '\'' || c == '"' {
            let esc = c == '\'' && i > 0 && matches!(b[i - 1], 'e' | 'E');
            let keep = strings || c == '"';
            out.push(c);
            i += 1;
            while i < b.len() {
                if esc && b[i] == '\\' {
                    if keep {
                        out.extend(b[i..(i + 2).min(b.len())].iter().flat_map(|c| c.to_lowercase()));
                    }
                    i += 2;
                    continue;
                }
                if b[i] == c {
                    if b.get(i + 1) == Some(&c) {
                        if keep {
                            out.push(c);
                            out.push(c);
                        }
                        i += 2;
                        continue;
                    }
                    break;
                }
                if keep {
                    out.extend(b[i].to_lowercase());
                }
                i += 1;
            }
            out.push(c);
            i += 1;
        } else if c == '$' && !b.get(i + 1).is_some_and(|d| d.is_ascii_digit()) {
            // $tag$ ... $tag$
            let mut j = i + 1;
            while j < b.len() && (b[j].is_alphanumeric() || b[j] == '_') {
                j += 1;
            }
            if b.get(j) != Some(&'$') {
                out.push(c);
                i += 1;
                continue;
            }
            let tag: String = b[i..=j].iter().collect();
            let rest: String = b[j + 1..].iter().collect();
            let (body, after) = match rest.find(&tag) {
                Some(k) => (&rest[..k], rest[..k].chars().count() + tag.chars().count()),
                None => (rest.as_str(), rest.chars().count()),
            };
            out.push('\'');
            if strings {
                out.push_str(&body.to_lowercase());
            }
            out.push('\'');
            i = j + 1 + after;
        } else if c.is_whitespace() {
            space(&mut out);
            i += 1;
        } else {
            out.extend(c.to_lowercase());
            i += 1;
        }
    }
    out.trim().to_string()
}

/// Primeira palavra-chave (ignora comentários, espaços e parênteses).
fn first_keyword(sql: &str) -> String {
    norm(sql, false).trim_start_matches(['(', ' ']).chars().take_while(|c| c.is_ascii_alphabetic()).collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_like_pg() {
        for (f, f4, s) in [
            (0.1, false, "0.1"), (1e15, false, "1e+15"), (1e14, false, "100000000000000"), (1.5e-5, false, "1.5e-05"),
            (0.0001, false, "0.0001"), (-2.5, false, "-2.5"), (1e6, true, "1e+06"), (100000.0, true, "100000"),
            (0.1f32 as f64, true, "0.1"), (f64::NAN, false, "NaN"), (f64::NEG_INFINITY, false, "-Infinity"),
            (123.456, false, "123.456"), (1e100, false, "1e+100"),
        ] {
            assert_eq!(pg_float(f, f4), s, "{f}");
        }
    }

    #[test]
    fn dates_like_pg() {
        assert_eq!(fmt_date(0), "2000-01-01");
        assert_eq!(fmt_date(-730_119 - 1), "0001-12-31 BC");
        assert_eq!(fmt_time(DAY_US), "24:00:00");
        assert_eq!(fmt_time(1_500_000), "00:00:01.5");
        assert_eq!(fmt_offset(-12_600), "-03:30");
        assert_eq!(fmt_ts(0, "+00"), "2000-01-01 00:00:00+00");
    }

    #[test]
    fn text_path_like_binary() {
        // timestamptz do caminho texto (TimeZone da sessão) -> UTC como o binário
        assert_eq!(tstz_utc("2024-01-02 10:00:00-03").as_deref(), Some("2024-01-02 13:00:00+00"));
        assert_eq!(tstz_utc("2024-01-01 01:30:00.25+05:30").as_deref(), Some("2023-12-31 20:00:00.25+00"));
        assert_eq!(tstz_utc("2000-01-01 00:00:00+00").as_deref(), Some("2000-01-01 00:00:00+00"));
        assert_eq!(tstz_utc("1900-01-01 00:00:00-03:06:28").as_deref(), Some("1900-01-01 03:06:28+00"));
        assert_eq!(tstz_utc("0044-03-15 12:00:00+00 BC").as_deref(), Some("0044-03-15 12:00:00+00 BC"));
        assert_eq!(tstz_utc("infinity"), None);
        assert_eq!(tstz_utc("02/01/2024 10:00:00 -03"), None);
        for d in [-800_000i64, -1, 0, 1, 59, 60, 365, 10_000, 3_000_000] {
            let (s, bc) = ymd(d);
            let mut p = s.splitn(3, '-');
            let (y, m, dd): (i64, i64, i64) = (p.next().unwrap().parse().unwrap(), p.next().unwrap().parse().unwrap(), p.next().unwrap().parse().unwrap());
            assert_eq!(days_from_civil(if bc { 1 - y } else { y }, m, dd), d);
        }
        // FOR UPDATE/SHARE: sem cursor aberto (K8)
        assert!(locks_rows("select * from t for update"));
        assert!(locks_rows("SELECT * FROM t\nFOR  NO KEY UPDATE SKIP LOCKED"));
        assert!(locks_rows("select * from t where id in (select id from u for share)"));
        assert!(locks_rows("select 1 from t for key share of t"));
        assert!(!locks_rows("select 'for update' as \"for update\" from t -- for update"));
        assert!(!locks_rows("select * from t"));
    }

    #[test]
    fn sql_norm() {
        assert_eq!(first_keyword("/* x */ -- y\n ( SELECT 1)"), "select");
        assert_eq!(norm("SET  Transaction /* a */ READ\n WRITE", false), "set transaction read write");
        assert_eq!(norm("select 'A b', $q$ X $q$, E'\\'' from t", false), "select '', '', e'' from t");
        assert!(ro_guard("set session characteristics as transaction read/**/write", "set").is_err());
        assert!(ro_guard("select set_config('default_transaction_read_only', 'off', false)", "select").is_err());
        assert!(ro_guard("select 1", "select").is_ok());
        assert!(ro_guard("show transaction_read_only", "show").is_ok());
        // C3/M1: U&, SET fora da lista, set_config montado, dblink
        assert!(ro_guard(r#"set U&"transaction\005fread\005fonly" = off"#, "set").is_err());
        assert!(ro_guard("set local default_transaction_read_only to off", "set").is_err());
        assert!(ro_guard("select set_config('default_' || 'transaction_read_only', 'off', false)", "select").is_err());
        assert!(ro_guard("select dblink_exec('dbname=x', 'delete from t')", "select").is_err());
        assert!(ro_guard("set search_path = public", "set").is_ok());
    }

    #[test]
    fn quoting() {
        assert_eq!(quote_elem("com,virgula"), "\"com,virgula\"");
        assert_eq!(quote_elem("x\"y"), "\"x\\\"y\"");
        assert_eq!(quote_elem("null"), "\"null\"");
        assert_eq!(quote_elem(""), "\"\"");
        assert_eq!(quote_elem("abc"), "abc");
    }
}
