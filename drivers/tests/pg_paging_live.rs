//! "Buscar mais" no PostgreSQL continua o portal/cursor aberto, sem refazer a consulta.
//! Roda com DBVIWEAR_TEST_PG=postgres://usuario:***@host:porta/banco (ver live.rs).
#![cfg(feature = "postgres")]

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::ConnectionConfig;

async fn connect() -> Option<Box<dyn Session>> {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else {
        eprintln!("DBVIWEAR_TEST_PG ausente, pulando");
        return None;
    };
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    Some(dbviwear_drivers::postgres::PgDriver.connect(&cfg, pw.as_deref()).await.unwrap())
}

/// páginas de `n` pelo cursor até acabar
async fn pages(s: &mut Box<dyn Session>, q: &str, n: usize) -> Vec<Vec<dbviwear_core::model::Value>> {
    let mut r = s.execute(q, Some(n)).await.unwrap();
    let mut rows = r.rows.clone();
    while r.has_more {
        r = s.fetch_more(r.cursor.expect("cursor aberto"), n).await.unwrap().expect("cursor continua");
        assert!(r.rows.len() <= n);
        rows.extend(r.rows.clone());
    }
    assert!(r.cursor.is_none(), "último pedaço não deixa cursor");
    rows
}

#[tokio::test]
async fn pg_fetch_more() {
    let Some(mut s) = connect().await else { return };
    s.execute("drop table if exists rq_pag", None).await.unwrap();
    s.execute(
        "create table rq_pag as select g as id, 'nome ' || g as nome, (g * 1.5)::numeric(10,2) as v, \
         case when g % 7 = 0 then null else now() end as ts, make_interval(secs => g) as dur \
         from generate_series(1, 1000) g",
        None,
    )
    .await
    .unwrap();

    // portal (tipos decodificados pelo driver) e cursor de texto (interval)
    for q in ["select id, nome, v, ts from rq_pag order by id", "select id, dur from rq_pag order by id", "select * from rq_pag"] {
        let all = s.execute(q, Some(5000)).await.unwrap();
        assert_eq!(all.rows.len(), 1000);
        assert!(all.cursor.is_none());
        assert_eq!(pages(&mut s, q, 150).await, all.rows, "{q}");
        assert_eq!(s.in_transaction().await.unwrap(), Some(false), "transação nossa confirmada no fim: {q}");
    }

    // outro pedido fecha o cursor e confirma a transação nossa; a sessão segue boa
    for q in ["select id from rq_pag order by id", "select dur from rq_pag order by id"] {
        let r = s.execute(q, Some(100)).await.unwrap();
        let cur = r.cursor.unwrap();
        assert_eq!(s.execute("select 1", None).await.unwrap().rows.len(), 1);
        assert!(s.fetch_more(cur, 100).await.unwrap().is_none());
        assert_eq!(s.in_transaction().await.unwrap(), Some(false));
        // close_cursor
        let r = s.execute(q, Some(100)).await.unwrap();
        s.close_cursor(r.cursor.unwrap()).await.unwrap();
        assert!(s.fetch_more(r.cursor.unwrap(), 100).await.unwrap().is_none());
        assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    }

    // dentro da transação do usuário: páginas funcionam e o trabalho dele continua pendente
    for q in ["select id from rq_pag order by id", "select id, dur from rq_pag order by id"] {
        s.execute("begin", None).await.unwrap();
        s.execute("insert into rq_pag (id) values (-1)", None).await.unwrap();
        let r = s.execute(q, Some(400)).await.unwrap();
        let m = s.fetch_more(r.cursor.unwrap(), 400).await.unwrap().unwrap();
        assert_eq!(m.rows.len(), 400);
        assert_eq!(s.execute("select count(*) from rq_pag where id = -1", None).await.unwrap().rows.len(), 1);
        assert_eq!(s.in_transaction().await.unwrap(), Some(true), "transação do usuário intacta");
        s.execute("rollback", None).await.unwrap();
        let n = s.execute("select count(*)::int from rq_pag where id = -1", None).await.unwrap();
        assert_eq!(n.rows[0][0], dbviwear_core::model::Value::Int(0), "rollback do usuário desfez o insert");
    }

    // escrita depois de um cursor aberto não roda dentro da transação somente leitura nossa
    let r = s.execute("select id from rq_pag order by id", Some(10)).await.unwrap();
    assert!(r.cursor.is_some());
    s.execute("update rq_pag set nome = 'x' where id = 1", None).await.unwrap();
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));

    s.execute("drop table rq_pag", None).await.unwrap();
    s.close().await.unwrap();
}
