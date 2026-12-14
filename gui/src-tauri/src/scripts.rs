//! Scripts em disco (Ctrl+S / Ctrl+O) e variáveis `${var}`.
//! O caminho sempre vem de um diálogo aberto aqui no backend; salvar de novo
//! sem diálogo só vale para caminhos que o usuário já escolheu nesta sessão.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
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
    fn allow(&self, p: &Path) {
        self.allowed.lock().unwrap_or_else(|e| e.into_inner()).insert(p.to_path_buf());
    }

    fn is_allowed(&self, p: &Path) -> bool {
        self.allowed.lock().unwrap_or_else(|e| e.into_inner()).contains(p)
    }
}

/// `.sql` direto na pasta de scripts do app: salvar grava sem perguntar (vale também para
/// abas reabertas da sessão anterior, que não passaram pelo diálogo nesta execução)
fn in_scripts_dir(p: &Path) -> bool {
    let is_sql = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("sql"));
    let Ok(dir) = scripts_dir().and_then(|d| Ok(d.canonicalize()?)) else { return false };
    // o arquivo pode ter sido apagado: confere a pasta, não o arquivo
    let parent = p.parent().and_then(|d| d.canonicalize().ok());
    is_sql && parent.as_deref() == Some(dir.as_path())
}

#[derive(Serialize)]
pub struct OpenedScript {
    path: String,
    name: String,
    text: String,
    /// aberto de fora da pasta de scripts: caminho do original (a edição é numa cópia)
    #[serde(skip_serializing_if = "Option::is_none")]
    copied_from: Option<String>,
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
    // arquivo de fora da pasta de scripts: edita uma cópia dentro dela (o original
    // não é alterado ao salvar)
    let dir = scripts_dir()?;
    let inside = path.canonicalize().ok().zip(dir.canonicalize().ok()).is_some_and(|(p, d)| p.parent() == Some(d.as_path()));
    if !inside {
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "script".into());
        let mut copy = in_dir(&stem)?;
        let mut i = 2;
        while copy.exists() {
            copy = in_dir(&format!("{stem} ({i})"))?;
            i += 1;
        }
        let tmp = copy.with_extension("sql.dbviwear-tmp");
        std::fs::write(&tmp, text.as_bytes())?;
        std::fs::rename(&tmp, &copy)?;
        scripts.allow(&copy);
        return Ok(Some(OpenedScript {
            name: file_name(&copy),
            path: copy.to_string_lossy().into_owned(),
            text,
            copied_from: Some(path.to_string_lossy().into_owned()),
        }));
    }
    scripts.allow(&path);
    Ok(Some(OpenedScript { name: file_name(&path), path: path.to_string_lossy().into_owned(), text, copied_from: None }))
}

// ---- pasta de scripts do app (~/.local/share/RustQL/scripts) ----

/// Pasta onde o painel "Scripts" guarda os .sql (criada se não existir).
pub fn scripts_dir() -> Result<PathBuf> {
    let d = std::env::var_os("RUSTQL_SCRIPTS_DIR")
        .map(PathBuf::from)
        .or_else(|| Some(dbviwear_core::paths::data_dir().join("scripts")))
        .ok_or_else(|| Error::Database("pasta de dados não encontrada".into()))?;
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

/// Nome de arquivo seguro dentro da pasta (sem barras nem `..`), sempre `.sql`.
fn safe_name(name: &str) -> Result<String> {
    let n: String = name.trim().chars().map(|c| if r#"/\:*?"<>|"#.contains(c) || c.is_control() { '_' } else { c }).collect();
    let n = n.trim_matches('.').to_string();
    if n.is_empty() {
        return Err(Error::Database("nome vazio".into()));
    }
    Ok(if n.to_lowercase().ends_with(".sql") { n } else { format!("{n}.sql") })
}

/// Caminho de um script da pasta, conferindo que não escapa dela.
fn in_dir(name: &str) -> Result<PathBuf> {
    let dir = scripts_dir()?;
    let p = dir.join(safe_name(name)?);
    if p.parent() != Some(dir.as_path()) {
        return Err(Error::Database("nome inválido".into()));
    }
    Ok(p)
}

#[derive(Serialize)]
pub struct ScriptEntry {
    name: String,
    path: String,
    size: u64,
    /// segundos desde 1970
    modified: u64,
}

#[tauri::command]
pub fn scripts_list() -> Result<Vec<ScriptEntry>> {
    let dir = scripts_dir()?;
    let mut out = Vec::new();
    for e in std::fs::read_dir(&dir)? {
        let e = e?;
        let p = e.path();
        if !p.is_file() || !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("sql")) {
            continue;
        }
        let m = e.metadata()?;
        let modified = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
        out.push(ScriptEntry { name: file_name(&p), path: p.to_string_lossy().into_owned(), size: m.len(), modified });
    }
    out.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.name.cmp(&b.name)));
    Ok(out)
}

#[derive(Serialize)]
pub struct ScriptHit {
    #[serde(flatten)]
    entry: ScriptEntry,
    /// primeira linha do conteúdo com o texto (nº da linha, texto)
    line: Option<(usize, String)>,
}

/// Busca pelo nome e pelo conteúdo dos .sql da pasta (sem diferenciar maiúsculas).
/// Vazio: todos, do mais recente ao mais antigo.
#[tauri::command]
pub fn scripts_search(q: String) -> Result<Vec<ScriptHit>> {
    let q = q.trim().to_lowercase();
    let mut out = Vec::new();
    for entry in scripts_list()? {
        if q.is_empty() || entry.name.to_lowercase().contains(&q) {
            out.push(ScriptHit { entry, line: None });
            continue;
        }
        if entry.size > MAX_SIZE {
            continue;
        }
        let text = decode(std::fs::read(&entry.path)?);
        let line = text.lines().enumerate().find(|(_, l)| l.to_lowercase().contains(&q)).map(|(i, l)| {
            let l = l.trim();
            (i + 1, if l.chars().count() > 160 { l.chars().take(160).collect::<String>() + "…" } else { l.to_string() })
        });
        if line.is_some() {
            out.push(ScriptHit { entry, line });
        }
    }
    Ok(out)
}

#[tauri::command]
pub fn scripts_read(scripts: tauri::State<'_, Scripts>, name: String) -> Result<OpenedScript> {
    let p = in_dir(&name)?;
    if std::fs::metadata(&p)?.len() > MAX_SIZE {
        return Err(Error::Database(format!("arquivo maior que {} MB", MAX_SIZE / 1024 / 1024)));
    }
    let text = decode(std::fs::read(&p)?);
    scripts.allow(&p);
    Ok(OpenedScript { name: file_name(&p), path: p.to_string_lossy().into_owned(), text, copied_from: None })
}

/// Grava na pasta de scripts. `create`: não sobrescreve, acrescenta " (2)", " (3)"...
#[tauri::command]
pub fn scripts_write(scripts: tauri::State<'_, Scripts>, name: String, text: String, create: bool) -> Result<OpenedScript> {
    let mut p = in_dir(&name)?;
    if create {
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let mut i = 2;
        while p.exists() {
            p = in_dir(&format!("{stem} ({i})"))?;
            i += 1;
        }
    }
    let tmp = p.with_extension("sql.dbviwear-tmp");
    std::fs::write(&tmp, text.as_bytes())?;
    std::fs::rename(&tmp, &p)?;
    scripts.allow(&p);
    Ok(OpenedScript { name: file_name(&p), path: p.to_string_lossy().into_owned(), text: String::new(), copied_from: None })
}

#[tauri::command]
pub fn scripts_rename(scripts: tauri::State<'_, Scripts>, name: String, new_name: String) -> Result<OpenedScript> {
    let from = in_dir(&name)?;
    let to = in_dir(&new_name)?;
    if to.exists() && to != from {
        return Err(Error::Database(format!("já existe {}", file_name(&to))));
    }
    std::fs::rename(&from, &to)?;
    scripts.allow(&to);
    Ok(OpenedScript { name: file_name(&to), path: to.to_string_lossy().into_owned(), text: String::new(), copied_from: None })
}

#[tauri::command]
pub fn scripts_delete(name: String) -> Result<()> {
    std::fs::remove_file(in_dir(&name)?)?;
    Ok(())
}

/// Abre a pasta de scripts no gerenciador de arquivos.
#[tauri::command]
pub fn scripts_open_dir() -> Result<()> {
    std::process::Command::new("xdg-open").arg(scripts_dir()?).spawn()?;
    Ok(())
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
    let known = path.map(PathBuf::from).filter(|p| scripts.is_allowed(p) || in_scripts_dir(p));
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
    Ok(Some(OpenedScript { name: file_name(&path), path: path.to_string_lossy().into_owned(), text: String::new(), copied_from: None }))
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
    Ok(dbviwear_core::paths::config_dir().join("templates.json"))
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
    fn safe_names() {
        assert_eq!(safe_name("consulta").unwrap(), "consulta.sql");
        assert_eq!(safe_name("a/b\\..x.SQL").unwrap(), "a_b_..x.SQL");
        assert_eq!(safe_name("../../etc").unwrap(), "_.._etc.sql");
        assert!(safe_name("  ").is_err());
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
