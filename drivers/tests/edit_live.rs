//! Edição de dados (core::edit) contra bancos reais. SQLite sempre; PG e
//! MySQL/MariaDB com DBVIWEAR_TEST_PG / DBVIWEAR_TEST_MY (ver live.rs).

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::edit::{self, CellValue, EditRequest, EditTable, RowChange, SqlExpr};
use dbviwear_core::model::{ConnectionConfig, DriverKind, Value};

async fn open(drv: &dyn Driver, url: &str) -> Box<dyn Session> {
    let (cfg, pw) = ConnectionConfig::from_url(url).unwrap();
    drv.connect(&cfg, pw.as_deref()).await.unwrap()
}

// serve para chave (Value) e para valor novo (CellValue)
fn kv<V: From<Value>>(c: &str, v: Value) -> (String, V) {
    (c.to_string(), v.into())
}

fn sp(c: &str, v: CellValue) -> (String, CellValue) {
    (c.to_string(), v)
}

fn text(s: &str) -> Value {
    Value::Text(s.into())
}

async fn rows(s: &mut Box<dyn Session>) -> Vec<Vec<Value>> {
    s.execute("select id, nome, obs, bin from dbv_edit order by id", None).await.unwrap().rows
}

/// Roteiro comum: chave pela entidade, gravação, falha com rollback.
async fn scenario(s: &mut Box<dyn Session>, d: DriverKind, schema: Option<&str>, setup: &[&str]) {
    for q in setup {
        s.execute(q, None).await.unwrap_or_else(|e| panic!("{q}: {e}"));
    }
    // a GUI só edita com chave primária, lida pelo editor de entidade
    let mut p: Vec<String> = schema.map(|x| vec![x.to_string()]).unwrap_or_default();
    p.extend(["tables".to_string(), "dbv_edit".to_string()]);
    let e = s.entity(&p).await.unwrap();
    let pk: Vec<&str> = e.columns.iter().filter(|c| c.pk).map(|c| c.name.as_str()).collect();
    assert_eq!(pk, ["id"]);

    let table = EditTable { schema: e.schema.clone().or(schema.map(Into::into)), name: e.name.clone() };
    let req = |changes: Vec<RowChange>| EditRequest { dialect: d, table: table.clone(), system_naming: false, changes };
    let tricky = "o'k \\ z \"q\"";
    let ok = req(vec![
        RowChange::Update { key: vec![kv("id", Value::Int(1))], set: vec![kv("nome", text(tricky)), kv("obs", text("novo"))] },
        RowChange::Update { key: vec![kv("id", Value::Int(2))], set: vec![kv("obs", Value::Null)] },
        RowChange::Insert { values: vec![kv("id", Value::Int(4)), kv("nome", text("d")), kv("bin", Value::Bytes("AP8=".into()))] },
        RowChange::Delete { key: vec![kv("id", Value::Int(3))] },
    ]);
    let stmts = edit::statements(&ok).unwrap();
    println!("{}", edit::script(&stmts));
    let rep = edit::apply(s.as_mut(), d, &stmts, false).await.unwrap();
    assert_eq!((rep.applied, rep.transactional), (4, true));
    let r = rows(s).await;
    assert_eq!(r.len(), 3);
    assert_eq!(r[0][..3], [Value::Int(1), text(tricky), text("novo")]);
    assert_eq!(r[1][2], Value::Null);
    assert_eq!(r[2][..2], [Value::Int(4), text("d")]);
    assert_eq!(r[2][3], Value::Bytes("AP8=".into()));

    // chave que não existe: afeta 0 linhas, desfaz também a alteração válida
    let bad = req(vec![
        RowChange::Update { key: vec![kv("id", Value::Int(2))], set: vec![kv("nome", text("zz"))] },
        RowChange::Update { key: vec![kv("id", Value::Int(99))], set: vec![kv("nome", text("x"))] },
    ]);
    let err = edit::apply(s.as_mut(), d, &edit::statements(&bad).unwrap(), false).await.unwrap_err().to_string();
    assert!(err.contains("afetou 0") && err.contains("nada foi gravado"), "{err}");
    assert_eq!(rows(s).await[1][1], text("b"));

    // erro do banco (PK duplicada) também desfaz tudo
    let dup = req(vec![
        RowChange::Delete { key: vec![kv("id", Value::Int(4))] },
        RowChange::Insert { values: vec![kv("id", Value::Int(1)), kv("nome", text("dup"))] },
    ]);
    assert!(edit::apply(s.as_mut(), d, &edit::statements(&dup).unwrap(), false).await.is_err());
    assert_eq!(rows(s).await.len(), 3);

    specials(s, d, &req).await;

    // a sessão continua usável depois do ROLLBACK
    s.execute("drop table dbv_edit", None).await.unwrap();
}

/// NULL, DEFAULT e CURRENT_TIMESTAMP gravados de verdade (cnt tem DEFAULT 7).
async fn specials(s: &mut Box<dyn Session>, d: DriverKind, req: &dyn Fn(Vec<RowChange>) -> EditRequest) {
    s.execute("update dbv_edit set cnt = 1, obs = 'x'", None).await.unwrap();
    let now = || sp("quando", CellValue::expr(SqlExpr::CurrentTimestamp));
    let mut set = vec![kv("obs", Value::Null), now()];
    if d != DriverKind::Sqlite {
        set.push(sp("cnt", CellValue::DEFAULT));
    }
    let r = req(vec![
        RowChange::Update { key: vec![kv("id", Value::Int(1))], set },
        RowChange::Insert { values: vec![kv("id", Value::Int(10)), kv("nome", text("n")), sp("cnt", CellValue::DEFAULT), now()] },
    ]);
    let stmts = edit::statements(&r).unwrap();
    println!("{}", edit::script(&stmts));
    edit::apply(s.as_mut(), d, &stmts, false).await.unwrap();
    let r = s.execute("select id, obs, cnt, quando from dbv_edit where id in (1, 10) order by id", None).await.unwrap().rows;
    assert_eq!(r.len(), 2);
    assert_eq!(r[0][1], Value::Null);
    assert_eq!(r[0][2], Value::Int(if d == DriverKind::Sqlite { 1 } else { 7 }));
    assert_eq!(r[1][2], Value::Int(7));
    assert!(r[0][3] != Value::Null && r[1][3] != Value::Null, "{r:?}");
    if d == DriverKind::Sqlite {
        // SQLite não aceita DEFAULT em UPDATE: erro claro, nada gerado
        let bad = req(vec![RowChange::Update { key: vec![kv("id", Value::Int(1))], set: vec![sp("cnt", CellValue::DEFAULT)] }]);
        assert!(edit::statements(&bad).is_err());
    }
}

#[tokio::test]
async fn sqlite() {
    let file = std::env::temp_dir().join(format!("dbviwear-edit-{}.db", uuid::Uuid::new_v4()));
    let drv = dbviwear_drivers::sqlite::SqliteDriver;
    let mut s = open(&drv, &format!("sqlite://{}", file.display())).await;
    scenario(&mut s, DriverKind::Sqlite, None, &[
        "create table dbv_edit (id integer primary key, nome text not null, obs text, bin blob, cnt integer default 7, quando text)",
        "insert into dbv_edit (id, nome, obs) values (1, 'a', null), (2, 'b', 'x'), (3, 'c', 'y')",
    ])
    .await;
    s.close().await.unwrap();
    std::fs::remove_file(file).ok();
}

#[tokio::test]
async fn postgres() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else { return eprintln!("DBVIWEAR_TEST_PG ausente, pulando") };
    let mut s = open(&dbviwear_drivers::postgres::PgDriver, &url).await;
    scenario(&mut s, DriverKind::Postgres, Some("public"), &[
        "drop table if exists dbv_edit",
        "create table dbv_edit (id int primary key, nome text not null, obs text, bin bytea, cnt int default 7, quando timestamp)",
        "insert into dbv_edit (id, nome, obs) values (1, 'a', null), (2, 'b', 'x'), (3, 'c', 'y')",
    ])
    .await;
    s.close().await.unwrap();
}

#[tokio::test]
async fn mysql() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MY") else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let db = ConnectionConfig::from_url(&url).unwrap().0.database;
    let mut s = open(&dbviwear_drivers::mysql::MyDriver::mysql(), &url).await;
    scenario(&mut s, DriverKind::MariaDb, Some(&db), &[
        "drop table if exists dbv_edit",
        "create table dbv_edit (id int primary key, nome varchar(50) not null, obs varchar(50), bin varbinary(16), cnt int default 7, quando datetime null) engine=InnoDB",
        "insert into dbv_edit (id, nome, obs) values (1, 'a', null), (2, 'b', 'x'), (3, 'c', 'y')",
    ])
    .await;
    s.close().await.unwrap();
}
