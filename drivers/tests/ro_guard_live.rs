//! Conexões somente leitura contra os servidores (BUGS-TESTE.md, 3ª rodada: C1, C2,
//! C3, M1, MySQL SET GLOBAL/FLUSH). Só rodam com DBVIWEAR_TEST_PG / _MY / _MS.
//! Objetos com prefixo `rofix_`, apagados no fim.

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, Value};

async fn open(var: &str, ro: bool) -> Option<Box<dyn Session>> {
    let Ok(url) = std::env::var(var) else {
        eprintln!("{var} ausente, pulando");
        return None;
    };
    let (mut cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    cfg.read_only = ro;
    let pw = pw.as_deref();
    Some(match var {
        "DBVIWEAR_TEST_PG" => dbviwear_drivers::postgres::PgDriver.connect(&cfg, pw).await.unwrap(),
        "DBVIWEAR_TEST_MY" => dbviwear_drivers::mysql::MyDriver::mysql().connect(&cfg, pw).await.unwrap(),
        _ => dbviwear_drivers::mssql::MsDriver.connect(&cfg, pw).await.unwrap(),
    })
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Int(i) => *i,
        Value::Text(s) => s.parse().unwrap(),
        x => panic!("{x:?}"),
    }
}

#[tokio::test]
async fn pg_read_only_cannot_be_undone() {
    let Some(mut rw) = open("DBVIWEAR_TEST_PG", false).await else { return };
    rw.execute("drop table if exists rofix_t; create table rofix_t (id int); insert into rofix_t values (1), (2), (3)", None)
        .await
        .unwrap();
    let mut ro = open("DBVIWEAR_TEST_PG", true).await.unwrap();
    // C3: begin + SET U&"transaction_read_only" = off
    ro.execute("begin", None).await.unwrap();
    assert!(ro.execute(r#"set U&"transaction\005fread\005fonly" = off"#, None).await.is_err());
    assert!(ro.execute("set local transaction_read_only to off", None).await.is_err());
    assert!(ro.execute("delete from rofix_t where id = 1", None).await.is_err());
    let _ = ro.execute("rollback", None).await;
    ro.execute("start transaction", None).await.unwrap();
    assert!(ro.execute(r#"set local U&"transaction!005fread!005fonly" UESCAPE '!' to off"#, None).await.is_err());
    let _ = ro.execute("rollback", None).await;
    // set_config montado e funções de fora da transação
    assert!(ro.execute("select set_config('default_' || 'transaction_read_only', 'off', false)", None).await.is_err());
    assert!(ro.execute("select pg_terminate_backend(0)", None).await.is_err());
    assert!(ro.execute("reset all", None).await.is_err());
    // o permitido continua
    ro.execute("set search_path = public", None).await.unwrap();
    let r = ro.execute("show transaction_read_only", None).await.unwrap();
    assert_eq!(r.rows[0][0], Value::Text("on".into()));
    let r = rw.execute("select count(*) from rofix_t", None).await.unwrap();
    assert_eq!(int(&r.rows[0][0]), 3);
    rw.execute("drop table rofix_t", None).await.unwrap();
}

#[tokio::test]
async fn mssql_read_only_unicode_space_and_cr() {
    let Some(mut rw) = open("DBVIWEAR_TEST_MS", false).await else { return };
    rw.execute("if object_id('rofix_t') is not null drop table rofix_t; create table rofix_t (id int); insert into rofix_t values (1), (2)", None)
        .await
        .unwrap();
    let mut ro = open("DBVIWEAR_TEST_MS", true).await.unwrap();
    for sp in ['\u{a0}', '\u{2002}', '\u{3000}', '\u{200b}', '\u{85}', '\u{2028}'] {
        let q = format!("select 1 as a{sp}delete from rofix_t where id=1");
        assert!(ro.execute(&q, None).await.is_err(), "{sp:?}");
    }
    assert!(ro.execute("select 1 as a --x\rdelete from rofix_t where id=2", None).await.is_err());
    ro.execute("select 'a\u{a0}delete' as x", None).await.unwrap();
    let r = rw.execute("select count(*) from rofix_t", None).await.unwrap();
    assert_eq!(int(&r.rows[0][0]), 2);
    rw.execute("drop table rofix_t", None).await.unwrap();
}

#[tokio::test]
async fn mysql_read_only_admin_commands() {
    let Some(mut ro) = open("DBVIWEAR_TEST_MY", true).await else { return };
    for q in ["SET GLOBAL max_connections = 151", "FLUSH TABLES", "ANALYZE TABLE mysql.user", "DO GET_LOCK('rofix', 1)"] {
        assert!(ro.execute(q, None).await.is_err(), "{q}");
    }
    ro.execute("select @@global.max_connections", None).await.unwrap();
}
