//! Gravação do grid / cópia de tabela x transação aberta pelo usuário na MESMA
//! sessão (o editor e o grid dividem a sessão), floats extremos, DDL do MySQL e
//! cópia entre bancos, contra servidores reais. Só roda com as variáveis:
//!   DBVIWEAR_TEST_PG=postgres://postgres@127.0.0.1:55432/postgres
//!   DBVIWEAR_TEST_MY=mysql://root:***@127.0.0.1:53306/app
//!   DBVIWEAR_TEST_MS=mssql://sa:***@127.0.0.1:51433/master   (só o teste de fuso)
//! Objetos com prefixo `corefix_`, apagados no fim.

use dbviwear_core::ddlgen::{ColumnDef, Ddl, DdlOp, Dialect};
use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::edit::{self, EditRequest, EditTable, RowChange};
use dbviwear_core::model::{ConnectionConfig, DriverKind, Value};
use dbviwear_core::transfer as tr;

async fn open(drv: &dyn Driver, url: &str) -> Box<dyn Session> {
    let (cfg, pw) = ConnectionConfig::from_url(url).unwrap();
    drv.connect(&cfg, pw.as_deref()).await.unwrap()
}

async fn run(s: &mut Box<dyn Session>, sql: &str) {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

async fn ids(s: &mut Box<dyn Session>, table: &str) -> Vec<i64> {
    s.execute(&format!("select id from {table} order by id"), None)
        .await
        .unwrap()
        .rows
        .into_iter()
        .map(|r| match &r[0] {
            Value::Int(i) => *i,
            Value::Text(t) => t.parse().unwrap(),
            v => panic!("{v:?}"),
        })
        .collect()
}

fn req(d: DriverKind, changes: Vec<RowChange>) -> EditRequest {
    EditRequest { dialect: d, table: EditTable { schema: None, name: "corefix_tx".into() }, system_naming: false, changes }
}

fn ins(id: i64) -> RowChange {
    RowChange::Insert { values: vec![("id".into(), Value::Int(id).into()), ("v".into(), Value::Text("grid".into()).into())] }
}

/// UPDATE de uma linha que não existe: afeta 0 linhas, a gravação falha.
fn bad_update() -> RowChange {
    RowChange::Update { key: vec![("id".into(), Value::Int(99))], set: vec![("v".into(), Value::Text("x".into()).into())] }
}

/// Roteiro comum (PG e MySQL): `begin` é o BEGIN do usuário no editor.
async fn user_tx_scenario(s: &mut Box<dyn Session>, other: &mut Box<dyn Session>, d: DriverKind, begin: &str) {
    run(s, "drop table if exists corefix_tx").await;
    run(s, "create table corefix_tx (id int primary key, v varchar(20))").await;
    assert_eq!(s.in_transaction().await.unwrap(), Some(false), "sem transação aberta");

    // repro 1: BEGIN + INSERT no editor; gravação do grid que FALHA não desfaz o INSERT
    run(s, begin).await;
    run(s, "insert into corefix_tx values (3, 'user')").await;
    assert_eq!(s.in_transaction().await.unwrap(), Some(true), "{begin} aberto");
    let e = edit::apply(s.as_mut(), d, &edit::statements(&req(d, vec![ins(5), bad_update()])).unwrap(), false).await.unwrap_err().to_string();
    assert!(e.contains("nada foi gravado") && e.contains("continua pendente"), "{e}");
    assert_eq!(ids(s, "corefix_tx").await, [3], "INSERT do usuário continua pendente, o do grid foi desfeito");
    assert_eq!(s.in_transaction().await.unwrap(), Some(true));
    // erro do banco (PK duplicada) dentro da transação: no PG a transação fica abortada
    // até o ROLLBACK TO SAVEPOINT; depois continua usável
    let e = edit::apply(s.as_mut(), d, &edit::statements(&req(d, vec![ins(3)])).unwrap(), false).await.unwrap_err().to_string();
    assert!(e.contains("continua pendente"), "{e}");
    // gravação que dá certo: fica dentro da transação do usuário, sem COMMIT
    let rep = edit::apply(s.as_mut(), d, &edit::statements(&req(d, vec![ins(4)])).unwrap(), false).await.unwrap();
    assert!(rep.in_user_tx && rep.transactional, "{rep:?}");
    assert_eq!(ids(s, "corefix_tx").await, [3, 4]);
    assert!(ids(other, "corefix_tx").await.is_empty(), "nada confirmado ainda (outra sessão não vê)");
    run(s, "commit").await;
    assert_eq!(ids(other, "corefix_tx").await, [3, 4], "visível depois do COMMIT do usuário");

    // repro 2: gravação do grid que dá certo NÃO confirma o trabalho do usuário;
    // o ROLLBACK dele desfaz os dois
    run(s, begin).await;
    run(s, "insert into corefix_tx values (1, 'user')").await;
    let rep = edit::apply(s.as_mut(), d, &edit::statements(&req(d, vec![ins(2)])).unwrap(), false).await.unwrap();
    assert!(rep.in_user_tx);
    run(s, "rollback").await;
    assert_eq!(ids(s, "corefix_tx").await, [3, 4]);
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));

    // sem transação do usuário: BEGIN/COMMIT próprios, como antes
    let rep = edit::apply(s.as_mut(), d, &edit::statements(&req(d, vec![ins(6)])).unwrap(), false).await.unwrap();
    assert!(!rep.in_user_tx && rep.transactional);
    assert_eq!(ids(other, "corefix_tx").await, [3, 4, 6]);
    assert_eq!(s.in_transaction().await.unwrap(), Some(false));
    run(s, "drop table corefix_tx").await;
}

#[tokio::test]
async fn pg_grid_save_inside_user_transaction() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else { return eprintln!("DBVIWEAR_TEST_PG ausente, pulando") };
    let drv = dbviwear_drivers::postgres::PgDriver;
    let (mut s, mut other) = (open(&drv, &url).await, open(&drv, &url).await);
    user_tx_scenario(&mut s, &mut other, DriverKind::Postgres, "begin").await;
}

#[tokio::test]
async fn mysql_grid_save_inside_user_transaction() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MY") else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let drv = dbviwear_drivers::mysql::MyDriver::mysql();
    let (mut s, mut other) = (open(&drv, &url).await, open(&drv, &url).await);
    user_tx_scenario(&mut s, &mut other, DriverKind::MySql, "start transaction").await;
}

fn upd_float(d: DriverKind, table: &str, id: i64, f: f64) -> dbviwear_core::Result<Vec<edit::EditStatement>> {
    edit::statements(&EditRequest {
        dialect: d,
        table: EditTable { schema: None, name: table.into() },
        system_naming: false,
        changes: vec![RowChange::Update { key: vec![("id".into(), Value::Int(id))], set: vec![("f".into(), Value::Float(f).into())] }],
    })
}

async fn float_at(s: &mut Box<dyn Session>, table: &str, id: i64) -> Value {
    s.execute(&format!("select f from {table} where id = {id}"), None).await.unwrap().rows.remove(0).remove(0)
}

#[tokio::test]
async fn floats_extremes_pg_mysql_sqlite() {
    // SQLite: infinito como 9e999; NaN recusado (o SQLite guardaria NULL)
    {
        let drv = dbviwear_drivers::sqlite::SqliteDriver;
        let file = std::env::temp_dir().join(format!("corefix_f_{}.db", uuid::Uuid::new_v4()));
        let mut s = open(&drv, &format!("sqlite://{}", file.display())).await;
        run(&mut s, "create table corefix_f (id integer primary key, f real)").await;
        run(&mut s, "insert into corefix_f values (1, 0), (2, 0)").await;
        for (id, f) in [(1, f64::INFINITY), (2, f64::NEG_INFINITY)] {
            edit::apply(s.as_mut(), DriverKind::Sqlite, &upd_float(DriverKind::Sqlite, "corefix_f", id, f).unwrap(), false).await.unwrap();
            assert_eq!(float_at(&mut s, "corefix_f", id).await, Value::Float(f));
        }
        assert!(upd_float(DriverKind::Sqlite, "corefix_f", 1, f64::NAN).is_err());
        edit::apply(s.as_mut(), DriverKind::Sqlite, &upd_float(DriverKind::Sqlite, "corefix_f", 1, 1e308).unwrap(), false).await.unwrap();
        assert_eq!(float_at(&mut s, "corefix_f", 1).await, Value::Float(1e308));
    }
    if let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") {
        let mut s = open(&dbviwear_drivers::postgres::PgDriver, &url).await;
        run(&mut s, "drop table if exists corefix_f").await;
        run(&mut s, "create table corefix_f (id int primary key, f float8)").await;
        run(&mut s, "insert into corefix_f values (1, 0), (2, 0), (3, 0), (4, 0)").await;
        for (id, f) in [(1, f64::INFINITY), (2, f64::NEG_INFINITY), (3, 1e308), (4, 2.5e-300)] {
            edit::apply(s.as_mut(), DriverKind::Postgres, &upd_float(DriverKind::Postgres, "corefix_f", id, f).unwrap(), false).await.unwrap();
            assert_eq!(float_at(&mut s, "corefix_f", id).await, Value::Float(f));
        }
        edit::apply(s.as_mut(), DriverKind::Postgres, &upd_float(DriverKind::Postgres, "corefix_f", 1, f64::NAN).unwrap(), false).await.unwrap();
        let v = float_at(&mut s, "corefix_f", 1).await;
        assert!(matches!(v, Value::Float(f) if f.is_nan()), "{v:?}");
        // o JSON para o frontend leva o texto, e volta
        let j = serde_json::to_string(&v).unwrap();
        assert_eq!(j, r#"{"t":"float","v":"NaN"}"#);
        // NaN como chave (WHERE f = 'NaN'::float8) acha a linha no PG
        let del = edit::statements(&EditRequest {
            dialect: DriverKind::Postgres,
            table: EditTable { schema: None, name: "corefix_f".into() },
            system_naming: false,
            changes: vec![RowChange::Delete { key: vec![("f".into(), serde_json::from_str(&j).unwrap())] }],
        })
        .unwrap();
        edit::apply(s.as_mut(), DriverKind::Postgres, &del, false).await.unwrap();
        run(&mut s, "drop table corefix_f").await;
    }
    if let Ok(url) = std::env::var("DBVIWEAR_TEST_MY") {
        let mut s = open(&dbviwear_drivers::mysql::MyDriver::mysql(), &url).await;
        run(&mut s, "drop table if exists corefix_f").await;
        run(&mut s, "create table corefix_f (id int primary key, f double)").await;
        run(&mut s, "insert into corefix_f values (1, 0), (2, 0)").await;
        // 1e308 como literal científico: o MySQL lê DOUBLE (309 dígitos seriam DECIMAL)
        for (id, f) in [(1, 1e308), (2, -1.7976931348623157e308)] {
            edit::apply(s.as_mut(), DriverKind::MySql, &upd_float(DriverKind::MySql, "corefix_f", id, f).unwrap(), false).await.unwrap();
            assert_eq!(float_at(&mut s, "corefix_f", id).await, Value::Float(f));
        }
        let e = upd_float(DriverKind::MySql, "corefix_f", 1, f64::INFINITY).unwrap_err().to_string();
        assert!(e.contains("Infinity"), "{e}");
        run(&mut s, "drop table corefix_f").await;
    }
}

fn change(from: ColumnDef, to: ColumnDef, ty: &str, extra: Option<String>, cs: Option<String>, co: Option<String>, ge: Option<String>) -> DdlOp {
    DdlOp::AlterColumn {
        schema: None,
        table: "corefix_ddl".into(),
        from,
        to,
        from_type: Some(ty.into()),
        extra,
        from_charset: cs,
        from_collation: co,
        generation_expr: ge,
    }
}

fn text(v: &Value) -> Option<String> {
    match v {
        Value::Text(s) => Some(s.clone()),
        Value::Bytes(_) | Value::Null => None,
        v => Some(format!("{v:?}")),
    }
}

/// CHANGE COLUMN do MySQL só com o comentário mudado: charset/collation, coluna
/// gerada e INVISIBLE continuam como estavam.
#[tokio::test]
async fn mysql_change_column_keeps_definition() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MY") else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let mut s = open(&dbviwear_drivers::mysql::MyDriver::mysql(), &url).await;
    run(&mut s, "drop table if exists corefix_ddl").await;
    run(
        &mut s,
        "create table corefix_ddl (id int primary key, nome varchar(20) character set latin1 collate latin1_bin not null default 'a;b', \
         a int, g int generated always as (a * 2) virtual, st varchar(30) generated always as (concat(nome, '-x')) stored, \
         h int invisible, u timestamp null default current_timestamp on update current_timestamp)",
    )
    .await;
    let q = "select column_name, column_type, extra, character_set_name, collation_name, generation_expression, column_default \
             from information_schema.columns where table_schema = database() and table_name = 'corefix_ddl' order by ordinal_position";
    let before = s.execute(q, None).await.unwrap().rows;
    let ddl = Ddl::new(Dialect::MySql);
    for r in &before {
        let name = text(&r[0]).unwrap();
        if name == "id" {
            continue;
        }
        let ty = text(&r[1]).unwrap();
        let mut from = ColumnDef { name: name.clone(), data_type: ty.clone(), nullable: name != "nome", ..Default::default() };
        from.default = match name.as_str() {
            "nome" => Some("'a;b'".into()),
            "u" => Some("CURRENT_TIMESTAMP".into()),
            _ => None,
        };
        let mut to = from.clone();
        to.comment = Some(format!("comentário de {name}"));
        let op = change(from, to, &ty, text(&r[2]), text(&r[3]), text(&r[4]), text(&r[5]).filter(|x| !x.is_empty()));
        for sql in ddl.script(&op).unwrap() {
            println!("{sql}");
            run(&mut s, &sql).await;
        }
    }
    let after = s.execute(q, None).await.unwrap().rows;
    // o MySQL reescreve o introdutor de charset dos literais da expressão gerada
    // (`_utf8mb4'-x'` vira `_latin1'-x'` por causa da coluna latin1): mesmo valor
    let norm = |rows: &[Vec<Value>]| -> Vec<Vec<Value>> {
        rows.iter()
            .map(|r| {
                r.iter()
                    .map(|v| match v {
                        Value::Text(t) => Value::Text(t.replace("_utf8mb4", "_cs").replace("_latin1", "_cs")),
                        v => v.clone(),
                    })
                    .collect()
            })
            .collect()
    };
    assert_eq!(norm(&before), norm(&after), "nada além do comentário mudou");
    let c = s.execute("select count(*) from information_schema.columns where table_schema = database() and table_name = 'corefix_ddl' and column_comment like 'comentário de %'", None).await.unwrap();
    assert_eq!(c.rows[0][0], Value::Int(6), "os 6 comentários gravados");
    run(&mut s, "drop table corefix_ddl").await;
}

/// Palavras reservadas do PG no DDL gerado.
#[tokio::test]
async fn pg_reserved_names() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else { return eprintln!("DBVIWEAR_TEST_PG ausente, pulando") };
    let mut s = open(&dbviwear_drivers::postgres::PgDriver, &url).await;
    run(&mut s, "drop table if exists corefix_kw").await;
    let ddl = Ddl::new(Dialect::Postgres);
    let cols = ["window", "array", "both", "cast", "verbose", "collation"]
        .iter()
        .map(|n| ColumnDef { name: n.to_string(), data_type: "integer".into(), nullable: true, ..Default::default() })
        .collect();
    for sql in ddl.script(&DdlOp::CreateTable { schema: None, name: "corefix_kw".into(), columns: cols, system_name: None, comment: None }).unwrap() {
        run(&mut s, &sql).await;
    }
    for sql in ddl.script(&DdlOp::RenameColumn { schema: None, table: "corefix_kw".into(), column: "window".into(), new_name: "lateral".into() }).unwrap() {
        run(&mut s, &sql).await;
    }
    run(&mut s, "drop table corefix_kw").await;
}

/// Cópia MySQL -> PG dos tipos do relatório: bit(1), bigint unsigned máximo,
/// data zero, TIME fora de 24h, DATETIME; e PG -> PG com array.
#[tokio::test]
async fn copy_mysql_to_pg_types() {
    let (Ok(my), Ok(pg)) = (std::env::var("DBVIWEAR_TEST_MY"), std::env::var("DBVIWEAR_TEST_PG")) else {
        return eprintln!("DBVIWEAR_TEST_MY/PG ausentes, pulando");
    };
    let mut src = open(&dbviwear_drivers::mysql::MyDriver::mysql(), &my).await;
    let mut dst = open(&dbviwear_drivers::postgres::PgDriver, &pg).await;
    run(&mut src, "set session sql_mode = ''").await;
    run(&mut src, "drop table if exists corefix_cp").await;
    run(
        &mut src,
        "create table corefix_cp (id int primary key, b bit(1), u bigint unsigned, ui int unsigned, d date, dt datetime, t time)",
    )
    .await;
    run(
        &mut src,
        "insert into corefix_cp values (1, b'1', 18446744073709551615, 4294967295, '0000-00-00', '0000-00-00 00:00:00', '-838:59:59'), \
         (2, b'0', 0, 0, '2024-02-29', '2024-02-29 10:20:30', '838:59:59')",
    )
    .await;
    let types = ["int", "bit(1)", "bigint unsigned", "int unsigned", "date", "datetime", "time"];
    let names = ["id", "b", "u", "ui", "d", "dt", "t"];
    let dst_types: Vec<String> = types.iter().map(|t| tr::suggest_type(DriverKind::MySql, Dialect::Postgres, t)).collect();
    assert_eq!(dst_types, ["integer", "boolean", "numeric(20,0)", "bigint", "date", "timestamp", "interval"]);
    let notes = tr::plan_notes(DriverKind::MySql, Dialect::Postgres, &types);
    assert!(notes.iter().any(|n| n.contains("datas zero")), "{notes:?}");

    run(&mut dst, "drop table if exists corefix_cp").await;
    let cols: Vec<String> = names.iter().zip(&dst_types).map(|(n, t)| format!("{n} {t}")).collect();
    run(&mut dst, &format!("create table corefix_cp ({})", cols.join(", "))).await;
    let cats: Vec<tr::Cat> = dst_types.iter().map(|t| tr::classify(t)).collect();
    let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    let page = src.execute(&tr::page_sql(DriverKind::MySql, "corefix_cp", &names, None, &["id".into()], 0, 100), None).await.unwrap();
    for sql in tr::insert_batches(DriverKind::Postgres, "corefix_cp", &names, &cats, &page.rows, 100, 1 << 20).unwrap() {
        run(&mut dst, &sql).await;
    }
    let r = dst
        .execute("select id, b::text, u::text, ui::text, d::text, dt::text, t::text from corefix_cp order by id", None)
        .await
        .unwrap()
        .rows;
    let t = |s: &str| Value::Text(s.into());
    assert_eq!(r[0], [Value::Int(1), t("true"), t("18446744073709551615"), t("4294967295"), Value::Null, Value::Null, t("-838:59:59")]);
    assert_eq!(r[1], [Value::Int(2), t("false"), t("0"), t("0"), t("2024-02-29"), t("2024-02-29 10:20:30"), t("838:59:59")]);
    run(&mut src, "drop table corefix_cp").await;
    run(&mut dst, "drop table corefix_cp").await;

    // PG -> PG: array mantém o tipo
    assert_eq!(tr::suggest_type(DriverKind::Postgres, Dialect::Postgres, "integer[]"), "integer[]");
    run(&mut dst, "drop table if exists corefix_arr").await;
    run(&mut dst, "drop table if exists corefix_arr2").await;
    run(&mut dst, "create table corefix_arr (id int primary key, a integer[])").await;
    run(&mut dst, "insert into corefix_arr values (1, '{1,2,3}'), (2, null)").await;
    run(&mut dst, "create table corefix_arr2 (id int primary key, a integer[])").await;
    let names = vec!["id".to_string(), "a".to_string()];
    let page = dst.execute(&tr::page_sql(DriverKind::Postgres, "corefix_arr", &names, None, &["id".into()], 0, 100), None).await.unwrap();
    let cats = [tr::classify("integer"), tr::classify("integer[]")];
    for sql in tr::insert_batches(DriverKind::Postgres, "corefix_arr2", &names, &cats, &page.rows, 100, 1 << 20).unwrap() {
        run(&mut dst, &sql).await;
    }
    let r = dst.execute("select a::text from corefix_arr2 order by id", None).await.unwrap().rows;
    assert_eq!(r, [vec![t("{1,2,3}")], vec![Value::Null]]);
    run(&mut dst, "drop table corefix_arr").await;
    run(&mut dst, "drop table corefix_arr2").await;
}

/// Regra de fuso: datetimeoffset do SQL Server e timestamptz do PG chegam ao MySQL
/// (sem fuso) como o mesmo instante em UTC.
#[tokio::test]
async fn copy_timezones_to_mysql() {
    let Ok(my) = std::env::var("DBVIWEAR_TEST_MY") else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let mut dst = open(&dbviwear_drivers::mysql::MyDriver::mysql(), &my).await;
    let mut srcs: Vec<(DriverKind, Box<dyn Session>, &str)> = Vec::new();
    if let Ok(pg) = std::env::var("DBVIWEAR_TEST_PG") {
        let mut s = open(&dbviwear_drivers::postgres::PgDriver, &pg).await;
        run(&mut s, "set timezone = 'America/Sao_Paulo'").await;
        srcs.push((DriverKind::Postgres, s, "select '2024-01-01 01:30:00+03'::timestamptz"));
    }
    if let Ok(ms) = std::env::var("DBVIWEAR_TEST_MS") {
        let s = open(&dbviwear_drivers::mssql::MsDriver, &ms).await;
        srcs.push((DriverKind::MsSql, s, "select cast('2024-01-01 01:30:00 +03:00' as datetimeoffset(0))"));
    }
    run(&mut dst, "drop table if exists corefix_tz").await;
    run(&mut dst, "create table corefix_tz (src varchar(10), ts datetime(6))").await;
    for (k, mut s, q) in srcs {
        let v = s.execute(q, None).await.unwrap().rows.remove(0).remove(0);
        println!("{k:?}: {v:?}");
        let cats = [tr::Cat::Text, tr::classify("DATETIME(6)")];
        let rows = vec![vec![Value::Text(format!("{k:?}")), v]];
        for sql in tr::insert_batches(DriverKind::MySql, "corefix_tz", &["src".into(), "ts".into()], &cats, &rows, 10, 1 << 20).unwrap() {
            run(&mut dst, &sql).await;
        }
    }
    let r = dst.execute("select src, cast(ts as char) from corefix_tz", None).await.unwrap().rows;
    for row in &r {
        assert_eq!(row[1], Value::Text("2023-12-31 22:30:00.000000".into()), "{row:?}");
    }
    run(&mut dst, "drop table corefix_tz").await;
}
