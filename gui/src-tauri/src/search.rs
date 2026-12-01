//! Ctrl+K: busca tabelas e views pelo nome em todas as conexões abertas.
//! Consulta o catálogo de cada banco direto na sessão (não entra no histórico).

use std::time::Duration;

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

/// texto do usuário -> padrão LIKE literal (sem curingas do usuário)
fn like(q: &str, upper: bool) -> String {
    let mut s = String::from("'%");
    for ch in q.trim().chars() {
        match ch {
            '\'' => s.push_str("''"),
            '%' | '_' | '\\' => {
                s.push('\\');
                s.push(ch);
            }
            c => s.push(if upper { c.to_ascii_uppercase() } else { c }),
        }
    }
    s.push_str("%' ESCAPE '\\'");
    s
}

/// SQL que devolve (schema, nome, tipo T/V) para o banco
fn catalog_sql(driver: DriverKind, q: &str, limit: usize) -> Option<String> {
    Some(match driver {
        DriverKind::Postgres => format!(
            "SELECT table_schema, table_name, CASE WHEN table_type = 'VIEW' THEN 'V' ELSE 'T' END \
             FROM information_schema.tables \
             WHERE table_schema NOT IN ('pg_catalog', 'information_schema') AND table_name ILIKE {} \
             ORDER BY length(table_name), table_name LIMIT {limit}",
            like(q, false)
        ),
        DriverKind::MySql | DriverKind::MariaDb => format!(
            "SELECT table_schema, table_name, CASE WHEN table_type = 'VIEW' THEN 'V' ELSE 'T' END \
             FROM information_schema.tables \
             WHERE table_schema NOT IN ('mysql', 'information_schema', 'performance_schema', 'sys') \
             AND LOWER(table_name) LIKE LOWER({}) \
             ORDER BY LENGTH(table_name), table_name LIMIT {limit}",
            like(q, false)
        ),
        DriverKind::Sqlite => format!(
            "SELECT NULL, name, CASE WHEN type = 'view' THEN 'V' ELSE 'T' END FROM sqlite_master \
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' AND name LIKE {} \
             ORDER BY length(name), name LIMIT {limit}",
            like(q, false)
        ),
        // nomes do IBM i são maiúsculos; procura também pelo nome de sistema
        DriverKind::Db2i => {
            let p = like(q, true);
            format!(
                "SELECT TABLE_SCHEMA, TABLE_NAME, CASE WHEN TABLE_TYPE IN ('V', 'L') THEN 'V' ELSE 'T' END \
                 FROM QSYS2.SYSTABLES \
                 WHERE TABLE_TYPE IN ('T', 'P', 'V', 'L') AND (TABLE_NAME LIKE {p} OR SYSTEM_TABLE_NAME LIKE {p}) \
                 ORDER BY LENGTH(TABLE_NAME), TABLE_NAME FETCH FIRST {limit} ROWS ONLY"
            )
        }
        DriverKind::MsSql => format!(
            "SELECT TOP {limit} s.name, o.name, CASE WHEN o.type = 'V' THEN 'V' ELSE 'T' END \
             FROM sys.objects o JOIN sys.schemas s ON s.schema_id = o.schema_id \
             WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0 AND o.name LIKE {} \
             ORDER BY LEN(o.name), o.name",
            like(q, false)
        ),
        _ => return None,
    })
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
        .filter_map(|(id, s)| store.get(id).ok().map(|c| (id, c.name.clone(), c.driver, s)))
        .collect();
    drop(store);

    // todas as conexões em paralelo; cada uma com prazo curto
    let tasks = conns.into_iter().map(|(id, name, driver, sess)| {
        let q = query.clone();
        async move {
            let Some(sql) = catalog_sql(driver, &q, limit) else { return Err(name) };
            // sessão ocupada (consulta rodando): pula em vez de esperar
            let Ok(mut s) = sess.try_lock() else { return Err(name) };
            match tokio::time::timeout(Duration::from_secs(8), s.execute(&sql, Some(limit))).await {
                Ok(Ok(r)) => Ok((id, name, driver, r)),
                _ => Err(name),
            }
        }
    });
    for r in futures::future::join_all(tasks).await {
        match r {
            Ok((id, name, driver, r)) => {
                for row in r.rows {
                    let schema = text(row.first());
                    let Some(obj) = text(row.get(1)) else { continue };
                    let view = text(row.get(2)).as_deref() == Some("V");
                    let folder = if view { "views" } else { "tables" };
                    let path = match (&schema, driver) {
                        (_, DriverKind::Sqlite) | (None, _) => vec![folder.to_string(), obj.clone()],
                        (Some(s), _) => vec![s.clone(), folder.to_string(), obj.clone()],
                    };
                    out.hits.push(Hit { conn_id: id, conn_name: name.clone(), path, kind: if view { "view" } else { "table" }, schema, name: obj });
                }
            }
            Err(name) => out.skipped.push(name),
        }
    }
    // mais parecidos primeiro: começa com o texto, depois mais curtos
    let ql = query.trim().to_lowercase();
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
    let Some(sql) = catalog_sql(driver, &name, 200) else { return Ok(Vec::new()) };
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
        if let (Some(want), Some(got)) = (&schema, &sch) {
            if !eq(want, got) {
                continue;
            }
        }
        let view = text(row.get(2)).as_deref() == Some("V");
        let folder = if view { "views" } else { "tables" };
        let path = match (&sch, driver) {
            (_, DriverKind::Sqlite) | (None, _) => vec![folder.to_string(), obj.clone()],
            (Some(s), _) => vec![s.clone(), folder.to_string(), obj.clone()],
        };
        hits.push(Hit { conn_id: id, conn_name: conn_name.clone(), path, kind: if view { "view" } else { "table" }, schema: sch, name: obj });
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_escapes_and_quotes() {
        assert_eq!(like("o'k_1%", false), r"'%o''k\_1\%%' ESCAPE '\'");
        assert_eq!(like("cli", true), r"'%CLI%' ESCAPE '\'");
        assert!(catalog_sql(DriverKind::Db2i, "x", 10).unwrap().contains("FETCH FIRST 10 ROWS ONLY"));
        assert!(catalog_sql(DriverKind::ClickHouse, "x", 10).is_none());
    }
}
