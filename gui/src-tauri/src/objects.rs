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

/// Aplica o script do editor de colunas (B5): numa transação onde o DDL é
/// transacional (PG/SQLite/SQL Server), senão para no primeiro erro. O erro volta
/// em `ScriptRun::error` junto com quantas instruções ficaram valendo.
#[tauri::command]
pub async fn ddl_apply(state: tauri::State<'_, AppState>, conn_id: Uuid, stmts: Vec<String>) -> Result<ddlgen::ScriptRun> {
    let driver = state.store.lock().await.get(conn_id)?.driver;
    for st in &stmts {
        state.policy_guard(conn_id, st).await?;
    }
    let sess = state.session(conn_id).await?;
    let mut s = sess.lock().await;
    let r = ddlgen::run_script(s.as_mut(), driver, &stmts).await?;
    if let Some(e) = &r.error {
        crate::applog::line(&format!("ddl_apply: {e}"));
    }
    Ok(r)
}
