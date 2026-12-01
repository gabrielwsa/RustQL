//! Servidor falso em 127.0.0.1 que confere os bytes enviados pelo driver com os
//! datastreams gerados pelo jt400 e devolve respostas montadas pelo harness.

use dbviwear_core::Error;
use dbviwear_core::model::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use dbviwear_core::driver::CancelHandle;

use super::Db2iCancel;
use super::conn::{self, Conn, Options};
use super::ds::be32;
use super::vectors::{REPLY_ATTRS, REPLY_ERROR, REPLY_ROWS, REQUESTS};

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn req(name: &str) -> Vec<u8> {
    unhex(REQUESTS.iter().find(|r| r.0 == name).unwrap().1)
}

const CS: [u8; 8] = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88];
const SS: [u8; 8] = [0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6, 0x07, 0x18];

async fn read_ds(s: &mut TcpStream) -> Vec<u8> {
    let mut h = [0u8; 20];
    s.read_exact(&mut h).await.unwrap();
    let mut d = vec![0u8; be32(&h, 0) as usize];
    d[..20].copy_from_slice(&h);
    s.read_exact(&mut d[20..]).await.unwrap();
    d
}

/// Resposta com a correlação trocada.
fn with_corr(hex: &str, corr: u32) -> Vec<u8> {
    let mut b = unhex(hex);
    b[12..16].copy_from_slice(&corr.to_be_bytes());
    b
}

/// Resposta mínima do servidor de banco (só classe de erro e código).
fn bare_reply(corr: u32, function: u16, class: u16, rc: i32) -> Vec<u8> {
    let mut b = vec![0u8; 40];
    b[0..4].copy_from_slice(&40u32.to_be_bytes());
    b[6..8].copy_from_slice(&0xE004u16.to_be_bytes());
    b[12..16].copy_from_slice(&corr.to_be_bytes());
    b[16..18].copy_from_slice(&20u16.to_be_bytes());
    b[18..20].copy_from_slice(&0x2800u16.to_be_bytes());
    b[30..32].copy_from_slice(&function.to_be_bytes());
    b[34..36].copy_from_slice(&class.to_be_bytes());
    b[36..40].copy_from_slice(&rc.to_be_bytes());
    b
}

async fn fake_server(l: TcpListener) {
    let (mut s, _) = l.accept().await.unwrap();
    // troca de sementes: nível de senha 2 no byte 5
    assert_eq!(read_ds(&mut s).await, req("xchg_seed"));
    let mut x = vec![0u8; 32];
    x[0..4].copy_from_slice(&32u32.to_be_bytes());
    x[5] = 2;
    x[6..8].copy_from_slice(&0xE004u16.to_be_bytes());
    x[16..18].copy_from_slice(&8u16.to_be_bytes());
    x[18..20].copy_from_slice(&0xF001u16.to_be_bytes());
    x[24..32].copy_from_slice(&SS);
    s.write_all(&x).await.unwrap();
    // start server: senha SHA-1 idêntica à do jt400
    assert_eq!(read_ds(&mut s).await, req("start_server_2"));
    let mut st = vec![0u8; 24];
    st[0..4].copy_from_slice(&24u32.to_be_bytes());
    st[6..8].copy_from_slice(&0xE004u16.to_be_bytes());
    st[18..20].copy_from_slice(&0xF002u16.to_be_bytes());
    s.write_all(&st).await.unwrap();
    // atributos, lista de bibliotecas e RPB byte a byte
    assert_eq!(read_ds(&mut s).await, req("set_attributes_sql"));
    s.write_all(&with_corr(REPLY_ATTRS, 1)).await.unwrap();
    assert_eq!(read_ds(&mut s).await, req("add_library_list"));
    s.write_all(&bare_reply(2, 0x180C, 0, 0)).await.unwrap();
    assert_eq!(read_ds(&mut s).await, req("create_rpb"));
    // SELECT: prepare/describe e open/describe/fetch iguais aos do jt400
    assert_eq!(read_ds(&mut s).await, req("prepare_describe"));
    s.write_all(&with_corr(REPLY_ROWS, 4)).await.unwrap();
    assert_eq!(read_ds(&mut s).await, req("open_describe_fetch"));
    s.write_all(&with_corr(REPLY_ROWS, 5)).await.unwrap();
    // ainda cabem linhas: o driver pede mais (FETCH) e recebe "fim dos dados"
    let f = read_ds(&mut s).await;
    assert_eq!((be32(&f, 12), &f[18..20]), (6, &[0x18u8, 0x0B][..]));
    s.write_all(&bare_reply(6, 0x180B, 1, 100)).await.unwrap();
    let close = read_ds(&mut s).await;
    assert_eq!(&close[18..20], &[0x18, 0x0A]);
    // erro: o driver pede a mensagem com SEND_RESULTS_SET
    let p = read_ds(&mut s).await;
    assert_eq!(&p[18..20], &[0x18, 0x03]);
    s.write_all(&with_corr(REPLY_ERROR, 8)).await.unwrap();
    let m = read_ds(&mut s).await;
    assert_eq!((&m[18..20], be32(&m, 20)), (&[0x1F, 0x00][..], 0xE200_0000));
    s.write_all(&with_corr(REPLY_ERROR, 9)).await.unwrap();
    // UPDATE com EXECUTE IMMEDIATE: 7 linhas afetadas (errd(3) da SQLCA)
    let u = read_ds(&mut s).await;
    assert_eq!(&u[18..20], &[0x18, 0x06]);
    let mut r = with_corr(REPLY_ERROR, 10);
    r[34..40].fill(0);
    let sqlca = 46; // 40 + LL/CP
    r[sqlca + 12..sqlca + 16].fill(0);
    r[sqlca + 104..sqlca + 108].copy_from_slice(&7i32.to_be_bytes());
    s.write_all(&r).await.unwrap();
    // fechamento: DELETE RPB
    let d = read_ds(&mut s).await;
    assert_eq!(&d[18..20], &[0x1D, 0x02]);
}

#[tokio::test]
async fn handshake_and_queries_against_fake_server() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let srv = tokio::spawn(fake_server(l));
    let opts = Options {
        host: "127.0.0.1".into(),
        port: Some(port),
        user: "gabriel".into(),
        password: "Secret1".into(),
        system_naming: false,
        libraries: "mylib, ÑLIB#".into(),
    };
    let mut c = Conn::connect_with_seed(&opts, CS).await.unwrap();
    assert_eq!(c.version(), "IBM i V7R4M0");
    assert_eq!((c.attrs.ccsid, c.functional_level(), c.password_level), (284, 14, 2));
    assert_eq!(c.attrs.job_id, "QZDASOINITQUSER     654321");

    let r = c.execute("select 'ñ' from sysibm.sysdummy1", Some(100)).await.unwrap();
    assert_eq!(r.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["ID", "NOME", "PRECO", "Ñ col"]);
    assert_eq!(r.rows.len(), 2);
    assert!(!r.has_more);
    assert_eq!(r.rows[0][1], Value::Text("Ñandú".into()));
    assert_eq!(r.rows[1][1], Value::Null);

    let e = c.execute("select * from tabela", None).await.unwrap_err();
    let Error::Database(msg) = e else { panic!("{e:?}") };
    assert!(msg.starts_with("[SQL0204] TABELA en MYLIB"), "{msg}");
    assert!(msg.contains("SQLSTATE 42704") && msg.contains("SQLCODE -204"), "{msg}");

    let r = c.execute("update t set a = 1", None).await.unwrap();
    assert_eq!(r.affected, Some(7));
    c.close().await.unwrap();
    srv.await.unwrap();
}

#[test]
fn attributes_request_matches_jt400() {
    assert_eq!(conn::attributes_request(false, Some("MYLIB"), 1), req("set_attributes_sql"));
    assert_eq!(conn::attributes_request(true, None, 1), req("set_attributes_system"));
}

#[test]
fn statement_types() {
    assert_eq!(conn::statement_type("  -- x\n /* y */ ( (select 1"), 2);
    assert_eq!(conn::statement_type("with t as (select 1) select * from t"), 2);
    assert_eq!(conn::statement_type("values 1"), 2);
    assert_eq!(conn::statement_type("call qsys2.generate_sql('A','B','TABLE')"), 3);
    assert_eq!(conn::statement_type("set schema x"), 0);
    assert_eq!(conn::statement_type("update t set a = 1"), 1);
    assert_eq!(conn::statement_type("release savepoint s"), 1);
}

#[test]
fn library_lists_like_jt400() {
    let (l, d) = conn::library_list("mylib, lib2", false);
    assert_eq!(l, vec![('C', "MYLIB".into()), ('L', "LIB2".into())]);
    assert_eq!(d.as_deref(), Some("MYLIB"));
    let (l, d) = conn::library_list("A B *LIBL C", true);
    assert_eq!(l, vec![('F', "B".into()), ('F', "A".into()), ('L', "C".into())]);
    assert_eq!(d, None);
    let (l, d) = conn::library_list(",X", false);
    assert_eq!((l.len(), d), (1, None));
    assert!(conn::library_list("", false).0.is_empty());
}

#[tokio::test]
async fn port_mapper_fallback_and_fixed_port() {
    assert_eq!(conn::resolve_port("127.0.0.1", Some(1234)).await.unwrap(), 1234);
    // nada ouvindo na 449 local: cai para 8471
    assert_eq!(conn::resolve_port("127.0.0.1", None).await.unwrap(), conn::DEFAULT_PORT);
}

/// Segunda conexão do cancelamento: handshake normal e FUNCTIONID_CANCEL com o job.
async fn fake_cancel_server(l: TcpListener) {
    let (mut s, _) = l.accept().await.unwrap();
    let x = read_ds(&mut s).await;
    assert_eq!((&x[18..20], x[4]), (&[0x70u8, 0x01][..], 0x03));
    let mut r = vec![0u8; 32];
    r[0..4].copy_from_slice(&32u32.to_be_bytes());
    r[5] = 4; // QPWDLVL 4
    r[24..32].copy_from_slice(&SS);
    s.write_all(&r).await.unwrap();
    let st = read_ds(&mut s).await;
    assert_eq!((&st[18..20], st[20], st.len()), (&[0x70u8, 0x02][..], 0x07, 44 + 64));
    let mut ok = vec![0u8; 24];
    ok[0..4].copy_from_slice(&24u32.to_be_bytes());
    s.write_all(&ok).await.unwrap();
    let a = read_ds(&mut s).await;
    assert_eq!(a, conn::attributes_request(false, None, 1));
    s.write_all(&with_corr(REPLY_ATTRS, 1)).await.unwrap();
    let rpb = read_ds(&mut s).await;
    assert_eq!(&rpb[18..20], &[0x1D, 0x00]);
    let c = read_ds(&mut s).await;
    let expected = req("cancel");
    assert_eq!((&c[..12], &c[16..]), (&expected[..12], &expected[16..]));
    s.write_all(&bare_reply(be32(&c, 12), 0x1818, 0, 0)).await.unwrap();
    let d = read_ds(&mut s).await;
    assert_eq!(&d[18..20], &[0x1D, 0x02]);
}

#[tokio::test]
async fn cancel_uses_second_connection() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let srv = tokio::spawn(fake_cancel_server(l));
    // socket "principal" só para o recurso de derrubar a conexão
    let other = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sock = std::net::TcpStream::connect(other.local_addr().unwrap()).unwrap();
    let opts = Options {
        host: "127.0.0.1".into(),
        port: Some(port),
        user: "gabriel".into(),
        password: "Secret1".into(),
        system_naming: false,
        libraries: "IGNORADA".into(),
    };
    let h = Db2iCancel { opts, job_id: "QZDASOINITQUSER     123456".into(), level: 14, sock };
    h.cancel().await.unwrap();
    srv.await.unwrap();
}

#[test]
fn read_only_filter() {
    use super::is_query;
    assert!(is_query("select 1 from sysibm.sysdummy1"));
    assert!(is_query("  -- x\n/* y */ (VALUES 1)"));
    assert!(is_query("with t as (select 1 x from sysibm.sysdummy1) select * from t"));
    assert!(!is_query("update t set a = 1"));
    assert!(!is_query("call qsys2.qcmdexc('DLTLIB X')"));
    assert!(!is_query("select * from final table (delete from t)"));
    assert!(!is_query("/* select */ delete from t"));
}
