//! Espera pela sessão ocupada (R6). Cada conexão tem UMA sessão atrás de um mutex: com uma
//! consulta longa no editor, a aba de dados, a árvore e o DDL esperam a vez sem nada na tela.
//! Quem pega a sessão por aqui avisa a tela (evento `conn-wait`: [id, quantos esperam]), que
//! mostra "aguardando" na barra de status enquanto houver alguém na fila.
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use dbviwear_core::driver::Session;
use tokio::sync::{Mutex, MutexGuard};
use uuid::Uuid;

static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
static WAITERS: OnceLock<StdMutex<HashMap<Uuid, usize>>> = OnceLock::new();

pub fn init(app: tauri::AppHandle) {
    let _ = APP.set(app);
}

fn bump(id: Uuid, up: bool) {
    let n = {
        let mut m = WAITERS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        let e = m.entry(id).or_insert(0);
        if up {
            *e += 1;
        } else {
            *e = e.saturating_sub(1);
        }
        let n = *e;
        if n == 0 {
            m.remove(&id);
        }
        n
    };
    if let Some(app) = APP.get() {
        use tauri::Emitter;
        let _ = app.emit("conn-wait", (id.to_string(), n));
    }
}

/// Sai da fila também quando a espera é cancelada (tempo limite, comando abandonado).
struct Waiting(Uuid);

impl Drop for Waiting {
    fn drop(&mut self) {
        bump(self.0, false);
    }
}

/// Pega a sessão; se outra chamada estiver com ela, avisa a tela enquanto espera.
pub async fn lock(id: Uuid, m: &Arc<Mutex<Box<dyn Session>>>) -> MutexGuard<'_, Box<dyn Session>> {
    if let Ok(g) = m.try_lock() {
        return g;
    }
    bump(id, true);
    let _w = Waiting(id);
    m.lock().await
}
