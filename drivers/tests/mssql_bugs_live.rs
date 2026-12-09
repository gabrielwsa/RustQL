//! Regressões do teste adversarial (BUGS-TESTE.md) no SQL Server real, só com a variável
//! (formato em mssql_live.rs):
//!   DBVIWEAR_TEST_MS=mssql://sa:***@127.0.0.1:51433/master

use std::time::{Duration, Instant};

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, QueryResult, Value};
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

#[tokio::test]
async fn ms_linhas_afetadas() {
    let Some(mut s) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    run(&mut s, "IF OBJECT_ID('tempdb..#a') IS NOT NULL DROP TABLE #a").await;
    run(&mut s, "create table #a (id int, v int)").await;
    assert_eq!(run(&mut s, "insert into #a values (1, 1), (2, 2), (3, 3)").await.affected, Some(3));
    assert_eq!(run(&mut s, "set nocount on; update #a set v = v + 1 where id < 3").await.affected, Some(2));
    assert_eq!(run(&mut s, "set nocount off").await.affected, Some(0));
    assert_eq!(run(&mut s, "if 1 = 1 update #a set v = v where id = 1").await.affected, Some(1));
    assert_eq!(run(&mut s, "if 1 = 1 begin update #a set v = v; delete from #a where id = 3 end").await.affected, Some(4));
    assert_eq!(run(&mut s, "update #a set v = v where id = 99").await.affected, Some(0));
    assert_eq!(run(&mut s, "declare @x int = 1; update #a set v = @x where id = 1").await.affected, Some(1));
    // escrita sem contagem possível (NOCOUNT dentro de EXEC dinâmico): desconhecido, não 0
    assert_eq!(run(&mut s, "set nocount on; exec('update #a set v = v')").await.affected, None);
    run(&mut s, "set nocount off").await;
    // DDL: 0
    assert_eq!(run(&mut s, "create table #b (a int)").await.affected, Some(0));
    // DML com OUTPUT: colunas e linhas afetadas
    let r = run(&mut s, "update #a set v = v output inserted.id where id = 1").await;
    assert_eq!((r.columns.len(), r.affected), (1, Some(1)));
    // SELECT não vira linhas afetadas
    let r = run(&mut s, "select * from #a").await;
    assert_eq!((r.rows.len(), r.affected), (2, None));
}

#[tokio::test]
async fn ms_gatilho_nao_soma() {
    let Some(mut s) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    run(&mut s, "IF OBJECT_ID('dbo.bug_tg') IS NOT NULL DROP TABLE dbo.bug_tg; IF OBJECT_ID('dbo.bug_log') IS NOT NULL DROP TABLE dbo.bug_log").await;
    run(&mut s, "create table dbo.bug_tg (id int primary key, v int); create table dbo.bug_log (id int)").await;
    run(&mut s, "create trigger dbo.bug_tg_u on dbo.bug_tg after update as insert into dbo.bug_log select id from inserted union all select id from inserted").await;
    run(&mut s, "insert into dbo.bug_tg values (1, 1)").await;
    // o gatilho insere 2 linhas; a instrução afetou 1
    let r = run(&mut s, "update dbo.bug_tg set v = 2 where id = 1").await;
    println!("update com gatilho: {:?}", r.affected);
    assert_eq!(r.affected, Some(1));
    run(&mut s, "drop table dbo.bug_tg; drop table dbo.bug_log").await;
}

#[tokio::test]
async fn ms_avisos() {
    let Some(mut s) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    let r = run(&mut s, "print 'olá'; raiserror('aviso %d', 10, 1, 7); select 1 as a").await;
    assert_eq!(r.rows, vec![vec![Value::Int(1)]]);
    assert_eq!(r.notices, ["olá", "aviso 7"]);
    let r = run(&mut s, "select 1 as a; select 2 as b").await;
    assert_eq!(r.columns[0].name, "a");
    assert!(r.notices.iter().any(|n| n.contains("2 conjuntos")), "{:?}", r.notices);
    run(&mut s, "IF OBJECT_ID('dbo.bug_p') IS NOT NULL DROP PROCEDURE dbo.bug_p").await;
    run(&mut s, "create procedure dbo.bug_p as begin select 1 as x; select 2 as y; select 3 as z end").await;
    let r = run(&mut s, "exec dbo.bug_p").await;
    assert_eq!(r.columns[0].name, "x");
    assert!(r.notices.iter().any(|n| n.contains("3 conjuntos")), "{:?}", r.notices);
    run(&mut s, "drop procedure dbo.bug_p").await;
    // sem avisos na consulta seguinte
    assert!(run(&mut s, "select 1").await.notices.is_empty());
}

#[tokio::test]
async fn ms_somente_leitura() {
    let Some(mut s) = open(true).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    for sql in [
        "select 1 disable trigger all on database",
        "select 1; checkpoint",
        "select 1 dbcc dropcleanbuffers",
        "select 1 waitfor (receive top(1) * from q)",
    ] {
        let e = s.execute(sql, None).await.unwrap_err();
        assert!(e.to_string().contains("somente leitura"), "{sql}: {e}");
    }
    assert_eq!(run(&mut s, "select 'disable trigger' as [enable]").await.rows, vec![vec![Value::Text("disable trigger".into())]]);
}

#[tokio::test]
async fn ms_limite_nao_le_tudo() {
    let Some(mut s) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    let big = "select top 3000000 a.object_id from sys.all_objects a cross join sys.all_objects b";
    run(&mut s, "create table #fica (a int); insert into #fica values (1)").await;
    let t0 = Instant::now();
    let r = s.execute(big, Some(200)).await.unwrap();
    let t_big = t0.elapsed();
    assert_eq!((r.rows.len(), r.has_more), (200, true));
    assert!(r.notices.is_empty(), "{:?}", r.notices);
    let t1 = Instant::now();
    assert_eq!(run(&mut s, "select 1").await.rows, vec![vec![Value::Int(1)]]);
    let t_next = t1.elapsed();
    let t2 = Instant::now();
    let all = s.execute(big, None).await.unwrap();
    let t_all = t2.elapsed();
    assert_eq!(all.rows.len(), 3_000_000);
    drop(all);
    println!("SQL Server 3M linhas: fetch 200 {t_big:?} (select 1 seguinte {t_next:?}); ler tudo {t_all:?}");
    assert!(t_big < Duration::from_millis(1000), "{t_big:?}");
    assert!(t_next < Duration::from_millis(300), "{t_next:?}");
    // a sessão não foi reaberta: a tabela temporária continua lá
    for _ in 0..5 {
        let r = s.execute(big, Some(10)).await.unwrap();
        assert_eq!(r.rows.len(), 10);
        assert_eq!(run(&mut s, "select a from #fica").await.rows, vec![vec![Value::Int(1)]]);
    }
    // sem como pôr TOP (UNION): lê e descarta o resto, sem reabrir a conexão
    let t3 = Instant::now();
    let r = s.execute(&format!("{big} union all select 1"), Some(200)).await.unwrap();
    let t_union = t3.elapsed();
    assert_eq!((r.rows.len(), r.has_more, r.notices.len()), (200, true, 0));
    assert_eq!(run(&mut s, "select a from #fica").await.rows, vec![vec![Value::Int(1)]]);
    println!("SQL Server 3M linhas com UNION (sem TOP), fetch 200: {t_union:?}");
    // só um pouco acima do limite
    let r = s.execute("select top 250 object_id from sys.all_objects", Some(200)).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (200, true));
    assert_eq!(run(&mut s, "select a from #fica").await.rows, vec![vec![Value::Int(1)]]);
}

#[tokio::test]
async fn ms_tipos() {
    let Some(mut s) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    let r = run(
        &mut s,
        "select cast(0.1 as real) as r, cast(1234.5678 as money) as m, cast(-214748.3648 as smallmoney) as sm, \
         cast(922337203685477.5807 as money) as mx, \
         cast('2024-01-01 10:00:00 +03:00' as datetimeoffset(0)) as dto, \
         cast('2024-01-01 10:00:00.1234567 -05:30' as datetimeoffset) as dto7",
    )
    .await;
    println!("{:?}", r.rows[0]);
    assert_eq!(r.rows[0][0], Value::Float(0.1));
    assert_eq!(r.rows[0][1], Value::Text("1234.5678".into()));
    assert_eq!(r.rows[0][2], Value::Text("-214748.3648".into()));
    assert_eq!(r.rows[0][4], Value::Text("2024-01-01 10:00:00 +03:00".into()));
    assert_eq!(r.rows[0][5], Value::Text("2024-01-01 10:00:00.1234567 -05:30".into()));
}

#[tokio::test]
async fn ms_em_transacao() {
    let Some(mut s) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    run(&mut s, "begin tran").await;
    assert_eq!(s.in_transaction().await.unwrap(), Some(true));
    run(&mut s, "rollback").await;
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
}

/// N7: PRINT e RAISERROR nível <= 10 chegam em `notices` (com e sem limite de linhas)
#[tokio::test]
async fn ms_print_vira_aviso() {
    let Some(mut s) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    for fetch in [None, Some(200)] {
        let r = s.execute("PRINT 'oi do print'", fetch).await.unwrap();
        println!("{fetch:?} print: {:?}", r.notices);
        assert!(r.notices.iter().any(|n| n.contains("oi do print")), "{fetch:?} {:?}", r.notices);
        let r = s.execute("RAISERROR('aviso dez', 10, 1)", fetch).await.unwrap();
        assert!(r.notices.iter().any(|n| n.contains("aviso dez")), "{fetch:?} {:?}", r.notices);
        let r = s.execute("PRINT 'antes'; SELECT 1 AS a; PRINT 'depois'", fetch).await.unwrap();
        assert!(r.notices.iter().any(|n| n.contains("antes")) && r.notices.iter().any(|n| n.contains("depois")), "{fetch:?} {:?}", r.notices);
        let r = s.execute("SELECT name FROM sys.objects; PRINT 'fim'", fetch).await.unwrap();
        assert!(r.notices.iter().any(|n| n.contains("fim")), "{fetch:?} {:?}", r.notices);
    }
}
