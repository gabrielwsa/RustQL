//! Criar / renomear / excluir objetos: gera o script (core::ddlgen) para a
//! GUI mostrar antes de executar. A execução usa o comando `execute`.

use dbviwear_core::Result;
use dbviwear_core::ddlgen::{self, Ddl, DdlOp, TypeInfo};
use dbviwear_core::model::DriverKind;
use uuid::Uuid;

use crate::AppState;

/// Tipos oferecidos no diálogo para o banco.
#[tauri::command]
pub fn ddl_types(driver: DriverKind) -> Result<Vec<TypeInfo>> {
    Ok(ddlgen::types(ddlgen::Dialect::of(driver)?))
}

/// Instruções da operação (sem `;`), no dialeto e nomenclatura da conexão.
#[tauri::command]
pub async fn ddl_script(state: tauri::State<'_, AppState>, conn_id: Uuid, op: DdlOp) -> Result<Vec<String>> {
    let cfg = state.store.lock().await.get(conn_id)?.clone();
    Ddl::for_conn(&cfg)?.script(&op)
}
