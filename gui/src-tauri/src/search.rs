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

/// texto do usuário -> padrão LIKE literal (sem curingas do usuário).
/// Escape `!`: no MySQL `'\\'` é um literal sem fim (a barra escapa a aspa); por isso
/// também a barra do usuário é dobrada no MySQL. SQL Server: `[` abre classe no LIKE.
fn like(q: &str, driver: DriverKind) -> String {
    let my = matches!(driver, DriverKind::MySql | DriverKind::MariaDb);
    let mut s = String::from("'%");
    for ch in q.trim().chars() {
        match ch {
            '\'' => s.push_str("''"),
            '%' | '_' | '!' => {
                s.push('!');
                s.push(ch);
            }
            '[' if driver == DriverKind::MsSql => s.push_str("!["),
            '\\' if my => s.push_str("\\\\"),
            c => s.push(c),
        }
    }
    s.push_str("%' ESCAPE '!'");
    s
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
    let my = matches!(driver, DriverKind::MySql | DriverKind::MariaDb);
    let sch = |col: &str| match schema {
        Some(sc) => {
            let mut v = sc.to_uppercase().replace('\'', "''");
            if my {
                v = v.replace('\\', "\\\\");
            }
            format!(" AND UPPER({col}) = '{v}'")
        }
        None => String::new(),
    };
    Some(match driver {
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
    })
}

/// SQL das rotinas (funções e procedures): (schema, nome, F/P[, banco]). O nome é o mesmo
/// do nó da árvore (no PostgreSQL, com os argumentos). SQLite não tem rotinas.
fn routine_sql(driver: DriverKind, q: &str, schema: Option<&str>, limit: usize, filter: &SchemaFilter) -> Option<String> {
    if q.is_empty() && schema.is_none() {
        return None;
    }
    let my = matches!(driver, DriverKind::MySql | DriverKind::MariaDb);
    let sch = |col: &str| match schema {
        Some(sc) => {
            let mut v = sc.to_uppercase().replace('\'', "''");
            if my {
                v = v.replace('\\', "\\\\");
            }
            format!(" AND UPPER({col}) = '{v}'")
        }
        None => String::new(),
    };
    Some(match driver {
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
    })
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
        assert_eq!(like("o'k_1%!", DriverKind::Postgres), r"'%o''k!_1!%!!%' ESCAPE '!'");
        assert_eq!(like("CLI", DriverKind::Db2i), r"'%CLI%' ESCAPE '!'");
        // MySQL: barra dobrada; PG: barra literal
        assert_eq!(like(r"a\b", DriverKind::MySql), r"'%a\\b%' ESCAPE '!'");
        assert_eq!(like(r"a\b", DriverKind::Postgres), r"'%a\b%' ESCAPE '!'");
        // SQL Server: [ escapado, ] sozinho não é especial
        assert_eq!(like("[b]", DriverKind::MsSql), r"'%![b]%' ESCAPE '!'");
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
        assert!(pg.contains("UPPER(table_schema) = 'A_B'"), "{pg}");
        assert!(catalog_sql(DriverKind::Db2i, "x", Some("o'k"), 10, &none).unwrap().contains("= 'O''K'"));
        assert!(catalog_sql(DriverKind::MsSql, "x", Some("dbo"), 10, &none).unwrap().contains("UPPER(s.name) = 'DBO'"));
        // rotinas: Db2 (SYSROUTINES com o filtro de bibliotecas), PG com assinatura, nada no SQLite
        let r = routine_sql(DriverKind::Db2i, "CALC", Some("gxdb"), 10, &none).unwrap();
        assert!(r.contains("QSYS2.SYSROUTINES") && r.contains("ROUTINE_NAME LIKE '%CALC%'") && r.contains("UPPER(ROUTINE_SCHEMA) = 'GXDB'"), "{r}");
        assert!(routine_sql(DriverKind::Postgres, "f", None, 10, &none).unwrap().contains("pg_get_function_identity_arguments"));
        assert!(routine_sql(DriverKind::Sqlite, "f", None, 10, &none).is_none());
        assert!(routine_sql(DriverKind::MsSql, "f", None, 10, &none).unwrap().contains("'P', 'PC', 'X'"));
        assert!(catalog_sql(DriverKind::ClickHouse, "x", None, 10, &none).is_none());
    }
}
