//! B1: fechar a última aba / desconectar com transação aberta pelo usuário pergunta
//! Commit / Rollback; a tela usa `Session::in_transaction` e `edit::end_user_tx`.
//! Confere contra servidores reais que o SQL de `end_user_tx` encerra a transação
//! (COMMIT grava, ROLLBACK desfaz) e que depois `in_transaction` diz `false`.
//! Só roda com as variáveis DBVIWEAR_TEST_PG / _MY / _MS (SQLite sempre roda).
//! Objetos com prefixo `corefix_txend`, apagados no fim.

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::edit::end_user_tx;
use dbviwear_core::model::{ConnectionConfig, DriverKind, Value};

async fn open(drv: &dyn Driver, url: &str) -> Box<dyn Session> {
    let (cfg, pw) = ConnectionConfig::from_url(url).unwrap();
    drv.connect(&cfg, pw.as_deref()).await.unwrap()
}

async fn run(s: &mut Box<dyn Session>, sql: &str) {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn count(s: &mut Box<dyn Session>, table: &str) -> i64 {
    match s.execute(&format!("select count(*) from {table}"), None).await.unwrap().rows.remove(0).remove(0) {
        Value::Int(i) => i,
        Value::Text(t) => t.parse().unwrap(),
        v => panic!("{v:?}"),
    }
}

/// BEGIN + INSERT; o fim escolhido (`commit`) encerra a transação e grava/desfaz.
async fn scenario(s: &mut Box<dyn Session>, d: DriverKind, table: &str, begins: &[&str]) {
    for commit in [false, true] {
        run(s, &format!("delete from {table}")).await;
        assert_eq!(s.in_transaction().await.unwrap(), Some(false), "{d:?}: nada aberto");
        // SQL Server: BEGIN TRAN aninhado (@@TRANCOUNT 2) também tem de fechar tudo
        for b in begins {
            run(s, b).await;
        }
        run(s, &format!("insert into {table} values (1)")).await;
        assert_eq!(s.in_transaction().await.unwrap(), Some(true), "{d:?}: transação aberta");
        run(s, end_user_tx(d, commit).unwrap()).await;
        assert_eq!(s.in_transaction().await.unwrap(), Some(false), "{d:?} commit={commit}: encerrada");
        assert_eq!(count(s, table).await, if commit { 1 } else { 0 }, "{d:?} commit={commit}");
    }
}

#[tokio::test]
async fn pg_end_user_tx() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else { return eprintln!("DBVIWEAR_TEST_PG ausente, pulando") };
    let mut s = open(&dbviwear_drivers::postgres::PgDriver, &url).await;
    run(&mut s, "drop table if exists corefix_txend").await;
    run(&mut s, "create table corefix_txend (id int)").await;
    scenario(&mut s, DriverKind::Postgres, "corefix_txend", &["begin"]).await;
    // transação abortada por erro ('E'): o ROLLBACK também a encerra
    run(&mut s, "begin").await;
    assert!(s.execute("select 1/0", None).await.is_err());
    assert_eq!(s.in_transaction().await.unwrap(), Some(true));
    run(&mut s, end_user_tx(DriverKind::Postgres, false).unwrap()).await;
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    run(&mut s, "drop table corefix_txend").await;
}

#[tokio::test]
async fn mysql_end_user_tx() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MY") else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let mut s = open(&dbviwear_drivers::mysql::MyDriver::mysql(), &url).await;
    run(&mut s, "drop table if exists corefix_txend").await;
    run(&mut s, "create table corefix_txend (id int) engine=InnoDB").await;
    scenario(&mut s, DriverKind::MySql, "corefix_txend", &["start transaction"]).await;
    run(&mut s, "drop table corefix_txend").await;
}

#[tokio::test]
async fn mssql_end_user_tx_nested() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MS") else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    let mut s = open(&dbviwear_drivers::mssql::MsDriver, &url).await;
    run(&mut s, "if object_id('dbo.corefix_txend') is not null drop table dbo.corefix_txend").await;
    run(&mut s, "create table dbo.corefix_txend (id int)").await;
    scenario(&mut s, DriverKind::MsSql, "dbo.corefix_txend", &["begin tran", "begin tran"]).await;
    run(&mut s, "drop table dbo.corefix_txend").await;
}

#[tokio::test]
async fn sqlite_end_user_tx() {
    let file = std::env::temp_dir().join(format!("corefix_txend_{}.db", uuid::Uuid::new_v4()));
    let mut s = open(&dbviwear_drivers::sqlite::SqliteDriver, &format!("sqlite://{}", file.display())).await;
    run(&mut s, "create table corefix_txend (id int)").await;
    scenario(&mut s, DriverKind::Sqlite, "corefix_txend", &["begin"]).await;
    s.close().await.ok();
    std::fs::remove_file(&file).ok();
}
