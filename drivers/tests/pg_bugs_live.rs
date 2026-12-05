//! Regressões do driver PostgreSQL (BUGS-TESTE.md). Só rodam com
//!   DBVIWEAR_TEST_PG=postgres://postgres:x@127.0.0.1:55432/postgres
//! Objetos de teste com prefixo `pgfix_`, apagados no fim.

use std::time::{Duration, Instant};

use dbviwear_core::Error;

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, Value};

async fn open_url(url: &str) -> Box<dyn Session> {
    let (cfg, pw) = ConnectionConfig::from_url(url).unwrap();
    dbviwear_drivers::postgres::PgDriver.connect(&cfg, pw.as_deref()).await.unwrap()
}

async fn open() -> Option<Box<dyn Session>> {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else {
        eprintln!("DBVIWEAR_TEST_PG ausente, pulando");
        return None;
    };
    Some(open_url(&url).await)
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

#[tokio::test]
async fn pg_row_limit_spares_server() {
    let Some(mut s) = open().await else { return };
    for i in 0..3 {
        let t = Instant::now();
        s.execute("select generate_series(1, 20000000)", Some(200)).await.unwrap();
        println!("rodada {i}: {:?}", t.elapsed());
    }
    let t0 = Instant::now();
    let r = s.execute("select generate_series(1, 20000000)", Some(200)).await.unwrap();
    let first = t0.elapsed();
    assert_eq!(r.rows.len(), 200);
    assert!(r.has_more);
    let t1 = Instant::now();
    s.execute("select 1", None).await.unwrap();
    let next = t1.elapsed();
    println!("generate_series(1,20M) fetch 200: {first:?}; select 1 seguinte: {next:?}");
    assert!(first < Duration::from_millis(500), "{first:?}");
    assert!(next < Duration::from_millis(200), "{next:?}");
}

/// Valor do driver == texto do próprio servidor (`expr::text`), um por coluna.
async fn same_as_server(s: &mut Box<dyn Session>, exprs: &[&str]) {
    for e in exprs {
        let r = s.execute(&format!("select {e}"), Some(200)).await.unwrap_or_else(|x| panic!("{e}: {x}"));
        let t = s.execute(&format!("select ({e})::text"), None).await.unwrap();
        assert_eq!(text(&r.rows[0][0]), text(&t.rows[0][0]), "{e} (tipo {})", r.columns[0].type_name);
    }
}

#[tokio::test]
async fn pg_arrays_quoted_and_multidim() {
    let Some(mut s) = open().await else { return };
    let r = s.execute(r#"select '{"com,virgula","x\"y",NULL,"NULL",""," a"}'::text[]"#, None).await.unwrap();
    assert_eq!(r.rows[0][0], Value::Text(r#"{"com,virgula","x\"y",NULL,"NULL",""," a"}"#.into()));
    // B4: nome como se escreve, não o interno `_text`
    assert_eq!(r.columns[0].type_name, "text[]");
    let r = s.execute("select array[[1,2],[3,4]]::int[]", None).await.unwrap();
    assert_eq!(r.rows[0][0], Value::Text("{{1,2},{3,4}}".into()));
    same_as_server(&mut s, &[
        "array[[1,2],[3,4]]::int[]",
        "'[0:1]={7,8}'::int[]",
        "'{}'::int[]",
        "array[true,false,null]",
        "array[0.1::float8, 1e20, 'NaN', '-Infinity', 1.5e-5]",
        "array[0.1::real, 1e6::real]",
        r"array['\x01ff'::bytea]",
        "array['2024-01-02 03:04:05.5'::timestamp]",
        "array['2024-01-02'::date, 'infinity']",
        "array[12.50::numeric]",
        r#"array['{"a": 1}'::jsonb]"#,
        "array[[['a b']]]::text[]",
        "array['x'::varchar(3), null]",
        "array[interval '1 day']",
        "array['10.0.0.1'::inet]",
    ]).await;
}

#[tokio::test]
async fn pg_values_render_like_server() {
    let Some(mut s) = open().await else { return };
    same_as_server(&mut s, &[
        "'infinity'::timestamp", "'-infinity'::timestamptz", "'infinity'::date", "'-infinity'::date",
        "'294276-12-31'::date", "'0044-03-15 BC'::date", "'0044-03-15 10:00:00 BC'::timestamp",
        "'24:00:00'::time", "'10:00:00.25'::time", "'2024-01-02 03:04:05.271452'::timestamp",
        "'2024-01-02'::date", "'12:00:00-03:30'::timetz", "'12:00:00+05'::timetz",
        "interval '1 year 2 mons 3 days 04:05:06.5'", "interval '-1 day +02:00'", "'12.34'::money",
        "'10.0.0.0/8'::cidr", "'10.1.2.3/24'::inet", "'08:00:2b:01:02:03'::macaddr", "B'1010'::bit(4)", "B'101'::varbit",
        "point(1.5, 2)", "'((0,0),(1,1))'::box", "'<(1,1),2>'::circle", "to_tsvector('simple', 'a b')",
        "int4range(1, 5)", "'pg_class'::regclass", "row(1, 'a b', null)", "'12:34'::time",
        "'{\"b\":1,\"a\":12345678901234567890123,\"c\":1.10,\"b\":2}'::json",
        "'{\"b\":1,\"a\":12345678901234567890123,\"c\":1.10}'::jsonb",
        "12345.678::numeric", "'NaN'::numeric", "'x'::\"char\"", "gen_random_uuid() is not null",
    ]).await;
    // timestamptz no formato do psql, em UTC
    s.execute("set time zone 'UTC'", None).await.unwrap();
    same_as_server(&mut s, &["'2026-12-04 12:05:26.271452+00'::timestamptz", "'2026-12-04 12:05:26+00'::timestamptz", "'0044-03-15 10:00:00+00 BC'::timestamptz"]).await;
    s.execute("reset time zone", None).await.unwrap();
    // números continuam números
    let r = s.execute("select 0.1::real, 'NaN'::float8, '-Infinity'::float4, 7::int2, 1.5::float8", None).await.unwrap();
    assert_eq!(r.rows[0][0], Value::Float(0.1));
    assert!(matches!(r.rows[0][1], Value::Float(f) if f.is_nan()));
    assert_eq!(r.rows[0][2], Value::Float(f64::NEG_INFINITY));
    assert_eq!(r.rows[0][3], Value::Int(7));
    // mesma coisa pelo caminho de texto (coluna interval junto)
    let r = s.execute("select 0.1::real, 'NaN'::float8, 7::int2, true, '\\x0102'::bytea, null::int, interval '1 day'", None).await.unwrap();
    assert_eq!(r.rows[0][0], Value::Float(0.1));
    assert!(matches!(r.rows[0][1], Value::Float(f) if f.is_nan()));
    assert_eq!((r.rows[0][2].clone(), r.rows[0][3].clone()), (Value::Int(7), Value::Bool(true)));
    assert_eq!(r.rows[0][4], Value::Bytes("AQI=".into()));
    assert_eq!(r.rows[0][5], Value::Null);
    // tabela com infinity e tipos variados abre inteira (paginada, cursor de texto)
    s.execute("drop table if exists pgfix_vals", None).await.unwrap();
    s.execute("create table pgfix_vals (id int, valid_until timestamp, iv interval, ip inet)", None).await.unwrap();
    s.execute("insert into pgfix_vals select g, case when g % 2 = 0 then 'infinity'::timestamp else '2024-01-01' end, interval '1h' * g, '10.0.0.1' from generate_series(1, 50) g", None).await.unwrap();
    let r = s.execute("select * from pgfix_vals order by id", Some(10)).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (10, true));
    assert_eq!(r.rows[1][1], Value::Text("infinity".into()));
    assert_eq!(r.rows[1][2], Value::Text("02:00:00".into()));
    let r = s.execute("select * from pgfix_vals order by id", None).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (50, false));
    s.execute("drop table pgfix_vals", None).await.unwrap();
}

#[tokio::test]
async fn pg_multi_statement_and_notices() {
    let Some(mut s) = open().await else { return };
    let r = s.execute("select 1 as a; select 2 as b", None).await.unwrap();
    assert_eq!(r.columns[0].name, "a");
    assert_eq!(r.rows, vec![vec![Value::Text("1".into())]]);
    assert!(r.notices.iter().any(|n| n.contains("2 conjuntos")), "{:?}", r.notices);
    s.execute("drop table if exists pgfix_m", None).await.unwrap();
    let r = s.execute("create table pgfix_m (a int); insert into pgfix_m values (1), (2)", None).await.unwrap();
    assert_eq!(r.affected, Some(2));
    s.execute("drop table pgfix_m", None).await.unwrap();
    let r = s.execute("do $$ begin raise notice 'olá %', 42; end $$", None).await.unwrap();
    assert_eq!(r.notices, vec!["NOTICE: olá 42".to_string()]);
    // select sem colunas
    let r = s.execute("select", None).await.unwrap();
    assert_eq!((r.columns.len(), r.affected), (0, None));
    // statement_timeout não é "consulta cancelada"
    s.execute("set statement_timeout = 100", None).await.unwrap();
    let e = s.execute("select pg_sleep(1)", None).await.unwrap_err();
    assert!(matches!(&e, Error::Database(m) if m.contains("statement timeout")), "{e}");
    s.execute("reset statement_timeout", None).await.unwrap();
}

#[tokio::test]
async fn pg_cancel_idle_does_not_hit_next() {
    let Some(mut s) = open().await else { return };
    let h = s.cancel_handle().unwrap();
    h.cancel().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    s.execute("select pg_sleep(0.3)", None).await.expect("a instrução seguinte não pode ser cancelada");
    // cancelar de verdade continua funcionando
    let h2 = h.clone();
    let t = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        h2.cancel().await.unwrap();
    });
    let e = s.execute("select pg_sleep(10)", None).await.unwrap_err();
    t.await.unwrap();
    assert!(matches!(e, Error::Cancelled), "{e}");
}

#[tokio::test]
async fn pg_in_transaction_and_portal_in_user_tx() {
    let Some(mut s) = open().await else { return };
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    s.execute("drop table if exists pgfix_tx", None).await.unwrap();
    s.execute("create table pgfix_tx (a int)", None).await.unwrap();
    s.execute("begin", None).await.unwrap();
    assert_eq!(s.in_transaction().await.unwrap(), Some(true));
    s.execute("insert into pgfix_tx values (3)", None).await.unwrap();
    // select limitado dentro da transação do usuário: não confirma nem desfaz nada
    let r = s.execute("select generate_series(1, 1000)", Some(10)).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (10, true));
    assert!(r.notices.is_empty(), "{:?}", r.notices);
    let r = s.execute("select a, interval '1 day' from pgfix_tx", Some(10)).await.unwrap();
    assert_eq!(r.rows.len(), 1);
    assert_eq!(s.in_transaction().await.unwrap(), Some(true));
    s.execute("rollback", None).await.unwrap();
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    let r = s.execute("select count(*) from pgfix_tx", Some(10)).await.unwrap();
    assert_eq!(r.rows[0][0], Value::Int(0));
    // transação abortada continua "em transação"
    s.execute("begin", None).await.unwrap();
    assert!(s.execute("select 1/0", Some(10)).await.is_err());
    assert_eq!(s.in_transaction().await.unwrap(), Some(true));
    assert!(s.execute("select 1", Some(10)).await.is_err());
    s.execute("rollback", None).await.unwrap();
    // fora de transação, select limitado confirma o que fez (insert ... returning)
    let r = s.execute("insert into pgfix_tx select generate_series(1, 30) returning a", Some(5)).await.unwrap();
    assert_eq!(r.rows.len(), 5);
    let r = s.execute("with x as (insert into pgfix_tx values (99) returning a) select a, interval '1h' from x", Some(5)).await.unwrap();
    assert_eq!(r.rows.len(), 1);
    let r = s.execute("select count(*) from pgfix_tx", None).await.unwrap();
    assert_eq!(r.rows[0][0], Value::Int(31));
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    s.execute("drop table pgfix_tx", None).await.unwrap();
}

#[tokio::test]
async fn pg_read_only_cannot_be_undone() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else { return };
    let mut w = open_url(&url).await;
    w.execute("drop table if exists pgfix_ro", None).await.unwrap();
    w.execute("create table pgfix_ro (a int)", None).await.unwrap();
    let (mut cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    cfg.read_only = true;
    let mut s = dbviwear_drivers::postgres::PgDriver.connect(&cfg, pw.as_deref()).await.unwrap();
    for q in [
        "set session characteristics as transaction read write",
        "SET SESSION CHARACTERISTICS AS TRANSACTION READ /* x */ WRITE",
        "set default_transaction_read_only = off",
        "begin read write",
        "start transaction isolation level serializable, read write",
        "select set_config('default_transaction_read_only', 'off', false)",
        "insert into pgfix_ro values (1); select 1",
    ] {
        assert!(s.execute(q, None).await.is_err(), "{q}");
    }
    // nem por DO montando o nome: a instrução roda dentro de BEGIN READ ONLY
    let _ = s.execute("do $$ begin perform set_config('default_transaction_' || 'read_only', 'off', false); commit; insert into pgfix_ro values (1); end $$", None).await;
    let _ = s.execute("insert into pgfix_ro values (2)", None).await;
    let _ = s.execute("call pgfix_nao_existe()", None).await;
    s.execute("begin", None).await.unwrap();
    assert!(s.execute("insert into pgfix_ro values (3)", None).await.is_err());
    s.execute("rollback", None).await.unwrap();
    assert_eq!(s.execute("select 1", Some(10)).await.unwrap().rows.len(), 1);
    assert_eq!(s.execute("select interval '1 day'", Some(10)).await.unwrap().rows.len(), 1);
    s.execute("show transaction_read_only", None).await.unwrap();
    let r = w.execute("select count(*) from pgfix_ro", None).await.unwrap();
    assert_eq!(r.rows[0][0], Value::Int(0));
    w.execute("drop table pgfix_ro", None).await.unwrap();
}

#[tokio::test]
async fn pg_table_ddl_complete() {
    let Some(mut s) = open().await else { return };
    for q in [
        "drop schema if exists pgfix_ddl cascade",
        "create schema pgfix_ddl",
        r#"create unlogged table pgfix_ddl.t (id int generated always as identity primary key, b int generated by default as identity, a int, d int generated always as (a * 2) stored, n text collate "C", m text)"#,
        "create table pgfix_ddl.p (id int not null, k date) partition by range (k)",
        "create table pgfix_ddl.p1 partition of pgfix_ddl.p for values from ('2024-01-01') to ('2025-01-01')",
        "create materialized view pgfix_ddl.mv as select 1 as x",
    ] {
        s.execute(q, None).await.unwrap_or_else(|e| panic!("{q}: {e}"));
    }
    let p = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let ddl = s.ddl(&p(&["pgfix_ddl", "tables", "t"])).await.unwrap();
    println!("{ddl}");
    for want in ["CREATE UNLOGGED TABLE", "GENERATED ALWAYS AS IDENTITY", "GENERATED BY DEFAULT AS IDENTITY", "GENERATED ALWAYS AS ((a * 2)) STORED", r#"COLLATE "C""#] {
        assert!(ddl.contains(want), "{want}\n{ddl}");
    }
    assert!(!ddl.contains("DEFAULT (a"), "{ddl}");
    let pd = s.ddl(&p(&["pgfix_ddl", "tables", "p"])).await.unwrap();
    assert!(pd.contains("PARTITION BY RANGE (k)"), "{pd}");
    let p1 = s.ddl(&p(&["pgfix_ddl", "tables", "p1"])).await.unwrap();
    assert!(p1.contains("PARTITION OF pgfix_ddl.p") && p1.contains("FOR VALUES FROM ('2024-01-01') TO ('2025-01-01')"), "{p1}");
    let mv = s.ddl(&p(&["pgfix_ddl", "views", "mv"])).await.unwrap();
    assert!(mv.starts_with("CREATE MATERIALIZED VIEW"), "{mv}");
    // os DDLs gerados recriam os objetos
    s.execute("drop schema pgfix_ddl cascade", None).await.unwrap();
    s.execute("create schema pgfix_ddl", None).await.unwrap();
    for d in [&ddl, &pd, &p1, &mv] {
        s.execute(&format!("do $do$ begin execute $x${}$x$; end $do$", d.trim_end_matches(';')), None).await.unwrap_or_else(|e| panic!("{d}: {e}"));
    }
    let tables = s.children(&p(&["pgfix_ddl", "tables"])).await.unwrap();
    let names: Vec<_> = tables.iter().map(|o| o.name.as_str()).collect();
    assert_eq!(names, ["p", "t"]);
    s.execute("drop schema pgfix_ddl cascade", None).await.unwrap();
}
