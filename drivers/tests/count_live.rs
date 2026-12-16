//! (BT4) "Contar linhas" (`Session::count`) nas consultas em que o embrulho
//! `SELECT COUNT(*) FROM (<sql>) t` falha: JOIN com nomes repetidos, coluna sem nome e
//! CTE no SQL Server, SQL_CALC_FOUND_ROWS no MySQL. Servidores só com as variáveis:
//!   DBVIWEAR_TEST_PG / DBVIWEAR_TEST_MY / DBVIWEAR_TEST_MARIA / DBVIWEAR_TEST_MS
//! SQLite roda sempre (arquivo temporário).

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, DriverKind};
use dbviwear_core::profile::read_only_stmt;

async fn run(s: &mut Box<dyn Session>, sql: &str) {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// Como o comando `count_rows`: só conta lendo quando a consulta é de leitura.
async fn count(s: &mut Box<dyn Session>, d: DriverKind, sql: &str) -> dbviwear_core::Result<u64> {
    s.count(sql, read_only_stmt(sql, Some(d))).await
}

async fn expect(s: &mut Box<dyn Session>, d: DriverKind, sql: &str, n: u64) {
    let got = count(s, d, sql).await.unwrap_or_else(|e| panic!("{d:?} {sql}: {e}"));
    assert_eq!(got, n, "{d:?} {sql}");
    // a sessão continua utilizável depois de contar
    run(s, "SELECT 1").await;
}

/// a (10000 linhas, id 1..10000) e b (2 linhas, id 1 e 2), a partir de d (0..9).
fn fill(a: &str, b: &str, d: &str) -> Vec<String> {
    vec![
        format!("INSERT INTO {d} (n) VALUES (0),(1),(2),(3),(4),(5),(6),(7),(8),(9)"),
        format!("INSERT INTO {a} (id, v) SELECT d1.n + 10*d2.n + 100*d3.n + 1000*d4.n + 1, 'x' FROM {d} d1, {d} d2, {d} d3, {d} d4"),
        format!("INSERT INTO {b} (id, a_id) VALUES (1, 1), (2, 2)"),
    ]
}

/// Consultas comuns a todos os bancos.
async fn common(s: &mut Box<dyn Session>, d: DriverKind, a: &str, b: &str) {
    // JOIN com nomes repetidos, mais de uma página de COUNT_PAGE
    expect(s, d, &format!("SELECT a.id, b.id FROM {a} a CROSS JOIN {b} b"), 20000).await;
    expect(s, d, &format!("SELECT * FROM {a} a JOIN {b} b ON b.a_id = a.id"), 2).await;
    expect(s, d, &format!("SELECT id FROM {a} ORDER BY id;"), 10000).await;
    expect(s, d, &format!("SELECT id FROM {a} WHERE id > 9990"), 10).await;
    expect(s, d, &format!("SELECT id FROM {a} WHERE id < 0"), 0).await;
}

#[tokio::test]
async fn sqlite_count() {
    let dir = std::env::temp_dir().join(format!("rq_bt4_count_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("c.db");
    let _ = std::fs::remove_file(&file);
    let (cfg, _) = ConnectionConfig::from_url(&format!("sqlite://{}", file.display())).unwrap();
    let mut s = dbviwear_drivers::sqlite::SqliteDriver.connect(&cfg, None).await.unwrap();
    for q in ["CREATE TABLE a (id integer, v text)", "CREATE TABLE b (id integer, a_id integer)", "CREATE TABLE d (n integer)"] {
        run(&mut s, q).await;
    }
    for q in fill("a", "b", "d") {
        run(&mut s, &q).await;
    }
    common(&mut s, DriverKind::Sqlite, "a", "b").await;
    expect(&mut s, DriverKind::Sqlite, "WITH x AS (SELECT id FROM a WHERE id <= 30) SELECT * FROM x", 30).await;
    s.close().await.ok();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn pg_count() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else { return eprintln!("DBVIWEAR_TEST_PG ausente, pulando") };
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    let mut s = dbviwear_drivers::postgres::PgDriver.connect(&cfg, pw.as_deref()).await.unwrap();
    for q in ["CREATE TEMP TABLE rq_cnt_a (id int, v text)", "CREATE TEMP TABLE rq_cnt_b (id int, a_id int)", "CREATE TEMP TABLE rq_cnt_d (n int)"] {
        run(&mut s, q).await;
    }
    for q in fill("rq_cnt_a", "rq_cnt_b", "rq_cnt_d") {
        run(&mut s, &q).await;
    }
    let d = DriverKind::Postgres;
    common(&mut s, d, "rq_cnt_a", "rq_cnt_b").await;
    expect(&mut s, d, "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 50) SELECT n FROM r", 50).await;
    s.close().await.ok();
}

async fn my_count(var: &str, maria: bool) {
    let Ok(url) = std::env::var(var) else { return eprintln!("{var} ausente, pulando") };
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    let drv = if maria { dbviwear_drivers::mysql::MyDriver::mariadb() } else { dbviwear_drivers::mysql::MyDriver::mysql() };
    let mut s = drv.connect(&cfg, pw.as_deref()).await.unwrap();
    let db = if maria { "rq_bt4_count_maria" } else { "rq_bt4_count_my" };
    run(&mut s, &format!("DROP DATABASE IF EXISTS {db}")).await;
    run(&mut s, &format!("CREATE DATABASE {db}")).await;
    let (a, b, dd) = (format!("{db}.a"), format!("{db}.b"), format!("{db}.d"));
    for q in [format!("CREATE TABLE {a} (id int, v varchar(10))"), format!("CREATE TABLE {b} (id int, a_id int)"), format!("CREATE TABLE {dd} (n int)")] {
        run(&mut s, &q).await;
    }
    for q in fill(&a, &b, &dd) {
        run(&mut s, &q).await;
    }
    let d = if maria { DriverKind::MariaDb } else { DriverKind::MySql };
    common(&mut s, d, &a, &b).await;
    // 1234 no embrulho
    expect(&mut s, d, &format!("SELECT SQL_CALC_FOUND_ROWS id FROM {a} WHERE id <= 40"), 40).await;
    expect(&mut s, d, &format!("SELECT SQL_CALC_FOUND_ROWS a.id, b.id FROM {a} a CROSS JOIN {b} b"), 20000).await;
    if maria {
        expect(&mut s, d, &format!("SELECT SQL_NO_CACHE id FROM {a} WHERE id <= 5"), 5).await;
    }
    run(&mut s, &format!("DROP DATABASE {db}")).await;
    s.close().await.ok();
}

#[tokio::test]
async fn mysql_count() {
    my_count("DBVIWEAR_TEST_MY", false).await;
}

#[tokio::test]
async fn mariadb_count() {
    my_count("DBVIWEAR_TEST_MARIA", true).await;
}

#[tokio::test]
async fn mssql_count() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MS") else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    let mut s = dbviwear_drivers::mssql::MsDriver.connect(&cfg, pw.as_deref()).await.unwrap();
    for q in ["CREATE TABLE #a (id int, v varchar(10))", "CREATE TABLE #b (id int, a_id int)", "CREATE TABLE #d (n int)"] {
        run(&mut s, q).await;
    }
    for q in fill("#a", "#b", "#d") {
        run(&mut s, &q).await;
    }
    let d = DriverKind::MsSql;
    // 8156 no embrulho: conta lendo em streaming
    common(&mut s, d, "#a", "#b").await;
    // 8155: coluna sem nome
    expect(&mut s, d, "SELECT CONVERT(varchar(10), id, 0), id FROM #a WHERE id <= 7", 7).await;
    expect(&mut s, d, "SELECT COUNT(*) FROM #a", 1).await;
    // CTE (inclusive recursiva e com ; antes)
    expect(&mut s, d, "WITH x AS (SELECT id FROM #a WHERE id <= 30) SELECT * FROM x ORDER BY id", 30).await;
    expect(&mut s, d, ";WITH r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 50) SELECT n FROM r", 50).await;
    // SELECT ... INTO grava (cria tabela): não é executado para contar
    assert!(count(&mut s, d, "SELECT id INTO #t FROM #a").await.is_err());
    expect(&mut s, d, "SELECT OBJECT_ID('tempdb..#t') WHERE OBJECT_ID('tempdb..#t') IS NOT NULL", 0).await;
    s.close().await.ok();
}
