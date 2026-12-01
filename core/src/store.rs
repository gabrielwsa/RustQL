//! Conexões salvas em JSON (equivalente ao data-sources.json do DBeaver).
//! Senhas NÃO ficam aqui; vão para o cofre do sistema numa etapa futura.

use std::fs;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::model::ConnectionConfig;
use crate::{Error, Result};

pub struct ConnectionStore {
    path: PathBuf,
    items: Vec<ConnectionConfig>,
}

impl ConnectionStore {
    pub fn default_path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("dbviwear")
            .join("connections.json")
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let items = match fs::read_to_string(&path) {
            Ok(s) if !s.trim().is_empty() => serde_json::from_str(&s)?,
            Ok(_) => Vec::new(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path, items })
    }

    pub fn list(&self) -> &[ConnectionConfig] {
        &self.items
    }

    pub fn get(&self, id: Uuid) -> Result<&ConnectionConfig> {
        self.items
            .iter()
            .find(|c| c.id == id)
            .ok_or_else(|| Error::ConnectionNotFound(id.to_string()))
    }

    /// Insere ou substitui pelo id e grava no disco.
    pub fn upsert(&mut self, cfg: ConnectionConfig) -> Result<()> {
        match self.items.iter_mut().find(|c| c.id == cfg.id) {
            Some(slot) => *slot = cfg,
            None => self.items.push(cfg),
        }
        self.flush()
    }

    /// Troca a lista inteira (migração de perfis).
    pub fn set_all(&mut self, items: Vec<ConnectionConfig>) -> Result<()> {
        self.items = items;
        self.flush()
    }

    pub fn remove(&mut self, id: Uuid) -> Result<()> {
        let before = self.items.len();
        self.items.retain(|c| c.id != id);
        if self.items.len() == before {
            return Err(Error::ConnectionNotFound(id.to_string()));
        }
        self.flush()
    }

    fn flush(&self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        // grava num temporário e renomeia: não corrompe o arquivo se cair no meio
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&self.items)?)?;
        fs::rename(tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DriverKind;

    #[test]
    fn roundtrip_upsert_remove() {
        let dir = std::env::temp_dir().join(format!("dbviwear-test-{}", Uuid::new_v4()));
        let path = dir.join("connections.json");

        let mut s = ConnectionStore::open(&path).unwrap();
        assert!(s.list().is_empty());

        let mut c = ConnectionConfig::new("local", DriverKind::Postgres);
        s.upsert(c.clone()).unwrap();
        c.name = "renomeada".into();
        s.upsert(c.clone()).unwrap();

        let s2 = ConnectionStore::open(&path).unwrap();
        assert_eq!(s2.list(), &[c.clone()]);

        let mut s3 = s2;
        s3.remove(c.id).unwrap();
        assert!(ConnectionStore::open(&path).unwrap().list().is_empty());
        assert!(s3.remove(c.id).is_err());
        fs::remove_dir_all(dir).ok();
    }
}
