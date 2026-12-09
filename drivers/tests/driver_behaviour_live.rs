//! Comportamento dos drivers (BUGS-TESTE.md: K3, K6, K7, K8, B4, B11, B13, caminho texto
//! do PG, limite zero, SAVEPOINT do grid, UNION no SQL Server). Os de servidor só rodam
//! com as variáveis (formato em pg_bugs_live.rs, my_bugs_live.rs, mssql_bugs_live.rs):
//!   DBVIWEAR_TEST_PG, DBVIWEAR_TEST_MY, DBVIWEAR_TEST_MS
//! Objetos de teste com prefixo `rqdb_`, apagados no fim.

use std::time::{Duration, Instant};

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::edit::{self, EditStatement};
use dbviwear_core::model::{ConnectionConfig, DbObject, DriverKind, ObjectKind, QueryResult, Value};
use dbviwear_drivers::mssql::MsDriver;
use dbviwear_drivers::mysql::MyDriver;
use dbviwear_drivers::postgres::PgDriver;
use dbviwear_drivers::sqlite::SqliteDriver;

type S = Box<dyn Session>;

async fn connect(d: &dyn Driver, url: &str) -> S {
    let (cfg, pw) = ConnectionConfig::from_url(url).unwrap();
    d.connect(&cfg, pw.as_deref()).await.unwrap()
}

async fn run(s: &mut S, sql: &str) -> QueryResult {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

fn text(v: &Value) -> String {
    match v {
        Value::Null => "<NULL>".into(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Text(s) | Value::Bytes(s) => s.clone(),
    }
}

async fn one(s: &mut S, sql: &str) -> String {
    text(&run(s, sql).await.rows[0][0])
}

/// Limite zero vale 1 linha em `execute` e em `fetch_more` (sem página vazia com cursor).
async fn limit_zero(s: &mut S, sql: &str) {
    let r = s.execute(sql, Some(0)).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (1, true), "{sql}");
    if let Some(c) = r.cursor {
        let p = s.fetch_more(c, 0).await.unwrap().expect("cursor");
        assert_eq!((p.rows.len(), p.has_more), (1, true), "{sql}");
        if let Some(c) = p.cursor {
            s.close_cursor(c).await.unwrap();
        }
    }
}

fn stmt(sql: &str) -> EditStatement {
    EditStatement { sql: sql.into(), expect_one: false }
}

// ---------------------------------------------------------------- PostgreSQL

fn pg_url() -> Option<String> {
    std::env::var("DBVIWEAR_TEST_PG").ok().or_else(|| {
        eprintln!("DBVIWEAR_TEST_PG ausente, pulando");
        None
    })
}

#[tokio::test]
async fn pg_queda_so_pelo_codigo() {
    let Some(url) = pg_url() else { return };
    let mut s = connect(&PgDriver, &url).await;
    // K6: textos com cara de queda são erros comuns; a sessão segue viva
    for sql in [
        "do $$ begin raise exception 'connection closed by peer; server closed the connection unexpectedly'; end $$",
        "select * from \"lost connection\"",
        "select * from \"broken pipe\"",
        // código de queda levantado pelo usuário (severidade ERROR): a sessão segue viva
        "do $$ begin raise exception 'x' using errcode = '57P01'; end $$",
        "do $$ begin raise exception admin_shutdown; end $$",
        "do $$ begin raise exception 'y' using errcode = '57P05'; end $$",
    ] {
        let e = s.execute(sql, None).await.unwrap_err();
        assert!(!e.is_connection_lost(), "{sql}: {e}");
    }
    assert_eq!(one(&mut s, "select 1").await, "1");
    // queda de verdade (pg_terminate_backend = 57P01 FATAL): reconhecida na 1ª tentativa
    let pid = one(&mut s, "select pg_backend_pid()").await;
    let mut other = connect(&PgDriver, &url).await;
    run(&mut other, &format!("select pg_terminate_backend({pid})")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let e = s.execute("select 1", None).await.unwrap_err();
    assert!(e.is_connection_lost(), "{e}");
}

#[tokio::test]
async fn pg_cursor_sem_locks_e_sem_queda_por_ocioso() {
    let Some(url) = pg_url() else { return };
    let mut s = connect(&PgDriver, &url).await;
    let mut other = connect(&PgDriver, &url).await;
    run(&mut s, "drop table if exists rqdb_k8").await;
    run(&mut s, "create table rqdb_k8 (id int primary key, v int)").await;
    run(&mut s, "insert into rqdb_k8 select g, 0 from generate_series(1, 500) g").await;
    let pid = one(&mut s, "select pg_backend_pid()").await;
    let state = format!("select state from pg_stat_activity where pid = {pid}");
    // K8: FOR UPDATE com limite não deixa cursor nem transação segurando as linhas
    for sql in [
        "select * from rqdb_k8 order by id for update",
        "select * from rqdb_k8 order by id for no key update",
        "select * from rqdb_k8 order by id for share",
    ] {
        let r = s.execute(sql, Some(10)).await.unwrap();
        assert_eq!((r.rows.len(), r.has_more, r.cursor), (10, true, None), "{sql}");
        // o servidor pode ainda estar mandando o resto (active); nunca "idle in transaction"
        let mut st = one(&mut other, &state).await;
        for _ in 0..20 {
            if st != "active" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            st = one(&mut other, &state).await;
        }
        assert_eq!(st, "idle", "{sql}");
        run(&mut other, "set lock_timeout = '1s'").await;
        run(&mut other, "update rqdb_k8 set v = v + 1 where id = 1").await;
    }
    // SELECT comum paginado: cursor numa transação nossa; um
    // idle_in_transaction_session_timeout curto do servidor não derruba a sessão
    run(&mut s, "set idle_in_transaction_session_timeout = '1s'").await;
    let r = s.execute("select * from rqdb_k8 order by id", Some(100)).await.unwrap();
    let c = r.cursor.expect("cursor");
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let p = s.fetch_more(c, 100).await.unwrap().expect("o cursor sobreviveu");
    assert_eq!(text(&p.rows[0][0]), "101");
    s.close_cursor(p.cursor.unwrap()).await.unwrap();
    assert_eq!(one(&mut other, &state).await, "idle");
    // fora do cursor o timeout do usuário continua valendo
    assert_eq!(one(&mut s, "show idle_in_transaction_session_timeout").await, "1s");
    run(&mut s, "reset idle_in_transaction_session_timeout").await;
    limit_zero(&mut s, "select * from rqdb_k8 order by id").await;
    limit_zero(&mut s, "select id, interval '1 day' from rqdb_k8 order by id").await;
    run(&mut s, "drop table rqdb_k8").await;
}

#[tokio::test]
async fn pg_caminho_texto_igual_ao_binario() {
    let Some(url) = pg_url() else { return };
    let mut s = connect(&PgDriver, &url).await;
    run(&mut s, "set datestyle = 'SQL, DMY'; set extra_float_digits = 0; set bytea_output = 'escape'; set timezone = 'America/Sao_Paulo'").await;
    let cols = "date '2024-01-02' d, 0.1::float8 + 0.2::float8 f, '\\x01ff'::bytea b, \
                timestamptz '2024-01-02 10:00:00.5+00' t, '1 2 3'::int2vector v, array['a', 'b c']::text[] tags";
    let bin = run(&mut s, &format!("select {cols}")).await;
    // interval força o protocolo texto (com e sem limite/cursor)
    let txt = run(&mut s, &format!("select {cols}, interval '1 day' i")).await;
    let cur = s.execute(&format!("select {cols}, interval '1 day' i from generate_series(1, 3)"), Some(1)).await.unwrap();
    let more = s.fetch_more(cur.cursor.expect("cursor de texto"), 1).await.unwrap().unwrap();
    for (name, r) in [("texto", &txt), ("cursor", &cur), ("buscar mais", &more)] {
        assert_eq!(r.rows[0][..6], bin.rows[0][..6], "{name}");
    }
    assert_eq!(bin.rows[0][0], Value::Text("2024-01-02".into()));
    assert_eq!(bin.rows[0][1], Value::Float(0.30000000000000004));
    assert_eq!(bin.rows[0][3], Value::Text("2024-01-02 10:00:00.5+00".into()));
    assert_eq!(bin.rows[0][4], Value::Text("1 2 3".into()));
    // B4: array com o nome que se escreve
    let types: Vec<&str> = bin.columns.iter().map(|c| c.type_name.as_str()).collect();
    assert_eq!(types, ["date", "float8", "bytea", "timestamptz", "int2vector", "text[]"]);
    // os SETs do usuário voltam depois da leitura
    let show = run(&mut s, "select current_setting('DateStyle'), current_setting('extra_float_digits'), current_setting('bytea_output')").await;
    assert_eq!(show.rows[0].iter().map(text).collect::<Vec<_>>(), ["SQL, DMY", "0", "escape"]);
}

#[tokio::test]
async fn pg_grid_savepoint_nao_colide() {
    let Some(url) = pg_url() else { return };
    let mut s = connect(&PgDriver, &url).await;
    run(&mut s, "drop table if exists rqdb_sp").await;
    run(&mut s, "create table rqdb_sp (id int)").await;
    run(&mut s, "begin").await;
    run(&mut s, "savepoint rustql_grid").await;
    run(&mut s, "insert into rqdb_sp values (1)").await;
    let r = edit::apply(s.as_mut(), DriverKind::Postgres, &[stmt("insert into rqdb_sp values (2)")], false).await.unwrap();
    assert!(r.in_user_tx);
    // o SAVEPOINT do usuário continua lá
    run(&mut s, "rollback to savepoint rustql_grid").await;
    run(&mut s, "commit").await;
    assert_eq!(one(&mut s, "select count(*) from rqdb_sp").await, "0");
    run(&mut s, "drop table rqdb_sp").await;
}

// ---------------------------------------------------------------- MySQL

fn my_url() -> Option<String> {
    std::env::var("DBVIWEAR_TEST_MY").ok().or_else(|| {
        eprintln!("DBVIWEAR_TEST_MY ausente, pulando");
        None
    })
}

#[tokio::test]
async fn my_usuario_sem_privilegio_grava_no_savepoint() {
    let Some(url) = my_url() else { return };
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    let mut root = MyDriver::mysql().connect(&cfg, pw.as_deref()).await.unwrap();
    let db = cfg.database.clone();
    run(&mut root, "drop user if exists 'rqdb_k3'@'%'").await;
    run(&mut root, "create user 'rqdb_k3'@'%' identified by 'Rqdb_k3_pw9'").await;
    run(&mut root, &format!("grant all on `{db}`.* to 'rqdb_k3'@'%'")).await;
    run(&mut root, "drop table if exists rqdb_k3t").await;
    run(&mut root, "create table rqdb_k3t (id int primary key)").await;
    let mut ucfg = cfg.clone();
    ucfg.user = "rqdb_k3".into();
    let mut s = MyDriver::mysql().connect(&ucfg, Some("Rqdb_k3_pw9")).await.unwrap();
    // sem performance_schema/PROCESS: o teste do SAVEPOINT responde
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    run(&mut s, "start transaction").await;
    run(&mut s, "insert into rqdb_k3t values (4)").await;
    assert_eq!(s.in_transaction().await.unwrap(), Some(true));
    // K3: a gravação do grid não faz START TRANSACTION (COMMIT implícito do INSERT 4)
    let r = edit::apply(s.as_mut(), DriverKind::MySql, &[stmt("insert into rqdb_k3t values (5)")], false).await.unwrap();
    assert!(r.in_user_tx);
    run(&mut s, "rollback").await;
    assert_eq!(one(&mut root, "select count(*) from rqdb_k3t").await, "0");
    // fora de transação: transação própria, confirmada
    let r = edit::apply(s.as_mut(), DriverKind::MySql, &[stmt("insert into rqdb_k3t values (6)")], false).await.unwrap();
    assert!(!r.in_user_tx && r.transactional);
    assert_eq!(one(&mut root, "select count(*) from rqdb_k3t").await, "1");
    // SAVEPOINT do usuário com o nome antigo do grid sobrevive à gravação
    run(&mut s, "start transaction").await;
    run(&mut s, "savepoint rustql_grid").await;
    run(&mut s, "insert into rqdb_k3t values (7)").await;
    edit::apply(s.as_mut(), DriverKind::MySql, &[stmt("insert into rqdb_k3t values (8)")], false).await.unwrap();
    run(&mut s, "rollback to savepoint rustql_grid").await;
    run(&mut s, "commit").await;
    assert_eq!(one(&mut root, "select count(*) from rqdb_k3t").await, "1");
    s.close().await.unwrap();
    run(&mut root, "drop table rqdb_k3t").await;
    run(&mut root, "drop user 'rqdb_k3'@'%'").await;
}

#[tokio::test]
async fn my_queda_so_pelo_codigo_e_wait_timeout() {
    let Some(url) = my_url() else { return };
    let mut s = connect(&MyDriver::mysql(), &url).await;
    // K6
    for sql in [
        "signal sqlstate '45000' set message_text = 'Lost connection to MySQL server during query'",
        "select * from `has gone away`",
        "select * from `broken pipe`",
        // código de queda vindo de SIGNAL: a sessão segue viva (confere com ping)
        "signal sqlstate '45000' set mysql_errno = 2013, message_text = 'x'",
        "signal sqlstate '45000' set mysql_errno = 1927, message_text = 'x'",
        "signal sqlstate '45000' set mysql_errno = 4031, message_text = 'x'",
    ] {
        let e = s.execute(sql, None).await.unwrap_err();
        assert!(!e.is_connection_lost(), "{sql}: {e}");
    }
    assert_eq!(one(&mut s, "select 1").await, "1");
    limit_zero(&mut s, "select 1 union all select 2 union all select 3").await;
    // K7: queda por wait_timeout reconhecida no 1º erro; in_transaction depois dá erro
    run(&mut s, "set session wait_timeout = 1").await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let e = s.execute("select 1", None).await.unwrap_err();
    assert!(e.is_connection_lost(), "{e}");
    assert!(s.in_transaction().await.is_err());
}

// ---------------------------------------------------------------- SQL Server

fn ms_url() -> Option<String> {
    std::env::var("DBVIWEAR_TEST_MS").ok().or_else(|| {
        eprintln!("DBVIWEAR_TEST_MS ausente, pulando");
        None
    })
}

#[tokio::test]
async fn ms_money_exato() {
    let Some(url) = ms_url() else { return };
    let mut s = connect(&MsDriver, &url).await;
    let r = run(
        &mut s,
        "select cast(922337203685477.5807 as money) a, cast(-922337203685477.5808 as money) b, \
         cast(214748.3647 as smallmoney) c, cast(-0.0001 as money) d, cast(null as money) e, \
         cast(12.5 as money) f",
    )
    .await;
    assert_eq!(
        r.rows[0].iter().map(text).collect::<Vec<_>>(),
        ["922337203685477.5807", "-922337203685477.5808", "214748.3647", "-0.0001", "<NULL>", "12.5000"]
    );
    assert_eq!(r.columns[0].type_name, "money");
    // tabela com coluna NOT NULL (FixedLen) e NULL (MONEYN), pelo cursor de API também
    run(&mut s, "create table #m (a money not null, b smallmoney null)").await;
    run(&mut s, "insert into #m values (922337203685477.5807, -214748.3648), (1, null), (2, 3)").await;
    let c = s.execute("select a, b from #m order by a desc", Some(1)).await.unwrap();
    assert_eq!(c.rows[0].iter().map(text).collect::<Vec<_>>(), ["922337203685477.5807", "-214748.3648"]);
}

#[tokio::test]
async fn ms_union_com_limite_para_no_servidor() {
    let Some(url) = ms_url() else { return };
    let mut s = connect(&MsDriver, &url).await;
    let r = s.execute("select n from (values (1), (2), (3)) v(n) union all select n from (values (4), (5)) w(n) order by n desc", Some(2)).await.unwrap();
    assert_eq!((r.rows.iter().map(|x| text(&x[0])).collect::<Vec<_>>(), r.has_more), (vec!["5".to_string(), "4".into()], true));
    // tabela derivada recusada (coluna sem nome): volta ao texto original
    let r = s.execute("select 1 union all select 2", Some(1)).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (1, true));
    // ~4 M de linhas: com o TOP por fora o servidor para no limite
    let t0 = Instant::now();
    let r = s.execute("select a.object_id from sys.all_objects a cross join sys.all_objects b union all select 1", Some(200)).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (200, true));
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    limit_zero(&mut s, "select object_id from sys.all_objects order by object_id").await;
}

#[tokio::test]
async fn ms_queda_so_pelo_codigo() {
    let Some(url) = ms_url() else { return };
    let mut s = connect(&MsDriver, &url).await;
    let e = s.execute("raiserror('Connection reset by peer; broken pipe', 16, 1)", None).await.unwrap_err();
    assert!(!e.is_connection_lost(), "{e}");
    assert_eq!(one(&mut s, "select 1").await, "1");
    let spid = one(&mut s, "select @@spid").await;
    let mut other = connect(&MsDriver, &url).await;
    run(&mut other, &format!("kill {spid}")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let e = s.execute("select 1", None).await.unwrap_err();
    assert!(e.is_connection_lost(), "{e}");
}

#[tokio::test]
async fn ms_arvore_mostra_outros_bancos() {
    let Some(url) = ms_url() else { return };
    let mut s = connect(&MsDriver, &url).await;
    let db = "rqdb_b13";
    run(&mut s, &format!("if db_id('{db}') is not null drop database {db}")).await;
    run(&mut s, &format!("create database {db}")).await;
    run(&mut s, &format!("create table {db}.dbo.b13t (id int primary key, nome varchar(20))")).await;
    let before = one(&mut s, "select db_name()").await;
    let names = |v: &[DbObject], k: ObjectKind| v.iter().filter(|o| o.kind == k).map(|o| o.name.clone()).collect::<Vec<_>>();
    let root = s.children(&vec![]).await.unwrap();
    // N6: só bancos na raiz; o da conexão primeiro (uma vez), com os schemas embaixo
    assert!(names(&root, ObjectKind::Schema).is_empty(), "{root:?}");
    let dbs = names(&root, ObjectKind::Database);
    assert!(dbs.contains(&db.to_string()), "{root:?}");
    assert_eq!(dbs[0], before, "{dbs:?}");
    assert_eq!(dbs.iter().filter(|d| **d == before).count(), 1, "o banco atual não se repete");
    let own = s.children(&vec![before.clone()]).await.unwrap();
    assert!(names(&own, ObjectKind::Schema).contains(&"dbo".to_string()), "{own:?}");
    let p = |x: &[&str]| x.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let schemas = s.children(&p(&[db])).await.unwrap();
    assert!(names(&schemas, ObjectKind::Schema).contains(&"dbo".to_string()));
    let tables = s.children(&p(&[db, "dbo", "tables"])).await.unwrap();
    assert_eq!(names(&tables, ObjectKind::Table), ["b13t"]);
    let cols = s.children(&p(&[db, "dbo", "tables", "b13t", "columns"])).await.unwrap();
    assert_eq!(cols.len(), 2);
    let ddl = s.ddl(&p(&[db, "dbo", "tables", "b13t"])).await.unwrap();
    assert!(ddl.contains("CREATE TABLE [dbo].[b13t]") && ddl.contains("PRIMARY KEY"), "{ddl}");
    let ent = s.entity(&p(&[db, "dbo", "tables", "b13t"])).await.unwrap();
    assert_eq!(ent.columns.len(), 2);
    // a sessão volta ao banco da conexão
    assert_eq!(one(&mut s, "select db_name()").await, before);
    // caminhos de sempre não mudam
    assert!(!s.children(&p(&["dbo"])).await.unwrap().is_empty());
    run(&mut s, &format!("drop database {db}")).await;
}

// ---------------------------------------------------------------- SQLite

#[tokio::test]
async fn lite_queda_e_limite_zero() {
    let file = std::env::temp_dir().join(format!("dbviwear-behav-{}.db", uuid::Uuid::new_v4()));
    let mut s = connect(&SqliteDriver, &format!("sqlite://{}", file.display())).await;
    let e = s.execute("select * from \"broken pipe\"", None).await.unwrap_err();
    assert!(!e.is_connection_lost(), "{e}");
    run(&mut s, "create table t (a int)").await;
    run(&mut s, "insert into t values (1), (2), (3)").await;
    limit_zero(&mut s, "select a from t order by a").await;
    s.close().await.unwrap();
    let _ = std::fs::remove_file(file);
}
