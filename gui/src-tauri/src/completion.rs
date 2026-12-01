//! Metadados para o autocompletar do editor: schemas, tabelas/views e colunas.
//! Usa o mesmo `Session::children` do navegador e guarda em cache por conexão.
//! No Db2 for i só carrega as tabelas das bibliotecas pedidas (lista da
//! conexão + as citadas no texto): carregar todas as bibliotecas é lento demais.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use dbviwear_core::model::{ConnectionConfig, DbObject, DriverKind};
use dbviwear_core::{Error, Result};
use serde::Serialize;
use uuid::Uuid;

use crate::AppState;

/// máximo de schemas carregados por chamada (evita pedidos enormes)
const MAX_PER_CALL: usize = 16;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Name {
    pub name: String,
    /// "table", "view" ou "column"
    pub kind: &'static str,
    pub detail: Option<String>,
}

#[derive(Default, Clone)]
struct ConnCache {
    schemas: Option<Vec<String>>,
    tables: HashMap<String, Vec<Name>>,
    columns: HashMap<(String, String), Vec<Name>>,
}

#[derive(Default)]
pub struct CompletionCache {
    conns: Mutex<HashMap<Uuid, ConnCache>>,
}

impl CompletionCache {
    fn with<T>(&self, id: Uuid, f: impl FnOnce(&mut ConnCache) -> T) -> T {
        let mut m = self.conns.lock().unwrap_or_else(|e| e.into_inner());
        f(m.entry(id).or_default())
    }
}

#[derive(Debug, Serialize)]
pub struct Names {
    /// schemas/bancos/bibliotecas; vazio no SQLite
    pub schemas: Vec<String>,
    /// schemas usados sem qualificar (lista de bibliotecas, public, banco padrão)
    pub defaults: Vec<String>,
    /// tabelas e views por schema ("" no SQLite)
    pub tables: BTreeMap<String, Vec<Name>>,
}

fn has_schemas(d: DriverKind) -> bool {
    !matches!(d, DriverKind::Sqlite)
}

/// Schemas usados sem qualificação, conforme o banco.
fn default_schemas(cfg: &ConnectionConfig, schemas: &[String]) -> Vec<String> {
    let wanted: Vec<String> = match cfg.driver {
        DriverKind::Sqlite => return vec![String::new()],
        DriverKind::Db2i => cfg
            .properties
            .get("libraries")
            .map(|l| {
                l.split(|c: char| c == ',' || c == ';' || c.is_whitespace())
                    .filter(|s| !s.is_empty())
                    .map(str::to_uppercase)
                    .collect()
            })
            .unwrap_or_default(),
        DriverKind::Postgres => vec!["public".into(), cfg.user.clone()],
        DriverKind::MySql | DriverKind::MariaDb => vec![cfg.database.clone()],
        _ => Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    for w in wanted {
        if let Some(s) = resolve(schemas, &w) {
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

/// Nome exato da lista; se não houver, o único que bate sem caixa.
fn resolve(list: &[String], name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    if list.iter().any(|s| s == name) {
        return Some(name.to_string());
    }
    let mut it = list.iter().filter(|s| s.eq_ignore_ascii_case(name));
    match (it.next(), it.next()) {
        (Some(s), None) => Some(s.clone()),
        _ => None,
    }
}

fn names(objs: Vec<DbObject>, kind: &'static str) -> Vec<Name> {
    objs.into_iter().map(|o| Name { name: o.name, kind, detail: o.detail }).collect()
}

async fn config(state: &AppState, id: Uuid) -> Result<ConnectionConfig> {
    Ok(state.store.lock().await.get(id)?.clone())
}

/// Busca no banco sem esperar consulta em andamento (o autocompletar não pode travar).
async fn fetch_children(state: &AppState, id: Uuid, path: Vec<String>) -> Result<Vec<DbObject>> {
    let s = state.session(id).await?;
    let mut g = s.try_lock().map_err(|_| Error::Database("sessão ocupada".into()))?;
    g.children(&path).await
}

/// Schemas e tabelas. `schemas`: além dos padrões, quais carregar (citados no texto).
#[tauri::command]
pub async fn completion_names(
    state: tauri::State<'_, AppState>,
    cache: tauri::State<'_, CompletionCache>,
    id: Uuid,
    schemas: Option<Vec<String>>,
    refresh: Option<bool>,
) -> Result<Names> {
    let cfg = config(&state, id).await?;
    if refresh == Some(true) {
        cache.with(id, |c| *c = ConnCache::default());
    }
    let all = match cache.with(id, |c| c.schemas.clone()) {
        Some(s) => s,
        None if has_schemas(cfg.driver) => {
            let s: Vec<String> = fetch_children(&state, id, vec![]).await?.into_iter().map(|o| o.name).collect();
            cache.with(id, |c| c.schemas = Some(s.clone()));
            s
        }
        None => {
            cache.with(id, |c| c.schemas = Some(Vec::new()));
            Vec::new()
        }
    };
    let defaults = default_schemas(&cfg, &all);
    let mut want = defaults.clone();
    for s in schemas.unwrap_or_default() {
        if let Some(s) = resolve(&all, &s) {
            if !want.contains(&s) {
                want.push(s);
            }
        }
    }
    want.truncate(MAX_PER_CALL);

    let mut tables = BTreeMap::new();
    for s in want {
        if let Some(t) = cache.with(id, |c| c.tables.get(&s).cloned()) {
            tables.insert(s, t);
            continue;
        }
        let prefix: Vec<String> = if s.is_empty() { vec![] } else { vec![s.clone()] };
        let mut list = Vec::new();
        for (folder, kind) in [("tables", "table"), ("views", "view")] {
            let mut p = prefix.clone();
            p.push(folder.into());
            list.extend(names(fetch_children(&state, id, p).await?, kind));
        }
        cache.with(id, |c| c.tables.insert(s.clone(), list.clone()));
        tables.insert(s, list);
    }
    Ok(Names { schemas: all, defaults, tables })
}

/// Colunas de uma tabela/view (carregadas só quando o usuário digita `tabela.`).
#[tauri::command]
pub async fn completion_columns(
    state: tauri::State<'_, AppState>,
    cache: tauri::State<'_, CompletionCache>,
    id: Uuid,
    schema: String,
    table: String,
) -> Result<Vec<Name>> {
    let key = (schema.clone(), table.clone());
    if let Some(c) = cache.with(id, |c| c.columns.get(&key).cloned()) {
        return Ok(c);
    }
    let cfg = config(&state, id).await?;
    let path = if has_schemas(cfg.driver) {
        vec![schema, "tables".into(), table, "columns".into()]
    } else {
        vec!["tables".into(), table, "columns".into()]
    };
    let cols = names(fetch_children(&state, id, path).await?, "column");
    cache.with(id, |c| c.columns.insert(key, cols.clone()));
    Ok(cols)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn defaults_per_driver() {
        let all = list(&["MYLIB", "QGPL", "QSYS2", "OUTRA"]);
        let mut c = ConnectionConfig::new("as400", DriverKind::Db2i);
        c.properties.insert("libraries".into(), "mylib, qgpl;NAOEXISTE".into());
        assert_eq!(default_schemas(&c, &all), ["MYLIB", "QGPL"]);

        let mut p = ConnectionConfig::new("pg", DriverKind::Postgres);
        p.user = "app".into();
        assert_eq!(default_schemas(&p, &list(&["app", "public", "pg_catalog"])), ["public", "app"]);

        let mut m = ConnectionConfig::new("my", DriverKind::MariaDb);
        assert!(default_schemas(&m, &list(&["app"])).is_empty());
        m.database = "app".into();
        assert_eq!(default_schemas(&m, &list(&["app", "mysql"])), ["app"]);

        let s = ConnectionConfig::new("lite", DriverKind::Sqlite);
        assert_eq!(default_schemas(&s, &[]), [""]);
    }

    #[test]
    fn resolve_case() {
        let all = list(&["Abc", "abc", "XYZ"]);
        assert_eq!(resolve(&all, "abc").as_deref(), Some("abc"));
        assert_eq!(resolve(&all, "ABC"), None); // ambíguo
        assert_eq!(resolve(&all, "xyz").as_deref(), Some("XYZ"));
        assert_eq!(resolve(&all, ""), None);
    }
}
