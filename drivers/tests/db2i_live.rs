//! Teste contra um IBM i real, só com instruções de leitura (catálogo QSYS2,
//! SYSIBM.SYSDUMMY1, VALUES). Roda apenas com a variável definida, ex.:
//!   DBVIWEAR_TEST_DB2I='db2i://USUARIO:SENHA@servidor/MINHABIB' \
//!     cargo test -p dbviwear-drivers --test db2i_live -- --nocapture
//! Opções jt400 na URL: `db2i://u:s@host/LIB;naming=system;libraries=A,B`.
#![cfg(feature = "db2i")]

use std::time::{Duration, Instant};

use dbviwear_core::Error;
use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, Value};

fn path(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| s.to_string()).collect()
}

fn names(v: &[dbviwear_core::model::DbObject]) -> Vec<&str> {
    v.iter().map(|o| o.name.as_str()).collect()
}

#[tokio::test]
async fn db2i() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_DB2I") else { return eprintln!("DBVIWEAR_TEST_DB2I ausente, pulando") };
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    let lib = cfg.properties.get("libraries").and_then(|l| l.split(',').next()).map(|s| s.trim().to_uppercase());
    let drv = dbviwear_drivers::db2i::Db2iDriver;
    let mut s: Box<dyn Session> = drv.connect(&cfg, pw.as_deref()).await.unwrap();
    let v = s.server_version().await.unwrap();
    println!("versão: {v}");
    assert!(v.starts_with("IBM i V"), "{v}");

    let r = s.execute("select * from sysibm.sysdummy1", None).await.unwrap();
    assert_eq!(r.rows, vec![vec![Value::Text("Y".into())]]);

    // vários tipos numa linha só
    let r = s
        .execute(
            "select cast(1 as smallint), cast(-2 as integer), cast(3000000000 as bigint), \
                    cast(12.34 as decimal(7,2)), cast(-5.6 as numeric(5,1)), cast(1.5 as real), cast(2.25 as double), \
                    cast('ñandú €' as varchar(20) ccsid 1208), cast('abc' as char(5)), cast('Ñ' as graphic(2) ccsid 1200), \
                    cast('ü' as vargraphic(10) ccsid 1200), date('2024-02-29'), time('13:45:07'), \
                    timestamp('2024-02-29-13.45.07.123456'), cast(x'0102' as binary(2)), cast(x'FF' as varbinary(4)), \
                    cast(null as integer), cast('clob pequeño' as clob(1k)), cast(1.5 as decfloat(16)), \
                    cast(-2.25 as decfloat(34)), 'Ñu' \
             from sysibm.sysdummy1",
            None,
        )
        .await
        .unwrap();
    for (c, v) in r.columns.iter().zip(&r.rows[0]) {
        println!("{:<28} {:?}", c.type_name, v);
    }
    let row = &r.rows[0];
    assert_eq!(row[0], Value::Int(1));
    assert_eq!(row[1], Value::Int(-2));
    assert_eq!(row[2], Value::Int(3_000_000_000));
    assert_eq!(row[3], Value::Text("12.34".into()));
    assert_eq!(row[4], Value::Text("-5.6".into()));
    assert_eq!(row[5], Value::Float(1.5));
    assert_eq!(row[6], Value::Float(2.25));
    assert_eq!(row[7], Value::Text("ñandú €".into()));
    assert_eq!(row[8], Value::Text("abc  ".into()));
    assert!(matches!(&row[9], Value::Text(t) if t.trim_end() == "Ñ"), "{:?}", row[9]);
    assert_eq!(row[10], Value::Text("ü".into()));
    assert_eq!(row[11], Value::Text("2024-02-29".into()));
    assert_eq!(row[12], Value::Text("13:45:07".into()));
    assert_eq!(row[13], Value::Text("2024-02-29 13:45:07.123456".into()));
    assert_eq!(row[14], Value::Bytes("AQI=".into()));
    assert_eq!(row[15], Value::Bytes("/w==".into()));
    assert_eq!(row[16], Value::Null);
    assert_eq!(row[17], Value::Text("clob pequeño".into()));
    assert_eq!(row[18], Value::Text("1.5".into()));
    assert_eq!(row[19], Value::Text("-2.25".into()));
    assert_eq!(row[20], Value::Text("Ñu".into()));

    // limite de busca e has_more
    let q = "select table_name from qsys2.systables where table_schema = 'QSYS2' order by table_name fetch first 50 rows only";
    let r = s.execute(q, Some(10)).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (10, true));
    let r = s.execute(q, Some(50)).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (50, false));
    let r = s.execute(q, None).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more), (50, false));

    // navegador e DDL
    let schemas = s.children(&Vec::new()).await.unwrap();
    assert!(names(&schemas).contains(&"QSYS2"));
    let views = s.children(&path(&["QSYS2", "views"])).await.unwrap();
    assert!(names(&views).contains(&"SYSTABLES"), "{:?}", names(&views));
    let cols = s.children(&path(&["QSYS2", "views", "SYSTABLES", "columns"])).await.unwrap();
    assert!(names(&cols).contains(&"TABLE_NAME"));
    println!("coluna: {:?}", cols[0]);
    let ddl = s.ddl(&path(&["QSYS2", "views", "SYSTABLES"])).await.unwrap();
    println!("{}", ddl.lines().take(5).collect::<Vec<_>>().join("\n"));
    assert!(!ddl.trim().is_empty());
    let funcs = s.children(&path(&["QSYS2", "functions"])).await.unwrap();
    println!("funções em QSYS2: {}", funcs.len());
    if let Some(lib) = lib {
        let tables = s.children(&path(&[&lib, "tables"])).await.unwrap();
        println!("tabelas em {lib}: {:?}", names(&tables).iter().take(10).collect::<Vec<_>>());
        if let Some(t) = tables.first() {
            let ddl = s.ddl(&path(&[&lib, "tables", &t.name])).await.unwrap();
            println!("{ddl}");
            assert!(ddl.to_uppercase().contains("CREATE"));
        }
    }

    let e = s.execute("select * from tabela_que_nao_existe", None).await.unwrap_err();
    assert!(matches!(&e, Error::Database(m) if m.contains("SQL0204")), "{e}");
    println!("erro: {e}");

    // cancelamento: consulta longa cancelada 1 s depois
    let h = s.cancel_handle().unwrap();
    let t0 = Instant::now();
    let canceller = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1000)).await;
        h.cancel().await
    });
    let r = s
        .execute(
            "with r(i) as (select 1 from sysibm.sysdummy1 union all select i + 1 from r where i < 2000000000) \
             select count(*) from r",
            None,
        )
        .await;
    let c = canceller.await.unwrap();
    println!("cancelado em {:?}: {:?} / {:?}", t0.elapsed(), r.as_ref().map(|_| "ok"), c);
    assert!(t0.elapsed() < Duration::from_secs(15));
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    // a sessão continua utilizável
    assert_eq!(s.execute("select 1 from sysibm.sysdummy1", None).await.unwrap().rows.len(), 1);
    s.close().await.unwrap();
}

/// "Buscar mais" continua o cursor aberto: as páginas somadas batem com uma busca
/// só; outro pedido na sessão fecha o cursor (fetch_more devolve None).
#[tokio::test]
async fn db2i_fetch_more() {
    let Ok(url) = std::env::var("DBVIWEAR_TEST_DB2I") else { return eprintln!("DBVIWEAR_TEST_DB2I ausente, pulando") };
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    let drv = dbviwear_drivers::db2i::Db2iDriver;
    let mut s: Box<dyn Session> = drv.connect(&cfg, pw.as_deref()).await.unwrap();
    let q = "select table_schema, table_name, column_name, ordinal_position from qsys2.syscolumns \
             where table_schema = 'QSYS2' order by table_name, ordinal_position";
    let all = s.execute(q, Some(450)).await.unwrap();
    assert_eq!(all.rows.len(), 450);

    let t0 = Instant::now();
    let mut r = s.execute(q, Some(100)).await.unwrap();
    assert!(r.has_more);
    let mut rows = r.rows.clone();
    for _ in 0..3 {
        let m = s.fetch_more(r.cursor.expect("cursor aberto"), 100).await.unwrap().expect("cursor ainda aberto");
        assert_eq!(m.rows.len(), 100);
        assert!(m.has_more);
        rows.extend(m.rows.clone());
        r = m;
    }
    let m = s.fetch_more(r.cursor.unwrap(), 50).await.unwrap().unwrap();
    rows.extend(m.rows.clone());
    println!("5 páginas pelo cursor: {:?}", t0.elapsed());
    assert_eq!(rows, all.rows, "páginas pelo cursor diferentes da busca única");

    // outro pedido fecha o cursor; a sessão continua boa
    let cur = m.cursor.unwrap();
    let one = s.execute("values 1", None).await.unwrap();
    assert_eq!(one.rows.len(), 1);
    assert!(s.fetch_more(cur, 10).await.unwrap().is_none());

    // fim do resultado: has_more false e sem cursor
    let r = s.execute("select * from sysibm.sysdummy1", Some(1)).await.unwrap();
    assert!(!r.has_more && r.cursor.is_none());
    let r = s.execute("values 1 union all values 2 union all values 3", Some(2)).await.unwrap();
    let m = s.fetch_more(r.cursor.unwrap(), 2).await.unwrap().unwrap();
    assert_eq!(m.rows.len(), 1);
    assert!(!m.has_more && m.cursor.is_none());
    s.close().await.unwrap();
}
