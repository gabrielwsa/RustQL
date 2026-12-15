//! R8 (BUGS-TESTE.md): PRINT/RAISERROR no SQL Server real, só com a variável:
//!   DBVIWEAR_TEST_MS=mssql://sa:***@127.0.0.1:51433/master
//! Cada mensagem chega UMA vez em `notices`, sem resultado e sem linha afetada (o Log
//! mostra só a mensagem); DML com PRINT continua com a contagem.

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::ConnectionConfig;
use dbviwear_drivers::mssql::MsDriver;

async fn run(s: &mut Box<dyn Session>, sql: &str) -> dbviwear_core::model::QueryResult {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

#[tokio::test]
async fn mssql_print_once() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MS") else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    let mut s = MsDriver.connect(&cfg, pw.as_deref()).await.unwrap();

    let r = run(&mut s, "PRINT 'oi r8'").await;
    assert_eq!(r.notices, ["oi r8"], "{r:?}");
    assert!(r.columns.is_empty() && r.affected.unwrap_or(0) == 0, "{r:?}");

    let r = run(&mut s, "RAISERROR('aviso r8', 10, 1)").await;
    assert_eq!(r.notices, ["aviso r8"], "{r:?}");
    assert!(r.columns.is_empty() && r.affected.unwrap_or(0) == 0, "{r:?}");

    let r = run(&mut s, "PRINT 'a'; PRINT 'b'").await;
    assert_eq!(r.notices, ["a", "b"], "{r:?}");

    // DML com PRINT: a contagem continua (o Log mostra as duas entradas)
    run(&mut s, "IF OBJECT_ID('tempdb..#r8') IS NOT NULL DROP TABLE #r8").await;
    run(&mut s, "CREATE TABLE #r8 (id int)").await;
    run(&mut s, "INSERT INTO #r8 VALUES (1), (2), (3)").await;
    let r = run(&mut s, "UPDATE #r8 SET id = id + 1; PRINT 'feito'").await;
    assert_eq!(r.notices, ["feito"], "{r:?}");
    assert_eq!(r.affected, Some(3), "{r:?}");
    let r = run(&mut s, "PRINT 'antes'; DELETE FROM #r8 WHERE id = 2").await;
    assert_eq!((r.notices.as_slice(), r.affected), (&["antes".to_string()][..], Some(1)), "{r:?}");
    let r = run(&mut s, "UPDATE #r8 SET id = 0 WHERE id = 99; PRINT 'nada'").await;
    assert_eq!(r.affected, Some(0), "{r:?}");
    let r = run(&mut s, "UPDATE #r8 SET id = 0").await;
    assert!(r.notices.is_empty() && r.affected == Some(2), "{r:?}");
    run(&mut s, "DROP TABLE #r8").await;
}
