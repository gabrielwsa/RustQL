//! "Buscar mais" no SQLite por LIMIT/OFFSET (arquivo temporário, sem servidor).

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, QueryResult, Value};
use dbviwear_drivers::sqlite::SqliteDriver;

async fn run(s: &mut Box<dyn Session>, sql: &str) -> QueryResult {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// Colunas como (nome, tipo): Column não tem PartialEq.
fn cols(r: &QueryResult) -> Vec<(String, String)> {
    r.columns.iter().map(|c| (c.name.clone(), c.type_name.clone())).collect()
}

/// Lê todas as páginas seguintes do cursor, rodando `between` antes de cada uma.
async fn drain(s: &mut Box<dyn Session>, first: &QueryResult, n: usize, between: &str) -> Vec<Vec<Value>> {
    let mut rows = first.rows.clone();
    let mut cur = first.cursor;
    while let Some(c) = cur {
        run(s, between).await;
        let p = s.fetch_more(c, n).await.unwrap().expect("cursor deveria existir");
        assert_eq!(cols(&p), cols(first));
        assert_eq!(p.has_more, p.cursor.is_some());
        if p.has_more {
            assert_eq!(p.rows.len(), n);
        }
        assert!(s.fetch_more(c, n).await.unwrap().is_none(), "id velho não repete a página");
        rows.extend(p.rows);
        cur = p.cursor;
    }
    rows
}

#[tokio::test]
async fn lite_buscar_mais_pagina() {
    let file = std::env::temp_dir().join(format!("dbviwear-paging-{}.db", uuid::Uuid::new_v4()));
    let (cfg, _) = ConnectionConfig::from_url(&format!("sqlite://{}", file.display())).unwrap();
    let mut s = SqliteDriver.connect(&cfg, None).await.unwrap();
    run(&mut s, "create table t (id integer primary key, i int, f real, s text, b blob, d numeric)").await;
    run(&mut s, "create table log (x int)").await;
    run(&mut s,
        "insert into t with recursive c(n) as (select 1 union all select n + 1 from c where n < 1000) \
         select n, case when n % 7 = 0 then null else n * 3 end, case when n % 5 = 0 then null else n / 3.0 end, \
         'linha ''' || n || '[x]', case when n % 2 = 0 then randomblob(4) end, n / 4.0 from c").await;

    let q = "select * from t order by id";
    let full = s.execute(q, Some(1000)).await.unwrap();
    assert_eq!((full.rows.len(), full.has_more, full.cursor), (1000, false, None));

    let first = s.execute(&format!("{q};  /* fim */"), Some(100)).await.unwrap();
    assert_eq!((first.rows.len(), first.has_more), (100, true));
    let other = s.execute("select id from t where id > 500 order by id desc", Some(30)).await.unwrap();
    // escrita no meio também não estraga (não há cursor aberto no banco)
    assert_eq!(drain(&mut s, &first, 100, "insert into log values (1)").await, full.rows);
    let o2 = s.fetch_more(other.cursor.unwrap(), 30).await.unwrap().unwrap();
    assert_eq!(o2.rows[0][0], Value::Int(970));

    // CTE e [identificador] com palavra reservada
    let cte = "with x as (select id as [limit] from t where id <= 300 limit 1000) select [limit] from x union all select [limit] from x order by 1";
    let all = s.execute(cte, None).await.unwrap();
    let first = s.execute(cte, Some(64)).await.unwrap();
    assert!(first.cursor.is_some());
    assert_eq!(drain(&mut s, &first, 64, "select 1").await, all.rows);

    // close_cursor e id desconhecido
    let first = s.execute(q, Some(100)).await.unwrap();
    let c = first.cursor.unwrap();
    s.close_cursor(c).await.unwrap();
    assert!(s.fetch_more(c, 100).await.unwrap().is_none());
    assert!(s.fetch_more(987_654, 10).await.unwrap().is_none());

    // sem LIMIT no fim: sem cursor
    for sql in [
        format!("{q} limit 500"),
        "select * from t order by id limit 300 offset 100".to_string(),
        "select * from t; select 1".to_string(),
        "pragma table_info(t)".to_string(),
        // VALUES solto não aceita LIMIT no SQLite
        "values (1), (2), (3), (4)".to_string(),
    ] {
        let r = s.execute(&sql, Some(3)).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert_eq!(r.cursor, None, "{sql}");
    }
    assert_eq!(s.execute(q, None).await.unwrap().cursor, None);

    // tabela apagada: erro do banco, sessão segue
    let first = s.execute(q, Some(10)).await.unwrap();
    run(&mut s, "drop table t").await;
    let r = s.fetch_more(first.cursor.unwrap(), 10).await.unwrap();
    assert!(r.is_none(), "consulta que não prepara mais: a tela refaz e mostra o erro");
    assert_eq!(run(&mut s, "select 5").await.rows, vec![vec![Value::Int(5)]]);
    s.close().await.unwrap();
    std::fs::remove_file(file).ok();
}
