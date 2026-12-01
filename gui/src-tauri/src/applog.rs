//! Log de diagnóstico em `~/.cache/dbviwear/app.log` (só comando, conexão,
//! duração e erro; nunca senhas nem dados).

use std::io::Write;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn path() -> Option<PathBuf> {
    let d = dirs::cache_dir()?.join("dbviwear");
    std::fs::create_dir_all(&d).ok()?;
    Some(d.join("app.log"))
}

pub fn line(msg: &str) {
    let Some(p) = path() else { return };
    // limita o tamanho: acima de 2 MB recomeça
    if std::fs::metadata(&p).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&p);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let ts = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{ts} {msg}");
    }
    eprintln!("{msg}");
}

/// Registra o resultado de um comando: `ok (n itens)` ou o erro.
pub fn result<T>(what: &str, started: Instant, r: &Result<T, dbviwear_core::Error>, count: impl Fn(&T) -> usize) {
    let ms = started.elapsed().as_millis();
    match r {
        Ok(v) => line(&format!("{what} ok {} itens {ms} ms", count(v))),
        Err(e) => line(&format!("{what} ERRO {ms} ms: {e}")),
    }
}
