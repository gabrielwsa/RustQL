//! Pastas do app: ~/.config/RustQL, ~/.local/share/RustQL e ~/.cache/RustQL.
//! Na primeira vez, move as pastas antigas `dbviwear` para o nome novo.

use std::path::{Path, PathBuf};

pub const APP_DIR: &str = "RustQL";
const LEGACY_DIR: &str = "dbviwear";

/// `base/RustQL`, renomeando `base/dbviwear` se só a antiga existir.
fn app_dir(base: Option<PathBuf>) -> PathBuf {
    let base = base.unwrap_or_else(|| PathBuf::from("."));
    migrate(&base);
    base.join(APP_DIR)
}

fn migrate(base: &Path) {
    let new = base.join(APP_DIR);
    let old = base.join(LEGACY_DIR);
    if !new.exists() && old.is_dir() {
        // falhou (outro disco, permissão): segue com a pasta nova vazia, a antiga fica intacta
        let _ = std::fs::rename(&old, &new);
    }
}

/// ~/.config/RustQL (conexões, perfis, histórico, modelos)
pub fn config_dir() -> PathBuf {
    app_dir(dirs::config_dir())
}

/// ~/.local/share/RustQL (scripts)
pub fn data_dir() -> PathBuf {
    app_dir(dirs::data_dir())
}

/// ~/.cache/RustQL (log, downloads do atualizador)
pub fn cache_dir() -> PathBuf {
    app_dir(dirs::cache_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_legacy_dir_once() {
        let base = std::env::temp_dir().join(format!("rustql-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(base.join(LEGACY_DIR)).unwrap();
        std::fs::write(base.join(LEGACY_DIR).join("connections.json"), "[]").unwrap();
        let d = app_dir(Some(base.clone()));
        assert_eq!(d, base.join(APP_DIR));
        assert!(d.join("connections.json").exists());
        assert!(!base.join(LEGACY_DIR).exists());
        // pasta nova já existe: a antiga (se reaparecer) não é tocada
        std::fs::create_dir_all(base.join(LEGACY_DIR)).unwrap();
        app_dir(Some(base.clone()));
        assert!(base.join(LEGACY_DIR).exists());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
