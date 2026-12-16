//! Datastreams dos host servers: cabeçalho de 20 bytes, pedidos/respostas do
//! servidor de banco (DBBaseRequestDS / DBBaseReplyDS do jt400).

use super::ccsid;

pub const SERVER_SQL: u16 = 0xE004;
pub const SERVER_NDB: u16 = 0xE005;

// bitmap de resultados (ORS)
pub const ORS_RETURN_DATA: u32 = 0x8000_0000;
pub const ORS_MESSAGE_ID: u32 = 0x4000_0000;
pub const ORS_FIRST_LEVEL_TEXT: u32 = 0x2000_0000;
pub const ORS_DATA_FORMAT: u32 = 0x0800_0000;
pub const ORS_RESULT_DATA: u32 = 0x0400_0000;
pub const ORS_SQLCA: u32 = 0x0200_0000;
pub const ORS_SERVER_ATTRIBUTES: u32 = 0x0100_0000;
pub const ORS_CURSOR_ATTRIBUTES: u32 = 0x0000_8000;

// funções (DBSQLRequestDS, DBSQLAttributesDS, DBSQLRPBDS, DBSQLResultSetDS, DBNativeDatabaseRequestDS)
pub const FN_PREPARE_DESCRIBE: u16 = 0x1803;
pub const FN_OPEN_DESCRIBE: u16 = 0x1804;
pub const FN_EXECUTE: u16 = 0x1805;
pub const FN_EXECUTE_IMMEDIATE: u16 = 0x1806;
pub const FN_CLOSE: u16 = 0x180A;
pub const FN_FETCH: u16 = 0x180B;
pub const FN_OPEN_DESCRIBE_FETCH: u16 = 0x180E;
pub const FN_CANCEL: u16 = 0x1818;
pub const FN_SET_ATTRIBUTES: u16 = 0x1F80;
pub const FN_COMMIT: u16 = 0x1807;
pub const FN_ROLLBACK: u16 = 0x1808;
pub const FN_SEND_RESULTS_SET: u16 = 0x1F00;
pub const FN_CREATE_RPB: u16 = 0x1D00;
pub const FN_DELETE_RPB: u16 = 0x1D02;
pub const FN_ADD_LIBRARY_LIST: u16 = 0x180C;
pub const FN_RETRIEVE_LOB_DATA: u16 = 0x1816;

/// Conteúdo de um LOB pelo localizador (JDLobLocator.retrieveData): sem compressão, com o
/// comprimento atual na resposta. `column` é 1-based.
pub fn retrieve_lob_request(rpb: u16, handle: u32, size: u32, column: u32) -> DbRequest {
    DbRequest::sql(FN_RETRIEVE_LOB_DATA, rpb, ORS_RETURN_DATA | ORS_RESULT_DATA)
        .int(0x3818, handle)
        .int(0x3819, size)
        .int(0x381A, 0)
        .byte(0x381B, 0xF0)
        .byte(0x3821, 0xF1)
        .int(0x3828, column)
}

/// Pedido do servidor de banco: cabeçalho (20) + template (20) + parâmetros LL/CP.
pub struct DbRequest {
    buf: Vec<u8>,
    params: u16,
}

impl DbRequest {
    pub fn new(server: u16, function: u16, rpb: u16, ors: u32) -> Self {
        let mut buf = vec![0u8; 40];
        buf[6..8].copy_from_slice(&server.to_be_bytes());
        buf[16..18].copy_from_slice(&20u16.to_be_bytes()); // template
        buf[18..20].copy_from_slice(&function.to_be_bytes());
        buf[20..24].copy_from_slice(&ors.to_be_bytes());
        buf[28..30].copy_from_slice(&rpb.to_be_bytes()); // ORS de retorno
        buf[30..32].copy_from_slice(&rpb.to_be_bytes()); // ORS de preenchimento
        buf[34..36].copy_from_slice(&rpb.to_be_bytes()); // RPB
        Self { buf, params: 0 }
    }

    pub fn sql(function: u16, rpb: u16, ors: u32) -> Self {
        Self::new(SERVER_SQL, function, rpb, ors)
    }

    fn param(mut self, cp: u16, data: &[u8]) -> Self {
        self.buf.extend_from_slice(&(data.len() as u32 + 6).to_be_bytes());
        self.buf.extend_from_slice(&cp.to_be_bytes());
        self.buf.extend_from_slice(data);
        self.params += 1;
        self
    }

    pub fn byte(self, cp: u16, v: u8) -> Self {
        self.param(cp, &[v])
    }
    pub fn short(self, cp: u16, v: u16) -> Self {
        self.param(cp, &v.to_be_bytes())
    }
    pub fn int(self, cp: u16, v: u32) -> Self {
        self.param(cp, &v.to_be_bytes())
    }
    pub fn raw(self, cp: u16, v: &[u8]) -> Self {
        self.param(cp, v)
    }

    /// CCSID + SL(2) + texto.
    pub fn var_str(self, cp: u16, ccsid: u16, s: &str) -> Self {
        let b = ccsid::encode(ccsid, s);
        let mut d = ccsid.to_be_bytes().to_vec();
        d.extend_from_slice(&(b.len() as u16).to_be_bytes());
        d.extend_from_slice(&b);
        self.param(cp, &d)
    }

    /// CCSID + SL(4) + texto (texto estendido da instrução, V5R4+).
    pub fn long_str(self, cp: u16, ccsid: u16, s: &str) -> Self {
        let b = ccsid::encode(ccsid, s);
        let mut d = ccsid.to_be_bytes().to_vec();
        d.extend_from_slice(&(b.len() as u32).to_be_bytes());
        d.extend_from_slice(&b);
        self.param(cp, &d)
    }

    /// Texto fixo convertido; o jt400 reserva 2 bytes a mais que ficam zerados.
    pub fn fixed_str_padded(self, cp: u16, ccsid: u16, s: &str) -> Self {
        let mut d = ccsid.to_be_bytes().to_vec();
        d.extend_from_slice(&ccsid::encode(ccsid, s));
        d.extend_from_slice(&[0, 0]);
        self.param(cp, &d)
    }

    /// Texto só de dígitos/brancos, CCSID 37 sem tabela (addParameter(int, String)).
    pub fn numeric_str(self, cp: u16, s: &str) -> Self {
        let mut d = 37u16.to_be_bytes().to_vec();
        d.extend(s.bytes().map(|c| if c == b' ' { 0x40 } else { c | 0xF0 }));
        self.param(cp, &d)
    }

    /// Lista de bibliotecas: CCSID, quantidade e (indicador, SL, nome) por biblioteca.
    pub fn library_list(self, cp: u16, ccsid: u16, libs: &[(char, String)]) -> Self {
        let mut d = ccsid.to_be_bytes().to_vec();
        d.extend_from_slice(&(libs.len() as u16).to_be_bytes());
        for (ind, name) in libs {
            d.extend_from_slice(&ccsid::encode(ccsid, &ind.to_string()));
            let n = ccsid::encode(ccsid, name);
            d.extend_from_slice(&(n.len() as u16).to_be_bytes());
            d.extend_from_slice(&n);
        }
        self.param(cp, &d)
    }

    /// Fecha o pedido: comprimento, número de parâmetros e correlação.
    pub fn finish(mut self, correlation: u32) -> Vec<u8> {
        let len = self.buf.len() as u32;
        self.buf[0..4].copy_from_slice(&len.to_be_bytes());
        self.buf[12..16].copy_from_slice(&correlation.to_be_bytes());
        self.buf[38..40].copy_from_slice(&self.params.to_be_bytes());
        self.buf
    }
}

/// "Exchange random seeds" (AS400XChgRandSeedDS): pede também o nível de senha.
pub fn xchg_seed(server: u16, client_seed: &[u8; 8]) -> Vec<u8> {
    let mut d = vec![0u8; 28];
    d[0..4].copy_from_slice(&28u32.to_be_bytes());
    d[4] = 0x03; // suporta SHA-1 e nível 4
    d[6..8].copy_from_slice(&server.to_be_bytes());
    d[16..18].copy_from_slice(&8u16.to_be_bytes());
    d[18..20].copy_from_slice(&0x7001u16.to_be_bytes());
    d[20..28].copy_from_slice(client_seed);
    d
}

/// "Start server" (AS400StrSvrDS) com usuário e senha cifrada.
pub fn start_server(server: u16, user: &[u8; 10], password: &[u8]) -> Vec<u8> {
    let len = 44 + password.len();
    let mut d = vec![0u8; len];
    d[0..4].copy_from_slice(&(len as u32).to_be_bytes());
    d[4] = 0x02; // devolve dados do job
    d[6..8].copy_from_slice(&server.to_be_bytes());
    d[16..18].copy_from_slice(&2u16.to_be_bytes());
    d[18..20].copy_from_slice(&0x7002u16.to_be_bytes());
    d[20] = match password.len() {
        8 => 0x01,
        20 => 0x03,
        _ => 0x07,
    };
    d[21] = 0x01; // quer resposta
    d[22..26].copy_from_slice(&(6 + password.len() as u32).to_be_bytes());
    d[26..28].copy_from_slice(&0x1105u16.to_be_bytes());
    d[28..28 + password.len()].copy_from_slice(password);
    let o = 28 + password.len();
    d[o..o + 4].copy_from_slice(&16u32.to_be_bytes());
    d[o + 4..o + 6].copy_from_slice(&0x1104u16.to_be_bytes());
    d[o + 6..o + 16].copy_from_slice(user);
    d
}

pub fn be16(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |x| u16::from_be_bytes([x[0], x[1]]))
}

pub fn be32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |x| u32::from_be_bytes([x[0], x[1], x[2], x[3]]))
}

/// Mensagem de erro do servidor de segurança (returnSecurityException do jt400).
/// Liga/desliga o autocommit como o jt400 (setAutoCommit com "new auto commit support"):
/// desligado = controle de compromisso *CHG (precisa de journal nas tabelas alteradas);
/// ligado = *NONE, o modo normal da sessão.
pub fn autocommit_request(on: bool) -> DbRequest {
    DbRequest::sql(FN_SET_ATTRIBUTES, 0, ORS_RETURN_DATA | ORS_SERVER_ATTRIBUTES)
        .byte(0x3824, if on { 0xE8 } else { 0xD5 })
        .short(0x380E, if on { 0 } else { 2 })
}

pub fn security_error(rc: u32) -> String {
    let what = match rc {
        0x0002_0001 => "usuário desconhecido",
        0x0002_0002 => "usuário desabilitado",
        0x0002_0003 => "usuário não confere",
        0x0003_0001..=0x0003_000B => "senha incorreta",
        0x0003_000C => "senha incorreta; o usuário será desabilitado na próxima tentativa",
        0x0003_000D => "senha expirada",
        0x0003_000E => "senha anterior à V2R2 (precisa ser trocada)",
        0x0003_0010 => "o usuário tem senha *NONE",
        0x0001_0001..=0x0001_FFFF => "pedido de autenticação inválido",
        0x0004_0000..=0x0004_FFFF => "erro geral de segurança no servidor",
        _ => "falha de autenticação",
    };
    format!("IBM i: {what} (código 0x{rc:08X})")
}

/// SQLCA (136 bytes, layout de DBReplySQLCA).
#[derive(Debug, Clone, Default)]
pub struct Sqlca {
    pub sqlcode: i32,
    pub sqlstate: String,
    pub errmc: String,
    pub errd: [i32; 6],
}

impl Sqlca {
    fn parse(b: &[u8], conv: u16) -> Option<Self> {
        if b.len() < 136 {
            return None;
        }
        let errml = (be16(b, 16) as usize).min(70);
        let mut errd = [0i32; 6];
        for (i, e) in errd.iter_mut().enumerate() {
            *e = be32(b, 96 + i * 4) as i32;
        }
        Some(Self {
            sqlcode: be32(b, 12) as i32,
            sqlstate: ccsid::decode(conv, &b[131..136]),
            errmc: ccsid::decode(conv, &b[18..18 + errml]),
            errd,
        })
    }
}

/// Atributos do servidor devolvidos pelo "set attributes" (DBReplyServerAttributes).
#[derive(Debug, Clone, Default)]
pub struct ServerAttributes {
    pub vrm: u32,
    pub ccsid: u16,
    pub functional_level: String,
    pub job_id: String,
}

/// Resposta do servidor de banco já separada em parâmetros.
#[derive(Debug, Default)]
pub struct DbReply {
    pub data: Vec<u8>,
    pub error_class: u16,
    pub return_code: i32,
    /// (code point, início dos dados, fim) — os dados começam após LL/CP
    params: Vec<(u16, usize, usize)>,
}

impl DbReply {
    pub fn parse(data: Vec<u8>) -> Result<Self, String> {
        if data.len() < 40 {
            return Err("resposta do servidor de banco curta demais".into());
        }
        if be32(&data, 24) & 0x8000_0000 != 0 {
            return Err("resposta comprimida (RLE) não suportada".into());
        }
        let mut params = Vec::new();
        let mut o = 40;
        while o + 6 <= data.len() {
            let ll = be32(&data, o) as usize;
            if ll < 6 || o + ll > data.len() {
                return Err(format!("parâmetro inválido na resposta (LL={ll})"));
            }
            params.push((be16(&data, o + 4), o + 6, o + ll));
            o += ll;
        }
        Ok(Self { error_class: be16(&data, 34), return_code: be32(&data, 36) as i32, data, params })
    }

    pub fn correlation(&self) -> u32 {
        be32(&self.data, 12)
    }

    pub fn param(&self, cp: u16) -> Option<&[u8]> {
        self.params.iter().find(|p| p.0 == cp).map(|&(_, s, e)| &self.data[s..e]).filter(|d| !d.is_empty())
    }

    /// Deslocamento absoluto dos dados do parâmetro.
    #[cfg(test)]
    pub fn param_offset(&self, cp: u16) -> Option<(usize, usize)> {
        self.params.iter().find(|p| p.0 == cp && p.2 > p.1).map(|&(_, s, e)| (s, e))
    }

    /// Dados do LOB (0x380F: CCSID, comprimento, bytes) e comprimento total (0x3810), como
    /// o DBBaseReplyDS. O comprimento vem em caracteres no DBCLOB (`unit` = 2).
    pub fn lob_data(&self, unit: usize) -> Option<(u16, &[u8], u64)> {
        let d = self.param(0x380F)?;
        if d.len() < 6 {
            return None;
        }
        let n = (be32(d, 2) as usize).saturating_mul(unit).min(d.len() - 6);
        let total = match self.param(0x3810) {
            Some(t) if t.len() >= 10 && be16(t, 0) == 8 => u64::from_be_bytes(t[2..10].try_into().unwrap_or([0; 8])),
            Some(t) if t.len() >= 6 && be16(t, 0) == 4 => be32(t, 2) as u64,
            _ => (n / unit) as u64,
        };
        Some((be16(d, 0), &d[6..6 + n], total))
    }

    pub fn sqlca(&self, conv: u16) -> Option<Sqlca> {
        Sqlca::parse(self.param(0x3807)?, conv)
    }

    pub fn message_id(&self) -> Option<String> {
        let p = self.param(0x3801)?;
        (p.len() > 2).then(|| ccsid::decode(be16(p, 0), &p[2..]))
    }

    pub fn first_level_text(&self) -> Option<String> {
        let p = self.param(0x3802)?;
        (p.len() > 4).then(|| ccsid::decode(be16(p, 0), &p[4..]))
    }

    pub fn server_attributes(&self) -> Option<ServerAttributes> {
        let p = self.param(0x3804)?;
        // o jt400 lê a partir de LL+8: pula o CCSID de 2 bytes
        let a = p.get(2..)?;
        if a.len() < 114 {
            return None;
        }
        let ccsid = be16(a, 19);
        let vrm = ((a[51] as u32 & 0x0F) << 16) | ((a[53] as u32 & 0x0F) << 8) | (a[55] as u32 & 0x0F);
        Some(ServerAttributes {
            vrm,
            ccsid,
            functional_level: ccsid::decode(ccsid, &a[50..60]),
            job_id: ccsid::decode(ccsid, &a[88..114]),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::vectors::{PASSWORDS, REPLY_ATTRS, REPLY_ATTRS_PARSED, REPLY_ERROR, REPLY_ERROR_PARSED, REQUESTS};
    use super::*;
    use crate::db2i::auth;

    pub fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    pub fn req(name: &str) -> Vec<u8> {
        unhex(REQUESTS.iter().find(|r| r.0 == name).unwrap_or_else(|| panic!("{name}")).1)
    }

    const CS: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
    const SS: [u8; 8] = [0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6, 0x07, 0x18];

    #[test]
    fn handshake_requests_match_jt400() {
        let _ = PASSWORDS;
        assert_eq!(xchg_seed(SERVER_SQL, &CS), req("xchg_seed"));
        let uid = auth::user_ebcdic("gabriel").unwrap();
        for lvl in [0u8, 2, 4] {
            let pw = auth::encrypt_password(lvl, "gabriel", "Secret1", &CS, &SS).unwrap();
            assert_eq!(start_server(SERVER_SQL, &uid, &pw), req(&format!("start_server_{lvl}")), "nível {lvl}");
        }
    }

    #[test]
    fn db_requests_match_jt400() {
        let lib = DbRequest::new(SERVER_NDB, FN_ADD_LIBRARY_LIST, 0, ORS_RETURN_DATA)
            .library_list(0x3813, 284, &[('C', "MYLIB".into()), ('L', "ÑLIB#".into())])
            .finish(2);
        assert_eq!(lib, req("add_library_list"));
        let rpb = DbRequest::sql(FN_CREATE_RPB, 1, 0).var_str(0x3806, 284, "STMT0001").var_str(0x380B, 284, "CRSR0001").finish(3);
        assert_eq!(rpb, req("create_rpb"));
        let pd = DbRequest::sql(FN_PREPARE_DESCRIBE, 1, ORS_RETURN_DATA | ORS_DATA_FORMAT | ORS_SQLCA)
            .long_str(0x3831, 13488, "select 'ñ' from sysibm.sysdummy1")
            .short(0x3812, 2)
            .byte(0x3808, 0)
            .finish(4);
        assert_eq!(pd, req("prepare_describe"));
        let odf = DbRequest::sql(FN_OPEN_DESCRIBE_FETCH, 1, ORS_RETURN_DATA | ORS_SQLCA | ORS_CURSOR_ATTRIBUTES | ORS_RESULT_DATA)
            .byte(0x3809, 0x80)
            .int(0x380C, 101)
            .short(0x380D, 0)
            .byte(0x3830, 0xE8)
            .finish(5);
        assert_eq!(odf, req("open_describe_fetch"));
        let f = DbRequest::sql(FN_FETCH, 1, ORS_RETURN_DATA | ORS_RESULT_DATA).short(0x380E, 0).int(0x380C, 50).finish(6);
        assert_eq!(f, req("fetch"));
        assert_eq!(DbRequest::sql(FN_CLOSE, 1, 0).byte(0x3810, 0xF0).finish(7), req("close"));
        let ex = DbRequest::sql(FN_EXECUTE, 1, ORS_RETURN_DATA | ORS_SQLCA | ORS_CURSOR_ATTRIBUTES).short(0x380D, 0).byte(0x3830, 0xE8).finish(8);
        assert_eq!(ex, req("execute"));
        let ei = DbRequest::sql(FN_EXECUTE_IMMEDIATE, 1, ORS_RETURN_DATA | ORS_SQLCA | ORS_CURSOR_ATTRIBUTES)
            .long_str(0x3831, 13488, "update t set a = 1")
            .short(0x3812, 1)
            .byte(0x3809, 0xF0)
            .byte(0x3808, 0)
            .finish(9);
        assert_eq!(ei, req("execute_immediate"));
        let od = DbRequest::sql(FN_OPEN_DESCRIBE, 1, ORS_RETURN_DATA | ORS_DATA_FORMAT | ORS_SQLCA).byte(0x3809, 0x80).short(0x380D, 0).finish(10);
        assert_eq!(od, req("open_describe"));
        let ors = ORS_RETURN_DATA | ORS_SQLCA | ORS_MESSAGE_ID | ORS_FIRST_LEVEL_TEXT | 0x1000_0000;
        assert_eq!(DbRequest::sql(FN_SEND_RESULTS_SET, 1, ors).finish(11), req("send_results_set"));
        let c = DbRequest::sql(FN_CANCEL, 0, ORS_RETURN_DATA).var_str(0x3826, 284, "QZDASOINITQUSER     123456").finish(1);
        assert_eq!(c, req("cancel"));
        assert_eq!(DbRequest::sql(FN_DELETE_RPB, 1, 0).finish(12), req("delete_rpb"));
        // transação (JDTransactionManager): autocommit off + *CHG, commit/rollback, volta a *NONE
        assert_eq!(autocommit_request(false).finish(13), req("autocommit_off_chg"));
        // localizador de LOB (handle 0x01020304, 1 MB, coluna 2)
        assert_eq!(retrieve_lob_request(1, 0x0102_0304, 1_048_576, 2).finish(7), req("retrieve_lob"));
        assert_eq!(autocommit_request(true).finish(14), req("autocommit_on"));
        assert_eq!(DbRequest::sql(FN_COMMIT, 0, ORS_RETURN_DATA | ORS_SQLCA).byte(0x380F, 1).finish(15), req("commit"));
        assert_eq!(DbRequest::sql(FN_ROLLBACK, 0, ORS_RETURN_DATA).byte(0x380F, 1).finish(16), req("rollback"));
    }

    #[test]
    fn parses_error_reply_like_jt400() {
        let r = DbReply::parse(unhex(REPLY_ERROR)).unwrap();
        let (class, rc, sqlcode, state, msgid, text, errmc) = REPLY_ERROR_PARSED;
        assert_eq!((r.error_class as i32, r.return_code), (class, rc));
        let ca = r.sqlca(284).unwrap();
        assert_eq!((ca.sqlcode, ca.sqlstate.as_str(), ca.errmc.as_str()), (sqlcode, state, errmc));
        assert_eq!(r.message_id().as_deref(), Some(msgid));
        assert_eq!(r.first_level_text().as_deref(), Some(text));
        assert_eq!(r.correlation(), 5);
    }

    #[test]
    fn parses_server_attributes_like_jt400() {
        let r = DbReply::parse(unhex(REPLY_ATTRS)).unwrap();
        let a = r.server_attributes().unwrap();
        let (vrm, ccsid, fl, job) = REPLY_ATTRS_PARSED;
        assert_eq!((a.vrm, a.ccsid, a.functional_level.as_str(), a.job_id.as_str()), (vrm, ccsid, fl, job));
    }

    #[test]
    fn lob_reply() {
        // layout do DBBaseReplyDS: 0x380F = CCSID, comprimento, dados; 0x3810 = tamanho (4/8), valor
        let mut b = vec![0u8; 40];
        b[16..18].copy_from_slice(&20u16.to_be_bytes());
        b.extend(unhex("0000000f380f04b800000003616263"));
        b.extend(unhex("0000000c3810000400000063"));
        let l = b.len() as u32;
        b[0..4].copy_from_slice(&l.to_be_bytes());
        let r = DbReply::parse(b).unwrap();
        assert_eq!(r.lob_data(1), Some((1208, &b"abc"[..], 99)));
    }

    #[test]
    fn rejects_truncated_reply() {
        let mut b = unhex(REPLY_ERROR);
        b.truncate(60);
        assert!(DbReply::parse(b).is_err());
    }
}
