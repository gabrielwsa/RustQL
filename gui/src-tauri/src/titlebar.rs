//! Lado e ordem dos botões da janela (minimizar/maximizar/fechar) como o sistema usa,
//! para a barra de título própria do app seguir o KDE/GNOME.

use serde::Serialize;

#[derive(Serialize, Default, Debug, PartialEq)]
pub struct Layout {
    /// botões à esquerda, na ordem: "minimize" | "maximize" | "close"
    pub left: Vec<String>,
    pub right: Vec<String>,
}

fn default_layout() -> Layout {
    Layout { left: vec![], right: vec!["minimize".into(), "maximize".into(), "close".into()] }
}

/// KDE (kwinrc, [org.kde.kdecoration2]): I = minimizar, A = maximizar, X = fechar
fn kde_side(codes: &str) -> Vec<String> {
    codes.chars().filter_map(|c| match c {
        'I' => Some("minimize".to_string()),
        'A' => Some("maximize".to_string()),
        'X' => Some("close".to_string()),
        _ => None,
    }).collect()
}

fn parse_kwinrc(text: &str) -> Option<Layout> {
    let mut in_sec = false;
    let (mut l, mut r) = (None, None);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_sec = line == "[org.kde.kdecoration2]";
            continue;
        }
        if !in_sec { continue; }
        if let Some(v) = line.strip_prefix("ButtonsOnLeft=") { l = Some(v.to_string()); }
        if let Some(v) = line.strip_prefix("ButtonsOnRight=") { r = Some(v.to_string()); }
    }
    if l.is_none() && r.is_none() { return None; }
    // padrão do KDE: esquerda "MS", direita "HIAX"
    Some(Layout { left: kde_side(l.as_deref().unwrap_or("MS")), right: kde_side(r.as_deref().unwrap_or("HIAX")) })
}

/// GNOME: "appmenu:minimize,maximize,close" (antes de ':' = esquerda)
fn gnome_side(part: &str) -> Vec<String> {
    part.split(',').map(str::trim).filter(|b| matches!(*b, "minimize" | "maximize" | "close")).map(String::from).collect()
}

fn parse_gnome(v: &str) -> Option<Layout> {
    let v = v.trim().trim_matches('\'');
    let (l, r) = v.split_once(':')?;
    Some(Layout { left: gnome_side(l), right: gnome_side(r) })
}

fn detect() -> Layout {
    let desk = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_uppercase();
    if desk.contains("KDE") {
        let path = dirs_config().map(|d| d.join("kwinrc"));
        if let Some(l) = path.and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| parse_kwinrc(&t)) {
            return l;
        }
        return default_layout();
    }
    let out = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.wm.preferences", "button-layout"])
        .output();
    if let Ok(o) = out {
        if o.status.success() {
            if let Some(l) = parse_gnome(&String::from_utf8_lossy(&o.stdout)) { return l; }
        }
    }
    default_layout()
}

fn dirs_config() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME").map(Into::into)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
}

#[tauri::command]
pub fn window_buttons() -> Layout {
    detect()
}

// barra do sistema ou própria: lida antes de criar a janela (trocar com a janela aberta
// não funciona direito no Linux), então mudar exige reiniciar
fn deco_file() -> std::path::PathBuf {
    dbviwear_core::paths::config_dir().join("window.json")
}

/// true = barra de título do sistema (padrão; a própria é opcional)
pub fn system_titlebar() -> bool {
    std::fs::read_to_string(deco_file()).ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("systemTitlebar").and_then(|b| b.as_bool()))
        .unwrap_or(true)
}

#[tauri::command]
pub fn set_system_titlebar(on: bool) -> Result<(), String> {
    let p = deco_file();
    if let Some(d) = p.parent() { std::fs::create_dir_all(d).map_err(|e| e.to_string())?; }
    std::fs::write(&p, serde_json::json!({ "systemTitlebar": on }).to_string()).map_err(|e| e.to_string())
}

/// no `tauri dev` reiniciar o processo derruba o Vite (a janela nova fica sem a página):
/// lá só avisa, quem reinicia é o desenvolvedor
#[tauri::command]
pub fn restart_app(app: tauri::AppHandle) -> Result<(), String> {
    if cfg!(debug_assertions) {
        return Err("dev".into());
    }
    app.restart();
}

/// cria a janela principal (tauri.conf.json tem "create": false) com a decoração escolhida
pub fn create_main(app: &tauri::App) -> tauri::Result<()> {
    let Some(cfg) = app.config().app.windows.iter().find(|w| w.label == "main").cloned() else { return Ok(()) };
    tauri::WebviewWindowBuilder::from_config(app.handle(), &cfg)?
        .decorations(system_titlebar())
        .build()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kde() {
        let l = parse_kwinrc("[Other]\nButtonsOnLeft=X\n[org.kde.kdecoration2]\nButtonsOnLeft=XIA\nButtonsOnRight=H\n").unwrap();
        assert_eq!(l.left, vec!["close", "minimize", "maximize"]);
        assert!(l.right.is_empty());
        let d = parse_kwinrc("[org.kde.kdecoration2]\nTheme=Breeze\n");
        assert!(d.is_none());
        let only_l = parse_kwinrc("[org.kde.kdecoration2]\nButtonsOnLeft=M\n").unwrap();
        assert_eq!(only_l.right, vec!["minimize", "maximize", "close"]);
    }

    #[test]
    fn gnome() {
        let l = parse_gnome("'appmenu:minimize,maximize,close'\n").unwrap();
        assert!(l.left.is_empty());
        assert_eq!(l.right, vec!["minimize", "maximize", "close"]);
        let m = parse_gnome("'close,minimize,maximize:'").unwrap();
        assert_eq!(m.left, vec!["close", "minimize", "maximize"]);
        assert!(m.right.is_empty());
        assert_eq!(parse_gnome("'appmenu:close'").unwrap().right, vec!["close"]);
    }
}
