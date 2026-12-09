//! SQL Server real, só com a variável definida, ex.:
//!   docker run -d --rm --name dbviwear-test-ms -e ACCEPT_EULA=Y -e MSSQL_SA_PASSWORD=*** \
//!     -p 127.0.0.1:51433:1433 mcr.microsoft.com/mssql/server:2022-latest
//!   DBVIWEAR_TEST_MS=mssql://sa:***@127.0.0.1:51433/master

use std::time::{Duration, Instant};

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::entity::{ConstraintKind, SchemaFilter};
use dbviwear_core::model::{ConnectionConfig, Value};
use dbviwear_core::Error;
use dbviwear_drivers::mssql::MsDriver;

fn path(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

fn names(v: &[dbviwear_core::model::DbObject]) -> Vec<&str> {
    v.iter().map(|o| o.name.as_str()).collect()
}

async fn run(s: &mut Box<dyn Session>, sql: &str) {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
}

#[tokio::test]
async fn mssql() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_MS") else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    assert_eq!(cfg.port, Some(51433));
    let mut s = MsDriver.connect(&cfg, pw.as_deref()).await.unwrap();
    let v = s.server_version().await.unwrap();
    println!("versão: {v}");
    assert!(v.starts_with("Microsoft SQL Server") && !v.contains('\n'), "{v}");

    // banco temporário
    run(&mut s, "IF DB_ID('dbv_test') IS NOT NULL BEGIN ALTER DATABASE dbv_test SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE dbv_test END").await;
    run(&mut s, "CREATE DATABASE dbv_test").await;
    s.close().await.unwrap();
    let mut c2 = cfg.clone();
    c2.database = "dbv_test".into();
    let mut s = MsDriver.connect(&c2, pw.as_deref()).await.unwrap();

    for q in [
        "CREATE SCHEMA app",
        "CREATE TABLE app.dbv_t (id int NOT NULL CONSTRAINT dbv_t_pk PRIMARY KEY, nome nvarchar(50) NOT NULL, \
           preco decimal(10,2) DEFAULT 0, nada varbinary(max), seq int IDENTITY(1,1))",
        "CREATE INDEX dbv_t_nome ON app.dbv_t(nome) INCLUDE (preco)",
        "INSERT INTO app.dbv_t (id, nome, preco) VALUES (1, N'á;b', 1.5), (2, N'b', -0.07)",
        "CREATE TABLE app.dbv_f (id int PRIMARY KEY, t_id int, CONSTRAINT dbv_f_t FOREIGN KEY (t_id) REFERENCES app.dbv_t(id) ON DELETE CASCADE, \
           CONSTRAINT dbv_f_ck CHECK (id > 0))",
        "CREATE TRIGGER app.dbv_trg ON app.dbv_f AFTER INSERT, UPDATE AS BEGIN SET NOCOUNT ON; END",
        "CREATE VIEW app.dbv_v AS SELECT id, nome FROM app.dbv_t",
        "CREATE PROCEDURE app.dbv_p @x int AS SELECT @x * 2 AS dobro",
        "CREATE FUNCTION app.dbv_fn (@x int) RETURNS int AS BEGIN RETURN @x + 1 END",
        "CREATE SEQUENCE app.dbv_seq AS bigint START WITH 10 INCREMENT BY 5",
        "EXEC sp_addextendedproperty 'MS_Description', 'tabela de teste', 'SCHEMA', 'app', 'TABLE', 'dbv_t'",
    ] {
        run(&mut s, q).await;
    }

    // linhas afetadas, inclusive MERGE (que exige ';')
    let r = s.execute("insert into app.dbv_t (id, nome, preco) values (3, 'c', 3.25)", None).await.unwrap();
    assert_eq!((r.affected, r.columns.len()), (Some(1), 0));
    let r = s.execute("update app.dbv_t set preco = preco where id >= 1;", None).await.unwrap();
    assert_eq!(r.affected, Some(3));
    let r = s.execute("merge app.dbv_t as t using (select 3 as id) as x on t.id = x.id when matched then update set nome = 'c';", None).await.unwrap();
    assert_eq!(r.affected, Some(1));
    let r = s.execute("with x as (select 2 as id) update app.dbv_t set preco = preco where id in (select id from x)", None).await.unwrap();
    assert_eq!(r.affected, Some(1));
    let r = s.execute("delete from app.dbv_t output deleted.id where id = 99", None).await.unwrap();
    assert_eq!((r.affected, r.columns.len(), r.rows.len()), (Some(0), 1, 0));
    let r = s.execute("create table #tmp (a int)", None).await.unwrap();
    assert_eq!(r.affected, Some(0));

    // paginação
    let r = s.execute("select id, nome, preco, nada from app.dbv_t order by id", Some(2)).await.unwrap();
    assert_eq!((r.columns.len(), r.rows.len(), r.has_more), (4, 2, true));
    assert_eq!(r.rows[0][0], Value::Int(1));
    assert_eq!(r.rows[0][1], Value::Text("á;b".into()));
    assert_eq!(r.rows[1][2], Value::Text("-0.07".into()));
    assert_eq!(r.rows[0][3], Value::Null);
    // a conexão segue íntegra depois do corte
    let all = s.execute("select * from app.dbv_t", None).await.unwrap();
    assert_eq!((all.rows.len(), all.has_more), (3, false));
    let big = s.execute("select top 100000 a.object_id from sys.all_objects a cross join sys.all_objects b", Some(50)).await.unwrap();
    assert_eq!((big.rows.len(), big.has_more), (50, true));
    assert_eq!(s.execute("select 1", None).await.unwrap().rows, vec![vec![Value::Int(1)]]);

    // tipos
    let r = s.execute(
        "select cast(1 as tinyint), cast(2 as smallint), cast(3 as bigint), cast(12345.678 as decimal(18,3)), \
           cast(0.0001 as numeric(10,4)), cast(-922337203685.4775 as money), cast(1.5 as float), cast(0.25 as real), \
           cast(1 as bit), cast('abc' as char(5)), cast('xyz' as varchar(10)), N'ção', cast('txt' as text), \
           cast('2024-02-29' as date), cast('13:14:15.1234567' as time), cast('2024-02-29 13:14:15.123' as datetime), \
           cast('2024-02-29 13:14:15.1234567' as datetime2), cast('2024-02-29 13:14:15 -03:00' as datetimeoffset), \
           cast('6F9619FF-8B86-D011-B42D-00C04FC964FF' as uniqueidentifier), 0x48656C6C6F, cast('<a>1</a>' as xml), \
           cast(null as int), cast(12.5 as smallmoney), cast('2024-01-01 10:30' as smalldatetime)",
        None,
    )
    .await
    .unwrap();
    let row = &r.rows[0];
    println!("{:?}\n{:?}", r.columns.iter().map(|c| &c.type_name).collect::<Vec<_>>(), row);
    let t = |s: &str| Value::Text(s.into());
    assert_eq!(row[..3], [Value::Int(1), Value::Int(2), Value::Int(3)]);
    assert_eq!(row[3], t("12345.678"));
    assert_eq!(row[4], t("0.0001"));
    assert_eq!(row[5], t("-922337203685.4775"));
    assert_eq!(row[6], Value::Float(1.5));
    assert_eq!(row[7], Value::Float(0.25));
    assert_eq!(row[8], Value::Bool(true));
    assert_eq!(row[9..13], [t("abc  "), t("xyz"), t("ção"), t("txt")]);
    assert_eq!(row[13], t("2024-02-29"));
    assert_eq!(row[14], t("13:14:15.1234567"));
    assert_eq!(row[15], t("2024-02-29 13:14:15.123"));
    assert_eq!(row[16], t("2024-02-29 13:14:15.1234567"));
    assert_eq!(row[17], t("2024-02-29 13:14:15.0000000 -03:00"));
    assert_eq!(row[18], t("6F9619FF-8B86-D011-B42D-00C04FC964FF"));
    assert_eq!(row[19], Value::Bytes("SGVsbG8=".into()));
    assert_eq!(row[20], t("<a>1</a>"));
    assert_eq!(row[21], Value::Null);
    assert_eq!(row[22], t("12.5000"));
    assert_eq!(row[23], t("2024-01-01 10:30:00"));
    assert_eq!(r.columns[3].type_name, "decimal");
    assert_eq!(r.columns[18].type_name, "uniqueidentifier");

    // navegador: o banco da conexão é um nó como os outros (N6), schemas embaixo
    let root = s.children(&vec![]).await.unwrap();
    let cur = match &s.execute("SELECT DB_NAME()", None).await.unwrap().rows[0][0] {
        Value::Text(t) => t.clone(),
        v => panic!("{v:?}"),
    };
    assert_eq!(root[0].name, cur, "{:?}", names(&root));
    assert!(!names(&root).contains(&"dbo"), "{:?}", names(&root));
    let own = s.children(&path(&[cur.as_str()])).await.unwrap();
    assert!(names(&own).contains(&"app") && names(&own).contains(&"dbo"), "{:?}", names(&own));
    assert!(!names(&own).contains(&"db_owner"));
    // caminho com o banco e o caminho antigo (sem) dão o mesmo
    let t4 = s.children(&path(&[cur.as_str(), "app", "tables"])).await.unwrap();
    assert_eq!(names(&t4), ["dbv_f", "dbv_t"]);
    assert_eq!(s.entity(&path(&[cur.as_str(), "app", "tables", "dbv_t"])).await.unwrap().name, "dbv_t");
    assert!(s.ddl(&path(&[cur.as_str(), "app", "tables", "dbv_t"])).await.unwrap().contains("dbv_t"));
    // filtro de schemas: o banco da conexão continua na raiz; embaixo, só os schemas do filtro
    let root = s.root(&SchemaFilter::parse("ap*")).await.unwrap();
    assert_eq!(root[0].name, cur, "{:?}", names(&root));
    assert_eq!(names(&s.children(&path(&[cur.as_str()])).await.unwrap()), ["app"]);
    s.root(&SchemaFilter::default()).await.unwrap();
    assert_eq!(s.children(&path(&["app"])).await.unwrap().len(), 5);
    let tables = s.children(&path(&["app", "tables"])).await.unwrap();
    assert_eq!(names(&tables), ["dbv_f", "dbv_t"]);
    assert_eq!(tables[1].detail.as_deref(), Some("3"));
    assert_eq!(names(&s.children(&path(&["app", "views"])).await.unwrap()), ["dbv_v"]);
    assert_eq!(names(&s.children(&path(&["app", "procedures"])).await.unwrap()), ["dbv_p"]);
    assert_eq!(names(&s.children(&path(&["app", "functions"])).await.unwrap()), ["dbv_fn"]);
    assert_eq!(names(&s.children(&path(&["app", "sequences"])).await.unwrap()), ["dbv_seq"]);
    let cols = s.children(&path(&["app", "tables", "dbv_t", "columns"])).await.unwrap();
    assert_eq!(names(&cols), ["id", "nome", "preco", "nada", "seq"]);
    assert_eq!(cols[1].detail.as_deref(), Some("nvarchar(50) not null"));
    assert_eq!(cols[2].detail.as_deref(), Some("decimal(10,2)"));
    assert_eq!(cols[3].detail.as_deref(), Some("varbinary(max)"));
    let idx = s.children(&path(&["app", "tables", "dbv_t", "indexes"])).await.unwrap();
    assert_eq!(names(&idx), ["dbv_t_nome", "dbv_t_pk"]);
    assert_eq!(idx[1].detail.as_deref(), Some("pk"));

    // DDL
    let ddl = s.ddl(&path(&["app", "tables", "dbv_t"])).await.unwrap();
    println!("{ddl}");
    for want in ["CREATE TABLE [app].[dbv_t]", "[nome] nvarchar(50) NOT NULL", "[preco] decimal(10,2) DEFAULT ((0)) NULL",
        "[seq] int IDENTITY(1,1) NOT NULL", "CONSTRAINT [dbv_t_pk] PRIMARY KEY CLUSTERED ([id])",
        "CREATE NONCLUSTERED INDEX [dbv_t_nome] ON [app].[dbv_t] ([nome]) INCLUDE ([preco]);"] {
        assert!(ddl.contains(want), "falta {want}");
    }
    let ddl = s.ddl(&path(&["app", "tables", "dbv_f"])).await.unwrap();
    println!("{ddl}");
    assert!(ddl.contains("CONSTRAINT [dbv_f_t] FOREIGN KEY ([t_id]) REFERENCES [app].[dbv_t] ([id]) ON DELETE CASCADE"), "{ddl}");
    assert!(ddl.contains("CONSTRAINT [dbv_f_ck] CHECK ([id]>(0))"), "{ddl}");
    // o DDL gerado roda de verdade
    run(&mut s, &ddl.replace("[dbv_f]", "[dbv_f2]").replace("[dbv_f_", "[dbv_f2_")).await;
    run(&mut s, "DROP TABLE app.dbv_f2").await;
    assert!(s.ddl(&path(&["app", "views", "dbv_v"])).await.unwrap().starts_with("CREATE VIEW app.dbv_v"));
    assert!(s.ddl(&path(&["app", "procedures", "dbv_p"])).await.unwrap().contains("@x * 2"));
    assert!(s.ddl(&path(&["app", "functions", "dbv_fn"])).await.unwrap().contains("RETURN @x + 1"));
    let seq = s.ddl(&path(&["app", "sequences", "dbv_seq"])).await.unwrap();
    assert!(seq.contains("AS bigint") && seq.contains("START WITH 10") && seq.contains("INCREMENT BY 5"), "{seq}");
    assert_eq!(s.ddl(&path(&["app"])).await.unwrap(), "CREATE SCHEMA [app];");
    assert!(s.ddl(&path(&["app", "tables", "nao_existe"])).await.is_err());

    // entidade
    let e = s.entity(&path(&["app", "tables", "dbv_t"])).await.unwrap();
    println!("{e:#?}");
    assert_eq!((e.columns[0].name.as_str(), e.columns[0].pk, e.columns[0].position), ("id", true, 1));
    assert!(!e.columns[1].nullable && e.columns[2].nullable && !e.columns[1].pk);
    assert_eq!(e.columns[2].default.as_deref(), Some("((0))"));
    assert_eq!(e.columns[4].data_type, "int identity");
    assert!(e.indexes.iter().any(|i| i.name == "dbv_t_nome" && i.columns == ["nome"] && !i.unique), "{:?}", e.indexes);
    assert!(e.constraints.iter().any(|c| c.kind == ConstraintKind::Pk && c.columns == ["id"]), "{:?}", e.constraints);
    assert!(e.properties.iter().any(|(k, v)| k == "comment" && v == "tabela de teste"), "{:?}", e.properties);
    assert!(e.properties.iter().any(|(k, v)| k == "rows" && v == "3"), "{:?}", e.properties);
    let r = e.references.iter().find(|r| r.table == "dbv_f").expect("referência de dbv_f");
    assert_eq!((r.columns.clone(), r.ref_columns.clone(), r.ref_table.as_str()), (vec!["t_id".to_string()], vec!["id".to_string()], "dbv_t"));
    let f = s.entity(&path(&["app", "tables", "dbv_f"])).await.unwrap();
    assert_eq!(f.foreign_keys.len(), 1);
    let fk = &f.foreign_keys[0];
    assert_eq!((fk.ref_table.as_str(), fk.columns.clone(), fk.on_delete.as_deref(), fk.on_update.as_deref()), ("dbv_t", vec!["t_id".to_string()], Some("CASCADE"), Some("NO ACTION")));
    assert!(f.constraints.iter().any(|c| c.kind == ConstraintKind::Fk), "{:?}", f.constraints);
    assert!(f.constraints.iter().any(|c| c.kind == ConstraintKind::Check && c.definition.as_deref() == Some("([id]>(0))")), "{:?}", f.constraints);
    let trg = f.triggers.iter().find(|t| t.name == "dbv_trg").expect("trigger");
    assert_eq!((trg.timing.as_str(), trg.event.as_str()), ("AFTER", "INSERT OR UPDATE"));
    assert!(trg.definition.as_deref().is_some_and(|d| d.contains("CREATE TRIGGER")));
    let v = s.entity(&path(&["app", "views", "dbv_v"])).await.unwrap();
    assert_eq!(v.columns.len(), 2);
    assert!(s.entity(&path(&["app", "tables", "nao_existe"])).await.is_err());

    // erro com número/estado/linha
    let e = s.execute("select 1\nselect * from tabela_que_nao_existe", None).await.unwrap_err();
    println!("{e}");
    assert!(matches!(&e, Error::Database(m) if m.contains("Msg 208") && m.contains("Linha 2")), "{e}");
    assert_eq!(s.execute("select 2", None).await.unwrap().rows[0][0], Value::Int(2));

    // cancelamento real (Attention)
    let h = s.cancel_handle().unwrap();
    h.cancel().await.unwrap(); // sem consulta rodando: nada acontece
    let t0 = Instant::now();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        h.cancel().await.unwrap();
    });
    let r = s.execute("WAITFOR DELAY '00:00:30'", None).await;
    canceller.await.unwrap();
    println!("cancelado em {:?}: {:?}", t0.elapsed(), r.as_ref().map(|_| "ok"));
    // o servidor aborta a consulta; como o tiberius 0.13 não lê a confirmação
    // do Attention quando ela vem em mensagem à parte, a sessão é reaberta
    assert!(matches!(&r, Err(Error::Cancelled)) || matches!(&r, Err(Error::Database(m)) if m.contains("reaberta")), "{r:?}");
    assert!(t0.elapsed() < Duration::from_secs(5));
    assert_eq!(s.execute("select 3", None).await.unwrap().rows[0][0], Value::Int(3));

    // cancelar sem consulta rodando não estraga a sessão
    s.cancel_handle().unwrap().cancel().await.unwrap();
    assert_eq!(s.execute("select db_name()", None).await.unwrap().rows[0][0], Value::Text("dbv_test".into()));

    // somente leitura (recusado antes de ir ao servidor)
    let mut ro = c2.clone();
    ro.read_only = true;
    let mut r = MsDriver.connect(&ro, pw.as_deref()).await.unwrap();
    assert_eq!(r.execute("select count(*) from app.dbv_t", None).await.unwrap().rows[0][0], Value::Int(3));
    for bad in ["delete from app.dbv_t", "select 1 drop table app.dbv_f", "select * into app.x from app.dbv_t", "exec app.dbv_p 1"] {
        assert!(matches!(r.execute(bad, None).await, Err(Error::Database(m)) if m.contains("somente leitura")), "{bad}");
    }
    r.close().await.unwrap();
    assert_eq!(s.execute("select count(*) from app.dbv_f", None).await.unwrap().rows[0][0], Value::Int(0));

    // senha errada e sem senha
    assert!(matches!(MsDriver.connect(&c2, Some("errada")).await, Err(Error::Database(m)) if m.contains("18456")));
    assert!(matches!(MsDriver.connect(&c2, None).await, Err(Error::PasswordRequired)));

    s.close().await.unwrap();
    let mut s = MsDriver.connect(&cfg, pw.as_deref()).await.unwrap();
    run(&mut s, "ALTER DATABASE dbv_test SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE dbv_test").await;
    s.close().await.unwrap();
}
