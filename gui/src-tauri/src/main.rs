// esconde o console no Windows em release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod entity_cmd;
mod connwait;
mod objects; // objects
mod edit; // grid-edit
mod export;
mod vault;
mod applog;
mod search;
// editor
mod completion;
mod history;
mod scripts;
mod explain;
mod tunnel;
mod profiles;
mod update;
mod transfer;
mod titlebar;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use dbviwear_core::dbeaver;
use dbviwear_core::driver::{CancelHandle, DriverInfo, DriverRegistry, Session};
use dbviwear_core::model::{ConnectionConfig, DbObject, DriverKind, ObjectPath, QueryResult};
use dbviwear_core::profile::{self, ProfileStore};
use dbviwear_core::sql::{self, Statement};
use dbviwear_core::store::ConnectionStore;
use dbviwear_core::{Error, Result};
use serde::Serialize;
use tokio::sync::Mutex;
use uuid::Uuid;

/// Sessão aberta: o lock é por conexão, para uma consulta lenta não travar as outras.
struct Open {
    session: Arc<Mutex<Box<dyn Session>>>,
    cancel: Option<Arc<dyn CancelHandle>>,
    version: String,
    /// túnel SSH: vive enquanto a sessão viver
    _tunnel: Option<tunnel::Tunnel>,
    /// segunda sessão, só para abrir código (DDL): abre no primeiro uso, para o código de
    /// uma procedure não esperar a consulta que está rodando na principal
    side: Side,
}

type Side = Arc<Mutex<Option<(Box<dyn Session>, Option<tunnel::Tunnel>)>>>;

struct AppState {
    store: Mutex<ConnectionStore>,
    /// perfis (cor + política); lock sempre depois do `store`
    profiles: Mutex<ProfileStore>,
    registry: DriverRegistry,
    sessions: Mutex<HashMap<Uuid, Open>>,
}

impl AppState {
    /// Recusa instrução que altera dados quando o perfil da conexão está bloqueado.
    pub(crate) async fn policy_guard(&self, id: Uuid, sql_text: &str) -> Result<()> {
        let Ok(cfg) = self.store.lock().await.get(id).cloned() else { return Ok(()) };
        let policy = self.profiles.lock().await.policy_of(&cfg);
        profile::guard(policy, sql_text, Some(cfg.driver))
    }

    /// Como [`Self::policy_guard`] (o perfil Bloquear recusa) e, para texto que altera
    /// dados ainda não confirmado pela tela, devolve o erro [`CONFIRM_WRITE`]: no perfil
    /// "Pedir confirmação" e, com `always`, em qualquer perfil. `always` vale para os
    /// pedaços que deveriam só ler (WHERE da aba de dados e do Exportar/Copiar): um
    /// `setval(...)` ali não pode rodar sozinho ao digitar, abrir o diálogo ou restaurar
    /// a sessão (N2, N3, N14).
    pub(crate) async fn policy_confirm(&self, id: Uuid, sql_text: &str, confirmed: bool, always: bool) -> Result<()> {
        let Ok(cfg) = self.store.lock().await.get(id).cloned() else { return Ok(()) };
        let (policy, name) = {
            let p = self.profiles.lock().await;
            (p.policy_of(&cfg), cfg.profile_id.and_then(|i| p.get(i)).map(|p| p.name.clone()).unwrap_or_default())
        };
        profile::guard(policy, sql_text, Some(cfg.driver))?;
        if !confirmed && (always || policy == profile::EditPolicy::Confirm) && !profile::read_only_stmt(sql_text, Some(cfg.driver)) {
            return Err(Error::Database(format!("{CONFIRM_WRITE}{name}")));
        }
        Ok(())
    }

    pub(crate) async fn session(&self, id: Uuid) -> Result<Arc<Mutex<Box<dyn Session>>>> {
        self.sessions
            .lock()
            .await
            .get(&id)
            .map(|o| o.session.clone())
            .ok_or_else(|| Error::NotConnected(id.to_string()))
    }

    /// Senha: a digitada agora, senão a do cofre; sem nenhuma, pede ao usuário.
    async fn open_session(
        &self,
        cfg: &ConnectionConfig,
        typed: Option<String>,
        ssh: &tunnel::SshInput,
    ) -> Result<(Box<dyn Session>, Option<tunnel::Tunnel>)> {
        let password = match typed {
            Some(p) => Some(p),
            None if cfg.needs_password() => Some(vault::get(cfg.id)?.ok_or(Error::PasswordRequired)?),
            None => None,
        };
        let driver = self.registry.get(cfg.driver)?;
        let Some(ssh_cfg) = &cfg.ssh else {
            return Ok((driver.connect(cfg, password.as_deref()).await?, None));
        };
        // túnel SSH: senha SSH digitada agora, senão a do cofre
        let (secret, from_vault) = match &ssh.password {
            Some(p) => (Some(p.clone()), false),
            None => (tunnel::stored_secret(cfg.id).ok().flatten(), true),
        };
        let kh = tunnel::default_known_hosts()?;
        let port = tunnel::remote_port(cfg)?;
        let tun = tunnel::open(ssh_cfg, &cfg.host, port, secret.as_deref(), from_vault, ssh.trust.as_deref(), &kh).await?;
        match driver.connect(&tunnel::local_cfg(cfg, &tun), password.as_deref()).await {
            Ok(s) => Ok((s, Some(tun))),
            // o servidor SSH não alcança o banco
            Err(e) => Err(match tun.forward_error() {
                Some(d) => Error::Unreachable { target: format!("{} (via SSH)", tun.remote), detail: d },
                None => e,
            }),
        }
    }
}

/// Prefixo do erro "confirme antes" (ver [`AppState::policy_confirm`]): o texto é
/// `CONFIRM_WRITE|<nome do perfil, vazio sem perfil>` (gui/src/api.ts `isConfirmWrite`). A tela pergunta e repete o
/// pedido com `confirmed: true` (execute da aba de dados, transfer_*, export_result).
pub(crate) const CONFIRM_WRITE: &str = "CONFIRM_WRITE|";

#[derive(Serialize)]
struct ConnectInfo {
    version: String,
}

#[tauri::command]
fn list_drivers(state: tauri::State<'_, AppState>) -> Vec<DriverInfo> {
    state.registry.catalog()
}

/// Famílias de fonte instaladas no sistema (fontconfig), para Configurações > Aparência.
/// Sem fc-list (Windows/macOS), lista vazia: a tela mostra só as sugeridas.
#[tauri::command]
async fn system_fonts() -> Vec<String> {
    let out = tauri::async_runtime::spawn_blocking(|| std::process::Command::new("fc-list").args([":", "family"]).output()).await;
    let Ok(Ok(out)) = out else { return Vec::new() };
    let mut v: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        // "Família,Nome localizado": fica o primeiro nome
        .filter_map(|l| l.split(',').next().map(|s| s.trim().replace('\\', "")))
        .filter(|s| !s.is_empty() && !s.starts_with('.'))
        .collect();
    v.sort_by_key(|s| s.to_lowercase());
    v.dedup();
    v
}

#[tauri::command]
async fn list_connections(state: tauri::State<'_, AppState>) -> Result<Vec<ConnectionConfig>> {
    Ok(state.store.lock().await.list().to_vec())
}

#[derive(Serialize)]
struct ParsedUrl {
    cfg: ConnectionConfig,
    password: Option<String>,
}

#[tauri::command]
fn parse_url(url: String) -> Result<ParsedUrl> {
    let (cfg, password) = ConnectionConfig::from_url(&url)?;
    Ok(ParsedUrl { cfg, password })
}

/// `password`: `Some` grava no cofre, `None` mantém a atual.
/// A senha sempre fica guardada (conexão automática).
#[tauri::command]
async fn save_connection(
    state: tauri::State<'_, AppState>,
    meta: tauri::State<'_, completion::CompletionCache>,
    mut cfg: ConnectionConfig,
    password: Option<String>,
    ssh_password: Option<String>,
) -> Result<()> {
    cfg.save_password = true;
    if let Some(p) = password.filter(|p| !p.is_empty()) {
        vault::set(cfg.id, &p)?;
    }
    // senha SSH / passphrase da chave
    if cfg.ssh.is_none() {
        tunnel::delete_secret(cfg.id)?;
    } else if let Some(p) = ssh_password.filter(|p| !p.is_empty()) {
        tunnel::save_secret(cfg.id, &p)?;
    }
    let mut store = state.store.lock().await;
    // outro servidor/banco/usuário: os nomes guardados para o autocompletar são de outro lugar (B9)
    if let Ok(old) = store.get(cfg.id)
        && (old.driver != cfg.driver || old.host != cfg.host || old.port != cfg.port || old.database != cfg.database || old.user != cfg.user)
    {
        completion::forget_connection(&meta, cfg.id);
    }
    store.upsert(cfg)
}

/// Importa as conexões do DBeaver (sem usuários/senhas, que lá ficam cifrados).
#[tauri::command]
async fn import_dbeaver(state: tauri::State<'_, AppState>) -> Result<dbeaver::ImportReport> {
    let files = dbeaver::default_files();
    if files.is_empty() {
        return Err(Error::Database("nenhum data-sources.json do DBeaver encontrado".into()));
    }
    let mut store = state.store.lock().await;
    let profiles = state.profiles.lock().await.list().to_vec();
    let mut total = dbeaver::ImportReport::default();
    let avail: Vec<DriverKind> = state.registry.catalog().into_iter().filter(|d| d.available).map(|d| d.kind).collect();
    for f in files {
        // N9: arquivo ruim (JSON quebrado, sem permissão) não derruba os outros
        let (conns, rep) = match dbeaver::import_file(&f, store.list(), &profiles) {
            Ok(r) => r,
            Err(e) => {
                total.skipped.push((f.display().to_string(), format!("arquivo ignorado: {e}")));
                continue;
            }
        };
        total.skipped.extend(rep.skipped);
        for c in conns {
            // banco sem driver no RustQL (Oracle, Db2 LUW...): vai para Ignoradas, não vira conexão que só falha ao conectar
            if !avail.contains(&c.driver) {
                total.skipped.push((c.name.clone(), format!("driver {} ainda não disponível no RustQL", c.driver.label())));
                continue;
            }
            total.added.push(c.name.clone());
            store.upsert(c)?;
        }
    }
    Ok(total)
}

#[tauri::command]
async fn delete_connection(
    state: tauri::State<'_, AppState>,
    meta: tauri::State<'_, completion::CompletionCache>,
    id: Uuid,
) -> Result<()> {
    disconnect(state.clone(), id).await?;
    vault::delete(id)?;
    tunnel::delete_secret(id)?;
    completion::forget_connection(&meta, id);
    state.store.lock().await.remove(id)
}

/// Conecta com a configuração do formulário, sem salvar nada.
#[tauri::command]
async fn test_connection(
    state: tauri::State<'_, AppState>,
    cfg: ConnectionConfig,
    password: Option<String>,
    ssh_password: Option<String>,
    trust_host: Option<String>,
) -> Result<ConnectInfo> {
    let ssh = tunnel::SshInput { password: ssh_password, trust: trust_host };
    let (mut s, _tunnel) = state.open_session(&cfg, password, &ssh).await?;
    let version = s.server_version().await;
    s.close().await.ok();
    Ok(ConnectInfo { version: version? })
}

#[tauri::command]
async fn connect(
    state: tauri::State<'_, AppState>,
    id: Uuid,
    password: Option<String>,
    remember: Option<bool>,
    ssh_password: Option<String>,
    trust_host: Option<String>,
) -> Result<ConnectInfo> {
    let mut cfg = state.store.lock().await.get(id)?.clone();
    let ssh = tunnel::SshInput { password: ssh_password.clone(), trust: trust_host };
    let t0 = Instant::now();
    let target = match cfg.port.or(cfg.driver.default_port()) {
        Some(p) => format!("{}:{p}", cfg.host),
        None => cfg.host.clone(),
    };
    // nenhum driver pode deixar o "conectando" pendurado
    let opened = match tokio::time::timeout(std::time::Duration::from_secs(30), state.open_session(&cfg, password.clone(), &ssh)).await {
        Ok(r) => r.map_err(|e| unreachable(e, &target)),
        Err(_) => Err(Error::Unreachable { target: target.clone(), detail: "sem resposta em 30 s".into() }),
    };
    if !matches!(opened, Err(Error::PasswordRequired)) {
        applog::result(&format!("connect {:?} {}", cfg.driver, cfg.host), t0, &opened, |_| 1);
    }
    let (mut s, tun) = opened?;
    let version = s.server_version().await.unwrap_or_default();
    applog::line(&format!("connect versão: {version}"));
    // senha digitada que funcionou fica guardada (só não guarda se pedirem explicitamente)
    if remember != Some(false) && (password.is_some() || ssh_password.is_some()) {
        if let Some(p) = &password {
            vault::set(id, p)?;
        }
        if let Some(p) = &ssh_password {
            tunnel::save_secret(id, p)?;
        }
        if !cfg.save_password {
            cfg.save_password = true;
            state.store.lock().await.upsert(cfg)?;
        }
    }
    let open = Open {
        cancel: s.cancel_handle(),
        session: Arc::new(Mutex::new(s)),
        version: version.clone(),
        _tunnel: tun,
        side: Arc::default(),
    };
    if let Some(old) = state.sessions.lock().await.insert(id, open) {
        old.session.lock().await.close().await.ok();
        close_side(&old.side).await;
    }
    Ok(ConnectInfo { version })
}

/// Erros de rede dos drivers (PG, MySQL, ...) viram `Unreachable`, para o
/// aviso de "verifique a VPN/rede".
fn unreachable(e: Error, target: &str) -> Error {
    if matches!(e, Error::Unreachable { .. } | Error::PasswordRequired) {
        return e;
    }
    if net_error(&e.to_string()) {
        Error::Unreachable { target: target.to_string(), detail: e.to_string() }
    } else {
        e
    }
}

/// Mensagem de erro de rede (servidor fora, VPN caída, conexão fechada).
fn net_error(msg: &str) -> bool {
    let s = msg.to_lowercase();
    const NET: [&str; 13] = [
        "timed out", "tempo esgotado", "no route to host", "network is unreachable", "connection refused",
        "failed to lookup", "name or service not known", "temporary failure in name resolution",
        "os error 110", "os error 111", "os error 113", "os error 101", "host is unreachable",
    ];
    NET.iter().any(|n| s.contains(n)) || s.contains("broken pipe") || s.contains("connection reset")
}

#[tauri::command]
async fn disconnect(state: tauri::State<'_, AppState>, id: Uuid) -> Result<()> {
    let Some(open) = state.sessions.lock().await.remove(&id) else { return Ok(()) };
    // se houver consulta rodando, cancela antes de pegar o lock
    if let Some(c) = &open.cancel {
        c.cancel().await.ok();
    }
    close_side(&open.side).await;
    open.session.lock().await.close().await
}

/// DDL pela sessão separada. `None` quando ela não abre ou caiu (aí vai pela principal).
async fn ddl_side(state: &AppState, id: Uuid, path: &ObjectPath) -> Option<Result<String>> {
    let side = state.sessions.lock().await.get(&id)?.side.clone();
    let mut slot = side.lock().await;
    if slot.is_none() {
        let cfg = state.store.lock().await.get(id).ok()?.clone();
        let ssh = tunnel::SshInput { password: None, trust: None };
        match tokio::time::timeout(std::time::Duration::from_secs(30), state.open_session(&cfg, None, &ssh)).await {
            Ok(Ok(s)) => {
                applog::line("ddl: sessão separada aberta");
                *slot = Some(s);
            }
            Ok(Err(e)) => {
                applog::line(&format!("ddl: sessão separada não abriu ({e}); usando a principal"));
                return None;
            }
            Err(_) => {
                applog::line("ddl: sessão separada sem resposta em 30 s; usando a principal");
                return None;
            }
        }
    }
    let (s, _) = slot.as_mut()?;
    let r = s.ddl(path).await;
    // conexão caiu: descarta a separada e tenta pela principal
    if let Err(e) = &r
        && (matches!(e, Error::Unreachable { .. }) || net_error(&e.to_string()))
    {
        if let Some((mut s, _)) = slot.take() {
            s.close().await.ok();
        }
        return None;
    }
    Some(r)
}

async fn close_side(side: &Side) {
    if let Some((mut s, _)) = side.lock().await.take() {
        s.close().await.ok();
    }
}

#[tauri::command]
async fn connected(state: tauri::State<'_, AppState>) -> Result<HashMap<Uuid, String>> {
    Ok(state.sessions.lock().await.iter().map(|(k, v)| (*k, v.version.clone())).collect())
}

#[tauri::command]
async fn children(state: tauri::State<'_, AppState>, id: Uuid, path: ObjectPath) -> Result<Vec<DbObject>> {
    // árvore não pode ficar em "..." para sempre: resposta travada vira erro visível
    let work = async {
        if path.is_empty() {
            return entity_cmd::root(&state, id).await; // aplica o filtro de schemas
        }
        let s = state.session(id).await?;
        let mut s = connwait::lock(id, &s).await;
        s.children(&path).await
    };
    let t0 = Instant::now();
    let r = match tokio::time::timeout(std::time::Duration::from_secs(60), work).await {
        Ok(r) => r,
        Err(_) => {
            // a resposta foi abandonada no meio: o protocolo da sessão ficou dessincronizado
            if let Some(open) = state.sessions.lock().await.remove(&id)
                && let Some(c) = &open.cancel { c.cancel().await.ok(); }
            Err(Error::Database("o servidor não respondeu em 60 s ao listar os objetos; a conexão foi fechada, conecte de novo".into()))
        }
    };
    applog::result(&format!("children {path:?}"), t0, &r, |v| v.len());
    r
}

#[tauri::command]
async fn ddl(state: tauri::State<'_, AppState>, id: Uuid, path: ObjectPath) -> Result<String> {
    let r = match ddl_side(&state, id, &path).await {
        Some(r) => r,
        // sem a sessão separada (senha não guardada, falha ao abrir): usa a principal
        None => {
            let s = state.session(id).await?;
            let mut s = connwait::lock(id, &s).await;
            s.ddl(&path).await
        }
    };
    match &r {
        Ok(d) => applog::line(&format!("ddl {path:?} ok {} caracteres", d.len())),
        Err(e) => applog::line(&format!("ddl {path:?}: {e}")),
    }
    r
}

#[tauri::command]
#[allow(clippy::too_many_arguments)] // parâmetros do comando Tauri (vêm da tela)
async fn execute(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    history: tauri::State<'_, history::History>,
    id: Uuid,
    sql: String,
    fetch_size: Option<usize>,
    // aba de dados: WHERE / ORDER BY digitados; cada um tem de ser um pedaço só
    // (`1=1; drop table x` não pode virar outra instrução)
    fragments: Option<Vec<String>>,
    // aba de dados: o usuário já confirmou a escrita que o WHERE/ORDER BY faz (N2)
    confirmed: Option<bool>,
) -> Result<QueryResult> {
    match fragments.filter(|f| !f.is_empty()) {
        Some(f) => {
            let driver = state.store.lock().await.get(id)?.driver;
            if f.iter().any(|x| !sql::is_single_fragment(x, Some(driver))) {
                return Err(dbviwear_core::Error::Database("WHERE / ORDER BY aceitam só um pedaço da consulta: tire o ; (outra instrução não roda aqui)".into()));
            }
            // filtro que grava (`id = (select setval(...))`) não roda sem perguntar, em
            // perfil nenhum: nem ao digitar, nem ao restaurar a sessão (N2, N14)
            state.policy_confirm(id, &sql, confirmed == Some(true), true).await?;
        }
        // editor: a tela já perguntou no perfil "Pedir confirmação"
        None => state.policy_guard(id, &sql).await?,
    }
    let sess = state.session(id).await?;
    let mut s = connwait::lock(id, &sess).await;
    let t0 = Instant::now();
    let mut res = s.execute(&sql, fetch_size).await;
    if let Some(c) = res.as_ref().ok().and_then(|r| r.cursor) {
        close_idle_cursor(&state, id, sess.clone(), c).await;
    }
    // a conexão caiu (VPN, servidor, tempo limite do banco): fecha a sessão e avisa a
    // tela, que descarrega os dados; só volta quando o usuário clicar em Conectar
    if res.as_ref().err().is_some_and(|e| e.is_connection_lost()) {
        drop(s);
        if let Some(open) = state.sessions.lock().await.remove(&id) {
            open.session.lock().await.close().await.ok();
        }
        applog::line("execute: conexão caiu; sessão fechada (reconecta só pelo botão Conectar)");
        {
            use tauri::Emitter;
            let _ = app.emit("conn-lost", id.to_string());
        }
        let msg = res.as_ref().err().map(|e| e.to_string()).unwrap_or_default();
        res = Err(Error::Database(format!("a conexão caiu: {msg}")));
    }
    let ms = t0.elapsed().as_millis() as u64;
    // histórico de consultas (editor)
    let name = state.store.lock().await.get(id).map(|c| c.name.clone()).unwrap_or_default();
    history.record(id, name, &sql, ms, &res);
    // só o tamanho do resultado; o SQL fica no histórico
    applog::result("execute", t0, &res, |q| q.rows.len());
    let mut r = res?;
    r.elapsed_ms = ms;
    Ok(r)
}

/// (BT4) "Contar linhas" do grid: COUNT(*) em volta da consulta e, se o banco recusar
/// o embrulho, conta lendo o resultado (`Session::count`). Mesmo guarda do perfil do
/// `execute` (a tela já pediu a confirmação); a consulta em si só roda para contar se
/// for de leitura.
#[tauri::command]
async fn count_rows(app: tauri::AppHandle, state: tauri::State<'_, AppState>, id: Uuid, sql: String) -> Result<u64> {
    let driver = state.store.lock().await.get(id)?.driver;
    state.policy_guard(id, &sql).await?;
    let scan = profile::read_only_stmt(&sql, Some(driver));
    let sess = state.session(id).await?;
    let mut s = connwait::lock(id, &sess).await;
    let t0 = Instant::now();
    let res = s.count(&sql, scan).await;
    if res.as_ref().err().is_some_and(|e| e.is_connection_lost()) {
        drop(s);
        if let Some(open) = state.sessions.lock().await.remove(&id) {
            open.session.lock().await.close().await.ok();
        }
        applog::line("count_rows: conexão caiu; sessão fechada (reconecta só pelo botão Conectar)");
        {
            use tauri::Emitter;
            let _ = app.emit("conn-lost", id.to_string());
        }
        let msg = res.as_ref().err().map(|e| e.to_string()).unwrap_or_default();
        return Err(Error::Database(format!("a conexão caiu: {msg}")));
    }
    applog::result("count_rows", t0, &res, |n| *n as usize);
    res
}

/// Cursor sem "buscar mais" por um tempo: fecha no servidor. No PostgreSQL ele segura
/// uma transação aberta ("idle in transaction": o AccessShareLock trava ALTER TABLE de
/// outra sessão, e as leituras que chegam depois ficam na fila atrás do ALTER), então
/// fecha em [`PG_CURSOR_IDLE_SECS`];
/// nos outros (paginação sem estado, cursor de API do SQL Server, Db2 for i sem
/// transação) em 60 s. Se o usuário rolar depois, a tela refaz a consulta.
async fn close_idle_cursor(state: &AppState, id: Uuid, sess: std::sync::Arc<tokio::sync::Mutex<Box<dyn Session>>>, cursor: u64) {
    let pg = state.store.lock().await.get(id).is_ok_and(|c| c.driver == dbviwear_core::model::DriverKind::Postgres);
    let idle = std::time::Duration::from_secs(if pg { PG_CURSOR_IDLE_SECS } else { 60 });
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(idle).await;
        let _ = sess.lock().await.close_cursor(cursor).await;
    });
}

/// Ver `close_idle_cursor` (M10). Rolando a grade, cada página chega bem antes disso
/// (e ganha um cursor novo, com prazo novo); parado lendo, o lock some em 3 s e a
/// próxima página refaz a consulta. Qualquer outro pedido na conexão já fecha o cursor
/// antes (`release` no driver). Menor que os 30 s do `IDLE_GUARD` (drivers/src/postgres.rs).
const PG_CURSOR_IDLE_SECS: u64 = 3;

/// "Buscar mais": continua o cursor deixado aberto pelo `execute` (sem refazer a
/// consulta). `None` = cursor já fechado; a tela refaz a consulta com limite maior.
#[tauri::command]
async fn fetch_more(
    app: tauri::AppHandle,
    state: tauri::State<'_, AppState>,
    id: Uuid,
    cursor: u64,
    n: usize,
) -> Result<Option<QueryResult>> {
    let sess = state.session(id).await?;
    let mut s = connwait::lock(id, &sess).await;
    let t0 = Instant::now();
    let res = s.fetch_more(cursor, n).await;
    if let Some(c) = res.as_ref().ok().and_then(|r| r.as_ref()).and_then(|r| r.cursor) {
        close_idle_cursor(&state, id, sess.clone(), c).await;
    }
    if res.as_ref().err().is_some_and(|e| e.is_connection_lost()) {
        drop(s);
        if let Some(open) = state.sessions.lock().await.remove(&id) {
            open.session.lock().await.close().await.ok();
        }
        applog::line("fetch_more: conexão caiu; sessão fechada (reconecta só pelo botão Conectar)");
        {
            use tauri::Emitter;
            let _ = app.emit("conn-lost", id.to_string());
        }
        let msg = res.as_ref().err().map(|e| e.to_string()).unwrap_or_default();
        return Err(Error::Database(format!("a conexão caiu: {msg}")));
    }
    applog::result("fetch_more", t0, &res, |q| q.as_ref().map_or(0, |q| q.rows.len()));
    let mut r = res?;
    if let Some(r) = r.as_mut() {
        r.elapsed_ms = t0.elapsed().as_millis() as u64;
    }
    Ok(r)
}

#[tauri::command]
async fn cancel(state: tauri::State<'_, AppState>, id: Uuid) -> Result<()> {
    let c = state.sessions.lock().await.get(&id).and_then(|o| o.cancel.clone());
    match c {
        Some(c) => c.cancel().await,
        None => Ok(()),
    }
}

/// Transação aberta pelo usuário nesta conexão? Fechar a última aba dela ou desconectar
/// pergunta Commit / Rollback. `None`: não conectada, ocupada (consulta rodando) ou o
/// driver não sabe dizer; aí a tela não pergunta.
#[tauri::command]
async fn tx_pending(state: tauri::State<'_, AppState>, id: Uuid) -> Result<Option<bool>> {
    let Ok(sess) = state.session(id).await else { return Ok(None) };
    let Ok(mut s) = sess.try_lock() else { return Ok(None) };
    Ok(s.in_transaction().await.unwrap_or(None))
}

/// COMMIT (`commit`) ou ROLLBACK da transação aberta pelo usuário (ver `tx_pending`).
#[tauri::command]
async fn tx_finish(state: tauri::State<'_, AppState>, id: Uuid, commit: bool) -> Result<()> {
    let driver = state.store.lock().await.get(id)?.driver;
    let Some(q) = dbviwear_core::edit::end_user_tx(driver, commit) else {
        return Err(Error::Database("este banco não tem transação aberta pelo editor".into()));
    };
    let sess = state.session(id).await?;
    let mut s = sess.lock().await;
    let t0 = Instant::now();
    let r = s.execute(q, None).await.map(|_| ());
    applog::result(q, t0, &r, |_| 1);
    r
}

#[tauri::command]
fn split_sql(script: String, driver: Option<dbviwear_core::model::DriverKind>) -> Vec<Statement> {
    // como no editor: também separa por linha em branco e por SELECT/UPDATE... sem `;`
    // `driver` (opcional): regras do dialeto (GO, DELIMITER, `\` do MySQL, [ ]...)
    // `GO n` (SQL Server): o lote aparece n vezes
    sql::split_script(&script, driver)
}

/// `${var}` e `:param` de todas as instruções de uma vez, sem repetição, na ordem
/// (um script de milhares de instruções não faz milhares de chamadas).
#[tauri::command]
fn sql_placeholders(sqls: Vec<String>) -> (Vec<String>, Vec<String>) {
    let (mut vars, mut params): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for s in &sqls {
        for n in sql::variables(s) {
            if !vars.contains(&n) {
                vars.push(n);
            }
        }
        for n in sql::params(s) {
            if !params.contains(&n) {
                params.push(n);
            }
        }
    }
    (vars, params)
}

#[tauri::command]
fn sql_read_only(sqls: Vec<String>, driver: Option<dbviwear_core::model::DriverKind>) -> bool {
    // mesma regra do bloqueio do perfil (backend): usada no "Confirmar" de Produção
    sqls.iter().all(|s| profile::read_only_stmt(s, driver))
}

#[tauri::command]
fn statement_at(script: String, offset: usize, driver: Option<dbviwear_core::model::DriverKind>) -> Option<Statement> {
    sql::statement_at(&script, offset, driver)
}

fn main() {
    // TLS do atualizador (reqwest) e do SQL Server: um só provedor (aws-lc) para o processo todo
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let store = ConnectionStore::open(ConnectionStore::default_path())
        .expect("não foi possível ler as conexões salvas");
    let profiles = ProfileStore::open(ProfileStore::default_path()).expect("não foi possível ler os perfis");

    let mut registry = DriverRegistry::default();
    dbviwear_drivers::register_all(&mut registry);

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(AppState { store: Mutex::new(store), profiles: Mutex::new(profiles), registry, sessions: Mutex::new(HashMap::new()) })
        .manage(history::History::default())
        .manage(completion::CompletionCache::default())
        .manage(scripts::Scripts::default())
        .manage(update::Updater::new())
        .manage(transfer::Transfers::default())
        .setup(|app| {
            titlebar::create_main(app)?;
            update::start(app.handle().clone());
            connwait::init(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            titlebar::window_buttons, titlebar::set_system_titlebar, titlebar::restart_app,
            count_rows,
            profiles::profiles_init, profiles::save_profile, profiles::delete_profile,
            search::search_objects,
            search::find_table,
            transfer::transfer_plan,
            transfer::transfer_check_filter,
            transfer::transfer_script,
            transfer::transfer_run,
            transfer::transfer_cancel,
            history::history_list, history::history_clear, completion::completion_names, completion::completion_columns,
            scripts::script_open, scripts::script_save, scripts::scripts_list, scripts::scripts_search, scripts::scripts_read, scripts::scripts_write,
            scripts::scripts_rename, scripts::scripts_delete, scripts::scripts_open_dir, scripts::sql_variables, scripts::sql_substitute,
            scripts::sql_params, scripts::sql_bind_params, scripts::templates_load, scripts::templates_save, explain::explain_plan,
            list_drivers,
            system_fonts,
            list_connections,
            parse_url,
            save_connection,
            import_dbeaver,
            delete_connection,
            test_connection,
            connect,
            disconnect,
            connected,
            children,
            entity_cmd::object_entity,
            objects::ddl_types, objects::ddl_script, objects::ddl_apply,
            ddl,
            execute,
            fetch_more,
            cancel,
            tx_pending,
            tx_finish,
            split_sql,
            sql_placeholders,
            sql_read_only,
            statement_at,
            export::export_result,
            edit::edit_script, edit::apply_changes, edit::edit_lookup,
            update::update_status, update::update_check, update::update_download,
            update::update_install, update::update_open_page, update::update_open_repo,
            update::update_changelog,
        ])
        .run(tauri::generate_context!())
        .expect("erro ao iniciar o dbviwear");
}
