//! Perfis de conexão: lista, gravação, exclusão e migração única dos tipos antigos.

use dbviwear_core::profile::{self, Legacy, Profile};
use dbviwear_core::Result;
use uuid::Uuid;

use crate::AppState;

/// Lista os perfis. Na primeira vez (sem profiles.json) migra os tipos antigos
/// das conexões com as cores/política que a interface tinha nas configurações.
#[tauri::command]
pub async fn profiles_init(state: tauri::State<'_, AppState>, legacy: Option<Legacy>) -> Result<Vec<Profile>> {
    let mut store = state.store.lock().await;
    let mut profiles = state.profiles.lock().await;
    if profiles.needs_migration() {
        let mut conns = store.list().to_vec();
        let created = profile::migrate(&mut conns, &legacy.unwrap_or_default());
        profiles.set_all(created)?;
        store.set_all(conns)?;
        crate::applog::line(&format!("perfis migrados: {}", profiles.list().len()));
    }
    Ok(profiles.list().to_vec())
}

#[tauri::command]
pub async fn save_profile(state: tauri::State<'_, AppState>, profile: Profile) -> Result<Vec<Profile>> {
    let mut profiles = state.profiles.lock().await;
    profiles.upsert(profile)?;
    Ok(profiles.list().to_vec())
}

/// Exclui o perfil; as conexões que o usavam ficam sem perfil.
#[tauri::command]
pub async fn delete_profile(state: tauri::State<'_, AppState>, id: Uuid) -> Result<Vec<Profile>> {
    let mut store = state.store.lock().await;
    let mut profiles = state.profiles.lock().await;
    let conns: Vec<_> = store
        .list()
        .iter()
        .cloned()
        .map(|mut c| {
            if c.profile_id == Some(id) {
                c.profile_id = None;
            }
            c
        })
        .collect();
    store.set_all(conns)?;
    profiles.remove(id)?;
    Ok(profiles.list().to_vec())
}
