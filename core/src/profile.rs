//! Perfis de conexão criados pelo usuário (substituem Dev/Test/Prod fixos):
//! nome, cor e política de alteração. Ficam em `profiles.json`, ao lado das conexões.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::{ConnectionConfig, ConnectionType};
use crate::{sql, Error, Result};

/// O que fazer com instruções que alteram dados ou estrutura.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditPolicy {
    /// pede confirmação na interface
    #[default]
    Confirm,
    /// somente leitura (recusado também aqui no backend)
    Block,
    /// sem perguntar
    Allow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: Uuid,
    pub name: String,
    /// `#rrggbb`
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub policy: EditPolicy,
}

/// Valores antigos (configurações da interface) usados na migração única.
#[derive(Debug, Clone, Deserialize)]
pub struct Legacy {
    #[serde(default = "test_color")]
    pub test_color: String,
    #[serde(default = "prod_color")]
    pub prod_color: String,
    #[serde(default)]
    pub prod_policy: EditPolicy,
}

fn test_color() -> String {
    "#4a86c8".into()
}
fn prod_color() -> String {
    "#d05050".into()
}

impl Default for Legacy {
    fn default() -> Self {
        Self { test_color: test_color(), prod_color: prod_color(), prod_policy: EditPolicy::Confirm }
    }
}

/// Consulta ou comando informativo (SHOW, DESCRIBE).
pub fn read_only_stmt(s: &str) -> bool {
    let first = s.trim_start().split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("").to_ascii_lowercase();
    sql::is_query(s) || matches!(first.as_str(), "show" | "describe" | "desc")
}

pub const BLOCKED: &str = "perfil da conexão bloqueado para alterações (somente leitura)";

/// Regra do backend: perfil bloqueado só aceita instruções de leitura.
pub fn guard(policy: EditPolicy, sql_text: &str) -> Result<()> {
    if policy == EditPolicy::Block && !sql::split(sql_text).iter().all(|st| read_only_stmt(&st.text)) {
        return Err(Error::Database(BLOCKED.into()));
    }
    Ok(())
}

/// Migração única dos tipos antigos: Teste/Produção usados viram perfis; Dev fica sem perfil.
pub fn migrate(conns: &mut [ConnectionConfig], legacy: &Legacy) -> Vec<Profile> {
    let mut out: Vec<Profile> = Vec::new();
    let id_for = |ty: ConnectionType, out: &mut Vec<Profile>| -> Option<Uuid> {
        let (name, color, policy) = match ty {
            ConnectionType::Dev => return None,
            ConnectionType::Test => ("Teste", legacy.test_color.clone(), EditPolicy::Allow),
            ConnectionType::Prod => ("Produção", legacy.prod_color.clone(), legacy.prod_policy),
        };
        if let Some(p) = out.iter().find(|p| p.name == name) {
            return Some(p.id);
        }
        let p = Profile { id: Uuid::new_v4(), name: name.into(), color, policy };
        let id = p.id;
        out.push(p);
        Some(id)
    };
    // ordem estável: Teste antes de Produção
    for ty in [ConnectionType::Test, ConnectionType::Prod] {
        for c in conns.iter_mut().filter(|c| c.conn_type == Some(ty) && c.profile_id.is_none()) {
            c.profile_id = id_for(ty, &mut out);
        }
    }
    for c in conns.iter_mut() {
        c.conn_type = None;
    }
    out
}

pub struct ProfileStore {
    path: PathBuf,
    items: Vec<Profile>,
    exists: bool,
}

impl ProfileStore {
    pub fn default_path() -> PathBuf {
        dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("dbviwear").join("profiles.json")
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let (items, exists) = match fs::read_to_string(&path) {
            Ok(s) if !s.trim().is_empty() => (serde_json::from_str(&s)?, true),
            Ok(_) => (Vec::new(), true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Vec::new(), false),
            Err(e) => return Err(e.into()),
        };
        Ok(Self { path, items, exists })
    }

    /// Arquivo ainda não existe: falta a migração dos tipos antigos.
    pub fn needs_migration(&self) -> bool {
        !self.exists
    }

    pub fn list(&self) -> &[Profile] {
        &self.items
    }

    pub fn get(&self, id: Uuid) -> Option<&Profile> {
        self.items.iter().find(|p| p.id == id)
    }

    /// Política de uma conexão; sem perfil (ou perfil apagado) = sem restrição.
    pub fn policy_of(&self, c: &ConnectionConfig) -> EditPolicy {
        c.profile_id.and_then(|id| self.get(id)).map_or(EditPolicy::Allow, |p| p.policy)
    }

    pub fn set_all(&mut self, items: Vec<Profile>) -> Result<()> {
        self.items = items;
        self.flush()
    }

    pub fn upsert(&mut self, p: Profile) -> Result<()> {
        if p.name.trim().is_empty() {
            return Err(Error::Database("perfil sem nome".into()));
        }
        match self.items.iter_mut().find(|x| x.id == p.id) {
            Some(slot) => *slot = p,
            None => self.items.push(p),
        }
        self.flush()
    }

    pub fn remove(&mut self, id: Uuid) -> Result<()> {
        self.items.retain(|p| p.id != id);
        self.flush()
    }

    fn flush(&mut self) -> Result<()> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        // temporário + rename: não corrompe se cair no meio
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&self.items)?)?;
        fs::rename(tmp, &self.path)?;
        self.exists = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::DriverKind;

    fn conn(name: &str, ty: Option<ConnectionType>) -> ConnectionConfig {
        let mut c = ConnectionConfig::new(name, DriverKind::Postgres);
        c.conn_type = ty;
        c
    }

    #[test]
    fn migrates_used_types_only() {
        let mut v = vec![
            conn("a", Some(ConnectionType::Prod)),
            conn("b", Some(ConnectionType::Dev)),
            conn("c", Some(ConnectionType::Prod)),
            conn("d", None),
        ];
        let legacy = Legacy { prod_color: "#aa0000".into(), prod_policy: EditPolicy::Block, ..Default::default() };
        let ps = migrate(&mut v, &legacy);
        assert_eq!(ps.len(), 1, "sem conexão de teste não cria o perfil Teste");
        let prod = &ps[0];
        assert_eq!((prod.name.as_str(), prod.color.as_str(), prod.policy), ("Produção", "#aa0000", EditPolicy::Block));
        assert_eq!(v[0].profile_id, Some(prod.id));
        assert_eq!(v[2].profile_id, Some(prod.id));
        assert_eq!(v[1].profile_id, None);
        assert_eq!(v[3].profile_id, None);
        assert!(v.iter().all(|c| c.conn_type.is_none()));

        let mut w = vec![conn("t", Some(ConnectionType::Test)), conn("p", Some(ConnectionType::Prod))];
        let ps = migrate(&mut w, &Legacy::default());
        assert_eq!(ps.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Teste", "Produção"]);
        assert_eq!(ps[0].color, "#4a86c8");
        assert_eq!(ps[1].policy, EditPolicy::Confirm);
    }

    #[test]
    fn old_json_loads_and_new_json_omits_conn_type() {
        let old = r#"{"id":"00000000-0000-0000-0000-000000000001","name":"x","driver":"postgres","port":5432,"conn_type":"prod"}"#;
        let c: ConnectionConfig = serde_json::from_str(old).unwrap();
        assert_eq!(c.conn_type, Some(ConnectionType::Prod));
        assert_eq!(c.profile_id, None);
        let mut v = vec![c];
        migrate(&mut v, &Legacy::default());
        let s = serde_json::to_string(&v[0]).unwrap();
        assert!(!s.contains("conn_type"), "{s}");
        assert!(s.contains("profile_id"));
    }

    #[test]
    fn guard_blocks_writes_only() {
        assert!(guard(EditPolicy::Block, "select 1; show tables").is_ok());
        assert!(guard(EditPolicy::Block, "select 1; delete from t").is_err());
        assert!(guard(EditPolicy::Block, "UPDATE x").is_err());
        assert!(guard(EditPolicy::Confirm, "drop table t").is_ok());
        assert!(guard(EditPolicy::Allow, "drop table t").is_ok());
    }

    #[test]
    fn store_roundtrip_and_policy() {
        let dir = std::env::temp_dir().join(format!("dbviwear-prof-{}", Uuid::new_v4()));
        let path = dir.join("profiles.json");
        let mut s = ProfileStore::open(&path).unwrap();
        assert!(s.needs_migration());
        s.set_all(Vec::new()).unwrap();
        assert!(!ProfileStore::open(&path).unwrap().needs_migration());

        let p = Profile { id: Uuid::new_v4(), name: "Prod".into(), color: "#d05050".into(), policy: EditPolicy::Block };
        s.upsert(p.clone()).unwrap();
        assert!(s.upsert(Profile { name: " ".into(), ..p.clone() }).is_err());
        let s2 = ProfileStore::open(&path).unwrap();
        assert_eq!(s2.list(), &[p.clone()]);

        let mut c = conn("c", None);
        assert_eq!(s2.policy_of(&c), EditPolicy::Allow);
        c.profile_id = Some(p.id);
        assert_eq!(s2.policy_of(&c), EditPolicy::Block);
        c.profile_id = Some(Uuid::new_v4());
        assert_eq!(s2.policy_of(&c), EditPolicy::Allow);

        s.remove(p.id).unwrap();
        assert!(ProfileStore::open(&path).unwrap().list().is_empty());
        fs::remove_dir_all(dir).ok();
    }
}
