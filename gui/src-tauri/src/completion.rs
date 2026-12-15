//! Metadados para o autocompletar e o verificador do editor: schemas, tabelas/views e colunas.
//! Usa o mesmo `Session::children` do navegador e guarda em cache por conexão.
//! No Db2 for i só carrega as tabelas das bibliotecas pedidas (lista da
//! conexão + as citadas no texto): carregar todas as bibliotecas é lento demais.
//!
//! O cache também vai para o disco (~/.cache/RustQL/meta/<conexão>.json): ao abrir o app,
//! o editor já tem os nomes sem consultar o banco. O que veio do disco pode estar velho;
//! quem precisa de certeza pede `fresh` e a entrada é buscada de novo no banco, a não ser
//! que tenha sido buscada há menos de [`FRESH_TTL`] (um DDL feito no editor durante a mesma
//! execução aparece no próximo `fresh`, B9).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use dbviwear_core::model::{ConnectionConfig, DbObject, DriverKind};
use dbviwear_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

use crate::AppState;

/// máximo de schemas carregados por chamada (evita pedidos enormes)
const MAX_PER_CALL: usize = 16;

/// `fresh` dentro deste prazo desde a última busca usa o que já está em memória: o
/// verificador pode pedir a cada pausa na digitação, e um nome errado de verdade não
/// pode virar uma consulta ao catálogo por tecla.
const FRESH_TTL: Duration = Duration::from_secs(2);

fn recent(t: Option<&Instant>) -> bool {
    t.is_some_and(|t| t.elapsed() < FRESH_TTL)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Name {
    pub name: String,
    /// "table", "view" ou "column"
    pub kind: String,
    pub detail: Option<String>,
}

/// Parte gravada em disco.
#[derive(Default, Clone, Serialize, Deserialize)]
struct Stored {
    schemas: Option<Vec<String>>,
    tables: HashMap<String, Vec<Name>>,
    /// chave "schema\u{0}tabela" (JSON não aceita tupla como chave)
    columns: HashMap<String, Vec<Name>>,
}

#[derive(Default)]
struct ConnCache {
    data: Stored,
    /// já tentou ler do disco
    loaded: bool,
    /// buscados do banco nesta execução, com a hora da busca (o resto veio do disco)
    fresh_schemas: bool,
    fresh_tables: HashMap<String, Instant>,
    fresh_cols: HashMap<String, Instant>,
}

#[derive(Default)]
pub struct CompletionCache {
    conns: Mutex<HashMap<Uuid, ConnCache>>,
    /// conexões com mudança ainda não gravada
    dirty: Mutex<HashSet<Uuid>>,
}

fn col_key(schema: &str, table: &str) -> String {
    format!("{schema}\u{0}{table}")
}

fn file(id: Uuid) -> PathBuf {
    dbviwear_core::paths::cache_dir().join("meta").join(format!("{id}.json"))
}

impl CompletionCache {
    fn with<T>(&self, id: Uuid, f: impl FnOnce(&mut ConnCache) -> T) -> T {
        let mut m = self.conns.lock().unwrap_or_else(|e| e.into_inner());
        let c = m.entry(id).or_default();
        if !c.loaded {
            c.loaded = true;
            if let Some(d) = std::fs::read(file(id)).ok().and_then(|b| serde_json::from_slice::<Stored>(&b).ok()) {
                c.data = d;
            }
        }
        f(c)
    }

    /// Marca para gravar; a gravação sai alguns segundos depois (junta várias buscas seguidas).
    fn touch(&self, app: &AppHandle, id: Uuid) {
        let first = self.dirty.lock().unwrap_or_else(|e| e.into_inner()).insert(id);
        if !first {
            return;
        }
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            let me = app.state::<CompletionCache>();
            // esquecida nesse meio tempo (conexão excluída/alterada): não regrava o arquivo
            if !me.dirty.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                return;
            }
            let json = me.with(id, |c| serde_json::to_vec(&c.data));
            let Ok(json) = json else { return };
            // grava fora do lock, em temporário + rename
            let _ = tauri::async_runtime::spawn_blocking(move || -> std::io::Result<()> {
                let f = file(id);
                if let Some(d) = f.parent() {
                    std::fs::create_dir_all(d)?;
                }
                let tmp = f.with_extension("json.tmp");
                std::fs::write(&tmp, json)?;
                std::fs::rename(tmp, f)
            })
            .await;
        });
    }
}

/// Esquece os metadados da conexão: memória e arquivo `~/.cache/RustQL/meta/<id>.json`.
/// Chamar ao excluir a conexão e ao salvá-la com host/porta/banco/usuário diferentes
/// (os nomes guardados são de outro banco). Também cancela a gravação pendente.
pub fn forget_connection(cache: &CompletionCache, id: Uuid) {
    cache.dirty.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    cache.conns.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    let f = file(id);
    let _ = std::fs::remove_file(f.with_extension("json.tmp"));
    let _ = std::fs::remove_file(f);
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
        if let Some(s) = resolve(schemas, &w)
            && !out.contains(&s) {
                out.push(s);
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

fn names(objs: Vec<DbObject>, kind: &str) -> Vec<Name> {
    objs.into_iter().map(|o| Name { name: o.name, kind: kind.into(), detail: o.detail }).collect()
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
/// `fresh`: schemas cuja lista de tabelas deve vir do banco se a do cache veio do disco
/// (o verificador pede antes de dizer que uma tabela não existe).
#[tauri::command]
pub async fn completion_names(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    cache: tauri::State<'_, CompletionCache>,
    id: Uuid,
    schemas: Option<Vec<String>>,
    refresh: Option<bool>,
    fresh: Option<Vec<String>>,
) -> Result<Names> {
    let cfg = config(&state, id).await?;
    if refresh == Some(true) {
        cache.with(id, |c| {
            c.data = Stored::default();
            c.fresh_tables.clear();
            c.fresh_cols.clear();
            c.fresh_schemas = false;
        });
    }
    let all = match cache.with(id, |c| c.data.schemas.clone()) {
        Some(s) => s,
        None if has_schemas(cfg.driver) => {
            let s: Vec<String> = fetch_children(&state, id, vec![]).await?.into_iter().map(|o| o.name).collect();
            cache.with(id, |c| {
                c.data.schemas = Some(s.clone());
                c.fresh_schemas = true;
            });
            cache.touch(&app, id);
            s
        }
        None => {
            cache.with(id, |c| c.data.schemas = Some(Vec::new()));
            Vec::new()
        }
    };
    let defaults = default_schemas(&cfg, &all);
    let mut want = defaults.clone();
    for s in schemas.unwrap_or_default() {
        if let Some(s) = resolve(&all, &s)
            && !want.contains(&s) {
                want.push(s);
            }
    }
    want.truncate(MAX_PER_CALL);
    let fresh: Vec<String> = fresh.unwrap_or_default().iter().filter_map(|s| resolve(&all, s)).collect();

    let mut tables = BTreeMap::new();
    for s in want {
        // `fresh`: rebusca mesmo o que já veio do banco nesta execução (CREATE/DROP feito
        // depois), salvo se a última busca foi há menos de FRESH_TTL
        let must = fresh.contains(&s) && !cache.with(id, |c| recent(c.fresh_tables.get(&s)));
        if !must && let Some(t) = cache.with(id, |c| c.data.tables.get(&s).cloned()) {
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
        cache.with(id, |c| {
            c.data.tables.insert(s.clone(), list.clone());
            c.fresh_tables.insert(s.clone(), Instant::now());
        });
        cache.touch(&app, id);
        tables.insert(s, list);
    }
    Ok(Names { schemas: all, defaults, tables })
}

/// Colunas de uma tabela/view. `fresh`: se a do cache veio do disco, busca de novo no banco.
#[tauri::command]
pub async fn completion_columns(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    cache: tauri::State<'_, CompletionCache>,
    id: Uuid,
    schema: String,
    table: String,
    fresh: Option<bool>,
) -> Result<Vec<Name>> {
    let key = col_key(&schema, &table);
    let cached = cache.with(id, |c| {
        let ok = fresh != Some(true) || recent(c.fresh_cols.get(&key));
        c.data.columns.get(&key).filter(|_| ok).cloned()
    });
    if let Some(c) = cached {
        return Ok(c);
    }
    let cfg = config(&state, id).await?;
    let path = if has_schemas(cfg.driver) {
        vec![schema, "tables".into(), table, "columns".into()]
    } else {
        vec!["tables".into(), table, "columns".into()]
    };
    let cols = names(fetch_children(&state, id, path).await?, "column");
    cache.with(id, |c| {
        c.data.columns.insert(key.clone(), cols.clone());
        c.fresh_cols.insert(key, Instant::now());
    });
    cache.touch(&app, id);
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
    fn stored_roundtrip() {
        // o que vai para o disco volta igual (chave das colunas com \0)
        let mut s = Stored { schemas: Some(list(&["APP"])), ..Default::default() };
        s.tables.insert("APP".into(), vec![Name { name: "T".into(), kind: "table".into(), detail: None }]);
        s.columns.insert(col_key("APP", "T"), vec![Name { name: "ID".into(), kind: "column".into(), detail: Some("INTEGER".into()) }]);
        let back: Stored = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert_eq!(back.schemas, s.schemas);
        assert_eq!(back.tables["APP"], s.tables["APP"]);
        assert_eq!(back.columns[&col_key("APP", "T")][0].name, "ID");
    }

    #[test]
    fn fresh_ttl_and_forget() {
        assert!(!recent(None));
        assert!(recent(Some(&Instant::now())));
        assert!(!recent(Instant::now().checked_sub(FRESH_TTL + Duration::from_millis(10)).as_ref()));
        // forget_connection: some da memória e do disco
        let id = Uuid::new_v4();
        let f = file(id);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, b"{}").unwrap();
        let cache = CompletionCache::default();
        cache.with(id, |c| c.data.schemas = Some(list(&["X"])));
        cache.dirty.lock().unwrap().insert(id);
        forget_connection(&cache, id);
        assert!(!f.exists());
        assert!(cache.dirty.lock().unwrap().is_empty());
        assert!(cache.with(id, |c| c.data.schemas.is_none()));
        cache.conns.lock().unwrap().remove(&id);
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
