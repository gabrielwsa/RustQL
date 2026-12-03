//! Edição de dados no grid: script das mudanças e gravação numa transação.

use std::time::Instant;

use dbviwear_core::edit::{self, ApplyReport, EditRequest, EditStatement};
use dbviwear_core::model::Value;
use dbviwear_core::{Error, Result};
use uuid::Uuid;

use crate::{AppState, applog};

/// UPDATE/INSERT/DELETE das mudanças pendentes (para ver, copiar e gravar).
#[tauri::command]
pub fn edit_script(req: EditRequest) -> Result<Vec<EditStatement>> {
    edit::statements(&req)
}

/// Primeira linha de uma consulta interna (resolver schema da tabela), fora do histórico.
#[tauri::command]
pub async fn edit_lookup(state: tauri::State<'_, AppState>, conn_id: Uuid, sql: String) -> Result<Vec<Value>> {
    let s = state.session(conn_id).await?;
    let mut s = s.lock().await;
    Ok(s.execute(&sql, Some(1)).await?.rows.into_iter().next().unwrap_or_default())
}

/// Grava tudo de uma vez na sessão aberta; recusa conexão somente leitura.
#[tauri::command]
pub async fn apply_changes(
    state: tauri::State<'_, AppState>,
    conn_id: Uuid,
    statements: Vec<EditStatement>,
    no_tx: Option<bool>,
) -> Result<ApplyReport> {
    let cfg = state.store.lock().await.get(conn_id)?.clone();
    if cfg.read_only {
        return Err(Error::Database("conexão somente leitura: alterações não permitidas".into()));
    }
    state.policy_guard(conn_id, "UPDATE x").await?;
    let s = state.session(conn_id).await?;
    let mut s = s.lock().await;
    let t0 = Instant::now();
    let r = edit::apply(s.as_mut(), cfg.driver, &statements, no_tx.unwrap_or(false)).await;
    applog::result("apply_changes", t0, &r, |x| x.applied);
    r
}
