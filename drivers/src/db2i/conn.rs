//! Conexão com o servidor de banco do IBM i (as-database): port mapper,
//! troca de sementes, "start server", atributos e execução de SQL.

use std::time::Duration;

use dbviwear_core::model::{Column, QueryResult, Value};
use dbviwear_core::{Error, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::ds::*;
use super::types::{Field, RowBlock, decode_lob, decode_row, locators, parse_format};
use super::auth;
use crate::common::wants_more;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// porta padrão do as-database sem TLS
pub const DEFAULT_PORT: u16 = 8471;
// TODO: TLS (as-database-s 9471, port mapper "as-database-s")

/// Nome do statement/cursor fixo: a sessão executa uma instrução por vez.
const RPB: u16 = 1;
/// Máximo lido de cada LOB pelo localizador (bytes); o resto é marcado como cortado.
const LOB_MAX: usize = 4 * 1024 * 1024;
const STMT_NAME: &str = "STMT0001";
const INTERFACE_LEVEL: &str = "1";
const CURSOR_NAME: &str = "CRSR0001";

// tipos de instrução do JDSQLStatement
const TYPE_UNDETERMINED: u16 = 0;
const TYPE_OTHER: u16 = 1;
const TYPE_SELECT: u16 = 2;
const TYPE_CALL: u16 = 3;
const TYPE_CONNECT: u16 = 6;

#[derive(Clone, Debug)]
pub struct Options {
    pub host: String,
    pub port: Option<u16>,
    pub user: String,
    pub password: String,
    /// naming=system (`LIB/ARQ`); senão SQL (`LIB.TABELA`)
    pub system_naming: bool,
    pub libraries: String,
}

pub fn db_err(msg: impl Into<String>) -> Error {
    Error::Database(msg.into())
}

/// Porta do as-database: fixa, ou perguntada ao port mapper (449), ou 8471.
/// Se o 449 nem responde (sem VPN/rota), falha já, sem esperar mais 15 s no 8471.
pub async fn resolve_port(host: &str, port: Option<u16>) -> Result<u16> {
    if let Some(p) = port {
        return Ok(p);
    }
    let ask = async {
        let mut s = TcpStream::connect((host, 449)).await?;
        s.write_all(b"as-database").await?;
        let mut r = [0u8; 5];
        s.read_exact(&mut r).await?;
        std::io::Result::Ok((r[0] == b'+').then(|| be32(&r, 1) as u16))
    };
    match tokio::time::timeout(Duration::from_secs(8), ask).await {
        Ok(Ok(Some(p))) if p != 0 => Ok(p),
        Err(_) => Err(Error::Unreachable { target: format!("{host}:449"), detail: "sem resposta em 8 s".into() }),
        Ok(Err(e)) if is_unreachable(&e) => Err(Error::Unreachable { target: format!("{host}:449"), detail: e.to_string() }),
        _ => Ok(DEFAULT_PORT),
    }
}

/// Erros de rede que significam "não alcança o servidor" (não "recusou").
fn is_unreachable(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::*;
    matches!(e.kind(), TimedOut | HostUnreachable | NetworkUnreachable | NetworkDown | AddrNotAvailable)
        || e.to_string().contains("failed to lookup")
}

/// Primeira palavra da instrução -> tipo nativo (JDSQLStatement).
pub fn statement_type(sql: &str) -> u16 {
    let mut s = sql.trim_start();
    loop {
        if let Some(r) = s.strip_prefix("--") {
            s = r.split_once('\n').map_or("", |x| x.1).trim_start();
        } else if let Some(r) = s.strip_prefix("/*") {
            s = r.split_once("*/").map_or("", |x| x.1).trim_start();
        } else if let Some(r) = s.strip_prefix('(') {
            s = r.trim_start();
        } else {
            break;
        }
    }
    let word: String = s.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().to_uppercase();
    match word.as_str() {
        "SELECT" | "WITH" | "VALUES" => TYPE_SELECT,
        "CALL" => TYPE_CALL,
        "SET" => TYPE_UNDETERMINED,
        "CONNECT" | "DISCONNECT" => TYPE_CONNECT,
        "RELEASE" if !sql.to_uppercase().contains("SAVEPOINT") => TYPE_CONNECT,
        _ => TYPE_OTHER,
    }
}

/// Lista de bibliotecas como no JDLibraryList: `C` para a primeira (biblioteca
/// atual), `L` para as demais; com `*LIBL`, as anteriores vão para o início (`F`).
/// Devolve também o schema padrão (primeira biblioteca, só em naming SQL).
pub fn library_list(list: &str, system_naming: bool) -> (Vec<(char, String)>, Option<String>) {
    let starts_with_comma = list.trim_start().starts_with(',');
    let tokens: Vec<String> = list
        .split([' ', ',', ':', ';'])
        .filter(|t| !t.is_empty())
        .map(|t| if t.starts_with('"') { t.to_string() } else { t.to_uppercase() })
        .collect();
    let libl = tokens.iter().position(|t| t == "*LIBL");
    let mut libs: Vec<(char, String)> = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        if Some(i) == libl {
            continue;
        }
        let ind = match libl {
            Some(p) if i < p => 'F',
            Some(_) => 'L',
            None if libs.is_empty() => 'C',
            None => 'L',
        };
        libs.push((ind, t.clone()));
    }
    let default = (!system_naming && !starts_with_comma).then(|| libs.first().map(|l| l.1.clone())).flatten();
    // as anteriores ao *LIBL entram na ordem inversa (cada uma vai para o início)
    if let Some(p) = libl.filter(|&p| p > 1) {
        libs[..p].reverse();
    }
    (libs, default)
}

/// Pedido de "set attributes", com os mesmos valores que o jt400 manda para
/// uma conexão V7R1+ (CCSID do cliente 13488 = SQL em UTF-16, datas ISO).
pub fn attributes_request(system_naming: bool, default_lib: Option<&str>, correlation: u32) -> Vec<u8> {
    let mut r = DbRequest::sql(FN_SET_ATTRIBUTES, 0, ORS_RETURN_DATA | ORS_SERVER_ATTRIBUTES)
        .short(0x3801, 13488) // CCSID do cliente
        .numeric_str(0x3802, "2924") // NLV (inglês)
        .fixed_str_padded(0x3803, 37, "V7R2M01   ") // nível funcional do cliente
        .byte(0x3805, 0xF0) // traduzir
        .short(0x3806, 1) // tamanho do pacote DRDA
        .byte(0x3824, 0xE8) // autocommit
        .short(0x380E, 0) // controle de compromisso *NONE
        .short(0x3807, 5) // data ISO
        .short(0x3809, 2) // hora ISO
        .short(0x380C, system_naming as u16)
        .short(0x3823, 0); // sem compressão
    if let Some(lib) = default_lib {
        r = r.var_str(0x380F, 37, lib);
    }
    r.short(0x3812, 1) // pode acrescentar instruções no pacote
        .byte(0x3821, 0xF2) // formatos super estendidos
        .int(0x3822, 32768) // LOBs até 32 KB vêm inline
        .short(0x3811, 1) // SELECT ambíguo = somente leitura
        .int(0x3825, 0xF200_0000) // suporte do cliente (V7R1+)
        .raw(0x3827, &[0, 31, 0, 31, 0, 0]) // precisão/escala decimal máx.
        .short(0x3830, 1) // persistência de localizadores
        .var_str(0x383C, 37, "JDBC")
        .var_str(0x383D, 37, "dbviwear")
        .var_str(0x383E, 37, INTERFACE_LEVEL)
        .finish(correlation)
}

pub struct Conn {
    io: TcpStream,
    corr: u32,
    pub attrs: ServerAttributes,
    pub password_level: u8,
    /// cursor de um SELECT com mais linhas, deixado aberto para "buscar mais"
    open: Option<OpenCursor>,
    /// fetch_more em curso: os pedidos dele não fecham o cursor
    keep: bool,
    last_cursor: u64,
}

/// Cursor aberto no servidor (RPB único: qualquer outro pedido o fecha antes).
struct OpenCursor {
    id: u64,
    fields: Vec<Field>,
    /// linhas já lidas além da página entregue
    extra: Vec<Vec<Value>>,
    /// o servidor já chegou ao fim (ou fechou): só sobra `extra`
    done: bool,
}

impl Conn {
    /// Conecta e deixa o job pronto para SQL. Devolve também um clone do socket,
    /// usado para derrubar a conexão se o cancelamento não for possível.
    pub async fn connect(o: &Options) -> Result<(Conn, std::net::TcpStream)> {
        let port = resolve_port(&o.host, o.port).await?;
        let target = format!("{}:{port}", o.host);
        let io = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((o.host.as_str(), port)))
            .await
            .map_err(|_| Error::Unreachable { target: target.clone(), detail: format!("sem resposta em {} s", CONNECT_TIMEOUT.as_secs()) })?
            .map_err(|e| Error::Unreachable { target: target.clone(), detail: e.to_string() })?;
        io.set_nodelay(true).ok();
        let std = io.into_std()?;
        let clone = std.try_clone()?;
        let io = TcpStream::from_std(std)?;
        let mut c = Conn { io, corr: 0, attrs: ServerAttributes::default(), password_level: 0, open: None, keep: false, last_cursor: 0 };
        c.handshake(o, rand::random::<[u8; 8]>()).await?;
        c.setup(o).await?;
        Ok((c, clone))
    }

    #[cfg(test)]
    pub async fn connect_with_seed(o: &Options, seed: [u8; 8]) -> Result<Conn> {
        let io = TcpStream::connect((o.host.as_str(), o.port.unwrap_or(DEFAULT_PORT))).await?;
        let mut c = Conn { io, corr: 0, attrs: ServerAttributes::default(), password_level: 0, open: None, keep: false, last_cursor: 0 };
        c.handshake(o, seed).await?;
        c.setup(o).await?;
        Ok(c)
    }

    /// Troca de sementes + start server (AS400ImplRemote.getConnection, sem o
    /// servidor de signon: o nível de senha vem na resposta da troca).
    async fn handshake(&mut self, o: &Options, client_seed: [u8; 8]) -> Result<()> {
        let uid = auth::user_ebcdic(&o.user).map_err(db_err)?;
        self.io.write_all(&xchg_seed(SERVER_SQL, &client_seed)).await?;
        let r = self.read_frame().await?;
        let rc = be32(&r, 20);
        if rc != 0 {
            return Err(db_err(security_error(rc)));
        }
        self.password_level = r[5];
        let server_seed: [u8; 8] = r.get(24..32).ok_or_else(|| db_err("resposta de sementes curta"))?.try_into().unwrap();
        let pw = auth::encrypt_password(self.password_level, &o.user, &o.password, &client_seed, &server_seed).map_err(db_err)?;
        self.io.write_all(&start_server(SERVER_SQL, &uid, &pw)).await?;
        let r = self.read_frame().await?;
        let rc = be32(&r, 20);
        if rc != 0 {
            return Err(db_err(security_error(rc)));
        }
        Ok(())
    }

    /// Atributos, lista de bibliotecas e o RPB do statement único.
    async fn setup(&mut self, o: &Options) -> Result<()> {
        let (libs, default) = library_list(&o.libraries, o.system_naming);
        self.corr += 1;
        let req = attributes_request(o.system_naming, default.as_deref(), self.corr);
        let r = self.round_trip(req).await?;
        // 7/301, 7/303 e 7/304 são avisos; o resto com código negativo é erro
        if r.error_class != 0 && r.return_code < 0 {
            return Err(self.error(&r, 0).await);
        }
        self.attrs = r.server_attributes().ok_or_else(|| db_err("o servidor não devolveu os atributos"))?;
        if self.attrs.ccsid == 0 || self.attrs.ccsid == 65535 {
            self.attrs.ccsid = 37;
        }
        if !libs.is_empty() {
            let req = DbRequest::new(SERVER_NDB, FN_ADD_LIBRARY_LIST, 0, ORS_RETURN_DATA).library_list(0x3813, self.attrs.ccsid, &libs);
            let r = self.request(req).await?;
            // 5/1301: biblioteca não encontrada na lista — só aviso
            if r.error_class != 0 && !(r.error_class == 5 && r.return_code == 1301) {
                return Err(self.error(&r, 0).await);
            }
        }
        let cv = self.attrs.ccsid;
        self.send(DbRequest::sql(FN_CREATE_RPB, RPB, 0).var_str(0x3806, cv, STMT_NAME).var_str(0x380B, cv, CURSOR_NAME)).await
    }

    /// Nível funcional do servidor (ex.: "V7R4M00014" -> 14).
    pub fn functional_level(&self) -> u32 {
        self.attrs.functional_level.get(6..).and_then(|s| s.trim().parse().ok()).unwrap_or(0)
    }

    pub fn version(&self) -> String {
        let v = self.attrs.vrm;
        format!("IBM i V{}R{}M{}", v >> 16, (v >> 8) & 0xFF, v & 0xFF)
    }

    async fn read_frame(&mut self) -> Result<Vec<u8>> {
        let mut h = [0u8; 20];
        self.io.read_exact(&mut h).await?;
        let len = be32(&h, 0) as usize;
        if !(20..=(256 << 20)).contains(&len) {
            return Err(db_err(format!("datastream com comprimento inválido: {len}")));
        }
        let mut d = vec![0u8; len];
        d[..20].copy_from_slice(&h);
        self.io.read_exact(&mut d[20..]).await?;
        Ok(d)
    }

    async fn round_trip(&mut self, bytes: Vec<u8>) -> Result<DbReply> {
        let corr = be32(&bytes, 12);
        self.io.write_all(&bytes).await?;
        loop {
            let r = DbReply::parse(self.read_frame().await?).map_err(db_err)?;
            // respostas de pedidos antigos (não deveria haver) são descartadas
            if r.correlation() == corr {
                return Ok(r);
            }
        }
    }

    /// Pedido com resposta.
    pub async fn request(&mut self, req: DbRequest) -> Result<DbReply> {
        self.release().await?;
        self.corr += 1;
        let bytes = req.finish(self.corr);
        self.round_trip(bytes).await
    }

    /// Pedido sem resposta (ORS sem RETURN_DATA).
    pub async fn send(&mut self, req: DbRequest) -> Result<()> {
        self.release().await?;
        self.corr += 1;
        self.io.write_all(&req.finish(self.corr)).await?;
        Ok(())
    }

    /// Monta o erro com a mensagem do servidor, pedida como no JDError.getReason.
    async fn error(&mut self, r: &DbReply, rpb: u16) -> Error {
        let cv = self.attrs.ccsid.max(1);
        let mut ca = r.sqlca(cv);
        let mut msg = None;
        let req = DbRequest::sql(FN_SEND_RESULTS_SET, rpb, ORS_RETURN_DATA | ORS_SQLCA | ORS_MESSAGE_ID | ORS_FIRST_LEVEL_TEXT);
        if let Ok(m) = self.request(req).await {
            if let (Some(id), Some(t)) = (m.message_id(), m.first_level_text()) {
                msg = Some(format!("[{}] {}", id.trim(), t.trim()));
            }
            if ca.is_none() {
                ca = m.sqlca(cv);
            }
        }
        let ca = ca.filter(|c| c.sqlcode != 0 || !c.sqlstate.trim_matches(['0', ' ', '\0']).is_empty());
        if ca.as_ref().is_some_and(|c| c.sqlcode == -952 || c.sqlstate == "57014") {
            return Error::Cancelled;
        }
        let mut s = msg.unwrap_or_else(|| {
            let detail = ca.as_ref().map(|c| c.errmc.trim().to_string()).filter(|m| !m.is_empty());
            format!("erro do servidor de banco: classe {}, código {}{}", r.error_class, r.return_code, detail.map_or(String::new(), |d| format!(": {d}")))
        });
        if let Some(c) = ca {
            s.push_str(&format!(" (SQLSTATE {}, SQLCODE {})", c.sqlstate, c.sqlcode));
        }
        Error::Database(s)
    }

    /// Erro se a resposta indicar falha (código negativo); avisos passam.
    async fn check(&mut self, r: &DbReply) -> Result<()> {
        if r.error_class != 0 && r.return_code < 0 { Err(self.error(r, RPB).await) } else { Ok(()) }
    }

    pub async fn execute(&mut self, sql: &str, fetch: Option<usize>) -> Result<QueryResult> {
        let ty = statement_type(sql);
        if ty != TYPE_SELECT && ty != TYPE_CALL {
            let req = DbRequest::sql(FN_EXECUTE_IMMEDIATE, RPB, ORS_RETURN_DATA | ORS_SQLCA | ORS_CURSOR_ATTRIBUTES)
                .long_str(0x3831, 13488, sql)
                .short(0x3812, ty)
                .byte(0x3809, 0xF0)
                .byte(0x3808, 0);
            let r = self.request(req).await?;
            self.check(&r).await?;
            let n = r.sqlca(self.attrs.ccsid).map_or(0, |c| c.errd[2].max(0) as u64);
            return Ok(QueryResult { affected: Some(n), ..Default::default() });
        }
        let req = DbRequest::sql(FN_PREPARE_DESCRIBE, RPB, ORS_RETURN_DATA | ORS_DATA_FORMAT | ORS_SQLCA)
            .long_str(0x3831, 13488, sql)
            .short(0x3812, ty)
            .byte(0x3808, 0);
        let r = self.request(req).await?;
        self.check(&r).await?;
        let fields = self.format(&r)?;
        if !fields.is_empty() {
            return self.read_cursor(fields, fetch, true).await;
        }
        let req = DbRequest::sql(FN_EXECUTE, RPB, ORS_RETURN_DATA | ORS_SQLCA | ORS_CURSOR_ATTRIBUTES).short(0x380D, 0).byte(0x3830, 0xE8);
        let r = self.request(req).await?;
        self.check(&r).await?;
        let ca = r.sqlca(self.attrs.ccsid).unwrap_or_default();
        if ty == TYPE_CALL && ca.errd[1] > 0 {
            // procedimento com result set: abre o primeiro (JDCursor.openDescribe)
            let req = DbRequest::sql(FN_OPEN_DESCRIBE, RPB, ORS_RETURN_DATA | ORS_DATA_FORMAT | ORS_SQLCA).byte(0x3809, 0x80).short(0x380D, 0);
            let r = self.request(req).await?;
            self.check(&r).await?;
            let fields = self.format(&r)?;
            return self.read_cursor(fields, fetch, false).await;
        }
        Ok(QueryResult { affected: Some(ca.errd[2].max(0) as u64), ..Default::default() })
    }

    fn format(&self, r: &DbReply) -> Result<Vec<Field>> {
        match r.param(0x3812) {
            Some(f) => parse_format(f).map_err(db_err),
            None if r.param(0x380C).is_some() || r.param(0x3805).is_some() => Err(db_err("formato de dados antigo (pré-V5R4) não suportado")),
            None => Ok(Vec::new()),
        }
    }

    /// Abre o cursor e lê até `fetch + 1` linhas. Com mais linhas, o cursor fica aberto
    /// para `fetch_more`; senão fecha.
    async fn read_cursor(&mut self, fields: Vec<Field>, fetch: Option<usize>, open: bool) -> Result<QueryResult> {
        let mut rows: Vec<Vec<Value>> = Vec::new();
        let (end, closed) = self.pull(&fields, &mut rows, fetch.map(|f| f.saturating_add(1)), open).await?;
        self.page(fields, rows, fetch, end, closed).await
    }

    /// Lê blocos do cursor até `limit` linhas (contando as que já estão em `rows`) ou o fim.
    /// Devolve (chegou ao fim, servidor já fechou o cursor).
    async fn pull(&mut self, fields: &[Field], rows: &mut Vec<Vec<Value>>, limit: Option<usize>, open: bool) -> Result<(bool, bool)> {
        let row_len = fields.iter().map(|f| f.length as usize).sum::<usize>().max(1);
        let max_block = ((512 * 1024) / row_len).clamp(1, 32767);
        let block = |have: usize| limit.map_or(max_block, |l| l.saturating_sub(have).clamp(1, max_block)) as u32;
        let mut first = open;
        let mut closed = false;
        loop {
            if !first && limit.is_some_and(|l| rows.len() >= l) {
                return Ok((false, closed));
            }
            let req = if first {
                DbRequest::sql(FN_OPEN_DESCRIBE_FETCH, RPB, ORS_RETURN_DATA | ORS_SQLCA | ORS_CURSOR_ATTRIBUTES | ORS_RESULT_DATA)
                    .byte(0x3809, 0x80)
                    .int(0x380C, block(0))
                    .short(0x380D, 0)
                    .byte(0x3830, 0xE8)
            } else {
                DbRequest::sql(FN_FETCH, RPB, ORS_RETURN_DATA | ORS_RESULT_DATA).short(0x380E, 0).int(0x380C, block(rows.len()))
            };
            let r = self.request(req).await?;
            let (class, rc) = (r.error_class, r.return_code);
            if class != 0 && rc < 0 {
                let e = self.error(&r, RPB).await;
                // fecha mesmo se o open falhou: sem resposta, é inofensivo
                self.close_cursor().await?;
                return Err(e);
            }
            first = false;
            let mut end = (class == 1 && rc == 100) || (class == 2 && (rc == 700 || rc == 701));
            closed |= class == 2 && rc == 700;
            let mut locs = Vec::new();
            match r.param(0x380E) {
                Some(d) => {
                    let rb = RowBlock::parse(d).map_err(db_err)?;
                    for i in 0..rb.rows {
                        locs.extend(locators(fields, &rb, i).into_iter().map(|(c, h)| (rows.len(), c, h)));
                        rows.push(decode_row(fields, &rb, i));
                    }
                    if rb.rows == 0 {
                        end = true;
                    }
                }
                None => end = true,
            }
            // LOB maior que o limite inline (32 KB): vem só o localizador; busca o conteúdo
            // agora, com o cursor ainda aberto
            for (row, col, handle) in locs {
                let f = &fields[col];
                let unit = if f.base_type() == 968 { 2 } else { 1 };
                let req = retrieve_lob_request(RPB, handle, (LOB_MAX / unit) as u32, col as u32 + 1);
                let r = self.request(req).await?;
                if r.error_class != 0 && r.return_code < 0 {
                    // localizador inválido (cursor já fechado pelo servidor...): fica "[LOB]"
                    break;
                }
                if let Some((cc, b, total)) = r.lob_data(unit) {
                    rows[row][col] = decode_lob(f, cc, b, total);
                }
            }
            if end {
                return Ok((true, closed));
            }
        }
    }

    /// Entrega até `fetch` linhas; com mais linhas o resto fica guardado e o cursor aberto.
    async fn page(&mut self, fields: Vec<Field>, mut rows: Vec<Vec<Value>>, fetch: Option<usize>, end: bool, closed: bool) -> Result<QueryResult> {
        if end && !closed {
            self.close_cursor().await?;
        }
        let has_more = wants_more(rows.len(), fetch);
        let columns = fields.iter().map(|f| Column { name: f.name.clone(), type_name: f.type_name() }).collect();
        let mut cursor = None;
        match fetch {
            Some(f) if has_more => {
                let extra = rows.split_off(f);
                self.last_cursor += 1;
                cursor = Some(self.last_cursor);
                self.open = Some(OpenCursor { id: self.last_cursor, fields, extra, done: end || closed });
            }
            _ if !end && !closed => self.close_cursor().await?,
            _ => {}
        }
        Ok(QueryResult { columns, rows, affected: None, has_more, elapsed_ms: 0, notices: Vec::new(), cursor })
    }

    /// Próximas `n` linhas do cursor `id`, sem refazer a consulta. `None`: o cursor
    /// já foi fechado por outro pedido nesta conexão.
    pub async fn fetch_more(&mut self, id: u64, n: usize) -> Result<Option<QueryResult>> {
        if !self.open.as_ref().is_some_and(|o| o.id == id) {
            return Ok(None);
        }
        let OpenCursor { fields, extra: mut rows, done, .. } = self.open.take().expect("conferido acima");
        let (mut end, mut closed) = (done, done);
        if !done {
            self.keep = true;
            let r = self.pull(&fields, &mut rows, Some(n.saturating_add(1)), false).await;
            self.keep = false;
            (end, closed) = r?;
        }
        self.page(fields, rows, Some(n), end, closed).await.map(Some)
    }

    /// Fecha o cursor `id` se ainda for o aberto (tempo sem "buscar mais").
    pub async fn close_open(&mut self, id: u64) -> Result<()> {
        if self.open.as_ref().is_some_and(|o| o.id == id) {
            self.release().await?;
        }
        Ok(())
    }

    /// Antes de qualquer outro pedido: fecha o cursor guardado (o RPB é um só).
    async fn release(&mut self) -> Result<()> {
        if self.keep {
            return Ok(());
        }
        if let Some(o) = self.open.take()
            && !o.done
        {
            self.corr += 1;
            let b = DbRequest::sql(FN_CLOSE, RPB, 0).byte(0x3810, 0xF1).finish(self.corr);
            self.io.write_all(&b).await?;
        }
        Ok(())
    }

    async fn close_cursor(&mut self) -> Result<()> {
        self.send(DbRequest::sql(FN_CLOSE, RPB, 0).byte(0x3810, 0xF1)).await
    }

    /// Pede ao servidor que cancele a instrução em execução no job indicado
    /// (AS400JDBCConnectionImpl.cancel, feito numa segunda conexão).
    /// Abre uma transação: autocommit desligado e controle de compromisso *CHG.
    pub async fn begin(&mut self) -> Result<()> {
        let r = self.request(autocommit_request(false)).await?;
        if r.error_class != 0 && r.return_code < 0 {
            return Err(self.error(&r, 0).await);
        }
        Ok(())
    }

    /// COMMIT (ou ROLLBACK) e volta ao autocommit *NONE.
    pub async fn end(&mut self, commit: bool) -> Result<()> {
        let req = if commit {
            DbRequest::sql(FN_COMMIT, 0, ORS_RETURN_DATA | ORS_SQLCA).byte(0x380F, 1)
        } else {
            DbRequest::sql(FN_ROLLBACK, 0, ORS_RETURN_DATA).byte(0x380F, 1)
        };
        let r = self.request(req).await?;
        let res = if r.error_class != 0 && r.return_code < 0 { Err(self.error(&r, 0).await) } else { Ok(()) };
        // volta ao modo normal mesmo se o commit falhou
        let back = self.request(autocommit_request(true)).await;
        res?;
        let b = back?;
        if b.error_class != 0 && b.return_code < 0 {
            return Err(self.error(&b, 0).await);
        }
        Ok(())
    }

    pub async fn cancel_job(&mut self, job_id: &str) -> Result<()> {
        let req = DbRequest::sql(FN_CANCEL, 0, ORS_RETURN_DATA).var_str(0x3826, self.attrs.ccsid, job_id);
        let r = self.request(req).await?;
        if r.error_class != 0 {
            return Err(self.error(&r, 0).await);
        }
        Ok(())
    }

    /// Libera o statement e fecha o socket.
    pub async fn close(&mut self) -> Result<()> {
        let _ = self.send(DbRequest::sql(FN_DELETE_RPB, RPB, 0)).await;
        let _ = self.io.shutdown().await;
        Ok(())
    }

    /// Consulta interna (navegador/DDL): todas as linhas.
    pub async fn rows(&mut self, sql: &str) -> Result<Vec<Vec<Value>>> {
        Ok(self.execute(sql, None).await?.rows)
    }
}
