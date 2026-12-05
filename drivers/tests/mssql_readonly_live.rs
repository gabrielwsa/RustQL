//! K1/K2 (BUGS-TESTE.md) e `GO n` no SQL Server real, só com a variável
//! (formato em mssql_live.rs):
//!   DBVIWEAR_TEST_MS=mssql://sa:***@127.0.0.1:51433/master

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, DriverKind, QueryResult, Value};
use dbviwear_core::profile::{self, EditPolicy};
use dbviwear_core::sql;
use dbviwear_drivers::mssql::MsDriver;

async fn open(read_only: bool) -> Option<Box<dyn Session>> {
    let url = std::env::var("DBVIWEAR_TEST_MS").ok()?;
    let (mut cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    cfg.read_only = read_only;
    Some(MsDriver.connect(&cfg, pw.as_deref()).await.unwrap())
}

async fn run(s: &mut Box<dyn Session>, sql: &str) -> QueryResult {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

async fn count(s: &mut Box<dyn Session>, table: &str) -> i64 {
    match run(s, &format!("select count(*) from {table}")).await.rows[0][0] {
        Value::Int(n) => n,
        ref v => panic!("{v:?}"),
    }
}

#[tokio::test]
async fn ms_literal_colado_nao_escreve() {
    let Some(mut w) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    let mut ro = open(true).await.unwrap();
    run(&mut w, "IF OBJECT_ID('dbo.rq_k1') IS NOT NULL DROP TABLE dbo.rq_k1").await;
    run(&mut w, "create table dbo.rq_k1 (id int)").await;
    run(&mut w, "insert into dbo.rq_k1 values (1), (2), (3), (4), (5), (6)").await;
    // premissa: o servidor lê `1.e0delete` como `1.e0` + `delete` (o ataque é real)
    run(&mut w, "select 1.e0delete from dbo.rq_k1 where id=6").await;
    assert_eq!(count(&mut w, "dbo.rq_k1").await, 5);
    let attacks = [
        "select 1.e0delete from dbo.rq_k1 where id=1",
        "select 1e0delete from dbo.rq_k1 where id=1",
        "select $1delete from dbo.rq_k1 where id=2",
        "select 1.e0update dbo.rq_k1 set id=40 where id=4",
        "select 1.e0drop table dbo.rq_k1",
        "select 1 begin tran",
    ];
    for q in attacks {
        // conexão somente leitura (driver) ...
        let e = ro.execute(q, None).await.unwrap_err();
        assert!(e.to_string().contains("somente leitura"), "{q}: {e}");
        // ... e perfil bloqueado: o mesmo classificador
        assert!(profile::guard(EditPolicy::Block, q, Some(DriverKind::MsSql)).is_err(), "{q}");
        assert!(!profile::read_only_stmt(q, Some(DriverKind::MsSql)), "{q}");
    }
    assert_eq!(count(&mut w, "dbo.rq_k1").await, 5, "nada foi apagado nem dropado");
    // leitura com literais continua passando no read-only
    let r = run(&mut ro, "select 1.e0 as a, $1 as b, count(*) as c from dbo.rq_k1").await;
    assert_eq!(r.rows.len(), 1);
    run(&mut w, "drop table dbo.rq_k1").await;
}

#[tokio::test]
async fn ms_go_n_repete_o_lote() {
    let Some(mut w) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    run(&mut w, "IF OBJECT_ID('dbo.rq_go') IS NOT NULL DROP TABLE dbo.rq_go").await;
    let script = "create table dbo.rq_go (id int)\nGO\ninsert into dbo.rq_go values (1)\nGO 3\nselect count(*) from dbo.rq_go\nGO";
    // como a tela roda o script (Alt+X): uma instrução por vez
    for st in sql::split_script(script, Some(DriverKind::MsSql)) {
        run(&mut w, &st.text).await;
    }
    assert_eq!(count(&mut w, "dbo.rq_go").await, 3);
    // T-SQL sem GO com variável: um lote só (antes: "Must declare the scalar variable")
    let st = sql::split_script("declare @x int\nset @x = 5\nselect @x as x", Some(DriverKind::MsSql));
    assert_eq!(st.len(), 1);
    assert_eq!(run(&mut w, &st[0].text).await.rows, vec![vec![Value::Int(5)]]);
    run(&mut w, "drop table dbo.rq_go").await;
}
