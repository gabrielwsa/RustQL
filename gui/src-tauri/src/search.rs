//! Ctrl+K: busca tabelas e views pelo nome em todas as conexões abertas.
//! Consulta o catálogo de cada banco direto na sessão (não entra no histórico).

use std::time::Duration;

use dbviwear_core::entity::SchemaFilter;
use dbviwear_core::model::{DriverKind, Value};
use dbviwear_core::Result;
use serde::Serialize;
use uuid::Uuid;

use crate::AppState;

#[derive(Debug, Serialize)]
pub struct Hit {
    pub conn_id: Uuid,
    pub conn_name: String,
    /// caminho no navegador: [schema, "tables"|"views", nome] ou, no SQLite, [pasta, nome]
    pub path: Vec<String>,
    pub kind: &'static str,
    pub schema: Option<String>,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    /// conexões que não responderam (ocupadas, erro)
    pub skipped: Vec<String>,
}

/// Literal de texto do dialeto, à prova de qualquer configuração do servidor:
/// - PG: `E'...'` com `\\` e `''`; a E-string trata a barra como escape sempre, com
///   `standard_conforming_strings` on ou off (B13: `'x\'` com off fechava a string);
/// - SQL Server: `N'...'` (nomes fora da página de código do banco, B12);
/// - MySQL/MariaDB: nunca recebe barra (ver [`like`] e [`eq_cond`]), assim o literal vale
///   com e sem NO_BACKSLASH_ESCAPES; por garantia a barra que chegar aqui é trocada por `_`;
/// - Db2 for i, SQLite: só `''` (a barra não é especial).
///
/// Caracteres de controle saem (o PG recusa NUL; nenhum nome de objeto os tem).
fn lit(s: &str, driver: DriverKind) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    match driver {
        DriverKind::Postgres => out.push('E'),
        DriverKind::MsSql => out.push('N'),
        _ => {}
    }
    out.push('\'');
    for ch in s.chars().filter(|c| !c.is_control()) {
        match ch {
            '\'' => out.push_str("''"),
            '\\' if driver == DriverKind::Postgres => out.push_str("\\\\"),
            '\\' if is_my(driver) => out.push('_'),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

fn is_my(driver: DriverKind) -> bool {
    matches!(driver, DriverKind::MySql | DriverKind::MariaDb)
}

/// Texto do usuário sem curingas do LIKE (escape `!`). MySQL: a barra vira `_` (curinga de
/// um caractere, que também acha a barra), assim nenhuma barra entra no SQL e o literal
/// não depende de NO_BACKSLASH_ESCAPES. SQL Server: `[` abre classe no LIKE.
fn like_body(q: &str, driver: DriverKind) -> String {
    let mut s = String::new();
    for ch in q.chars() {
        match ch {
            '%' | '_' | '!' => {
                s.push('!');
                s.push(ch);
            }
            '[' if driver == DriverKind::MsSql => s.push_str("!["),
            '\\' if is_my(driver) => s.push('_'),
            c => s.push(c),
        }
    }
    s
}

/// texto do usuário -> padrão LIKE "contém" literal, `ESCAPE '!'` (no MySQL `'\\'` é um
/// literal sem fim: a barra escapa a aspa).
fn like(q: &str, driver: DriverKind) -> String {
    format!("{} ESCAPE '!'", lit(&format!("%{}%", like_body(q.trim(), driver)), driver))
}

/// Schema exato, sem diferenciar maiúsculas: ` AND UPPER(col) = <literal>`. MySQL: LIKE sem
/// `%` (mesmo resultado; a barra vira `_` em vez de entrar no literal).
fn eq_cond(col: &str, schema: Option<&str>, driver: DriverKind) -> String {
    match schema {
        Some(sc) if is_my(driver) => format!(" AND UPPER({col}) LIKE {} ESCAPE '!'", lit(&like_body(&sc.to_uppercase(), driver), driver)),
        Some(sc) => format!(" AND UPPER({col}) = {}", lit(&sc.to_uppercase(), driver)),
        None => String::new(),
    }
}

/// O SQL da busca tem de ser UMA instrução só de leitura: se um escape falhar, recusa
/// em vez de mandar ao banco (defesa extra contra injeção pelo texto digitado).
fn guarded(sql: String, driver: DriverKind) -> Option<String> {
    let d = Some(driver);
    if dbviwear_core::sql::is_single_fragment(&sql, d) && dbviwear_core::sql::is_read_only(&sql, d, &[]) {
        Some(sql)
    } else {
        crate::applog::line(&format!("busca Ctrl+K: SQL recusado (não é uma única consulta): {sql}"));
        None
    }
}

/// `col LIKE ...` sem diferenciar maiúsculas também fora do ASCII: o LIKE do SQLite
/// e o ILIKE do PG em locale C só ignoram caixa em A-Z, então `ção` não achava
/// `ÇÃO_TAB`. Junta o texto como digitado, em minúsculas e em maiúsculas.
fn like_any(col: &str, q: &str, driver: DriverKind, op: &str) -> String {
    let mut forms: Vec<String> = Vec::new();
    for f in [q.to_string(), q.to_lowercase(), q.to_uppercase()] {
        if !forms.contains(&f) {
            forms.push(f);
        }
    }
    let parts: Vec<String> = forms.iter().map(|f| format!("{col} {op} {}", like(f, driver))).collect();
    format!("({})", parts.join(" OR "))
}

/// `SCHEMA.NOME` digitado no Ctrl+K: com ponto, a parte antes é o schema exato
/// e a depois o nome (contém; vazia = todas). Sem ponto: só nome. Aspas de identificador saem.
fn split_query(q: &str) -> (Option<String>, String) {
    let clean = |p: &str| p.trim().trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']').trim().to_string();
    match q.trim().split_once('.') {
        Some((sch, name)) if !clean(sch).is_empty() => (Some(clean(sch)), clean(name)),
        Some((_, name)) => (None, clean(name)),
        None => (None, clean(q)),
    }
}

/// condição LIKE só quando há texto (nome vazio em `GXDB.` lista tudo do schema)
fn cond(text: &str, f: impl FnOnce() -> String) -> String {
    if text.is_empty() { "1 = 1".into() } else { f() }
}

/// SQL que devolve (schema, nome, tipo T/V) para o banco. `filter`: filtro de
/// schemas/bibliotecas da conexão (o mesmo da árvore). `schema`: parte antes do ponto.
fn catalog_sql(driver: DriverKind, q: &str, schema: Option<&str>, limit: usize, filter: &SchemaFilter) -> Option<String> {
    // schema digitado: nome exato, sem diferenciar maiúsculas (`GXDB.` não traz GXDBPRUEBA)
    let sch = |col: &str| eq_cond(col, schema, driver);
    let sql = match driver {
        DriverKind::Postgres => format!(
            "SELECT table_schema, table_name, CASE WHEN table_type = 'VIEW' THEN 'V' ELSE 'T' END \
             FROM information_schema.tables \
             WHERE table_schema NOT IN ('pg_catalog', 'information_schema') AND {}{} \
             ORDER BY length(table_name), table_name LIMIT {limit}",
            cond(q, || like_any("table_name", q, driver, "ILIKE")),
            sch("table_schema")
        ),
        DriverKind::MySql | DriverKind::MariaDb => format!(
            "SELECT table_schema, table_name, CASE WHEN table_type = 'VIEW' THEN 'V' ELSE 'T' END \
             FROM information_schema.tables \
             WHERE table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') \
             AND {}{} \
             ORDER BY LENGTH(table_name), table_name LIMIT {limit}",
            // ESCAPE não pode ficar dentro do LOWER(): padrão já em minúsculas
            cond(q, || like_any("LOWER(table_name)", &q.to_lowercase(), driver, "LIKE")),
            sch("table_schema")
        ),
        DriverKind::Sqlite => format!(
            "SELECT NULL, name, CASE WHEN type = 'view' THEN 'V' ELSE 'T' END FROM sqlite_master \
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite!_%' ESCAPE '!' AND {} \
             ORDER BY length(name), name LIMIT {limit}",
            cond(q, || like_any("name", q, driver, "LIKE"))
        ),
        // nomes do IBM i são maiúsculos; procura também pelo nome de sistema.
        // Sem filtro, as bibliotecas do sistema (Q*, SYS*) ficam de fora: varrer o
        // catálogo inteiro passava do prazo e a conexão sumia dos resultados.
        DriverKind::Db2i => {
            let p = like(&q.to_uppercase(), driver);
            let names = cond(q, || format!("(TABLE_NAME LIKE {p} OR SYSTEM_TABLE_NAME LIKE {p})"));
            let sc = sch("TABLE_SCHEMA");
            let libs = filter
                .sql_condition("TABLE_SCHEMA")
                .unwrap_or_else(|| "TABLE_SCHEMA NOT LIKE 'Q%' AND TABLE_SCHEMA NOT LIKE 'SYS%'".into());
            format!(
                "SELECT TABLE_SCHEMA, TABLE_NAME, CASE WHEN TABLE_TYPE IN ('V', 'L') THEN 'V' ELSE 'T' END \
                 FROM QSYS2.SYSTABLES \
                 WHERE TABLE_TYPE IN ('T', 'P', 'V', 'L') AND {libs} \
                 AND {names}{sc} \
                 ORDER BY LENGTH(TABLE_NAME), TABLE_NAME FETCH FIRST {limit} ROWS ONLY"
            )
        }
        DriverKind::MsSql => format!(
            "SELECT TOP {limit} s.name, o.name, CASE WHEN o.type = 'V' THEN 'V' ELSE 'T' END, DB_NAME() \
             FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
             WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0 AND {}{} \
             ORDER BY LEN(o.name), o.name",
            cond(q, || format!("o.name LIKE {}", like(q, driver))),
            sch("s.name")
        ),
        _ => return None,
    };
    guarded(sql, driver)
}

/// SQL das rotinas (funções e procedures): (schema, nome, F/P[, banco]). O nome é o mesmo
/// do nó da árvore (no PostgreSQL, com os argumentos). SQLite não tem rotinas.
fn routine_sql(driver: DriverKind, q: &str, schema: Option<&str>, limit: usize, filter: &SchemaFilter) -> Option<String> {
    if q.is_empty() && schema.is_none() {
        return None;
    }
    let sch = |col: &str| eq_cond(col, schema, driver);
    let sql = match driver {
        DriverKind::Postgres => format!(
            "SELECT n.nspname, p.proname || '(' || pg_get_function_identity_arguments(p.oid) || ')', \
             CASE WHEN p.prokind = 'p' THEN 'P' ELSE 'F' END \
             FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND p.prokind IN ('f', 'p') AND {}{} \
             ORDER BY length(p.proname), p.proname LIMIT {limit}",
            cond(q, || like_any("p.proname", q, driver, "ILIKE")),
            sch("n.nspname")
        ),
        DriverKind::MySql | DriverKind::MariaDb => format!(
            "SELECT routine_schema, routine_name, CASE WHEN routine_type = 'PROCEDURE' THEN 'P' ELSE 'F' END \
             FROM information_schema.routines \
             WHERE routine_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') AND {}{} \
             ORDER BY LENGTH(routine_name), routine_name LIMIT {limit}",
            cond(q, || like_any("LOWER(routine_name)", &q.to_lowercase(), driver, "LIKE")),
            sch("routine_schema")
        ),
        DriverKind::Db2i => {
            let p = like(&q.to_uppercase(), driver);
            let libs = filter
                .sql_condition("ROUTINE_SCHEMA")
                .unwrap_or_else(|| "ROUTINE_SCHEMA NOT LIKE 'Q%' AND ROUTINE_SCHEMA NOT LIKE 'SYS%'".into());
            format!(
                "SELECT DISTINCT ROUTINE_SCHEMA, ROUTINE_NAME, CASE WHEN ROUTINE_TYPE = 'FUNCTION' THEN 'F' ELSE 'P' END, \
                 LENGTH(ROUTINE_NAME) FROM QSYS2.SYSROUTINES \
                 WHERE {libs} AND {}{} \
                 ORDER BY LENGTH(ROUTINE_NAME), ROUTINE_NAME FETCH FIRST {limit} ROWS ONLY",
                cond(q, || format!("ROUTINE_NAME LIKE {p}")),
                sch("ROUTINE_SCHEMA")
            )
        }
        DriverKind::MsSql => format!(
            "SELECT TOP {limit} s.name, o.name, CASE WHEN o.type IN ('P', 'PC', 'X') THEN 'P' ELSE 'F' END, DB_NAME() \
             FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
             WHERE o.type IN ('P', 'PC', 'X', 'FN', 'IF', 'TF', 'FS', 'FT', 'AF') AND o.is_ms_shipped = 0 AND {}{} \
             ORDER BY LEN(o.name), o.name",
            cond(q, || format!("o.name LIKE {}", like(q, driver))),
            sch("s.name")
        ),
        _ => return None,
    };
    guarded(sql, driver)
}

/// Caminho do navegador do resultado. SQL Server: com o banco da conexão na frente
/// (`[banco, schema, pasta, objeto]`, o nó do banco na árvore, N6).
fn hit_path(driver: DriverKind, schema: &Option<String>, folder: &str, obj: &str, db: Option<String>) -> Vec<String> {
    match (schema, driver, db) {
        (_, DriverKind::Sqlite, _) | (None, ..) => vec![folder.to_string(), obj.to_string()],
        (Some(s), DriverKind::MsSql, Some(db)) => vec![db, s.clone(), folder.to_string(), obj.to_string()],
        (Some(s), ..) => vec![s.clone(), folder.to_string(), obj.to_string()],
    }
}

fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::Text(s) => Some(s.trim_end().to_string()),
        Value::Int(i) => Some(i.to_string()),
        _ => None,
    }
}

#[tauri::command]
pub async fn search_objects(state: tauri::State<'_, AppState>, query: String, limit: Option<usize>) -> Result<SearchResult> {
    let limit = limit.unwrap_or(30).clamp(1, 200);
    let mut out = SearchResult { hits: Vec::new(), skipped: Vec::new() };
    if query.trim().is_empty() {
        return Ok(out);
    }
    let open: Vec<_> = state.sessions.lock().await.iter().map(|(k, v)| (*k, v.session.clone())).collect();
    let store = state.store.lock().await;
    let conns: Vec<_> = open
        .into_iter()
        .filter_map(|(id, s)| {
            store.get(id).ok().map(|c| {
                let f = c.properties.get(SchemaFilter::PROPERTY).map(|f| SchemaFilter::parse(f)).unwrap_or_default();
                (id, c.name.clone(), c.driver, f, s)
            })
        })
        .collect();
    drop(store);

    // todas as conexões em paralelo; cada uma com prazo curto
    let tasks = conns.into_iter().map(|(id, name, driver, filter, sess)| {
        let (sc, q) = split_query(&query);
        async move {
            let Some(sql) = catalog_sql(driver, &q, sc.as_deref(), limit, &filter) else { return Err(name) };
            // sessão ocupada (consulta rodando): espera um pouco antes de pular
            let Ok(mut s) = tokio::time::timeout(Duration::from_secs(2), sess.lock()).await else { return Err(name) };
            match tokio::time::timeout(Duration::from_secs(20), s.execute(&sql, Some(limit))).await {
                Ok(Ok(mut r)) => {
                    // funções e procedures: segunda consulta; falha aqui não derruba as tabelas
                    if let Some(rsql) = routine_sql(driver, &q, sc.as_deref(), limit, &filter) {
                        match tokio::time::timeout(Duration::from_secs(10), s.execute(&rsql, Some(limit))).await {
                            Ok(Ok(rr)) => r.rows.extend(rr.rows),
                            Ok(Err(e)) => crate::applog::line(&format!("busca Ctrl+K (rotinas) em {name}: {e}")),
                            Err(_) => crate::applog::line(&format!("busca Ctrl+K (rotinas) em {name}: tempo esgotado")),
                        }
                    }
                    Ok((id, name, driver, r))
                }
                Ok(Err(e)) => {
                    crate::applog::line(&format!("busca Ctrl+K em {name}: {e}"));
                    Err(name)
                }
                Err(_) => {
                    crate::applog::line(&format!("busca Ctrl+K em {name}: tempo esgotado"));
                    Err(name)
                }
            }
        }
    });
    for r in futures::future::join_all(tasks).await {
        match r {
            Ok((id, name, driver, r)) => {
                for row in r.rows {
                    let schema = text(row.first());
                    let Some(obj) = text(row.get(1)) else { continue };
                    let (folder, kind) = match text(row.get(2)).as_deref() {
                        Some("V") => ("views", "view"),
                        Some("F") => ("functions", "function"),
                        Some("P") => ("procedures", "procedure"),
                        _ => ("tables", "table"),
                    };
                    // banco (SQL Server) só quando a 4ª coluna é texto (no Db2 é o comprimento do nome)
                    let db = if driver == DriverKind::MsSql { text(row.get(3)) } else { None };
                    let path = hit_path(driver, &schema, folder, &obj, db);
                    // mesma rotina com várias assinaturas (Db2): uma só
                    if out.hits.iter().any(|h| h.conn_id == id && h.path == path) {
                        continue;
                    }
                    out.hits.push(Hit { conn_id: id, conn_name: name.clone(), path, kind, schema, name: obj });
                }
            }
            Err(name) => out.skipped.push(name),
        }
    }
    // mais parecidos primeiro: começa com o texto, depois mais curtos
    let ql = split_query(&query).1.to_lowercase();
    out.hits.sort_by_key(|h| {
        let n = h.name.to_lowercase();
        (if n == ql { 0 } else if n.starts_with(&ql) { 1 } else { 2 }, n.len(), n)
    });
    out.hits.truncate(limit * 2);
    Ok(out)
}

/// Ctrl+clique no editor: tabela/view com este nome (e schema, se veio) na conexão do editor.
/// Mais de um resultado sem schema: o front escolhe pelo schema padrão.
#[tauri::command]
pub async fn find_table(state: tauri::State<'_, AppState>, id: Uuid, schema: Option<String>, name: String) -> Result<Vec<Hit>> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Ok(Vec::new());
    }
    let (conn_name, driver) = {
        let store = state.store.lock().await;
        let c = store.get(id)?;
        (c.name.clone(), c.driver)
    };
    // Ctrl+clique: procura em todas as bibliotecas (o nome veio do SQL do usuário)
    let all = SchemaFilter::parse("*");
    let Some(sql) = catalog_sql(driver, &name, None, 200, &all) else { return Ok(Vec::new()) };
    let sess = state.session(id).await?;
    let r = {
        let mut s = sess.lock().await;
        tokio::time::timeout(Duration::from_secs(15), s.execute(&sql, Some(200)))
            .await
            .map_err(|_| dbviwear_core::Error::Database("tempo esgotado procurando a tabela".into()))??
    };
    let eq = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
    let mut hits = Vec::new();
    for row in r.rows {
        let sch = text(row.first());
        let Some(obj) = text(row.get(1)) else { continue };
        if !eq(&obj, &name) {
            continue;
        }
        if let (Some(want), Some(got)) = (&schema, &sch)
            && !eq(want, got) {
                continue;
            }
        let view = text(row.get(2)).as_deref() == Some("V");
        let folder = if view { "views" } else { "tables" };
        let path = hit_path(driver, &sch, folder, &obj, text(row.get(3)));
        hits.push(Hit { conn_id: id, conn_name: conn_name.clone(), path, kind: if view { "view" } else { "table" }, schema: sch, name: obj });
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_escapes_and_quotes() {
        assert_eq!(like("o'k_1%!", DriverKind::Postgres), r"E'%o''k!_1!%!!%' ESCAPE '!'");
        assert_eq!(like("CLI", DriverKind::Db2i), r"'%CLI%' ESCAPE '!'");
        // MySQL: a barra vira `_` (nenhuma barra no SQL); PG: E-string com a barra dobrada
        assert_eq!(like(r"a\b", DriverKind::MySql), r"'%a_b%' ESCAPE '!'");
        assert_eq!(like(r"a\b", DriverKind::Postgres), r"E'%a\\b%' ESCAPE '!'");
        assert_eq!(like(r"a\b", DriverKind::Sqlite), r"'%a\b%' ESCAPE '!'");
        // SQL Server: N'' e [ escapado, ] sozinho não é especial
        assert_eq!(like("[b]", DriverKind::MsSql), r"N'%![b]%' ESCAPE '!'");
        assert_eq!(like("日本", DriverKind::MsSql), "N'%日本%' ESCAPE '!'");
        // acentos: as três formas
        let c = like_any("name", "ção", DriverKind::Sqlite, "LIKE");
        assert!(c.contains("'%ção%'") && c.contains("'%ÇÃO%'"), "{c}");
        assert!(catalog_sql(DriverKind::Db2i, "ção", None, 10, &SchemaFilter::default()).unwrap().contains("'%ÇÃO%'"));
        let none = SchemaFilter::default();
        let db2 = catalog_sql(DriverKind::Db2i, "x", None, 10, &none).unwrap();
        assert!(db2.contains("FETCH FIRST 10 ROWS ONLY") && db2.contains("NOT LIKE 'Q%'"));
        let f = catalog_sql(DriverKind::Db2i, "x", None, 10, &SchemaFilter::parse("APP*")).unwrap();
        assert!(f.contains("UPPER(TABLE_SCHEMA) LIKE 'APP%'") && !f.contains("NOT LIKE 'Q%'"));
        // SCHEMA.NOME: schema exato, nome "contém"; "GXDB." lista o schema todo
        assert_eq!(split_query("GXDB.AGENDA_CRM"), (Some("GXDB".into()), "AGENDA_CRM".into()));
        assert_eq!(split_query(" \"app\".\"user\" "), (Some("app".into()), "user".into()));
        assert_eq!(split_query("GXDB."), (Some("GXDB".into()), String::new()));
        assert_eq!(split_query(".x"), (None, "x".into()));
        assert_eq!(split_query("agenda"), (None, "agenda".into()));
        let d = catalog_sql(DriverKind::Db2i, "AGEN", Some("gxdb"), 10, &none).unwrap();
        assert!(d.contains("UPPER(TABLE_SCHEMA) = 'GXDB'") && d.contains("TABLE_NAME LIKE '%AGEN%'"), "{d}");
        let all = catalog_sql(DriverKind::Db2i, "", Some("GXDB"), 10, &none).unwrap();
        assert!(all.contains("1 = 1") && !all.contains("'%%'"), "{all}");
        let pg = catalog_sql(DriverKind::Postgres, "us", Some("a_b"), 10, &none).unwrap();
        assert!(pg.contains("UPPER(table_schema) = E'A_B'"), "{pg}");
        assert!(catalog_sql(DriverKind::Db2i, "x", Some("o'k"), 10, &none).unwrap().contains("= 'O''K'"));
        assert!(catalog_sql(DriverKind::MsSql, "x", Some("dbo"), 10, &none).unwrap().contains("UPPER(s.name) = N'DBO'"));
        // rotinas: Db2 (SYSROUTINES com o filtro de bibliotecas), PG com assinatura, nada no SQLite
        let r = routine_sql(DriverKind::Db2i, "CALC", Some("gxdb"), 10, &none).unwrap();
        assert!(r.contains("QSYS2.SYSROUTINES") && r.contains("ROUTINE_NAME LIKE '%CALC%'") && r.contains("UPPER(ROUTINE_SCHEMA) = 'GXDB'"), "{r}");
        assert!(routine_sql(DriverKind::Postgres, "f", None, 10, &none).unwrap().contains("pg_get_function_identity_arguments"));
        assert!(routine_sql(DriverKind::Sqlite, "f", None, 10, &none).is_none());
        assert!(routine_sql(DriverKind::MsSql, "f", None, 10, &none).unwrap().contains("'P', 'PC', 'X'"));
        assert!(catalog_sql(DriverKind::ClickHouse, "x", None, 10, &none).is_none());
    }

    const EVIL: [&str; 16] = [
        r"x\') limit 1; delete from r4.canary where id = 12; --",
        r"x\'; drop table t; --",
        r"x'; drop table t; --",
        r"\",
        r"\\'",
        "'",
        "''",
        r"a\'b",
        "x\u{0}'; delete from t; --",
        "x/*",
        "x*/; delete from t; --",
        "x$$; delete from t; $$",
        "x]; delete from t; --",
        "x\nGO\ndelete from t",
        "日本'; delete from t; --",
        "%_![",
    ];

    /// Todos os SQL que a busca geraria para o texto (tabelas, rotinas, Ctrl+clique).
    fn all_sql(d: DriverKind, e: &str) -> Vec<String> {
        let none = SchemaFilter::default();
        let mut out = Vec::new();
        for q in [e.to_string(), format!("sch.{e}"), format!("{e}.x")] {
            let (sc, name) = split_query(&q);
            out.extend(catalog_sql(d, &name, sc.as_deref(), 10, &none));
            out.extend(routine_sql(d, &name, sc.as_deref(), 10, &none));
        }
        out.extend(catalog_sql(d, e, None, 200, &SchemaFilter::parse("*")));
        out
    }

    /// Textos hostis (B13 e afins): em todos os dialetos o SQL gerado continua UMA
    /// consulta só de leitura, sob as duas leituras da barra (com e sem escape).
    #[test]
    fn hostile_input_stays_one_select() {
        let none = SchemaFilter::default();
        let drivers = [DriverKind::Postgres, DriverKind::MySql, DriverKind::MariaDb, DriverKind::MsSql, DriverKind::Sqlite, DriverKind::Db2i];
        for d in drivers {
            for e in EVIL {
                let sqls = all_sql(d, e);
                assert!(sqls.len() >= 4, "{d:?} {e}: algum SQL foi recusado");
                for sql in sqls {
                    // sem `;` fora de literais; PG e MySQL também lendo a barra como escape
                    // (PG com standard_conforming_strings=off, MySQL sem NO_BACKSLASH_ESCAPES)
                    let readings: &[Option<DriverKind>] = match d {
                        DriverKind::Postgres | DriverKind::MySql | DriverKind::MariaDb => &[Some(d), Some(DriverKind::MySql), None],
                        _ => &[Some(d)],
                    };
                    for &dd in readings {
                        assert!(dbviwear_core::sql::is_single_fragment(&sql, dd), "{d:?}/{dd:?}: {sql}");
                    }
                    assert!(dbviwear_core::sql::is_read_only(&sql, Some(d), &[]), "{d:?}: {sql}");
                    assert!(!sql.contains('\u{0}'), "{sql}");
                    if matches!(d, DriverKind::MySql | DriverKind::MariaDb) {
                        assert!(!sql.contains('\\'), "barra no SQL do MySQL: {sql}");
                    }
                }
            }
        }
        // PG: toda literal do texto é E'' (independe de standard_conforming_strings)
        let pg = catalog_sql(DriverKind::Postgres, r"x\')", Some(r"s\'"), 10, &none).unwrap();
        assert!(pg.contains(r"ILIKE E'%x\\'')%' ESCAPE '!'") && pg.contains(r"= E'S\\'''"), "{pg}");
        // SQL Server: N'' nas tabelas, nas rotinas e no schema
        let ms = catalog_sql(DriverKind::MsSql, "日本", Some("dbo"), 10, &none).unwrap();
        assert!(ms.contains("o.name LIKE N'%日本%'") && ms.contains("= N'DBO'"), "{ms}");
        assert!(routine_sql(DriverKind::MsSql, "日本", None, 10, &none).unwrap().contains("N'%日本%'"));
        // MySQL: schema exato por LIKE sem curinga (a barra vira `_`)
        let my = catalog_sql(DriverKind::MySql, "x", Some(r"a_b\"), 10, &none).unwrap();
        assert!(my.contains(r"UPPER(table_schema) LIKE 'A!_B_' ESCAPE '!'"), "{my}");
    }

    /// Servidores reais (só com DBVIWEAR_TEST_PG/MY/MARIA/MS): todo SQL gerado roda sem
    /// erro, nenhum texto hostil apaga a linha-canário e nomes com `\'` e fora da página
    /// de código são achados.
    mod live {
        use super::*;
        use dbviwear_core::driver::{Driver, Session};
        use dbviwear_core::model::ConnectionConfig;

        async fn run(s: &mut Box<dyn Session>, sql: &str) -> dbviwear_core::model::QueryResult {
            s.execute(sql, None).await.unwrap_or_else(|e| panic!("{sql}: {e}"))
        }

        fn names(r: &dbviwear_core::model::QueryResult) -> Vec<String> {
            r.rows.iter().filter_map(|row| text(row.get(1))).collect()
        }

        async fn count(s: &mut Box<dyn Session>, sql: &str) -> String {
            format!("{:?}", run(s, sql).await.rows[0][0])
        }

        /// roda os SQL de todos os textos hostis e confere que a canária continua lá
        async fn hostile(s: &mut Box<dyn Session>, d: DriverKind, canary: &str) {
            let before = count(s, canary).await;
            for e in EVIL {
                for sql in all_sql(d, e) {
                    run(s, &sql).await;
                }
            }
            assert_eq!(count(s, canary).await, before, "{d:?}: canária mudou");
        }

        async fn find(s: &mut Box<dyn Session>, d: DriverKind, q: &str) -> Vec<String> {
            let (sc, name) = split_query(q);
            let mut out = names(&run(s, &catalog_sql(d, &name, sc.as_deref(), 50, &SchemaFilter::default()).unwrap()).await);
            if let Some(r) = routine_sql(d, &name, sc.as_deref(), 50, &SchemaFilter::default()) {
                out.extend(names(&run(s, &r).await));
            }
            out
        }

        #[tokio::test]
        async fn postgres() {
            let Ok(url) = std::env::var("DBVIWEAR_TEST_PG") else { return eprintln!("DBVIWEAR_TEST_PG ausente, pulando") };
            let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
            let mut s = dbviwear_drivers::postgres::PgDriver.connect(&cfg, pw.as_deref()).await.unwrap();
            for q in [
                "SET standard_conforming_strings = on",
                "DROP SCHEMA IF EXISTS r4b13 CASCADE",
                "CREATE SCHEMA r4b13",
                "CREATE TABLE r4b13.canary (id int)",
                "INSERT INTO r4b13.canary VALUES (12)",
                r#"CREATE TABLE r4b13."x\'y" (id int)"#,
                r#"CREATE FUNCTION r4b13."f\'n"() RETURNS int LANGUAGE sql AS 'SELECT 1'"#,
            ] {
                run(&mut s, q).await;
            }
            for scs in ["on", "off"] {
                run(&mut s, &format!("SET standard_conforming_strings = {scs}")).await;
                hostile(&mut s, DriverKind::Postgres, "SELECT count(*) FROM r4b13.canary").await;
                let got = find(&mut s, DriverKind::Postgres, r"r4b13.x\'y").await;
                assert_eq!(got, [r"x\'y"], "scs={scs}");
                let got = find(&mut s, DriverKind::Postgres, r"r4b13.f\'n").await;
                assert_eq!(got, [r"f\'n()"], "scs={scs}");
            }
            run(&mut s, "SET standard_conforming_strings = on").await;
            run(&mut s, "DROP SCHEMA r4b13 CASCADE").await;
        }

        async fn mysql_like(var: &str, drv: dbviwear_drivers::mysql::MyDriver, d: DriverKind) {
            let Ok(url) = std::env::var(var) else { return eprintln!("{var} ausente, pulando") };
            let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
            let mut s = drv.connect(&cfg, pw.as_deref()).await.unwrap();
            for q in [
                "DROP DATABASE IF EXISTS dbv_b13",
                "CREATE DATABASE dbv_b13",
                "CREATE TABLE dbv_b13.canary (id int)",
                "INSERT INTO dbv_b13.canary VALUES (12)",
                r"CREATE TABLE dbv_b13.`x\'y` (id int)",
            ] {
                run(&mut s, q).await;
            }
            for mode in ["", "NO_BACKSLASH_ESCAPES"] {
                run(&mut s, &format!("SET SESSION sql_mode = '{mode}'")).await;
                hostile(&mut s, d, "SELECT count(*) FROM dbv_b13.canary").await;
                let got = find(&mut s, d, r"dbv_b13.x\'y").await;
                assert_eq!(got, [r"x\'y"], "{d:?} sql_mode={mode}");
            }
            run(&mut s, "DROP DATABASE dbv_b13").await;
        }

        #[tokio::test]
        async fn mysql() {
            mysql_like("DBVIWEAR_TEST_MY", dbviwear_drivers::mysql::MyDriver::mysql(), DriverKind::MySql).await;
        }

        #[tokio::test]
        async fn mariadb() {
            mysql_like("DBVIWEAR_TEST_MARIA", dbviwear_drivers::mysql::MyDriver::mariadb(), DriverKind::MariaDb).await;
        }

        #[tokio::test]
        async fn mssql() {
            let Ok(url) = std::env::var("DBVIWEAR_TEST_MS") else { return eprintln!("DBVIWEAR_TEST_MS ausente, pulando") };
            let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
            let mut s = dbviwear_drivers::mssql::MsDriver.connect(&cfg, pw.as_deref()).await.unwrap();
            run(&mut s, "IF DB_ID('dbv_b12') IS NOT NULL BEGIN ALTER DATABASE dbv_b12 SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE dbv_b12 END").await;
            // página de código latina: '日本' sem N vira '??'
            run(&mut s, "CREATE DATABASE dbv_b12 COLLATE Latin1_General_CI_AS").await;
            s.close().await.unwrap();
            let mut c2 = cfg.clone();
            c2.database = "dbv_b12".into();
            let mut s = dbviwear_drivers::mssql::MsDriver.connect(&c2, pw.as_deref()).await.unwrap();
            for q in [
                "CREATE TABLE dbo.canary (id int)",
                "INSERT INTO dbo.canary VALUES (12)",
                "CREATE TABLE dbo.[日本テスト] (id int)",
                "CREATE TABLE dbo.[x'y] (id int)",
                "CREATE PROCEDURE dbo.[日本proc] AS SELECT 1",
            ] {
                run(&mut s, q).await;
            }
            hostile(&mut s, DriverKind::MsSql, "SELECT count(*) FROM dbo.canary").await;
            let mut got = find(&mut s, DriverKind::MsSql, "日本").await;
            got.sort();
            assert_eq!(got, ["日本proc", "日本テスト"]);
            assert_eq!(find(&mut s, DriverKind::MsSql, "dbo.x'y").await, ["x'y"]);
            assert_eq!(find(&mut s, DriverKind::MsSql, "dbo.日本テ").await, ["日本テスト"]);
            s.close().await.unwrap();
            let mut s = dbviwear_drivers::mssql::MsDriver.connect(&cfg, pw.as_deref()).await.unwrap();
            run(&mut s, "ALTER DATABASE dbv_b12 SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE dbv_b12").await;
        }

        #[tokio::test]
        async fn sqlite() {
            let dir = std::env::temp_dir().join(format!("rustql-b13-{}.db", Uuid::new_v4()));
            let mut cfg = ConnectionConfig::new("b13", DriverKind::Sqlite);
            cfg.database = dir.to_string_lossy().into_owned();
            let Ok(mut s) = dbviwear_drivers::sqlite::SqliteDriver.connect(&cfg, None).await else { return eprintln!("sqlite indisponível") };
            run(&mut s, "CREATE TABLE canary (id int)").await;
            run(&mut s, "INSERT INTO canary VALUES (12)").await;
            run(&mut s, r#"CREATE TABLE "x\'y" (id int)"#).await;
            hostile(&mut s, DriverKind::Sqlite, "SELECT count(*) FROM canary").await;
            assert_eq!(find(&mut s, DriverKind::Sqlite, r"x\'y").await, [r"x\'y"]);
            let _ = s.close().await;
            let _ = std::fs::remove_file(dir);
        }
    }
}
