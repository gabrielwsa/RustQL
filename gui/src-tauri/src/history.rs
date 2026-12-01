//! Histórico de consultas (Query Manager): uma linha JSON por instrução em
//! `history.jsonl`, na mesma pasta do connections.json. Senhas em literais
//! são mascaradas antes de gravar.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use dbviwear_core::model::QueryResult;
use dbviwear_core::sql::redact_secrets;
use dbviwear_core::store::ConnectionStore;
use dbviwear_core::{Error, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// limite de entradas guardadas
const CAP: usize = 5000;
/// folga antes de reescrever o arquivo cortando as antigas
const SLACK: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub conn_id: Uuid,
    pub conn_name: String,
    pub sql: String,
    /// milissegundos desde 1970 (UTC)
    pub at: u64,
    pub duration_ms: u64,
    pub rows: Option<u64>,
    pub ok: bool,
    pub error: Option<String>,
}

pub struct History {
    path: PathBuf,
    /// linhas no arquivo (None = ainda não contado)
    lines: Mutex<Option<usize>>,
}

impl History {
    pub fn new(path: PathBuf) -> Self {
        Self { path, lines: Mutex::new(None) }
    }

    pub fn default_path() -> PathBuf {
        ConnectionStore::default_path().with_file_name("history.jsonl")
    }

    fn read_all(&self) -> Result<Vec<Entry>> {
        match fs::read_to_string(&self.path) {
            // linha corrompida (gravação interrompida) é ignorada
            Ok(s) => Ok(s.lines().filter_map(|l| serde_json::from_str(l).ok()).collect()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn append(&self, mut e: Entry) -> Result<()> {
        e.sql = redact_secrets(&e.sql);
        let mut lines = self.lines.lock().map_err(|_| Error::Database("histórico travado".into()))?;
        if lines.is_none() {
            *lines = Some(self.read_all()?.len());
        }
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut f = OpenOptions::new().create(true).append(true).open(&self.path)?;
        let mut line = serde_json::to_string(&e)?;
        line.push('\n');
        f.write_all(line.as_bytes())?;
        let n = lines.unwrap_or(0) + 1;
        *lines = Some(n);
        if n > CAP + SLACK {
            let all = self.read_all()?;
            let keep = &all[all.len().saturating_sub(CAP)..];
            let mut buf = String::new();
            for e in keep {
                buf.push_str(&serde_json::to_string(e)?);
                buf.push('\n');
            }
            let tmp = self.path.with_extension("jsonl.tmp");
            fs::write(&tmp, buf)?;
            fs::rename(tmp, &self.path)?;
            *lines = Some(keep.len());
        }
        Ok(())
    }

    /// Mais recentes primeiro; `filter` procura (sem caixa) no SQL e no nome da conexão.
    pub fn list(&self, filter: Option<&str>, limit: usize) -> Result<Vec<Entry>> {
        let _g = self.lines.lock().map_err(|_| Error::Database("histórico travado".into()))?;
        let f = filter.map(str::trim).filter(|f| !f.is_empty()).map(str::to_lowercase);
        let all = self.read_all()?;
        let start = all.len().saturating_sub(CAP);
        Ok(all[start..]
            .iter()
            .rev()
            .filter(|e| {
                f.as_ref().is_none_or(|f| e.sql.to_lowercase().contains(f) || e.conn_name.to_lowercase().contains(f))
            })
            .take(limit)
            .cloned()
            .collect())
    }

    pub fn clear(&self) -> Result<()> {
        let mut lines = self.lines.lock().map_err(|_| Error::Database("histórico travado".into()))?;
        match fs::remove_file(&self.path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        *lines = Some(0);
        Ok(())
    }

    /// Registra o resultado de uma execução; falha ao gravar não derruba a consulta.
    pub fn record(&self, conn_id: Uuid, conn_name: String, sql: &str, duration_ms: u64, res: &Result<QueryResult>) {
        let (rows, ok, error) = match res {
            Ok(r) => (Some(r.affected.unwrap_or(r.rows.len() as u64)), true, None),
            Err(e) => (None, false, Some(e.to_string())),
        };
        let at = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let e = Entry { conn_id, conn_name, sql: sql.to_string(), at, duration_ms, rows, ok, error };
        if let Err(err) = self.append(e) {
            eprintln!("histórico: {err}");
        }
    }
}

impl Default for History {
    fn default() -> Self {
        Self::new(Self::default_path())
    }
}

#[tauri::command]
pub fn history_list(
    history: tauri::State<'_, History>,
    filter: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<Entry>> {
    history.list(filter.as_deref(), limit.unwrap_or(500).min(CAP))
}

#[tauri::command]
pub fn history_clear(history: tauri::State<'_, History>) -> Result<()> {
    history.clear()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(sql: &str) -> Entry {
        Entry {
            conn_id: Uuid::nil(),
            conn_name: "Local PG".into(),
            sql: sql.into(),
            at: 1,
            duration_ms: 2,
            rows: Some(3),
            ok: true,
            error: None,
        }
    }

    #[test]
    fn append_list_filter_cap_clear() {
        let dir = std::env::temp_dir().join(format!("dbviwear-hist-{}", Uuid::new_v4()));
        let h = History::new(dir.join("history.jsonl"));
        assert!(h.list(None, 10).unwrap().is_empty());

        h.append(entry("select 1")).unwrap();
        h.append(entry("ALTER USER x PASSWORD 'segredo'")).unwrap();
        let l = h.list(None, 10).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].sql, "ALTER USER x PASSWORD '***'");
        assert!(!fs::read_to_string(dir.join("history.jsonl")).unwrap().contains("segredo"));
        assert_eq!(h.list(Some("SELECT"), 10).unwrap().len(), 1);
        assert_eq!(h.list(Some("local pg"), 10).unwrap().len(), 2);

        for i in 0..(CAP + SLACK) {
            h.append(entry(&format!("select {i}"))).unwrap();
        }
        let all = h.read_all().unwrap();
        assert!(all.len() <= CAP + SLACK && all.len() >= CAP);
        assert_eq!(h.list(None, 1).unwrap()[0].sql, format!("select {}", CAP + SLACK - 1));

        h.clear().unwrap();
        assert!(h.list(None, 10).unwrap().is_empty());
        fs::remove_dir_all(dir).ok();
    }
}
