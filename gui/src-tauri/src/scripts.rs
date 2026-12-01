//! Scripts em disco (Ctrl+S / Ctrl+O) e variáveis `${var}`.
//! O caminho sempre vem de um diálogo aberto aqui no backend; salvar de novo
//! sem diálogo só vale para caminhos que o usuário já escolheu nesta sessão.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;

use dbviwear_core::model::DriverKind;
use dbviwear_core::sql;
use dbviwear_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

/// limite para abrir um script (não é visualizador de arquivos grandes)
const MAX_SIZE: u64 = 20 * 1024 * 1024;

#[derive(Default)]
pub struct Scripts {
    allowed: Mutex<HashSet<PathBuf>>,
}

impl Scripts {
    fn allow(&self, p: &PathBuf) {
        self.allowed.lock().unwrap_or_else(|e| e.into_inner()).insert(p.clone());
    }

    fn is_allowed(&self, p: &PathBuf) -> bool {
        self.allowed.lock().unwrap_or_else(|e| e.into_inner()).contains(p)
    }
}

#[derive(Serialize)]
pub struct OpenedScript {
    path: String,
    name: String,
    text: String,
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Lê aceitando UTF-8; se não for, trata como Latin-1 (scripts antigos do Windows).
fn decode(bytes: Vec<u8>) -> String {
    match String::from_utf8(bytes) {
        Ok(s) => s.strip_prefix('\u{feff}').map(str::to_string).unwrap_or(s),
        Err(e) => e.into_bytes().iter().map(|&b| b as char).collect(),
    }
}

/// Abre o diálogo "Abrir" e devolve o texto; `None` se o usuário cancelar.
#[tauri::command]
pub async fn script_open(app: AppHandle, scripts: tauri::State<'_, Scripts>) -> Result<Option<OpenedScript>> {
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .file()
        .add_filter("SQL", &["sql", "txt"])
        .add_filter("*", &["*"])
        .pick_file(move |f| {
            tx.send(f).ok();
        });
    let Some(path) = rx.await.ok().flatten().and_then(|f| f.as_path().map(|p| p.to_path_buf())) else {
        return Ok(None);
    };
    if std::fs::metadata(&path)?.len() > MAX_SIZE {
        return Err(Error::Database(format!("arquivo maior que {} MB", MAX_SIZE / 1024 / 1024)));
    }
    let text = decode(std::fs::read(&path)?);
    scripts.allow(&path);
    Ok(Some(OpenedScript { name: file_name(&path), path: path.to_string_lossy().into_owned(), text }))
}

/// Salva o texto. Sem `path` (ou com um não escolhido antes) abre "Salvar como".
/// Devolve o caminho gravado, ou `None` se o usuário cancelar.
#[tauri::command]
pub async fn script_save(
    app: AppHandle,
    scripts: tauri::State<'_, Scripts>,
    text: String,
    path: Option<String>,
    suggested: Option<String>,
) -> Result<Option<OpenedScript>> {
    let known = path.map(PathBuf::from).filter(|p| scripts.is_allowed(p));
    let path = match known {
        Some(p) => p,
        None => {
            let (tx, rx) = oneshot::channel();
            let mut d = app.dialog().file().add_filter("SQL", &["sql"]);
            if let Some(n) = suggested.filter(|n| !n.is_empty()) {
                let n: String = n.chars().map(|c| if r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect();
                d = d.set_file_name(if n.to_lowercase().ends_with(".sql") { n } else { format!("{n}.sql") });
            }
            d.save_file(move |f| {
                tx.send(f).ok();
            });
            match rx.await.ok().flatten().and_then(|f| f.as_path().map(|p| p.to_path_buf())) {
                Some(p) => p,
                None => return Ok(None),
            }
        }
    };
    // grava num temporário e renomeia, para não truncar o arquivo se falhar no meio
    let tmp = path.with_extension("sql.dbviwear-tmp");
    std::fs::write(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, &path)?;
    scripts.allow(&path);
    Ok(Some(OpenedScript { name: file_name(&path), path: path.to_string_lossy().into_owned(), text: String::new() }))
}

#[tauri::command]
pub fn sql_variables(sql: String) -> Vec<String> {
    sql::variables(&sql)
}

#[tauri::command]
pub fn sql_substitute(sql: String, values: HashMap<String, String>) -> String {
    sql::substitute(&sql, &values)
}

#[tauri::command]
pub fn sql_params(sql: String) -> Vec<String> {
    sql::params(&sql)
}

#[tauri::command]
pub fn sql_bind_params(sql: String, values: HashMap<String, sql::ParamValue>, driver: Option<DriverKind>) -> String {
    sql::bind_params(&sql, &values, driver)
}

/// Template do usuário (snippet do editor).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserTemplate {
    pub name: String,
    pub abbr: String,
    /// "all" ou o driver (postgres, mysql, db2i, ...)
    pub dialect: String,
    pub body: String,
}

fn templates_path() -> Result<PathBuf> {
    let dir = dirs::config_dir().ok_or_else(|| Error::Database("pasta de configuração não encontrada".into()))?;
    Ok(dir.join("dbviwear").join("templates.json"))
}

fn read_templates(path: &std::path::Path) -> Result<Vec<UserTemplate>> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str(&s).map_err(|e| Error::Database(format!("{}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}

fn write_templates(path: &std::path::Path, list: &[UserTemplate]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let json = serde_json::to_string_pretty(list).map_err(|e| Error::Database(e.to_string()))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[tauri::command]
pub fn templates_load() -> Result<Vec<UserTemplate>> {
    read_templates(&templates_path()?)
}

#[tauri::command]
pub fn templates_save(list: Vec<UserTemplate>) -> Result<()> {
    if let Some(t) = list.iter().find(|t| t.abbr.trim().is_empty() || t.body.trim().is_empty()) {
        return Err(Error::Database(format!("template \"{}\" sem abreviação ou corpo", t.name)));
    }
    write_templates(&templates_path()?, &list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_utf8_bom_and_latin1() {
        assert_eq!(decode("\u{feff}select 'ç'".as_bytes().to_vec()), "select 'ç'");
        assert_eq!(decode(vec![b's', 0xe7, b'o']), "sço");
    }

    #[test]
    fn templates_roundtrip() {
        let dir = std::env::temp_dir().join(format!("dbviwear-tpl-{}", std::process::id()));
        let path = dir.join("templates.json");
        assert!(read_templates(&path).unwrap().is_empty());
        let list = vec![UserTemplate { name: "Contar".into(), abbr: "cnt".into(), dialect: "all".into(), body: "select count(*) from #{t}".into() }];
        write_templates(&path, &list).unwrap();
        assert_eq!(read_templates(&path).unwrap(), list);
        std::fs::remove_dir_all(dir).ok();
    }
}
