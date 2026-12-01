//! Testes contra bancos reais. SQLite roda sempre; PostgreSQL e MySQL só
//! com as variáveis definidas, ex.:
//!   DBVIWEAR_TEST_PG=postgres://postgres:test@127.0.0.1:55432/postgres
//!   DBVIWEAR_TEST_MY=mysql://root:test@127.0.0.1:53306/app

use std::time::{Duration, Instant};

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::entity::{ConstraintKind, SchemaFilter};
use dbviwear_core::model::{ConnectionConfig, Value};
use dbviwear_core::Error;

async fn open(drv: &dyn Driver, url: &str) -> Box<dyn Session> {
    let (cfg, pw) = ConnectionConfig::from_url(url).unwrap();
    drv.connect(&cfg, pw.as_deref()).await.unwrap()
}

fn path(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

fn names(v: &[dbviwear_core::model::DbObject]) -> Vec<&str> {
    v.iter().map(|o| o.name.as_str()).collect()
}

/// Roteiro comum: tipos, paginação, navegador, DDL, erro e cancelamento.
async fn scenario(s: &mut Box<dyn Session>, schema: &[&str], sleep_sql: &str, setup: &[&str]) {
    println!("versão: {}", s.server_version().await.unwrap());
    for q in setup {
        s.execute(q, None).await.unwrap_or_else(|e| panic!("{q}: {e}"));
    }
    let r = s.execute("insert into dbv_t (id, nome, preco) values (3, 'c', 3.25)", None).await.unwrap();
    assert_eq!(r.affected, Some(1));

    let r = s.execute("select id, nome, preco, nada from dbv_t order by id", Some(2)).await.unwrap();
    assert_eq!(r.columns.len(), 4);
    assert_eq!(r.rows.len(), 2);
    assert!(r.has_more);
    assert_eq!(r.rows[0][0], Value::Int(1));
    assert_eq!(r.rows[0][1], Value::Text("á;b".into()));
    assert_eq!(r.rows[0][3], Value::Null);
    println!("preço: {:?}", r.rows[1][2]);

    let all = s.execute("select * from dbv_t", None).await.unwrap();
    assert_eq!((all.rows.len(), all.has_more), (3, false));

    let mut p = path(schema);
    let tables = s.children(&{ let mut x = p.clone(); x.push("tables".into()); x }).await.unwrap();
    assert!(names(&tables).contains(&"dbv_t"), "{:?}", names(&tables));
    p.extend(path(&["tables", "dbv_t", "columns"]));
    let cols = s.children(&p).await.unwrap();
    assert_eq!(names(&cols)[..3], ["id", "nome", "preco"]);
    p.pop();
    let ddl = s.ddl(&p).await.unwrap();
    println!("{ddl}");
    assert!(ddl.to_lowercase().contains("create table"));

    // editor de entidade: PK, índice em nome, FK de dbv_f -> dbv_t
    let e = s.entity(&p).await.unwrap();
    println!("{e:#?}");
    assert_eq!(e.name, "dbv_t");
    assert_eq!((e.columns[0].name.as_str(), e.columns[0].pk, e.columns[0].position), ("id", true, 1));
    assert!(!e.columns[1].nullable && e.columns[2].nullable && !e.columns[1].pk);
    assert!(e.indexes.iter().any(|i| i.columns == ["nome"] && !i.unique), "{:?}", e.indexes);
    assert!(e.constraints.iter().any(|c| c.kind == ConstraintKind::Pk && c.columns == ["id"]), "{:?}", e.constraints);
    let r = e.references.iter().find(|r| r.table == "dbv_f").expect("referência de dbv_f");
    assert_eq!((r.columns.clone(), r.ref_columns.clone(), r.ref_table.as_str()), (vec!["t_id".to_string()], vec!["id".to_string()], "dbv_t"));
    let mut pf = p.clone();
    *pf.last_mut().unwrap() = "dbv_f".into();
    let f = s.entity(&pf).await.unwrap();
    assert_eq!(f.foreign_keys.len(), 1);
    let fk = &f.foreign_keys[0];
    assert_eq!((fk.ref_table.as_str(), fk.columns.clone(), fk.on_delete.as_deref()), ("dbv_t", vec!["t_id".to_string()], Some("CASCADE")));
    assert!(f.constraints.iter().any(|c| c.kind == ConstraintKind::Fk), "{:?}", f.constraints);
    assert!(f.triggers.iter().any(|t| t.name == "dbv_trg" && t.event.contains("INSERT")), "{:?}", f.triggers);
    let mut nope = p.clone();
    *nope.last_mut().unwrap() = "nao_existe".into();
    assert!(s.entity(&nope).await.is_err());

    let e = s.execute("select * from tabela_que_nao_existe", None).await.unwrap_err();
    assert!(matches!(e, Error::Database(_)), "{e}");

    // cancelamento: dispara a consulta lenta e cancela 300 ms depois
    let h = s.cancel_handle().unwrap();
    let t0 = Instant::now();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        h.cancel().await.unwrap();
    });
    let r = s.execute(sleep_sql, None).await;
    canceller.await.unwrap();
    println!("cancelado em {:?}: {:?}", t0.elapsed(), r.as_ref().map(|_| "ok"));
    assert!(t0.elapsed() < Duration::from_secs(5));
    // a sessão continua utilizável
    assert_eq!(s.execute("select 1", None).await.unwrap().rows.len(), 1);
}

#[tokio::test]
async fn sqlite() {
    let file = std::env::temp_dir().join(format!("dbviwear-{}.db", uuid::Uuid::new_v4()));
    let drv = dbviwear_drivers::sqlite::SqliteDriver;
    let mut s = open(&drv, &format!("sqlite://{}", file.display())).await;
    scenario(
        &mut s,
        &[],
        "with recursive r(i) as (select 1 union all select i + 1 from r) select count(*) from r",
        &[
            "create table dbv_t (id integer primary key, nome text not null, preco real, nada blob)",
            "create index dbv_t_nome on dbv_t(nome)",
            "insert into dbv_t (id, nome, preco) values (1, 'á;b', 1.5), (2, 'b', 2)",
            "create table dbv_f (id integer primary key, t_id integer references dbv_t(id) on delete cascade)",
            "create trigger dbv_trg after insert on dbv_f begin select 1; end",
        ],
    )
    .await;
    // SQLite não tem schemas: o filtro não some com as pastas
    let root = s.root(&SchemaFilter::parse("NADA*")).await.unwrap();
    assert_eq!(names(&root), ["tables", "views"]);
    s.close().await.unwrap();
    std::fs::remove_file(file).ok();
}

#[tokio::test]
async fn postgres() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else { return eprintln!("DBVIWEAR_TEST_PG ausente, pulando") };
    let drv = dbviwear_drivers::postgres::PgDriver;
    let mut s = open(&drv, &url).await;
    scenario(
        &mut s,
        &["public"],
        "select pg_sleep(30)",
        &[
            "drop table if exists dbv_f",
            "drop table if exists dbv_t",
            "create table dbv_t (id int primary key, nome text not null, preco numeric(10,2) default 0, nada jsonb, criado timestamptz default now(), tags text[] default '{x,y}')",
            "create index dbv_t_nome on dbv_t(nome)",
            "comment on table dbv_t is 'tabela de teste'",
            "insert into dbv_t (id, nome, preco) values (1, 'á;b', 1.5), (2, 'b', -0.07)",
            "create table dbv_f (id int primary key, t_id int, constraint dbv_f_t foreign key (t_id) references dbv_t(id) on delete cascade, constraint dbv_f_ck check (id > 0))",
            "create or replace function dbv_fn() returns trigger language plpgsql as $$ begin return new; end $$",
            "create trigger dbv_trg before insert on dbv_f for each row execute function dbv_fn()",
        ],
    )
    .await;
    let e = s.entity(&path(&["public", "tables", "dbv_t"])).await.unwrap();
    assert!(e.properties.iter().any(|(k, v)| k == "comment" && v == "tabela de teste"), "{:?}", e.properties);
    let f = s.entity(&path(&["public", "tables", "dbv_f"])).await.unwrap();
    assert!(f.constraints.iter().any(|c| c.kind == ConstraintKind::Check && c.definition.as_deref().is_some_and(|d| d.contains("id > 0"))), "{:?}", f.constraints);
    let root = s.root(&SchemaFilter::parse("pub*")).await.unwrap();
    assert_eq!(names(&root), ["public"]);
    let r = s.execute("select 12345.678::numeric, 0.0001::numeric, '{1,2}'::int[], 'NaN'::numeric, gen_random_uuid() is not null", None).await.unwrap();
    assert_eq!(r.rows[0][0], Value::Text("12345.678".into()));
    assert_eq!(r.rows[0][1], Value::Text("0.0001".into()));
    assert_eq!(r.rows[0][2], Value::Text("{1,2}".into()));
    let funcs = s.children(&path(&["pg_catalog", "functions"])).await.unwrap();
    assert!(!funcs.is_empty());
    let ddl = s.ddl(&path(&["pg_catalog", "functions", "pg_sleep(double precision)"])).await.unwrap();
    assert!(ddl.contains("pg_sleep"));
    s.execute("drop table dbv_f", None).await.unwrap();
    s.execute("drop table dbv_t", None).await.unwrap();
    s.execute("drop function dbv_fn()", None).await.unwrap();
}

#[tokio::test]
async fn mysql() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MY") else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let drv = dbviwear_drivers::mysql::MyDriver::mysql();
    let mut s = open(&drv, &url).await;
    let db = ConnectionConfig::from_url(&url).unwrap().0.database;
    scenario(
        &mut s,
        &[db.as_str()],
        "select sleep(30)",
        &[
            "drop table if exists dbv_f",
            "drop table if exists dbv_t",
            "create table dbv_t (id int primary key, nome varchar(50) not null, preco decimal(10,2), nada blob, index (nome)) comment 'tabela de teste'",
            "insert into dbv_t (id, nome, preco) values (1, 'á;b', 1.5), (2, 'b', 2)",
            "create table dbv_f (id int primary key, t_id int, constraint dbv_f_t foreign key (t_id) references dbv_t(id) on delete cascade, constraint dbv_f_ck check (id > 0))",
            "create trigger dbv_trg before insert on dbv_f for each row set new.id = new.id",
        ],
    )
    .await;
    let e = s.entity(&path(&[db.as_str(), "tables", "dbv_t"])).await.unwrap();
    assert!(e.properties.iter().any(|(k, v)| k == "engine" && !v.is_empty()), "{:?}", e.properties);
    let f = s.entity(&path(&[db.as_str(), "tables", "dbv_f"])).await.unwrap();
    assert!(f.constraints.iter().any(|c| c.kind == ConstraintKind::Check && c.definition.as_deref().is_some_and(|d| d.contains("id"))), "{:?}", f.constraints);
    let root = s.root(&SchemaFilter::parse(&db)).await.unwrap();
    assert_eq!(names(&root), [db.as_str()]);
    s.execute("drop table dbv_f", None).await.unwrap();
    s.execute("drop table dbv_t", None).await.unwrap();
    s.close().await.unwrap();
}
