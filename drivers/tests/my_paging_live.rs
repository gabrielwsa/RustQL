//! "Buscar mais" no MySQL real por LIMIT/OFFSET, só com a variável:
//!   DBVIWEAR_TEST_MY=mysql://root:***@127.0.0.1:53306/mysql

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, QueryResult, Value};
use dbviwear_drivers::mysql::MyDriver;

async fn open() -> Option<Box<dyn Session>> {
    let url = std::env::var("DBVIWEAR_TEST_MY").ok()?;
    let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    Some(MyDriver::mysql().connect(&cfg, pw.as_deref()).await.unwrap())
}

async fn run(s: &mut Box<dyn Session>, sql: &str) -> QueryResult {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

/// Bytes que o servidor mandou nesta sessão até agora.
async fn bytes_sent(s: &mut Box<dyn Session>) -> i64 {
    // SHOW STATUS: igual no MySQL e no MariaDB (performance_schema vem desligado no MariaDB)
    let r = run(s, "SHOW SESSION STATUS LIKE 'Bytes_sent'").await;
    match &r.rows[0][1] {
        Value::Int(n) => *n,
        Value::Text(t) => t.parse().unwrap(),
        v => panic!("{v:?}"),
    }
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
        assert!(p.rows.len() <= n);
        assert_eq!(p.has_more, p.cursor.is_some());
        if p.has_more {
            assert_eq!(p.rows.len(), n);
        }
        // o id velho não volta a mesma página
        assert!(s.fetch_more(c, n).await.unwrap().is_none());
        rows.extend(p.rows);
        cur = p.cursor;
    }
    rows
}

#[tokio::test]
async fn my_buscar_mais_pagina() {
    let Some(mut s) = open().await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let db = format!("rq_paging_{}", uuid::Uuid::new_v4().simple());
    run(&mut s, &format!("CREATE DATABASE {db}")).await;
    run(&mut s, &format!(
        "CREATE TABLE {db}.t (id INT PRIMARY KEY, i INT, d DECIMAL(10,2), f DOUBLE, s VARCHAR(40), tx TEXT, \
         dt DATETIME, b VARBINARY(8), bt BIT(1), j JSON)"
    ))
    .await;
    // sem cte_max_recursion_depth (não existe no MariaDB): 1000 cabe no padrão dos dois;
    // INSERT ... SELECT de tabela derivada (o MariaDB não aceita WITH logo depois do INSERT)
    run(&mut s, &format!(
        "INSERT INTO {db}.t SELECT n, IF(n % 7 = 0, NULL, n * 3), n / 4, IF(n % 5 = 0, NULL, n / 3), CONCAT('linha ''', n, '\\\\'), \
         IF(n % 3 = 0, NULL, REPEAT('x', n % 50)), TIMESTAMP('2024-01-01') + INTERVAL n MINUTE, \
         IF(n % 2 = 0, UNHEX(LPAD(HEX(n), 4, '0')), NULL), n % 2, IF(n % 11 = 0, NULL, JSON_OBJECT('n', n)) FROM (WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 1000) SELECT n FROM c) c"
    ))
    .await;

    let q = format!("SELECT * FROM {db}.t ORDER BY id");
    let full = s.execute(&q, Some(1000)).await.unwrap();
    assert_eq!((full.rows.len(), full.has_more, full.cursor), (1000, false, None));

    // páginas de 100 com outras instruções no meio (inclusive outra consulta paginada)
    let first = s.execute(&format!("{q} ; -- fim"), Some(100)).await.unwrap();
    assert_eq!((first.rows.len(), first.has_more), (100, true));
    assert!(first.cursor.is_some());
    assert_eq!(cols(&first), cols(&full));
    let other = s.execute(&format!("SELECT id, s FROM {db}.t WHERE id > 500 ORDER BY id DESC"), Some(30)).await.unwrap();
    let rows = drain(&mut s, &first, 100, "SELECT 1").await;
    assert_eq!(rows, full.rows);
    // a outra consulta continua de onde parou
    let o2 = s.fetch_more(other.cursor.unwrap(), 30).await.unwrap().unwrap();
    assert_eq!(o2.rows[0][0], Value::Int(970));

    // tamanho de página diferente da 1ª e página que termina exatamente no fim
    let first = s.execute(&q, Some(250)).await.unwrap();
    let mut rows = first.rows.clone();
    let p = s.fetch_more(first.cursor.unwrap(), 750).await.unwrap().unwrap();
    assert_eq!((p.rows.len(), p.has_more, p.cursor), (750, false, None));
    rows.extend(p.rows);
    assert_eq!(rows, full.rows);
    // CTE e UNION
    let cte = format!("WITH x AS (SELECT id FROM {db}.t WHERE id <= 300) SELECT id FROM x UNION ALL SELECT id FROM x ORDER BY id");
    let all = s.execute(&cte, None).await.unwrap();
    let first = s.execute(&cte, Some(64)).await.unwrap();
    assert_eq!(drain(&mut s, &first, 64, "DO 0").await, all.rows);

    // close_cursor: o id some
    let first = s.execute(&q, Some(100)).await.unwrap();
    let c = first.cursor.unwrap();
    s.close_cursor(c).await.unwrap();
    assert!(s.fetch_more(c, 100).await.unwrap().is_none());
    assert!(s.fetch_more(987_654, 100).await.unwrap().is_none());

    // consultas que não aceitam LIMIT no fim: sem cursor (a tela refaz com limite maior)
    for sql in [
        format!("{q} LIMIT 500"),
        format!("SELECT * FROM {db}.t ORDER BY id LIMIT 100, 300"),
        format!("SELECT * FROM {db}.t FOR UPDATE"),
        format!("SELECT 1 AS a; SELECT * FROM {db}.t"),
        format!("SHOW COLUMNS FROM {db}.t"),
    ] {
        let r = s.execute(&sql, Some(3)).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert_eq!(r.cursor, None, "{sql}");
    }
    let r = s.execute(&format!("{q} LIMIT 500"), Some(100)).await.unwrap();
    assert_eq!((r.rows.len(), r.has_more, r.cursor), (100, true, None));
    assert_eq!(r.rows[..], full.rows[..100]);
    // sem limite, ou tudo coube: sem cursor
    assert_eq!(s.execute(&q, None).await.unwrap().cursor, None);
    assert_eq!(s.execute(&format!("SELECT * FROM {db}.t WHERE id <= 10"), Some(10)).await.unwrap().cursor, None);

    // 1ª página não baixa o resto: o servidor manda só ~fetch+1 linhas
    let b0 = bytes_sent(&mut s).await;
    s.execute(&q, Some(10)).await.unwrap();
    let b1 = bytes_sent(&mut s).await;
    s.execute(&q, None).await.unwrap();
    let b2 = bytes_sent(&mut s).await;
    let (page, all) = (b1 - b0, b2 - b1);
    println!("bytes: página de 10 = {page}, tudo = {all}");
    assert!(page * 10 < all, "página {page} bytes, tudo {all}");

    run(&mut s, &format!("DROP DATABASE {db}")).await;
    // depois do DROP o cursor dá erro (a tela mostra), a sessão continua viva
    assert_eq!(run(&mut s, "SELECT 5").await.rows, vec![vec![Value::Int(5)]]);
    s.close().await.unwrap();
}

/// M6/M7/M8: SELECT simples de uma tabela com chave primária pagina pela chave (keyset)
/// ou com a chave como desempate: sem repetir nem pular linhas, mesmo com linhas apagadas
/// entre as páginas, e sem custo crescente.
#[tokio::test]
async fn my_buscar_mais_pela_chave() {
    let Some(mut s) = open().await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let db = format!("rq_key_{}", uuid::Uuid::new_v4().simple());
    run(&mut s, &format!("CREATE DATABASE {db}")).await;
    run(&mut s, &format!("CREATE TABLE {db}.t (id INT PRIMARY KEY, g INT, v VARCHAR(10), KEY (g))")).await;
    run(&mut s, &format!(
        "INSERT INTO {db}.t SELECT n, n % 3, CONCAT('v', n % 5) FROM \
         (WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 900) SELECT n FROM c) c"
    ))
    .await;
    // M7: apaga as primeiras linhas entre as páginas: a seguinte continua da última lida
    let first = s.execute(&format!("SELECT * FROM {db}.t"), Some(100)).await.unwrap();
    assert_eq!(first.rows.last().unwrap()[0], Value::Int(100));
    run(&mut s, &format!("DELETE FROM {db}.t WHERE id <= 50")).await;
    let p = s.fetch_more(first.cursor.unwrap(), 100).await.unwrap().unwrap();
    assert_eq!(p.rows[0][0], Value::Int(101), "M7: começou em {:?}", p.rows[0][0]);
    // ORDER BY pela chave DESC e com filtro
    let q = format!("SELECT id, v FROM {db}.t WHERE g <> 1 ORDER BY id DESC");
    let all = s.execute(&q, None).await.unwrap();
    let first = s.execute(&q, Some(70)).await.unwrap();
    assert_eq!(drain(&mut s, &first, 70, "DO 0").await, all.rows);
    // M6: ORDER BY coluna repetida: desempate pela chave, nada repetido nem faltando
    for q in [format!("SELECT * FROM {db}.t ORDER BY g"), format!("SELECT * FROM {db}.t x ORDER BY v DESC")] {
        let first = s.execute(&q, Some(64)).await.unwrap();
        let rows = drain(&mut s, &first, 64, "DO 0").await;
        let mut ids: Vec<i64> = rows.iter().map(|r| match r[0] { Value::Int(i) => i, _ => panic!() }).collect();
        assert_eq!(ids.len(), 850, "{q}");
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 850, "{q}: linhas repetidas");
    }
    // agregado e junção: continuam por OFFSET, como antes
    let q = format!("SELECT g, COUNT(*) FROM {db}.t GROUP BY g ORDER BY g");
    let first = s.execute(&q, Some(1)).await.unwrap();
    assert_eq!(drain(&mut s, &first, 1, "DO 0").await.len(), 3);
    run(&mut s, &format!("DROP DATABASE {db}")).await;
}
