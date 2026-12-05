//! P4 / B9 / B5 contra servidores reais.
//! - P4: a leitura da cópia entre bancos (`transfer::Reader`) faz UMA consulta e
//!   continua por cursor (PG, SQL Server) ou por keyset (MySQL, SQLite), sem OFFSET.
//! - B9: o WHERE com `;` é recusado antes de qualquer consulta (a tabela continua).
//! - B5: `ddlgen::run_script` desfaz o script inteiro no PG/SQLite/SQL Server quando
//!   uma instrução falha (DROP COLUMN não fica valendo) e no MySQL para no 1º erro.
//!
//! Só roda com DBVIWEAR_TEST_PG / _MY / _MS (SQLite sempre). Prefixo `corefix_trddl`.

use dbviwear_core::ddlgen::run_script;
use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, DriverKind, Value};
use dbviwear_core::transfer::{ReadMode, Reader, read_mode};

async fn open(drv: &dyn Driver, url: &str) -> Box<dyn Session> {
    let (cfg, pw) = ConnectionConfig::from_url(url).unwrap();
    drv.connect(&cfg, pw.as_deref()).await.unwrap()
}

async fn run(s: &mut Box<dyn Session>, sql: &str) {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Int(i) => *i,
        Value::Text(t) => t.trim().parse().unwrap(),
        v => panic!("{v:?}"),
    }
}

const N: i64 = 2500;

/// Lê a tabela inteira pelo Reader (blocos de 1000) e confere ids 1..=N em ordem.
async fn read_ids(s: &mut Box<dyn Session>, d: DriverKind, table: &str, mode: ReadMode) -> Reader {
    let keys = vec![("id".to_string(), "integer".to_string())];
    let mut r = Reader::new(d, table, &["id".into(), "nome".into()], None, &keys, 1000, mode).unwrap();
    let mut ids = Vec::new();
    while let Some(rows) = r.next(s.as_mut()).await.unwrap() {
        ids.extend(rows.iter().map(|r| int(&r[0])));
    }
    assert_eq!(ids, (1..=N).collect::<Vec<_>>(), "{d:?} {mode:?}");
    // B9: filtro com outra instrução não roda (nem chega ao banco)
    assert!(Reader::new(d, table, &["id".into()], Some(&format!("1=1; drop table {table}")), &keys, 1000, mode).is_err());
    let c = s.execute(&format!("select count(*) from {table}"), None).await.unwrap();
    assert_eq!(int(&c.rows[0][0]), N, "{d:?}: tabela intacta");
    r
}

/// Script do B5: DROP de `b` + ADD de coluna inteira com padrão texto (falha).
fn b5_script(d: DriverKind, table: &str) -> Vec<String> {
    let add = match d {
        DriverKind::MsSql => format!("ALTER TABLE {table} ADD nova int DEFAULT 'd''x' NOT NULL"),
        _ => format!("ALTER TABLE {table} ADD COLUMN nova integer NOT NULL DEFAULT 'd''x'"),
    };
    vec![format!("ALTER TABLE {table} DROP COLUMN b"), add]
}

async fn has_b(s: &mut Box<dyn Session>, table: &str) -> bool {
    s.execute(&format!("select b from {table}"), None).await.is_ok()
}

#[tokio::test]
async fn pg_reader_cursor_and_ddl_tx() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else { return eprintln!("DBVIWEAR_TEST_PG ausente, pulando") };
    let mut s = open(&dbviwear_drivers::postgres::PgDriver, &url).await;
    run(&mut s, "drop table if exists corefix_trddl").await;
    run(&mut s, "create table corefix_trddl (id int primary key, nome text, b text)").await;
    run(&mut s, &format!("insert into corefix_trddl select i, 'n' || i, 'x' from generate_series(1, {N}) i")).await;
    assert_eq!(read_mode(DriverKind::Postgres, true, false), ReadMode::Cursor);
    let r = read_ids(&mut s, DriverKind::Postgres, "corefix_trddl", ReadMode::Cursor).await;
    assert_eq!(r.queries, 1, "uma consulta só");
    assert!(r.fetches >= 2, "resto por fetch_more: {}", r.fetches);
    // B5: falha no ADD desfaz o DROP
    let res = run_script(s.as_mut(), DriverKind::Postgres, &b5_script(DriverKind::Postgres, "corefix_trddl")).await.unwrap();
    assert!(res.transactional && res.done == 0 && res.error.is_some(), "{res:?}");
    assert!(has_b(&mut s, "corefix_trddl").await, "DROP desfeito");
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    // dentro da transação do usuário: SAVEPOINT, a transação dele continua aberta
    run(&mut s, "begin").await;
    let res = run_script(s.as_mut(), DriverKind::Postgres, &b5_script(DriverKind::Postgres, "corefix_trddl")).await.unwrap();
    assert!(res.in_user_tx && res.done == 0, "{res:?}");
    assert_eq!(s.in_transaction().await.unwrap(), Some(true));
    run(&mut s, "rollback").await;
    // script bom: aplicado
    let ok = vec!["ALTER TABLE corefix_trddl DROP COLUMN b".to_string(), "ALTER TABLE corefix_trddl ADD COLUMN nova text DEFAULT 'd''x'".to_string()];
    let res = run_script(s.as_mut(), DriverKind::Postgres, &ok).await.unwrap();
    assert!(res.error.is_none() && res.done == 2, "{res:?}");
    assert!(!has_b(&mut s, "corefix_trddl").await);
    run(&mut s, "drop table corefix_trddl").await;
}

#[tokio::test]
async fn mysql_reader_keyset_and_ddl_stop() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MY") else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let mut s = open(&dbviwear_drivers::mysql::MyDriver::mysql(), &url).await;
    run(&mut s, "drop table if exists corefix_trddl").await;
    run(&mut s, "create table corefix_trddl (id int primary key, nome varchar(20), b varchar(5)) engine=InnoDB").await;
    run(
        &mut s,
        &format!(
            "insert into corefix_trddl select n, concat('n', n), 'x' from (select a.i + b.i * 10 + c.i * 100 + d.i * 1000 + 1 n from \
             (select 0 i union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9) a, \
             (select 0 i union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9) b, \
             (select 0 i union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9) c, \
             (select 0 i union all select 1 union all select 2) d) x where n <= {N}"
        ),
    )
    .await;
    let mode = read_mode(DriverKind::MySql, true, false);
    assert_eq!(mode, ReadMode::Keyset, "MySQL não tem cursor: keyset");
    let r = read_ids(&mut s, DriverKind::MySql, "corefix_trddl", mode).await;
    assert_eq!(r.fetches, 0);
    // B5: sem DDL transacional, para no 1º erro e diz quantas valeram
    let res = run_script(s.as_mut(), DriverKind::MySql, &b5_script(DriverKind::MySql, "corefix_trddl")).await.unwrap();
    assert!(!res.transactional && res.done == 1 && res.error.is_some(), "{res:?}");
    run(&mut s, "drop table corefix_trddl").await;
}

#[tokio::test]
async fn mssql_reader_cursor_and_ddl_tx() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MS") else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    let mut s = open(&dbviwear_drivers::mssql::MsDriver, &url).await;
    run(&mut s, "if object_id('dbo.corefix_trddl') is not null drop table dbo.corefix_trddl").await;
    run(&mut s, "create table dbo.corefix_trddl (id int primary key, nome varchar(20), b varchar(5))").await;
    run(
        &mut s,
        &format!(
            "insert into dbo.corefix_trddl select top ({N}) n, concat('n', n), 'x' from \
             (select row_number() over (order by (select null)) n from sys.all_objects a cross join sys.all_objects b) x"
        ),
    )
    .await;
    let r = read_ids(&mut s, DriverKind::MsSql, "dbo.corefix_trddl", read_mode(DriverKind::MsSql, true, false)).await;
    assert_eq!(r.queries, 1, "cursor de servidor: uma consulta só");
    assert!(r.fetches >= 2);
    let res = run_script(s.as_mut(), DriverKind::MsSql, &b5_script(DriverKind::MsSql, "dbo.corefix_trddl")).await.unwrap();
    assert!(res.transactional && res.done == 0 && res.error.is_some(), "{res:?}");
    assert!(has_b(&mut s, "dbo.corefix_trddl").await, "DROP desfeito");
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    run(&mut s, "drop table dbo.corefix_trddl").await;
}

#[tokio::test]
async fn sqlite_reader_keyset_and_ddl_tx() {
    let file = std::env::temp_dir().join(format!("corefix_trddl_{}.db", uuid::Uuid::new_v4()));
    let mut s = open(&dbviwear_drivers::sqlite::SqliteDriver, &format!("sqlite://{}", file.display())).await;
    run(&mut s, "create table corefix_trddl (id integer primary key, nome text, b text)").await;
    run(&mut s, &format!("insert into corefix_trddl with recursive c(i) as (select 1 union all select i + 1 from c where i < {N}) select i, 'n' || i, 'x' from c")).await;
    let mode = read_mode(DriverKind::Sqlite, true, false);
    assert_eq!(mode, ReadMode::Keyset);
    read_ids(&mut s, DriverKind::Sqlite, "corefix_trddl", mode).await;
    // SQLite não confere o tipo do padrão: falha com coluna repetida
    let bad = vec!["ALTER TABLE corefix_trddl DROP COLUMN b".to_string(), "ALTER TABLE corefix_trddl ADD COLUMN nome text".to_string()];
    let res = run_script(s.as_mut(), DriverKind::Sqlite, &bad).await.unwrap();
    assert!(res.transactional && res.done == 0 && res.error.is_some(), "{res:?}");
    assert!(has_b(&mut s, "corefix_trddl").await, "DROP desfeito");
    s.close().await.ok();
    std::fs::remove_file(&file).ok();
}
