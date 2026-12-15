//! Plano de execução (Explain) da instrução do editor. O texto vem cru do
//! banco; a árvore é montada no front (gui/src/editor/plan.ts).

use std::time::Instant;

use dbviwear_core::model::{DriverKind, QueryResult, Value};
use dbviwear_core::sql;
use dbviwear_core::{Error, Result};
use serde::Serialize;
use uuid::Uuid;

use crate::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlanFormat {
    /// EXPLAIN (FORMAT JSON) do PostgreSQL
    Pg,
    /// EXPLAIN/ANALYZE FORMAT=JSON do MySQL/MariaDB
    Mysql,
    /// EXPLAIN ANALYZE do MySQL 8 (só texto em árvore)
    Text,
    /// EXPLAIN QUERY PLAN do SQLite, como JSON [{id,parent,detail}]
    Sqlite,
}

#[derive(Serialize)]
pub struct Plan {
    format: PlanFormat,
    raw: String,
    /// SQL enviado ao banco
    sql: String,
    elapsed_ms: u64,
}

/// Monta o EXPLAIN do dialeto. `analyze` executa a instrução de verdade.
pub fn explain_sql(driver: DriverKind, mariadb: bool, stmt: &str, analyze: bool) -> Result<(String, PlanFormat)> {
    let stmt = stmt.trim().trim_end_matches(';').trim_end();
    if stmt.is_empty() {
        return Err(Error::Database("nenhuma instrução".into()));
    }
    let r = match driver {
        DriverKind::Postgres if analyze => (format!("EXPLAIN (ANALYZE, FORMAT JSON) {stmt}"), PlanFormat::Pg),
        DriverKind::Postgres => (format!("EXPLAIN (FORMAT JSON) {stmt}"), PlanFormat::Pg),
        DriverKind::MySql | DriverKind::MariaDb if analyze && mariadb => {
            (format!("ANALYZE FORMAT=JSON {stmt}"), PlanFormat::Mysql)
        }
        DriverKind::MySql | DriverKind::MariaDb if analyze => (format!("EXPLAIN ANALYZE {stmt}"), PlanFormat::Text),
        DriverKind::MySql | DriverKind::MariaDb => (format!("EXPLAIN FORMAT=JSON {stmt}"), PlanFormat::Mysql),
        DriverKind::Sqlite if analyze => {
            return Err(Error::Database("Analisar não existe no SQLite; use o plano simples".into()));
        }
        DriverKind::Sqlite => (format!("EXPLAIN QUERY PLAN {stmt}"), PlanFormat::Sqlite),
        DriverKind::Db2i => return Err(Error::Database("Explain ainda não disponível para Db2 for i".into())),
        other => return Err(Error::Database(format!("Explain ainda não disponível para {other:?}"))),
    };
    Ok(r)
}

fn text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Text(s) | Value::Bytes(s) => s.clone(),
    }
}

/// Texto do plano a partir do resultado do EXPLAIN.
fn raw_plan(format: PlanFormat, r: &QueryResult) -> Result<String> {
    match format {
        PlanFormat::Sqlite => {
            let col = |n: &str| r.columns.iter().position(|c| c.name.eq_ignore_ascii_case(n));
            let (Some(id), Some(parent), Some(detail)) = (col("id"), col("parent"), col("detail")) else {
                return Err(Error::Database("resposta inesperada do EXPLAIN QUERY PLAN".into()));
            };
            let rows: Vec<serde_json::Value> = r
                .rows
                .iter()
                .map(|row| {
                    serde_json::json!({
                        "id": text(&row[id]).parse::<i64>().unwrap_or(0),
                        "parent": text(&row[parent]).parse::<i64>().unwrap_or(0),
                        "detail": text(&row[detail]),
                    })
                })
                .collect();
            Ok(serde_json::Value::Array(rows).to_string())
        }
        // uma linha por linha de texto (PG/MySQL devolvem uma célula só)
        _ => {
            let lines: Vec<String> = r.rows.iter().filter_map(|row| row.first().map(text)).collect();
            if lines.is_empty() {
                return Err(Error::Database("o banco não devolveu plano".into()));
            }
            Ok(lines.join("\n"))
        }
    }
}

/// `allow_write`: o usuário confirmou ANALYZE de instrução que altera dados.
#[tauri::command]
pub async fn explain_plan(
    state: tauri::State<'_, AppState>,
    id: Uuid,
    sql: String,
    analyze: bool,
    allow_write: bool,
) -> Result<Plan> {
    let driver = state.store.lock().await.get(id)?.driver;
    if analyze && !allow_write && !sql::is_query(&sql, Some(driver)) {
        return Err(Error::Database("ANALYZE executa a instrução; confirme antes".into()));
    }
    if analyze {
        state.policy_guard(id, &sql).await?;
    }
    let mariadb = driver == DriverKind::MariaDb
        || state.sessions.lock().await.get(&id).is_some_and(|o| o.version.to_lowercase().contains("mariadb"));
    let (q, format) = explain_sql(driver, mariadb, &sql, analyze)?;
    let s = state.session(id).await?;
    let mut s = crate::connwait::lock(id, &s).await;
    let t0 = Instant::now();
    let res = s.execute(&q, None).await;
    crate::applog::result("explain", t0, &res, |r| r.rows.len());
    let raw = raw_plan(format, &res?)?;
    Ok(Plan { format, raw, sql: q, elapsed_ms: t0.elapsed().as_millis() as u64 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explain_per_dialect() {
        let (q, f) = explain_sql(DriverKind::Postgres, false, "select 1;", false).unwrap();
        assert_eq!((q.as_str(), f), ("EXPLAIN (FORMAT JSON) select 1", PlanFormat::Pg));
        let (q, _) = explain_sql(DriverKind::Postgres, false, "select 1", true).unwrap();
        assert_eq!(q, "EXPLAIN (ANALYZE, FORMAT JSON) select 1");
        assert_eq!(explain_sql(DriverKind::MySql, false, "select 1", false).unwrap().0, "EXPLAIN FORMAT=JSON select 1");
        assert_eq!(explain_sql(DriverKind::MySql, true, "select 1", true).unwrap().0, "ANALYZE FORMAT=JSON select 1");
        assert_eq!(explain_sql(DriverKind::MySql, false, "select 1", true).unwrap().1, PlanFormat::Text);
        assert_eq!(explain_sql(DriverKind::Sqlite, false, "select 1", false).unwrap().0, "EXPLAIN QUERY PLAN select 1");
        let e = explain_sql(DriverKind::Db2i, false, "select 1", false).unwrap_err().to_string();
        assert!(e.contains("Db2 for i"), "{e}");
        assert!(explain_sql(DriverKind::Postgres, false, " ; ", false).is_err());
    }

    #[test]
    fn sqlite_rows_to_json() {
        use dbviwear_core::model::Column;
        let col = |n: &str| Column { name: n.into(), type_name: String::new() };
        let r = QueryResult {
            columns: vec![col("id"), col("parent"), col("notused"), col("detail")],
            rows: vec![vec![Value::Int(2), Value::Int(0), Value::Int(0), Value::Text("SCAN t".into())]],
            ..Default::default()
        };
        assert_eq!(raw_plan(PlanFormat::Sqlite, &r).unwrap(), r#"[{"detail":"SCAN t","id":2,"parent":0}]"#);
    }

    /// Contra bancos reais (DBVIWEAR_TEST_PG / DBVIWEAR_TEST_MY); SQLite sempre.
    #[tokio::test]
    async fn live_plans() {
        use dbviwear_core::driver::DriverRegistry;
        use dbviwear_core::model::ConnectionConfig;
        let mut reg = DriverRegistry::default();
        dbviwear_drivers::register_all(&mut reg);
        let db = std::env::temp_dir().join(format!("dbviwear-explain-{}.db", std::process::id()));
        let mut urls = vec![(format!("sqlite://{}", db.display()), "\"detail\"")];
        if let Ok(u) = std::env::var("DBVIWEAR_TEST_PG") {
            urls.push((u, "\"Node Type\""));
        }
        if let Ok(u) = std::env::var("DBVIWEAR_TEST_MY") {
            urls.push((u, "\"query_block\""));
        }
        for (url, expect) in urls {
            let (cfg, pw) = ConnectionConfig::from_url(&url).unwrap();
            let mut s = reg.get(cfg.driver).unwrap().connect(&cfg, pw.as_deref()).await.unwrap();
            let maria = s.server_version().await.unwrap_or_default().to_lowercase().contains("mariadb");
            s.execute("create table if not exists dbv_explain (id int primary key, nome varchar(20))", None).await.unwrap();
            for analyze in [false, true] {
                if analyze && cfg.driver == DriverKind::Sqlite {
                    continue;
                }
                let (q, f) = explain_sql(cfg.driver, maria, "select * from dbv_explain where id = 1", analyze).unwrap();
                let raw = raw_plan(f, &s.execute(&q, None).await.unwrap()).unwrap();
                if f != PlanFormat::Text {
                    serde_json::from_str::<serde_json::Value>(&raw).unwrap_or_else(|e| panic!("{url}: {e}\n{raw}"));
                }
                // EXPLAIN ANALYZE do MySQL 8 só sai em árvore de texto
                let expect = if f == PlanFormat::Text && cfg.driver == DriverKind::MySql { "actual time" } else { expect };
                assert!(raw.contains(expect), "{q}: {raw}");
            }
            s.execute("drop table dbv_explain", None).await.unwrap();
            s.close().await.ok();
        }
        std::fs::remove_file(db).ok();
    }
}
