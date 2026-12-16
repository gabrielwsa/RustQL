//! Regressões do teste adversarial (BUGS-TESTE.md) no MySQL real, só com a variável:
//!   DBVIWEAR_TEST_MY=mysql://root:x@127.0.0.1:53306/myfix

use std::time::{Duration, Instant};

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, Value};
use dbviwear_core::Error;
use dbviwear_drivers::mysql::MyDriver;

async fn open(read_only: bool) -> Option<(Box<dyn Session>, String)> {
    let url = std::env::var("DBVIWEAR_TEST_MY").ok()?;
    let (mut cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    cfg.read_only = read_only;
    let db = cfg.database.clone();
    Some((MyDriver::mysql().connect(&cfg, pw.as_deref()).await.unwrap(), db))
}

async fn run(s: &mut Box<dyn Session>, sql: &str) -> dbviwear_core::model::QueryResult {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// Limite do WITH RECURSIVE: `cte_max_recursion_depth` no MySQL,
/// `max_recursive_iterations` no MariaDB.
async fn recursion(s: &mut Box<dyn Session>, n: u64) {
    if s.execute(&format!("SET SESSION cte_max_recursion_depth = {n}"), None).await.is_err() {
        run(s, &format!("SET SESSION max_recursive_iterations = {n}")).await;
    }
}

async fn is_mariadb(s: &mut Box<dyn Session>) -> bool {
    matches!(&run(s, "SELECT VERSION()").await.rows[0][0], Value::Text(v) if v.contains("MariaDB"))
}

#[tokio::test]
async fn my_update_sem_mudanca_conta_linha() {
    let Some((mut s, _)) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    run(&mut s, "drop table if exists bug_found").await;
    run(&mut s, "create table bug_found (id int primary key, v decimal(10,2))").await;
    run(&mut s, "insert into bug_found values (1, 1.50)").await;
    // 1.50 -> 1.5 não muda nada; com CLIENT_FOUND_ROWS conta 1 linha encontrada
    let r = run(&mut s, "update bug_found set v = 1.5 where id = 1").await;
    assert_eq!(r.affected, Some(1));
    run(&mut s, "drop table bug_found").await;
}

#[tokio::test]
async fn my_varios_resultados_avisam() {
    let Some((mut s, _)) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let r = run(&mut s, "select 1 as a; select 2 as b").await;
    assert_eq!((r.columns[0].name.as_str(), r.rows.clone()), ("a", vec![vec![Value::Int(1)]]));
    assert!(r.notices.iter().any(|n| n.contains("2 conjuntos")), "{:?}", r.notices);
    run(&mut s, "drop procedure if exists bug_p").await;
    run(&mut s, "create procedure bug_p() begin select 1 as x; select 2 as y; end").await;
    let r = run(&mut s, "call bug_p()").await;
    assert_eq!(r.columns[0].name, "x");
    assert!(r.notices.iter().any(|n| n.contains("2 conjuntos")), "{:?}", r.notices);
    // CALL com um SELECT só: o OK final não conta como conjunto
    run(&mut s, "drop procedure bug_p").await;
    run(&mut s, "create procedure bug_p() begin select 1 as x; end").await;
    let r = run(&mut s, "call bug_p()").await;
    assert!(r.notices.is_empty(), "{:?}", r.notices);
    run(&mut s, "drop procedure bug_p").await;
    // instruções sem colunas antes do SELECT: o SELECT aparece
    let r = run(&mut s, "set @a = 5; select @a as a").await;
    assert_eq!(r.rows, vec![vec![Value::Int(5)]]);
    let r = run(&mut s, "drop table if exists bug_m; create table bug_m (a int); insert into bug_m values (1), (2)").await;
    assert_eq!((r.columns.len(), r.affected), (0, Some(2)));
    run(&mut s, "drop table bug_m").await;
    // a sessão continua sincronizada
    assert_eq!(run(&mut s, "select 3").await.rows, vec![vec![Value::Int(3)]]);
}

#[tokio::test]
async fn my_somente_leitura_nao_se_desfaz() {
    let Some((mut w, _)) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    run(&mut w, "drop table if exists bug_ro").await;
    run(&mut w, "create table bug_ro (a int)").await;
    let (mut s, _) = open(true).await.unwrap();
    for sql in [
        "set session transaction read write",
        "SET @@session.transaction_read_only = 0",
        "set tx_read_only = 0",
        "start transaction read write",
        "/*!80000 set session transaction read write */",
    ] {
        let e = s.execute(sql, None).await.unwrap_err();
        assert!(e.to_string().contains("somente leitura"), "{sql}: {e}");
    }
    // string com o texto proibido é só leitura
    run(&mut s, "select 'set session transaction read write' as x").await;
    assert!(s.execute("insert into bug_ro values (1)", None).await.is_err());
    // (BT2) MariaDB < 11.1 só tem tx_read_only
    let ro = match s.execute("select @@session.transaction_read_only", None).await {
        Ok(r) => r,
        Err(_) => run(&mut s, "select @@session.tx_read_only").await,
    };
    assert_eq!(ro.rows, vec![vec![Value::Int(1)]]);
    run(&mut w, "drop table bug_ro").await;
}

#[tokio::test]
async fn my_limite_nao_le_tudo() {
    let Some((mut s, _)) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    recursion(&mut s, 10_000_000).await;
    let big = "select * from (with recursive c(n) as (select 1 union all select n+1 from c where n < 3000000) select n from c) x";
    let t0 = Instant::now();
    let r = s.execute(big, Some(200)).await.unwrap();
    let t_big = t0.elapsed();
    assert_eq!((r.rows.len(), r.has_more), (200, true));
    let t1 = Instant::now();
    assert_eq!(run(&mut s, "select 1").await.rows, vec![vec![Value::Int(1)]]);
    let t_next = t1.elapsed();
    // referência: ler tudo (o que o driver fazia antes, lendo e descartando)
    let t2 = Instant::now();
    let all = s.execute(big, None).await.unwrap();
    let t_all = t2.elapsed();
    assert_eq!(all.rows.len(), 3_000_000);
    drop(all);
    // CTE sem tabela derivada: o servidor manda linhas enquanto calcula
    let stream = "with recursive c(n) as (select 1 union all select n+1 from c where n < 3000000) select n from c";
    let t3 = Instant::now();
    let r = s.execute(stream, Some(200)).await.unwrap();
    let t_stream = t3.elapsed();
    assert_eq!(r.rows.len(), 200);
    let t4 = Instant::now();
    run(&mut s, "select 1").await;
    let t_next2 = t4.elapsed();
    println!(
        "MySQL 3M linhas: derivada fetch 200 {t_big:?} (select 1 seguinte {t_next:?}); ler tudo {t_all:?}; \
         CTE direta fetch 200 {t_stream:?} (select 1 seguinte {t_next2:?})"
    );
    assert!(t_big < t_all, "{t_big:?} >= {t_all:?}");
    // tabela grande: o servidor manda linhas sem materializar; aqui o limite tem de ser imediato
    let n: Vec<Vec<Value>> = run(&mut s, "select count(*) from information_schema.tables where table_schema = database() and table_name = 'bug_big'").await.rows;
    if n[0][0] == Value::Int(0) {
        run(&mut s, "create table bug_big (n int primary key, t varchar(20))").await;
        // INSERT ... SELECT de tabela derivada: o MariaDB não aceita WITH logo depois do INSERT
        run(&mut s, "insert into bug_big select n, concat('linha ', n) from (with recursive c(n) as (select 1 union all select n+1 from c where n < 2000000) select n from c) x").await;
    }
    let t5 = Instant::now();
    let r = s.execute("select * from bug_big", Some(200)).await.unwrap();
    let t_tab = t5.elapsed();
    let t6 = Instant::now();
    run(&mut s, "select 1").await;
    let t_next3 = t6.elapsed();
    let t7 = Instant::now();
    let all = s.execute("select * from bug_big", None).await.unwrap();
    let t_tab_all = t7.elapsed();
    assert_eq!((r.rows.len(), all.rows.len()), (200, 2_000_000));
    drop(all);
    println!("MySQL tabela 2M linhas: fetch 200 {t_tab:?} (select 1 seguinte {t_next3:?}); ler tudo {t_tab_all:?}");
    assert!(t_tab < Duration::from_millis(600) && t_next3 < Duration::from_millis(300), "{t_tab:?} {t_next3:?}");
    assert!(t_next < Duration::from_millis(300) && t_next2 < Duration::from_millis(300), "{t_next:?} {t_next2:?}");
    // resultado só um pouco maior que o limite: termina sem KILL e a sessão segue
    let r = s.execute("select n from (with recursive c(n) as (select 1 union all select n+1 from c where n < 250) select n from c) x", Some(200)).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (200, true));
    assert_eq!(run(&mut s, "select 2").await.rows, vec![vec![Value::Int(2)]]);
    // vários limites seguidos: o KILL nunca acerta a consulta seguinte
    for _ in 0..3 {
        let r = s.execute(big, Some(10)).await.unwrap();
        assert_eq!(r.rows.len(), 10);
        assert_eq!(run(&mut s, "select 4").await.rows, vec![vec![Value::Int(4)]]);
    }
}

#[tokio::test]
async fn my_nomes_de_tipo_e_valores() {
    let Some((mut s, _)) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    run(&mut s, "set session sql_mode = ''").await;
    run(&mut s, "drop table if exists bug_ty").await;
    run(
        &mut s,
        "create table bug_ty (d decimal(10,2), bi bigint, bu bigint unsigned, i int, si smallint, ti tinyint, mi mediumint, \
         db double, f float, vc varchar(10), c char(2), vb varbinary(4), bn binary(2), e enum('a','b'), st set('x','y'), \
         j json, dt datetime, ts timestamp null, da date, tm time, y year, b1 bit(1), b9 bit(9), g geometry, \
         tx text, lt longtext, bl blob, tb tinyblob, mb mediumblob)",
    )
    .await;
    run(
        &mut s,
        "insert into bug_ty values (1.50, -5, 18446744073709551615, 1, 2, 3, 4, 0.5, 0.1, 'v', 'c', x'01', x'0203', 'b', 'x,y', \
         '{\"a\":1}', '0000-00-00 00:00:00', null, '0000-00-00', '-838:59:59', 2024, b'1', b'100000001', point(1,2), 't', 'l', x'00', x'01', x'02')",
    )
    .await;
    let r = run(&mut s, "select * from bug_ty").await;
    let mut names: Vec<&str> = r.columns.iter().map(|c| c.type_name.as_str()).collect();
    println!("{names:?}");
    // MariaDB: JSON é LONGTEXT com CHECK (o protocolo não diz que é JSON)
    if is_mariadb(&mut s).await && names[15] == "LONGTEXT" {
        names[15] = "JSON";
    }
    assert_eq!(
        names,
        [
            "DECIMAL", "BIGINT", "BIGINT UNSIGNED", "INT", "SMALLINT", "TINYINT", "MEDIUMINT", "DOUBLE", "FLOAT", "VARCHAR",
            "CHAR", "VARBINARY", "BINARY", "ENUM", "SET", "JSON", "DATETIME", "TIMESTAMP", "DATE", "TIME", "YEAR", "BIT", "BIT",
            "GEOMETRY", "TEXT", "LONGTEXT", "BLOB", "TINYBLOB", "MEDIUMBLOB",
        ]
    );
    let row = &r.rows[0];
    println!("{row:?}");
    assert_eq!(row[0], Value::Text("1.50".into()));
    assert_eq!(row[2], Value::Text("18446744073709551615".into()));
    assert_eq!(row[16], Value::Text("0000-00-00 00:00:00".into()));
    assert_eq!(row[18], Value::Text("0000-00-00".into()));
    assert_eq!(row[19], Value::Text("-838:59:59".into()));
    assert_eq!((&row[21], &row[22]), (&Value::Int(1), &Value::Int(257)));
    run(&mut s, "drop table bug_ty").await;
}

#[tokio::test]
async fn my_sleep_cancelado_e_erro() {
    let Some((mut s, _)) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let h = s.cancel_handle().unwrap();
    let t0 = Instant::now();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        h.cancel().await.unwrap();
    });
    let r = s.execute("select sleep(10)", None).await;
    canceller.await.unwrap();
    assert!(matches!(r, Err(Error::Cancelled)), "{:?}", r.map(|r| r.rows));
    assert!(t0.elapsed() < Duration::from_secs(5));
    // a próxima não herda o cancelamento
    assert_eq!(run(&mut s, "select sleep(0.1) as z").await.rows, vec![vec![Value::Int(0)]]);
    // cancelar sem nada rodando não estraga a próxima consulta
    s.cancel_handle().unwrap().cancel().await.unwrap();
    assert_eq!(run(&mut s, "select 7").await.rows, vec![vec![Value::Int(7)]]);
}

#[tokio::test]
async fn my_em_transacao_e_entidade() {
    let Some((mut s, db)) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    run(&mut s, "drop table if exists bug_ent").await;
    run(
        &mut s,
        "create table bug_ent (id int primary key, l varchar(10) character set latin1 collate latin1_bin, \
         g int as (id * 2) virtual, h int as (id + 1) stored, inv int invisible)",
    )
    .await;
    run(&mut s, "start transaction").await;
    run(&mut s, "insert into bug_ent (id) values (1)").await;
    assert_eq!(s.in_transaction().await.unwrap(), Some(true));
    run(&mut s, "rollback").await;
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    let p: Vec<String> = [db.as_str(), "tables", "bug_ent"].iter().map(|x| x.to_string()).collect();
    let e = s.entity(&p).await.unwrap();
    let c = |n: &str| e.columns.iter().find(|c| c.name == n).unwrap().clone();
    let l = c("l");
    assert_eq!((l.charset.as_deref(), l.collation.as_deref()), (Some("latin1"), Some("latin1_bin")));
    assert_eq!(c("id").charset, None);
    let g = c("g");
    assert!(g.generated && g.extra.as_deref().is_some_and(|x| x.contains("VIRTUAL")), "{g:?}");
    assert!(g.generation_expr.as_deref().is_some_and(|x| x.contains("id") && x.contains('2')), "{g:?}");
    assert!(c("h").generation_expr.is_some());
    assert!(c("inv").extra.as_deref().is_some_and(|x| x.contains("INVISIBLE")), "{:?}", c("inv"));
    assert_eq!(c("inv").generation_expr, None);
    run(&mut s, "drop table bug_ent").await;
}

/// A sessão usa a collation padrão do utf8mb4 do servidor (como o DBeaver), não a
/// utf8mb4_general_ci do handshake do mysql_async: senão `coluna_de_view LIKE '%x%'` dá
/// ERRO 1267 (Illegal mix of collations) em views criadas com a padrão.
#[tokio::test]
async fn sessao_usa_collation_padrao_do_servidor() {
    let Some((mut s, _)) = open(false).await else { return };
    if is_mariadb(&mut s).await {
        return;
    }
    let r = run(&mut s, "SELECT @@collation_connection = @@default_collation_for_utf8mb4, @@collation_connection").await;
    assert_eq!(r.rows[0][0], Value::Int(1), "{:?}", r.rows[0][1]);
}
