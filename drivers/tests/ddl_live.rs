//! Scripts do gerador de DDL (core::ddlgen) executados em bancos reais.
//! SQLite roda sempre; PostgreSQL e MySQL/MariaDB com as variáveis
//! DBVIWEAR_TEST_PG / DBVIWEAR_TEST_MY (ver tests/live.rs).

use dbviwear_core::ddlgen::{ColumnDef, Ddl, DdlOp};
use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, Value};

async fn open(drv: &dyn Driver, url: &str) -> (Box<dyn Session>, Ddl) {
    let (cfg, pw) = ConnectionConfig::from_url(url).unwrap();
    let ddl = Ddl::for_conn(&cfg).unwrap();
    (drv.connect(&cfg, pw.as_deref()).await.unwrap(), ddl)
}

async fn run(s: &mut Box<dyn Session>, ddl: &Ddl, op: DdlOp) {
    for st in ddl.script(&op).unwrap() {
        println!("{st};");
        s.execute(&st, None).await.unwrap_or_else(|e| panic!("{st}: {e}"));
    }
}

async fn count(s: &mut Box<dyn Session>, table: &str) -> i64 {
    let r = s.execute(&format!("SELECT COUNT(*) FROM {table}"), None).await.unwrap();
    match &r.rows[0][0] {
        Value::Int(n) => *n,
        Value::Text(t) => t.parse().unwrap(),
        v => panic!("{v:?}"),
    }
}

async fn names(s: &mut Box<dyn Session>, p: &[String]) -> Vec<String> {
    s.children(&p.to_vec()).await.unwrap().into_iter().map(|o| o.name).collect()
}

fn col(name: &str, ty: &str, params: &str, pk: bool, comment: Option<&str>) -> ColumnDef {
    ColumnDef {
        name: name.into(),
        data_type: ty.into(),
        params: params.into(),
        nullable: !pk,
        default: None,
        pk,
        comment: comment.map(Into::into),
        suffix: None,
    }
}

/// Roteiro: cria, altera, indexa, renomeia, esvazia e exclui. `schema`: None no SQLite.
async fn scenario(s: &mut Box<dyn Session>, ddl: &Ddl, schema: Option<&str>, types: [(&str, &str); 3], comments: bool) {
    let sch = schema.map(String::from);
    let base: Vec<&str> = schema.into_iter().collect();
    let path = |rest: &[&'static str]| -> Vec<String> { base.iter().chain(rest).map(|x| x.to_string()).collect() };
    let qual = |t: &str| ddl.table(schema, t);
    let c = |t: &'static str| if comments { Some(t) } else { None };

    if let Some(sc) = schema {
        run(s, ddl, DdlOp::CreateSchema { name: sc.into() }).await;
    }
    let mut nome = col("nome", types[1].0, types[1].1, false, c("nome do cliente"));
    nome.default = Some("'x'".into());
    run(s, ddl, DdlOp::CreateTable {
        schema: sch.clone(),
        name: "dbv_cli".into(),
        columns: vec![col("id", types[0].0, types[0].1, true, None), nome],
        system_name: None,
        comment: c("clientes").map(Into::into),
    })
    .await;
    s.execute(&format!("INSERT INTO {} (id) VALUES (1)", qual("dbv_cli")), None).await.unwrap();
    let r = s.execute(&format!("SELECT nome FROM {}", qual("dbv_cli")), None).await.unwrap();
    assert_eq!(r.rows[0][0], Value::Text("x".into()));

    run(s, ddl, DdlOp::AddColumn { schema: sch.clone(), table: "dbv_cli".into(), column: col("obs", types[2].0, types[2].1, false, c("observação")) }).await;
    run(s, ddl, DdlOp::RenameColumn { schema: sch.clone(), table: "dbv_cli".into(), column: "obs".into(), new_name: "nota".into() }).await;
    let cols = names(s, &path(&["tables", "dbv_cli", "columns"])).await;
    assert_eq!(cols, ["id", "nome", "nota"]);

    run(s, ddl, DdlOp::CreateIndex { schema: sch.clone(), table: "dbv_cli".into(), name: "dbv_ix_nome".into(), columns: vec!["nome".into(), "nota".into()], unique: false }).await;
    assert!(names(s, &path(&["tables", "dbv_cli", "indexes"])).await.contains(&"dbv_ix_nome".to_string()));
    run(s, ddl, DdlOp::DropIndex { schema: sch.clone(), table: "dbv_cli".into(), name: "dbv_ix_nome".into() }).await;
    assert!(!names(s, &path(&["tables", "dbv_cli", "indexes"])).await.contains(&"dbv_ix_nome".to_string()));

    run(s, ddl, DdlOp::RenameTable { schema: sch.clone(), table: "dbv_cli".into(), new_name: "dbv_cli2".into() }).await;
    let tables = names(s, &path(&["tables"])).await;
    assert!(tables.contains(&"dbv_cli2".to_string()) && !tables.contains(&"dbv_cli".to_string()), "{tables:?}");

    assert_eq!(count(s, &qual("dbv_cli2")).await, 1);
    run(s, ddl, DdlOp::Truncate { schema: sch.clone(), table: "dbv_cli2".into() }).await;
    assert_eq!(count(s, &qual("dbv_cli2")).await, 0);

    run(s, ddl, DdlOp::DropColumn { schema: sch.clone(), table: "dbv_cli2".into(), column: "nota".into(), cascade: false }).await;
    assert_eq!(names(s, &path(&["tables", "dbv_cli2", "columns"])).await, ["id", "nome"]);
    run(s, ddl, DdlOp::DropTable { schema: sch.clone(), name: "dbv_cli2".into(), view: false, cascade: false }).await;
    assert!(!names(s, &path(&["tables"])).await.contains(&"dbv_cli2".to_string()));
}

#[tokio::test]
async fn sqlite_ddl() {
    let file = std::env::temp_dir().join(format!("dbv_ddl_{}.db", std::process::id()));
    let _ = std::fs::remove_file(&file);
    let (mut s, ddl) = open(&dbviwear_drivers::sqlite::SqliteDriver, &format!("sqlite://{}", file.display())).await;
    scenario(&mut s, &ddl, None, [("INTEGER", ""), ("TEXT", ""), ("TEXT", "")], false).await;
    s.close().await.ok();
    let _ = std::fs::remove_file(&file);
}

#[tokio::test]
async fn postgres_ddl() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else { return eprintln!("DBVIWEAR_TEST_PG ausente: pulando") };
    let (mut s, ddl) = open(&dbviwear_drivers::postgres::PgDriver, &url).await;
    s.execute("DROP SCHEMA IF EXISTS dbv_ddl CASCADE", None).await.unwrap();
    scenario(&mut s, &ddl, Some("dbv_ddl"), [("integer", ""), ("varchar", "50"), ("text", "")], true).await;
    // comentários gravados pelo COMMENT ON
    let r = s.execute("SELECT obj_description('dbv_ddl.dbv_cli2'::regclass)", None).await;
    assert!(r.is_err(), "tabela deveria ter sido excluída");
    // DROP ... CASCADE com view dependente
    run(&mut s, &ddl, DdlOp::CreateTable { schema: Some("dbv_ddl".into()), name: "t".into(), columns: vec![col("a", "integer", "", false, Some("coluna a"))], system_name: None, comment: Some("tab t".into()) }).await;
    let r = s.execute("SELECT obj_description('dbv_ddl.t'::regclass), col_description('dbv_ddl.t'::regclass, 1)", None).await.unwrap();
    assert_eq!(r.rows[0], [Value::Text("tab t".into()), Value::Text("coluna a".into())]);
    s.execute("CREATE VIEW dbv_ddl.v AS SELECT a FROM dbv_ddl.t", None).await.unwrap();
    let plain = ddl.script(&DdlOp::DropTable { schema: Some("dbv_ddl".into()), name: "t".into(), view: false, cascade: false }).unwrap();
    assert!(s.execute(&plain[0], None).await.is_err(), "sem CASCADE deveria falhar com view dependente");
    run(&mut s, &ddl, DdlOp::DropTable { schema: Some("dbv_ddl".into()), name: "t".into(), view: false, cascade: true }).await;
    s.execute("DROP SCHEMA dbv_ddl", None).await.unwrap();
    s.close().await.ok();
}

#[tokio::test]
async fn mysql_ddl() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MY") else { return eprintln!("DBVIWEAR_TEST_MY ausente: pulando") };
    let (mut s, ddl) = open(&dbviwear_drivers::mysql::MyDriver::mysql(), &url).await;
    s.execute("DROP DATABASE IF EXISTS dbv_ddl", None).await.unwrap();
    scenario(&mut s, &ddl, Some("dbv_ddl"), [("INT", ""), ("VARCHAR", "50"), ("VARCHAR", "100")], true).await;
    run(&mut s, &ddl, DdlOp::CreateTable { schema: Some("dbv_ddl".into()), name: "t".into(), columns: vec![col("a", "INT", "", false, Some("coluna 'a'"))], system_name: None, comment: Some("tab t".into()) }).await;
    let r = s
        .execute("SELECT CAST(table_comment AS CHAR) FROM information_schema.tables WHERE table_schema = 'dbv_ddl' AND table_name = 't'", None)
        .await
        .unwrap();
    assert_eq!(r.rows[0][0], Value::Text("tab t".into()));
    let r = s
        .execute("SELECT CAST(column_comment AS CHAR) FROM information_schema.columns WHERE table_schema = 'dbv_ddl' AND table_name = 't'", None)
        .await
        .unwrap();
    assert_eq!(r.rows[0][0], Value::Text("coluna 'a'".into()));
    s.execute("DROP DATABASE dbv_ddl", None).await.unwrap();
    s.close().await.ok();
}
