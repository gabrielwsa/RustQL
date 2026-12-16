//! Regressões do BUGS-TESTE.md (itens 2, 3 e 6b) no MySQL/MariaDB real, só com a variável:
//!   DBVIWEAR_TEST_MY=mysql://root:***@127.0.0.1:53306/rq_live

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, QueryResult, Value};
use dbviwear_drivers::mysql::MyDriver;

async fn open(read_only: bool) -> Option<Box<dyn Session>> {
    let url = std::env::var("DBVIWEAR_TEST_MY").ok()?;
    let (mut cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    cfg.read_only = read_only;
    Some(MyDriver::mysql().connect(&cfg, pw.as_deref()).await.unwrap())
}

async fn run(s: &mut Box<dyn Session>, sql: &str) -> QueryResult {
    s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

async fn version(s: &mut Box<dyn Session>) -> String {
    match &run(s, "SELECT VERSION()").await.rows[0][0] {
        Value::Text(v) => v.clone(),
        v => panic!("{v:?}"),
    }
}

/// Todas as páginas de `sql` (página `n`), na ordem em que chegaram.
async fn paged(s: &mut Box<dyn Session>, sql: &str, n: usize) -> (Vec<Vec<Value>>, bool) {
    let first = s.execute(sql, Some(n)).await.unwrap_or_else(|e| panic!("{sql}: {e}"));
    let had_cursor = first.cursor.is_some();
    let mut rows = first.rows;
    let mut cur = first.cursor;
    while let Some(c) = cur {
        let p = s.fetch_more(c, n).await.unwrap().expect("cursor deveria existir");
        rows.extend(p.rows);
        cur = p.cursor;
    }
    (rows, had_cursor)
}

/// Linhas como texto ordenado: compara o multiconjunto (empates na ordem são livres).
fn bag(rows: &[Vec<Value>]) -> Vec<String> {
    let mut v: Vec<String> = rows.iter().map(|r| format!("{r:?}")).collect();
    v.sort();
    v
}

/// Massa do relatório: 3008 reclamos com estado repetido, JOIN com clientes de nome repetido
/// e uma view (sem chave conhecida).
async fn massa(s: &mut Box<dyn Session>) -> String {
    let db = format!("rq_bt_{}", uuid::Uuid::new_v4().simple());
    run(s, &format!("CREATE DATABASE {db}")).await;
    run(s, &format!("CREATE TABLE {db}.d (n INT)")).await;
    run(s, &format!("INSERT INTO {db}.d VALUES (0),(1),(2),(3),(4),(5),(6),(7),(8),(9)")).await;
    run(s, &format!("CREATE TABLE {db}.clientes (id INT PRIMARY KEY, nome VARCHAR(40))")).await;
    run(s, &format!("INSERT INTO {db}.clientes SELECT n + 1, CONCAT('cli ', n % 5) FROM (SELECT a.n * 10 + b.n n FROM {db}.d a, {db}.d b) x WHERE n < 37")).await;
    run(s, &format!(
        "CREATE TABLE {db}.reclamos (id INT PRIMARY KEY, cliente_id INT, estado VARCHAR(20), asunto VARCHAR(60), fml VARCHAR(20))"
    ))
    .await;
    run(s, &format!(
        "INSERT INTO {db}.reclamos SELECT n, 1 + n % 37, ELT(1 + n % 4, 'aberto', 'fechado', 'pendente', 'novo'), \
         CONCAT('assunto ', n % 9), CONCAT('F', n % 300) \
         FROM (SELECT a.n * 1000 + b.n * 100 + c.n * 10 + e.n + 1 n FROM {db}.d a, {db}.d b, {db}.d c, {db}.d e) x WHERE n <= 3008"
    ))
    .await;
    run(s, &format!(
        "CREATE VIEW {db}.vista_reclamos_clientes AS SELECT r.id, r.estado, r.asunto, r.fml, c.nome \
         FROM {db}.reclamos r JOIN {db}.clientes c ON c.id = r.cliente_id"
    ))
    .await;
    db
}

/// (BT2) MariaDB 10.x não tem `transaction_read_only`: somente leitura quebrava tudo.
#[tokio::test]
async fn bt2_somente_leitura_qualquer_versao() {
    let Some(mut s) = open(true).await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let r = s.execute("SELECT 1", None).await.unwrap();
    assert_eq!(r.rows.len(), 1);
    // paginação também passa pelo ro_restore
    let r = s.execute("SELECT 1 UNION ALL SELECT 2 UNION ALL SELECT 3", Some(1)).await.unwrap();
    if let Some(c) = r.cursor {
        assert!(s.fetch_more(c, 1).await.unwrap().is_some());
    }
    // continua somente leitura no servidor
    let w = s.execute("CREATE TEMPORARY TABLE rq_bt2 (a INT)", None).await;
    assert!(w.is_err(), "{w:?}");
    assert_eq!(s.execute("SELECT 2", None).await.unwrap().rows.len(), 1);
}

/// (BT3) view e JOIN com ORDER BY não único: páginas concatenadas == resultado inteiro.
#[tokio::test]
async fn bt3_paginas_view_e_join_sem_chave() {
    let Some(mut s) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let db = massa(&mut s).await;
    for q in [
        format!("SELECT * FROM {db}.vista_reclamos_clientes ORDER BY estado"),
        format!("SELECT id, fml FROM {db}.vista_reclamos_clientes WHERE fml LIKE '%10%' ORDER BY asunto"),
        format!("SELECT r.id, c.nome FROM {db}.reclamos r JOIN {db}.clientes c ON c.id = r.cliente_id ORDER BY c.nome"),
        format!("SELECT r.id, c.id, c.nome FROM {db}.reclamos r JOIN {db}.clientes c ON c.id = r.cliente_id ORDER BY c.nome DESC"),
        format!("SELECT estado, nome FROM {db}.vista_reclamos_clientes ORDER BY estado"),
        format!("SELECT DISTINCT estado, asunto FROM {db}.reclamos ORDER BY estado"),
        format!("SELECT estado FROM {db}.reclamos UNION ALL SELECT nome FROM {db}.clientes ORDER BY 1"),
    ] {
        let full = run(&mut s, &q).await.rows;
        let (rows, cur) = paged(&mut s, &q, 200).await;
        assert!(cur || full.len() <= 200, "{q}: sem cursor");
        assert_eq!(rows.len(), full.len(), "{q}");
        assert_eq!(bag(&rows), bag(&full), "{q}: páginas repetiram/perderam linhas");
    }
    run(&mut s, &format!("DROP DATABASE {db}")).await;
}

/// (BT6b) `(SELECT ...) UNION (SELECT ...)` e `TABLE t` (MySQL 8.0.19+) paginam sem refazer tudo.
#[tokio::test]
async fn bt6_union_entre_parenteses_e_table_paginam() {
    let Some(mut s) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MY ausente, pulando") };
    let db = massa(&mut s).await;
    let mut qs = vec![
        format!("(SELECT id, estado FROM {db}.reclamos WHERE id < 1500) UNION ALL (SELECT id, estado FROM {db}.reclamos WHERE id >= 1500) ORDER BY estado"),
        format!("(SELECT id, estado FROM {db}.reclamos) UNION (SELECT id, nome FROM {db}.clientes)"),
        format!("(SELECT id FROM {db}.reclamos ORDER BY id LIMIT 700) ORDER BY id DESC;"),
    ];
    let v = version(&mut s).await;
    let mysql_table = !v.contains("MariaDB") && {
        let p: Vec<u32> = v.split(['.', '-']).take(3).filter_map(|x| x.parse().ok()).collect();
        p.len() == 3 && (p[0], p[1], p[2]) >= (8, 0, 19)
    };
    if mysql_table {
        qs.push(format!("TABLE {db}.reclamos"));
        qs.push(format!("TABLE {db}.reclamos ORDER BY estado"));
    }
    for q in qs {
        let full = run(&mut s, &q).await.rows;
        assert!(full.len() > 200, "{q}");
        let (rows, cur) = paged(&mut s, &q, 200).await;
        assert!(cur, "{q}: 1ª página sem cursor (refaria a consulta inteira)");
        assert_eq!(bag(&rows), bag(&full), "{q}");
    }
    // trava ou INTO dentro dos parênteses: não pagina (só lê com limite)
    let q = format!("(SELECT id FROM {db}.reclamos FOR UPDATE) UNION ALL (SELECT 1)");
    let r = s.execute(&q, Some(10)).await.unwrap();
    assert!(r.cursor.is_none() && r.has_more);
    run(&mut s, &format!("DROP DATABASE {db}")).await;
}
