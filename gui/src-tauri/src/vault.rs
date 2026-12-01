//! Senhas no cofre do sistema (Secret Service no Linux, Keychain no macOS,
//! Credential Manager no Windows). Nunca no connections.json.

use dbviwear_core::{Error, Result};
use uuid::Uuid;

const SERVICE: &str = "dbviwear";

fn entry(id: Uuid) -> Result<keyring::Entry> {
    keyring::Entry::new(SERVICE, &id.to_string()).map_err(|e| Error::Vault(e.to_string()))
}

pub fn get(id: Uuid) -> Result<Option<String>> {
    match entry(id)?.get_password() {
        Ok(p) => Ok(Some(p)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(Error::Vault(e.to_string())),
    }
}

pub fn set(id: Uuid, password: &str) -> Result<()> {
    entry(id)?.set_password(password).map_err(|e| Error::Vault(e.to_string()))
}

pub fn delete(id: Uuid) -> Result<()> {
    match entry(id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(Error::Vault(e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    /// Usa o cofre real da sessão: `cargo test -p dbviwear-gui -- --ignored`
    #[test]
    #[ignore]
    fn roundtrip_real_store() {
        let id = uuid::Uuid::new_v4();
        assert_eq!(super::get(id).unwrap(), None);
        super::set(id, "s3gr3do").unwrap();
        assert_eq!(super::get(id).unwrap().as_deref(), Some("s3gr3do"));
        super::delete(id).unwrap();
        assert_eq!(super::get(id).unwrap(), None);
        super::delete(id).unwrap();
    }
}
