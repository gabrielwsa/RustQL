//! B11: "buscar mais" no PostgreSQL não deixa a sessão `idle in transaction` quando o
//! resultado cabe na leitura adiante; com mais que isso, o cursor segura a transação
//! até o fechamento (limitação documentada). Roda com DBVIWEAR_TEST_PG (ver live.rs).
#![cfg(feature = "postgres")]

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, Value};

async fn connect() -> Option<Box<dyn Session>> {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else {
        eprintln!("DBVIWEAR_TEST_PG ausente, pulando");
        return None;
    };
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    Some(dbviwear_drivers::postgres::PgDriver.connect(&cfg, pw.as_deref()).await.unwrap())
}

async fn pid(s: &mut Box<dyn Session>) -> i64 {
    match &s.execute("select pg_backend_pid()::bigint", None).await.unwrap().rows[0][0] {
        Value::Int(n) => *n,
        v => panic!("{v:?}"),
    }
}

/// estado da sessão `p` visto de outra sessão
async fn state(other: &mut Box<dyn Session>, p: i64) -> String {
    let r = other.execute(&format!("select state from pg_stat_activity where pid = {p}"), None).await.unwrap();
    match &r.rows[0][0] {
        Value::Text(t) => t.clone(),
        v => format!("{v:?}"),
    }
}

async fn rest(s: &mut Box<dyn Session>, mut cur: Option<u64>, n: usize) -> Vec<Vec<Value>> {
    let mut rows = Vec::new();
    while let Some(c) = cur {
        let r = s.fetch_more(c, n).await.unwrap().expect("cursor continua");
        assert!(r.rows.len() <= n);
        assert_eq!(r.has_more, r.cursor.is_some());
        rows.extend(r.rows);
        cur = r.cursor;
    }
    rows
}

#[tokio::test]
async fn pg_cursor_sem_idle_in_transaction() {
    let Some(mut s) = connect().await else { return };
    let mut o = connect().await.unwrap();
    s.execute("drop table if exists rq_b11", None).await.unwrap();
    s.execute(
        "create table rq_b11 as select g as id, 'n' || g as nome, make_interval(secs => g) as dur from generate_series(1, 300) g",
        None,
    )
    .await
    .unwrap();
    let me = pid(&mut s).await;

    // portal (tipos nativos) e cursor de texto (interval): 300 linhas cabem na leitura adiante
    for q in ["select id, nome from rq_b11 order by id", "select id, dur from rq_b11 order by id"] {
        let all = s.execute(q, Some(5000)).await.unwrap().rows;
        let r = s.execute(q, Some(100)).await.unwrap();
        assert!(r.has_more && r.cursor.is_some(), "{q}");
        assert_eq!(state(&mut o, me).await, "idle", "sem transação aberta entre páginas: {q}");
        // ALTER de outra sessão não espera
        o.execute("set lock_timeout = '1s'", None).await.unwrap();
        o.execute("alter table rq_b11 add column x int", None).await.unwrap();
        o.execute("alter table rq_b11 drop column x", None).await.unwrap();
        // páginas continuam (do que já foi lido) e somam o resultado inteiro
        let mut got = r.rows.clone();
        got.extend(rest(&mut s, r.cursor, 100).await);
        assert_eq!(got, all, "{q}");
        assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    }

    // o que já foi lido sobrevive a outro pedido na sessão (nada aberto no servidor)
    let q = "select id from rq_b11 order by id";
    let r = s.execute(q, Some(100)).await.unwrap();
    assert_eq!(s.execute("select 1", None).await.unwrap().rows.len(), 1);
    let m = s.fetch_more(r.cursor.unwrap(), 100).await.unwrap().expect("lido adiante");
    assert_eq!(m.rows[0][0], Value::Int(101));
    // close_cursor descarta
    s.close_cursor(m.cursor.unwrap()).await.unwrap();
    assert!(s.fetch_more(m.cursor.unwrap(), 100).await.unwrap().is_none());

    // borda: 500 linhas com página 100 = 101 + 400 adiante, acaba exatamente ali
    let r = s.execute("select g from generate_series(1, 500) g", Some(100)).await.unwrap();
    assert_eq!(state(&mut o, me).await, "idle");
    let mut got = r.rows.clone();
    got.extend(rest(&mut s, r.cursor, 100).await);
    assert_eq!(got.len(), 500);
    assert_eq!(got.last().unwrap()[0], Value::Int(500));
    // 501: não cabe, o cursor continua (transação nossa aberta) e entrega tudo
    let r = s.execute("select g from generate_series(1, 501) g", Some(100)).await.unwrap();
    let mut got = r.rows.clone();
    got.extend(rest(&mut s, r.cursor, 100).await);
    assert_eq!(got.len(), 501);
    assert_eq!(s.in_transaction().await.unwrap(), Some(false), "última página fecha a transação");

    // resultado grande: limitação, a transação fica aberta até fechar o cursor
    let r = s.execute("select g from generate_series(1, 100000) g", Some(100)).await.unwrap();
    assert_eq!(state(&mut o, me).await, "idle in transaction");
    s.close_cursor(r.cursor.unwrap()).await.unwrap();
    assert_eq!(state(&mut o, me).await, "idle");

    // erro numa linha à frente: 1ª página sem cursor (a tela refaz e mostra o erro)
    let q = "select 1 / (400 - g) from generate_series(1, 1000) g";
    let r = s.execute(q, Some(100)).await.unwrap();
    assert_eq!(r.rows.len(), 100);
    assert!(r.has_more && r.cursor.is_none());
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    assert!(s.execute(q, Some(5000)).await.is_err());

    // transação do usuário: sem leitura adiante, nada é confirmado por nós
    s.execute("begin", None).await.unwrap();
    s.execute("insert into rq_b11 (id) values (-1)", None).await.unwrap();
    let r = s.execute("select id from rq_b11 order by id", Some(100)).await.unwrap();
    let got = rest(&mut s, r.cursor, 100).await;
    assert_eq!(got.len() + r.rows.len(), 301);
    assert_eq!(s.in_transaction().await.unwrap(), Some(true));
    s.execute("rollback", None).await.unwrap();

    s.execute("drop table rq_b11", None).await.unwrap();
    o.close().await.unwrap();
    s.close().await.unwrap();
}
