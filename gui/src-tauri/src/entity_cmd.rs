//! Editor de entidade e filtro de schemas do navegador.

use dbviwear_core::Result;
use dbviwear_core::entity::{Entity, SchemaFilter};
use dbviwear_core::model::{DbObject, ObjectPath};
use uuid::Uuid;

use crate::AppState;

/// Estrutura de uma tabela/view (aba de entidade).
#[tauri::command]
pub async fn object_entity(state: tauri::State<'_, AppState>, conn_id: Uuid, path: ObjectPath) -> Result<Entity> {
    let s = state.session(conn_id).await?;
    let mut s = crate::connwait::lock(conn_id, &s).await;
    s.entity(&path).await
}

/// Raiz do navegador com o filtro `schema_filter` da conexão salva; lido a
/// cada chamada para a mudança valer sem reconectar.
pub async fn root(state: &AppState, id: Uuid) -> Result<Vec<DbObject>> {
    let filter = state
        .store
        .lock()
        .await
        .get(id)
        .ok()
        .and_then(|c| c.properties.get(SchemaFilter::PROPERTY).map(|f| SchemaFilter::parse(f)))
        .unwrap_or_default();
    let s = state.session(id).await?;
    let mut s = crate::connwait::lock(id, &s).await;
    s.root(&filter).await
}
