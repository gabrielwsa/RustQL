//! "Buscar mais" por cursor de API (sp_cursoropen/sp_cursorfetch) no SQL Server real, só
//! com a variável (formato em mssql_live.rs):
//!   DBVIWEAR_TEST_MS=mssql://sa:***@127.0.0.1:51433/master

use dbviwear_core::driver::{Driver, Session};
use dbviwear_core::model::{ConnectionConfig, QueryResult, Value};
use dbviwear_drivers::mssql::MsDriver;

async fn open(read_only: bool) -> Option<Box<dyn Session>> {
    let url = std::env::var("DBVIWEAR_TEST_MS").ok()?;
    let (mut cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
    cfg.read_only = read_only;
    Some(MsDriver.connect(&cfg, pw.as_deref()).await.unwrap())
}

async fn run(s: &mut Box<dyn Session>, sql: &str, fetch: Option<usize>) -> QueryResult {
    s.execute(sql, fetch).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
}

fn cols(r: &QueryResult) -> Vec<(String, String)> {
    r.columns.iter().map(|c| (c.name.clone(), c.type_name.clone())).collect()
}

/// Lê a consulta em páginas de `page` linhas por fetch_more; `between` roda entre as páginas.
async fn paged(s: &mut Box<dyn Session>, sql: &str, page: usize, between: Option<&str>) -> QueryResult {
    let mut r = run(s, sql, Some(page)).await;
    assert!(r.has_more && r.cursor.is_some(), "{sql}: 1ª página sem cursor");
    assert_eq!(r.rows.len(), page);
    let mut cur = r.cursor;
    while let Some(id) = cur {
        if let Some(b) = between {
            run(s, b, None).await;
        }
        let p = s.fetch_more(id, page).await.unwrap().unwrap_or_else(|| panic!("{sql}: cursor {id} sumiu"));
        assert_eq!(cols(&p), cols(&r));
        assert!(p.rows.len() <= page);
        assert_eq!(p.has_more, p.cursor.is_some(), "has_more e cursor andam juntos");
        if p.has_more {
            assert_eq!(p.rows.len(), page);
        }
        cur = p.cursor;
        r.rows.extend(p.rows);
        r.has_more = p.has_more;
    }
    r.cursor = None;
    r
}

async fn open_cursors(s: &mut Box<dyn Session>) -> i64 {
    let r = run(s, "SELECT CAST(COUNT(*) AS bigint) FROM sys.dm_exec_cursors(@@SPID)", None).await;
    match r.rows[0][0] {
        Value::Int(n) => n,
        ref v => panic!("{v:?}"),
    }
}

#[tokio::test]
async fn ms_cursor_buscar_mais() {
    let Some(mut s) = open(false).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    run(&mut s, "IF OBJECT_ID('tempdb..#dbv_cur') IS NOT NULL DROP TABLE #dbv_cur", None).await;
    run(&mut s, "CREATE TABLE #dbv_cur (id int NOT NULL PRIMARY KEY NONCLUSTERED, nome nvarchar(40) NULL, valor decimal(12,3) NULL, \
                 quando datetime2(3) NULL, f float NULL, b varbinary(8) NULL, ok bit NULL, \
                 m nvarchar(max) NULL, x xml NULL, g uniqueidentifier NULL, dto datetimeoffset(2) NULL, mo money NULL, \
                 tm time(4) NULL, d date NULL, tx text NULL, r real NULL, sv sql_variant NULL)", None).await;
    // 1000 linhas, heap com PK não clusterizada; NULLs a cada 7, aspas e acentos no texto
    run(&mut s, "WITH n AS (SELECT TOP (1000) ROW_NUMBER() OVER (ORDER BY (SELECT 1)) AS i FROM sys.all_columns a CROSS JOIN sys.all_columns b) \
                 INSERT INTO #dbv_cur SELECT i, \
                   CASE WHEN i % 7 = 0 THEN NULL ELSE CONCAT(N'çã ''o''', i, N' ☃') END, \
                   CASE WHEN i % 7 = 1 THEN NULL ELSE i * 1.125 - 300 END, \
                   CASE WHEN i % 7 = 2 THEN NULL ELSE DATEADD(MINUTE, i, CAST('2026-01-01T10:00:00.123' AS datetime2(3))) END, \
                   CASE WHEN i % 7 = 3 THEN NULL ELSE i / 3.0E0 END, \
                   CASE WHEN i % 7 = 4 THEN NULL ELSE CAST(i AS varbinary(8)) END, \
                   CASE WHEN i % 7 = 5 THEN NULL ELSE i % 2 END, \
                   CASE WHEN i % 7 = 6 THEN NULL ELSE REPLICATE(CAST(N'ab☃' AS nvarchar(max)), i * 3) END, \
                   CASE WHEN i % 7 = 0 THEN NULL ELSE CAST(CONCAT('<r i=\"', i, '\"/>') AS xml) END, \
                   CASE WHEN i % 7 = 1 THEN NULL ELSE CAST(HASHBYTES('MD5', CAST(i AS varchar(9))) AS uniqueidentifier) END, \
                   CASE WHEN i % 7 = 2 THEN NULL ELSE TODATETIMEOFFSET(DATEADD(SECOND, i, CAST('2026-03-01' AS datetime2(2))), '-03:00') END, \
                   CASE WHEN i % 7 = 3 THEN NULL ELSE i * 10.0001 END, \
                   CASE WHEN i % 7 = 4 THEN NULL ELSE DATEADD(SECOND, i * 37, CAST('00:00:00.1234' AS time(4))) END, \
                   CASE WHEN i % 7 = 5 THEN NULL ELSE DATEADD(DAY, i, CAST('2020-02-28' AS date)) END, \
                   CASE WHEN i % 7 = 6 THEN NULL ELSE CAST(REPLICATE('t', i) AS text) END, \
                   CASE WHEN i % 7 = 0 THEN NULL ELSE CAST(i AS real) / 10 END, \
                   CASE WHEN i % 3 = 0 THEN CAST(i AS sql_variant) WHEN i % 3 = 1 THEN CAST(N'v' AS sql_variant) END \
                 FROM n", None).await;
    assert_eq!(open_cursors(&mut s).await, 0);

    for q in [
        "SELECT * FROM #dbv_cur ORDER BY id",
        "SELECT id, nome, valor, quando FROM #dbv_cur",
        "select nome, id from #dbv_cur where nome like N'%''o''%' and id > 0;",
        "WITH c AS (SELECT id, valor FROM #dbv_cur WHERE id > 10) SELECT c.*, d.nome FROM c JOIN #dbv_cur d ON d.id = c.id",
    ] {
        // referência: o caminho antigo, sem limite (sem cursor)
        let all = run(&mut s, q, None).await;
        assert!(all.cursor.is_none() && !all.has_more);
        let n = all.rows.len();
        assert!(n > 800, "{q}: {n}");
        // limite >= total: tudo de uma vez, sem cursor
        for f in [n, 5000] {
            let one = run(&mut s, q, Some(f)).await;
            assert_eq!(cols(&one), cols(&all), "{q}");
            assert_eq!(one.rows, all.rows, "{q} limite {f}");
            assert!(!one.has_more && one.cursor.is_none(), "{q} limite {f}");
            assert!(one.notices.is_empty(), "{:?}", one.notices);
            assert_eq!(one.affected, None);
        }
        // em páginas de 100, com e sem outra instrução entre elas
        let p = paged(&mut s, q, 100, None).await;
        assert_eq!(cols(&p), cols(&all));
        assert_eq!(p.rows, all.rows, "{q} paginado");
        assert!(!p.has_more);
        let p = paged(&mut s, q, 100, Some("UPDATE #dbv_cur SET ok = ok WHERE id = -1; SELECT COUNT(*) FROM sys.objects")).await;
        assert_eq!(p.rows, all.rows, "{q} paginado com outra instrução no meio");
        // página que não cabe exatamente (n + 1 e n - 1)
        let p = paged(&mut s, q, n - 1, None).await;
        assert_eq!(p.rows, all.rows);
        assert_eq!(open_cursors(&mut s).await, 0, "{q}: cursor ficou aberto no servidor");
    }

    // plano que materializaria tudo (ORDER BY sem índice, GROUP BY, DISTINCT): o servidor
    // recusa o cursor dinâmico e vale o caminho do TOP (sem cursor, "buscar mais" refaz)
    for q in [
        "SELECT * FROM #dbv_cur ORDER BY nome DESC, id",
        "SELECT ok, COUNT(*) AS n FROM #dbv_cur GROUP BY ok ORDER BY ok",
        "SELECT DISTINCT valor FROM #dbv_cur ORDER BY valor",
        "WITH c AS (SELECT id, valor FROM #dbv_cur WHERE id > 10) SELECT * FROM c UNION ALL SELECT id, valor FROM #dbv_cur WHERE id <= 10",
    ] {
        let all = run(&mut s, q, None).await;
        let f = all.rows.len().min(100) - 1;
        let r = run(&mut s, q, Some(f)).await;
        assert_eq!((r.has_more, r.cursor), (true, None), "{q}");
        assert_eq!(cols(&r), cols(&all));
        assert_eq!(r.rows[..], all.rows[..f], "{q}");
        assert!(r.notices.is_empty(), "{:?}", r.notices);
    }
    assert_eq!(open_cursors(&mut s).await, 0);

    // dois cursores intercalados (abas que dividem a sessão)
    let a = run(&mut s, "SELECT id FROM #dbv_cur ORDER BY id", Some(10)).await;
    let b = run(&mut s, "SELECT id FROM #dbv_cur ORDER BY id DESC", Some(10)).await;
    let (ca, cb) = (a.cursor.unwrap(), b.cursor.unwrap());
    assert_ne!(ca, cb);
    let a2 = s.fetch_more(ca, 5).await.unwrap().unwrap();
    let b2 = s.fetch_more(cb, 5).await.unwrap().unwrap();
    assert_eq!(a2.rows[0][0], Value::Int(11));
    assert_eq!(b2.rows[0][0], Value::Int(990));
    assert_eq!(open_cursors(&mut s).await, 2);

    // close_cursor: fetch_more devolve None; id desconhecido também
    s.close_cursor(a2.cursor.unwrap()).await.unwrap();
    assert!(s.fetch_more(a2.cursor.unwrap(), 5).await.unwrap().is_none());
    assert!(s.fetch_more(ca, 5).await.unwrap().is_none(), "id antigo depois de fetch_more");
    assert!(s.fetch_more(987654, 5).await.unwrap().is_none());
    s.close_cursor(987654).await.unwrap();
    s.close_cursor(b2.cursor.unwrap()).await.unwrap();
    assert_eq!(open_cursors(&mut s).await, 0);

    // cursor fechado por fora (sp_cursorclose do usuário): None, sem erro
    let r = run(&mut s, "SELECT id FROM #dbv_cur", Some(10)).await;
    run(&mut s, "DECLARE @h int = (SELECT TOP 1 cursor_id FROM sys.dm_exec_cursors(@@SPID)); EXEC sp_cursorclose @h", None).await;
    assert!(s.fetch_more(r.cursor.unwrap(), 10).await.unwrap().is_none());

    // teto de cursores por sessão: o mais antigo é fechado
    let mut ids = Vec::new();
    for _ in 0..10 {
        ids.push(run(&mut s, "SELECT id FROM #dbv_cur", Some(10)).await.cursor.unwrap());
    }
    assert_eq!(open_cursors(&mut s).await, 8);
    assert!(s.fetch_more(ids[0], 10).await.unwrap().is_none());
    assert!(s.fetch_more(ids[1], 10).await.unwrap().is_none());
    assert_eq!(s.fetch_more(ids[9], 10).await.unwrap().unwrap().rows[0][0], Value::Int(11));

    // não-SELECT e lotes fora do cursor: como antes
    let r = run(&mut s, "UPDATE #dbv_cur SET ok = 1 WHERE id <= 4", Some(100)).await;
    assert_eq!((r.affected, r.cursor, r.has_more), (Some(4), None, false));
    let r = run(&mut s, "SELECT TOP (5) id FROM #dbv_cur ORDER BY id", Some(100)).await;
    assert_eq!((r.rows.len(), r.cursor, r.has_more), (5, None, false));
    let r = run(&mut s, "SELECT 1 AS a SELECT 2 AS b", Some(100)).await;
    assert_eq!((r.rows.len(), r.cursor), (1, None));
    assert!(r.notices.iter().any(|n| n.contains("2 conjuntos")), "{:?}", r.notices);
    let r = run(&mut s, "SET NOCOUNT ON; SELECT id FROM #dbv_cur", Some(100)).await;
    assert_eq!((r.rows.len(), r.has_more, r.cursor), (100, true, None));
    // erro de compilação: mesma mensagem do caminho normal
    let e1 = s.execute("SELECT * FROM dbv_nao_existe", None).await.unwrap_err().to_string();
    let e2 = s.execute("SELECT * FROM dbv_nao_existe", Some(100)).await.unwrap_err().to_string();
    assert_eq!(e1, e2);
    assert!(e2.contains("dbv_nao_existe"), "{e2}");
    // erro em tempo de execução no meio das páginas (o cursor dinâmico calcula a cada leitura)
    let r = run(&mut s, "SELECT id, 1 / (id - 500) AS x FROM #dbv_cur ORDER BY id", Some(100)).await;
    assert!(r.cursor.is_some());
    let mut cur = r.cursor;
    let mut err = None;
    while let Some(id) = cur {
        match s.fetch_more(id, 100).await {
            Ok(p) => {
                let p = p.unwrap();
                cur = p.cursor
            }
            Err(e) => {
                err = Some(e.to_string());
                break;
            }
        }
    }
    assert!(err.as_deref().is_some_and(|e| e.contains("Msg 8134")), "{err:?}");
    assert_eq!(run(&mut s, "SELECT 1834", Some(10)).await.rows[0][0], Value::Int(1834));

    run(&mut s, "DROP TABLE #dbv_cur", None).await;
    s.close().await.unwrap();
}

#[tokio::test]
async fn ms_cursor_somente_leitura() {
    let Some(mut s) = open(true).await else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
    let q = "SELECT name, object_id FROM sys.all_objects ORDER BY object_id";
    let all = run(&mut s, q, None).await;
    let p = paged(&mut s, q, 250, None).await;
    assert_eq!(p.rows, all.rows);
    assert!(s.execute("UPDATE x SET a = 1", Some(10)).await.is_err());
    s.close().await.unwrap();
}

/// Medição (manual, `--ignored --nocapture`): 1ª página e +5000 linhas por cursor contra o
/// TOP, em 2 M de linhas; os planos que materializariam tudo caem no TOP (cursor=false).
#[tokio::test]
#[ignore]
async fn ms_cursor_bench() {
    let Some(mut s) = open(false).await else { return };
    run(&mut s, "IF OBJECT_ID('tempdb..#big') IS NOT NULL DROP TABLE #big", None).await;
    run(&mut s, "CREATE TABLE #big (id int NOT NULL PRIMARY KEY, v int, t nvarchar(100))", None).await;
    run(&mut s, "WITH n AS (SELECT TOP (2000000) ROW_NUMBER() OVER (ORDER BY (SELECT 1)) AS i FROM sys.all_columns a CROSS JOIN sys.all_columns b) INSERT INTO #big SELECT i, CHECKSUM(NEWID()), REPLICATE(N'x', 50) FROM n", None).await;
    for (a, b) in [
        ("SELECT * FROM #big", "SELECT TOP (201) * FROM #big"),
        ("SELECT * FROM #big ORDER BY id DESC", "SELECT TOP (201) * FROM #big ORDER BY id DESC"),
        ("SELECT * FROM #big ORDER BY v", "SELECT TOP (201) * FROM #big ORDER BY v"),
        ("SELECT v, COUNT(*) c FROM #big GROUP BY v", "SELECT TOP (201) v, COUNT(*) c FROM #big GROUP BY v"),
        ("SELECT * FROM #big WHERE v > 0", "SELECT TOP (201) * FROM #big WHERE v > 0"),
        ("SELECT a.id, b.v FROM #big a JOIN #big b ON b.v = a.id", "SELECT TOP (201) a.id, b.v FROM #big a JOIN #big b ON b.v = a.id"),
    ] {
        for _ in 0..2 {
            let t0 = std::time::Instant::now();
            let r = run(&mut s, a, Some(200)).await;
            let t1 = t0.elapsed();
            let t0 = std::time::Instant::now();
            let m = match r.cursor { Some(id) => s.fetch_more(id, 5000).await.unwrap().unwrap(), None => QueryResult::default() };
            let t2 = t0.elapsed();
            let t0 = std::time::Instant::now();
            run(&mut s, b, Some(200)).await;
            let t3 = t0.elapsed();
            if let Some(c) = m.cursor {
                s.close_cursor(c).await.unwrap();
            }
            eprintln!("{a}: cursor={} {t1:?} (+5000 {t2:?}) vs top {t3:?}", r.cursor.is_some());
        }
    }
    run(&mut s, "DROP TABLE #big", None).await;
    s.close().await.unwrap();
}
