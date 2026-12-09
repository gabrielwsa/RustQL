//! Copiar tabela entre conexões: plano (tipos, script) e execução em lotes,
//! com progresso (evento "transfer-progress") e cancelamento.
//! Regras de tipos/valores/SQL em `core::transfer` (testadas lá).

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dbviwear_core::ddlgen::{Ddl, DdlOp, Dialect};
use dbviwear_core::edit::{self, EditTable};
use dbviwear_core::model::{DriverKind, ObjectPath};
use dbviwear_core::transfer::{self as tr, Cat, MapCol};
use dbviwear_core::{Error, Result};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::{AppState, applog};

/// Cópias em andamento: id do trabalho -> pedido de cancelamento.
#[derive(Default)]
pub struct Transfers(Mutex<HashMap<String, Arc<AtomicBool>>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// CREATE TABLE e copia
    Create,
    /// copia para uma tabela que já existe
    Append,
    /// apaga as linhas da tabela existente e copia
    Replace,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Target {
    pub conn_id: Uuid,
    pub schema: Option<String>,
    pub name: String,
    pub mode: Mode,
    /// Db2 for i: nome de sistema (até 10) ao criar
    #[serde(default)]
    pub system_name: Option<String>,
    /// o usuário aceitou copiar sem transação (tabela sem journal no IBM i)
    #[serde(default)]
    pub no_tx: bool,
}

/// Journal da tabela de destino (Db2 for i): sem journal não há transação.
#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Journal {
    /// banco com transação comum (PG, MySQL, SQLite)
    Na,
    Yes,
    No,
    /// não deu para consultar o catálogo
    Unknown,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    pub conn_id: Uuid,
    pub path: ObjectPath,
    /// condição extra (sem WHERE)
    #[serde(default)]
    pub filter: Option<String>,
    /// o usuário já confirmou o filtro que o perfil/classificador marcou como escrita
    /// (erro `CONFIRM_WRITE|...`, ver `AppState::policy_confirm`, N2/N3)
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Serialize)]
pub struct Plan {
    pub columns: Vec<MapCol>,
    /// chave usada para paginar a leitura (vazio = lê tudo de uma vez)
    pub order: Vec<String>,
    pub total: Option<u64>,
    pub warnings: Vec<String>,
    pub journal: Journal,
    /// a cópia apaga as linhas que já estão no destino (modo "apagar e copiar"): a
    /// confirmação da tela tem de dizer isso (N13)
    pub deletes: bool,
}

fn lit(s: &str) -> String {
    edit::literal(DriverKind::Db2i, &dbviwear_core::model::Value::Text(s.to_string()))
}

fn first_text(r: &dbviwear_core::model::QueryResult) -> Option<String> {
    r.rows.first().and_then(|r| r.first()).and_then(|v| match v {
        dbviwear_core::model::Value::Text(s) => Some(s.trim().to_string()),
        dbviwear_core::model::Value::Int(i) => Some(i.to_string()),
        _ => None,
    })
}

/// IBM i: a tabela existente tem journal? Ao criar: a biblioteca registra as tabelas
/// novas num journal sozinha (schema SQL com QSQJRN, ou área de dados QDFTJRN)?
async fn db2i_journal(s: &mut Box<dyn dbviwear_core::driver::Session>, schema: &str, table: &str, create: bool) -> Result<bool> {
    let lib = first_text(&s.execute(&format!("SELECT SYSTEM_SCHEMA_NAME FROM QSYS2.SYSSCHEMAS WHERE SCHEMA_NAME = {}", lit(schema)), Some(1)).await?)
        .ok_or_else(|| Error::Database(format!("biblioteca não encontrada: {schema}")))?;
    if create {
        let n = first_text(&s.execute(&format!(
            "SELECT COUNT(*) FROM TABLE(QSYS2.OBJECT_STATISTICS({}, '*JRN *DTAARA')) X WHERE OBJNAME IN ('QSQJRN', 'QDFTJRN')",
            lit(&lib)
        ), Some(1)).await?);
        return Ok(n.is_some_and(|n| n != "0"));
    }
    let file = first_text(&s.execute(&format!(
        "SELECT SYSTEM_TABLE_NAME FROM QSYS2.SYSTABLES WHERE TABLE_SCHEMA = {} AND TABLE_NAME = {}",
        lit(schema),
        lit(table)
    ), Some(1)).await?)
    .ok_or_else(|| Error::Database(format!("tabela não encontrada: {schema}.{table}")))?;
    let j = first_text(&s.execute(&format!(
        "SELECT JOURNALED FROM TABLE(QSYS2.OBJECT_STATISTICS({}, '*FILE', {})) X",
        lit(&lib),
        lit(&file)
    ), Some(1)).await?);
    Ok(j.is_some_and(|j| j.eq_ignore_ascii_case("YES")))
}

fn src_table(path: &ObjectPath) -> Result<EditTable> {
    match path.as_slice() {
        [f, t] if f == "tables" || f == "views" => Ok(EditTable { schema: None, name: t.clone() }),
        [s, f, t, ..] if f == "tables" || f == "views" => Ok(EditTable { schema: Some(s.clone()), name: t.clone() }),
        // SQL Server: [banco, schema, pasta, objeto] (N6); o banco entra em `src_ref`
        [_, s, f, t, ..] if f == "tables" || f == "views" => Ok(EditTable { schema: Some(s.clone()), name: t.clone() }),
        _ => Err(Error::Database("escolha uma tabela ou view".into())),
    }
}

/// Tabela de origem no SQL; no SQL Server com o banco na frente quando o caminho
/// traz o banco (`[banco].[schema].[tabela]`, N6/B13).
fn src_ref(cfg: &dbviwear_core::model::ConnectionConfig, path: &ObjectPath) -> Result<String> {
    let t = src_table(path)?;
    let r = edit::table_ref(cfg.driver, &t, system_naming(cfg));
    Ok(match path.as_slice() {
        [db, _, f, _, ..] if cfg.driver == DriverKind::MsSql && (f == "tables" || f == "views") => format!("[{}].{r}", db.replace(']', "]]")),
        _ => r,
    })
}

fn system_naming(cfg: &dbviwear_core::model::ConnectionConfig) -> bool {
    cfg.driver == DriverKind::Db2i && cfg.properties.get("naming").is_some_and(|n| n.eq_ignore_ascii_case("system"))
}

/// Confere o WHERE do diálogo (B9) sem executar nada: o diálogo só usa o filtro
/// (plano/COUNT, cópia, arquivo) depois de passar aqui.
#[tauri::command]
pub async fn transfer_check_filter(state: tauri::State<'_, AppState>, conn_id: Uuid, filter: Option<String>) -> Result<()> {
    let driver = state.store.lock().await.get(conn_id)?.driver;
    tr::check_filter(driver, filter.as_deref()).map(|_| ())
}

/// Colunas da origem com o tipo sugerido no destino; no modo adicionar,
/// casa pelo nome (sem diferenciar maiúsculas) com as colunas da tabela existente.
#[tauri::command]
pub async fn transfer_plan(state: tauri::State<'_, AppState>, source: Source, target: Target) -> Result<Plan> {
    let (src_cfg, dst_cfg) = {
        let st = state.store.lock().await;
        (st.get(source.conn_id)?.clone(), st.get(target.conn_id)?.clone())
    };
    let dialect = Dialect::of(dst_cfg.driver)?;
    // B9: o WHERE é um pedaço só, antes de qualquer consulta (o COUNT abaixo)
    let filter = tr::check_filter(src_cfg.driver, source.filter.as_deref())?;
    let ent = state.session(source.conn_id).await?.lock().await.entity(&source.path).await?;
    let mut warnings = Vec::new();

    let existing = if target.mode == Mode::Create {
        None
    } else {
        let mut p: ObjectPath = target.schema.iter().cloned().collect();
        p.push("tables".into());
        p.push(target.name.clone());
        Some(state.session(target.conn_id).await?.lock().await.entity(&p).await?)
    };

    let columns: Vec<MapCol> = ent
        .columns
        .iter()
        .map(|c| {
            let dst_type = tr::suggest_type(src_cfg.driver, dialect, &c.data_type);
            let (dst_name, skip) = match &existing {
                Some(e) => match e.columns.iter().find(|d| d.name.eq_ignore_ascii_case(&c.name)) {
                    Some(d) => (d.name.clone(), false),
                    None => (String::new(), true),
                },
                None => (c.name.clone(), false),
            };
            MapCol { src_name: c.name.clone(), src_type: c.data_type.clone(), dst_name, dst_type, nullable: c.nullable, pk: c.pk, skip }
        })
        .collect();
    if let Some(e) = &existing {
        let missing: Vec<&str> = columns.iter().filter(|c| c.skip).map(|c| c.src_name.as_str()).collect();
        if !missing.is_empty() {
            warnings.push(format!("colunas sem correspondente no destino (ficam de fora): {}", missing.join(", ")));
        }
        if !columns.iter().any(|c| !c.skip) {
            return Err(Error::Database(format!("nenhuma coluna de {} existe em {}", ent.name, e.name)));
        }
    }
    let used_types: Vec<&str> = ent.columns.iter().zip(&columns).filter(|(_, m)| !m.skip).map(|(c, _)| c.data_type.as_str()).collect();
    warnings.extend(tr::plan_notes(src_cfg.driver, dialect, &used_types));
    let order: Vec<String> = ent.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
    if order.is_empty() && tr::read_mode(src_cfg.driver, false, source.conn_id == target.conn_id) == tr::ReadMode::All {
        warnings.push("a origem não tem chave primária: as linhas são lidas de uma vez (tabelas muito grandes usam mais memória)".into());
    }
    if dialect == Dialect::Db2i && columns.iter().any(|c| c.dst_type.starts_with("CLOB")) {
        warnings.push("Db2 for i: textos acima de 32 KB numa coluna CLOB não cabem num INSERT literal".into());
    }

    // total de linhas para a barra de progresso (não é obrigatório)
    let tref = src_ref(&src_cfg, &source.path)?;
    let mut count = format!("SELECT COUNT(*) FROM {tref}");
    if let Some(w) = &filter {
        count.push_str(&tr::where_clause(w));
    }
    // N3: o texto final passa pelo perfil (Bloquear recusa; filtro que grava, como
    // `id = (select setval(...))`, só roda depois de o usuário confirmar)
    if filter.is_some() {
        state.policy_confirm(source.conn_id, &count, source.confirmed, true).await?;
    }
    let total = {
        let s = state.session(source.conn_id).await?;
        let mut s = s.lock().await;
        match tokio::time::timeout(Duration::from_secs(20), s.execute(&count, Some(1))).await {
            Ok(Ok(r)) => r.rows.first().and_then(|r| r.first()).and_then(|v| match v {
                dbviwear_core::model::Value::Int(i) => Some(*i as u64),
                dbviwear_core::model::Value::Text(s) => s.trim().parse().ok(),
                _ => None,
            }),
            Ok(Err(e)) => return Err(e), // filtro inválido: avisa já
            Err(_) => None,
        }
    };
    let journal = if dst_cfg.driver != DriverKind::Db2i {
        Journal::Na
    } else {
        let sch = target.schema.as_deref().unwrap_or("").trim().to_string();
        let s = state.session(target.conn_id).await?;
        let mut s = s.lock().await;
        let tname = if target.mode == Mode::Create { String::new() } else { target.name.clone() };
        match tokio::time::timeout(Duration::from_secs(15), db2i_journal(&mut s, &sch, &tname, target.mode == Mode::Create)).await {
            Ok(Ok(true)) => Journal::Yes,
            Ok(Ok(false)) => Journal::No,
            _ => Journal::Unknown,
        }
    };
    Ok(Plan { columns, order, total, warnings, journal, deletes: target.mode == Mode::Replace })
}

/// Tabela de destino (referência no SQL) e CREATE TABLE quando for criar.
fn dst_parts(dst_cfg: &dbviwear_core::model::ConnectionConfig, target: &Target, cols: &[MapCol]) -> Result<(String, Vec<String>, Vec<String>)> {
    let ddl = Ddl::for_conn(dst_cfg)?;
    let sep = if ddl.system_naming { "/" } else { "." };
    let schema = target.schema.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let used: Vec<&MapCol> = cols.iter().filter(|c| !c.skip).collect();
    if target.mode == Mode::Create {
        let name = ddl.new_name(&target.name)?;
        let tref = match schema {
            Some(s) => format!("{}{sep}{name}", ddl.quote(s)),
            None => name,
        };
        let create = ddl.script(&DdlOp::CreateTable {
            schema: schema.map(String::from),
            name: target.name.clone(),
            columns: used.iter().map(|c| tr::column_def(c)).collect(),
            system_name: target.system_name.clone(),
            comment: None,
        })?;
        let names = used.iter().map(|c| ddl.new_name(&c.dst_name)).collect::<Result<Vec<_>>>()?;
        Ok((tref, create, names))
    } else {
        let tref = ddl.table(schema, &target.name);
        Ok((tref, Vec::new(), used.iter().map(|c| ddl.quote(&c.dst_name)).collect()))
    }
}

/// Script que será executado (CREATE + um INSERT de exemplo), para mostrar antes.
#[tauri::command]
pub async fn transfer_script(state: tauri::State<'_, AppState>, target: Target, columns: Vec<MapCol>) -> Result<Vec<String>> {
    let dst_cfg = state.store.lock().await.get(target.conn_id)?.clone();
    let (tref, mut out, names) = dst_parts(&dst_cfg, &target, &columns)?;
    if target.mode == Mode::Replace {
        out.push(format!("DELETE FROM {tref}"));
    }
    out.push(format!("INSERT INTO {tref} ({}) VALUES (...)", names.join(", ")));
    Ok(out)
}

#[derive(Serialize, Clone)]
struct Progress {
    job: String,
    done: u64,
    total: Option<u64>,
}

#[derive(Serialize)]
pub struct Report {
    pub rows: u64,
    pub elapsed_ms: u64,
    pub created: bool,
    pub transactional: bool,
    /// o destino tinha transação aberta pelo usuário (BEGIN no editor): a cópia rodou
    /// num SAVEPOINT e NÃO foi confirmada; fica pendente do COMMIT do usuário
    pub in_user_tx: bool,
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn transfer_run(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    jobs: tauri::State<'_, Transfers>,
    job: String,
    source: Source,
    target: Target,
    columns: Vec<MapCol>,
    order: Vec<String>,
    total: Option<u64>,
) -> Result<Report> {
    let t0 = Instant::now();
    let stop = Arc::new(AtomicBool::new(false));
    jobs.0.lock().await.insert(job.clone(), stop.clone());
    let r = run(&app, &state, &job, &stop, &source, &target, &columns, &order, total).await;
    jobs.0.lock().await.remove(&job);
    applog::result("transfer", t0, &r, |r| r.rows as usize);
    r.map(|mut r| {
        r.elapsed_ms = t0.elapsed().as_millis() as u64;
        r
    })
}

#[tauri::command]
pub async fn transfer_cancel(jobs: tauri::State<'_, Transfers>, job: String) -> Result<()> {
    if let Some(f) = jobs.0.lock().await.get(&job) {
        f.store(true, Ordering::Relaxed);
    }
    Ok(())
}

const PAGE: usize = 2000;
const BATCH_ROWS: usize = 200;
const BATCH_BYTES: usize = 256 * 1024;

/// SQL7008 no IBM i: a tabela não tem journal, então não entra em transação.
fn journal_hint(dk: DriverKind, e: Error) -> Error {
    let s = e.to_string();
    if dk == DriverKind::Db2i && (s.contains("7008") || s.to_ascii_lowercase().contains("journal")) {
        Error::Database(format!("{s}. A tabela de destino não tem journal e não entra em transação; marque \"copiar sem transação\" para copiar assim mesmo"))
    } else {
        e
    }
}

#[allow(clippy::too_many_arguments)]
async fn run(
    app: &AppHandle,
    state: &AppState,
    job: &str,
    stop: &AtomicBool,
    source: &Source,
    target: &Target,
    columns: &[MapCol],
    order: &[String],
    total: Option<u64>,
) -> Result<Report> {
    let (src_cfg, dst_cfg) = {
        let st = state.store.lock().await;
        (st.get(source.conn_id)?.clone(), st.get(target.conn_id)?.clone())
    };
    let used: Vec<&MapCol> = columns.iter().filter(|c| !c.skip).collect();
    if used.is_empty() {
        return Err(Error::Database("nenhuma coluna para copiar".into()));
    }
    let (tref, create, names) = dst_parts(&dst_cfg, target, columns)?;
    // família do tipo no destino decide como escrever cada valor
    let cats: Vec<Cat> = used.iter().map(|c| tr::classify(&c.dst_type)).collect();
    let src_cols: Vec<String> = used.iter().map(|c| c.src_name.clone()).collect();
    let src_ref = src_ref(&src_cfg, &source.path)?;
    let dk = dst_cfg.driver;
    // leitura da origem (P4): uma consulta continuada por cursor; keyset pela chave
    // quando não há cursor. O filtro é conferido aqui também (B9)
    let same = source.conn_id == target.conn_id;
    let keys: Vec<(String, String)> = order
        .iter()
        .map(|k| (k.clone(), columns.iter().find(|c| &c.src_name == k).map(|c| c.src_type.clone()).unwrap_or_default()))
        .collect();
    let mut reader = tr::Reader::new(src_cfg.driver, &src_ref, &src_cols, source.filter.as_deref(), &keys, PAGE, tr::read_mode(src_cfg.driver, !keys.is_empty(), same))?;
    // N3: a leitura com o filtro passa pelo perfil, como o COUNT do plano
    if let Some(w) = tr::check_filter(src_cfg.driver, source.filter.as_deref())? {
        state.policy_confirm(source.conn_id, &format!("SELECT * FROM {src_ref}{}", tr::where_clause(&w)), source.confirmed, true).await?;
    }

    // política do perfil (bloqueio) vale para tudo que vai ao destino
    for sql in create.iter().chain(std::iter::once(&format!("INSERT INTO {tref} VALUES (0)"))) {
        state.policy_guard(target.conn_id, sql).await?;
    }

    let dst_arc = state.session(target.conn_id).await?;
    let src_arc = if same { None } else { Some(state.session(source.conn_id).await?) };
    // destino preso durante a cópia toda (transação); origem por bloco. Cursor sem
    // chave (não há como continuar se outra operação fechar o cursor): origem presa
    // durante a cópia toda também
    let mut dst = dst_arc.lock().await;
    let mut src_held = match &src_arc {
        Some(a) if reader.mode == tr::ReadMode::Cursor && keys.is_empty() => Some(a.lock().await),
        _ => None,
    };

    // o editor usa a mesma sessão: transação aberta pelo usuário vira SAVEPOINT (sem
    // COMMIT dele). No MySQL o CREATE TABLE faria COMMIT implícito do trabalho dele.
    let user_tx = !target.no_tx && dst.in_transaction().await? == Some(true);
    if user_tx && !create.is_empty() && matches!(dk, DriverKind::MySql | DriverKind::MariaDb) {
        return Err(Error::Database(
            "há uma transação aberta no editor desta conexão e o CREATE TABLE do MySQL faria COMMIT dela: faça COMMIT ou ROLLBACK antes, ou copie para uma tabela existente".into(),
        ));
    }
    for sql in &create {
        dst.execute(sql, None).await?;
    }
    let created = !create.is_empty();
    // sempre com transação, a não ser que o usuário tenha aceitado sem (tabela sem journal no IBM i)
    let mode = edit::tx_open(dst.as_mut(), dk, target.no_tx).await.map_err(|e| journal_hint(dk, e))?;
    let body = async {
        if target.mode == Mode::Replace {
            dst.execute(&format!("DELETE FROM {tref}"), None).await?;
        }
        let mut done: u64 = 0;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(Error::Database("cópia cancelada".into()));
            }
            let page = match (&mut src_held, &src_arc) {
                (Some(g), _) => reader.next(g.as_mut()).await?,
                (None, Some(a)) => reader.next(a.lock().await.as_mut()).await?,
                (None, None) => reader.next(dst.as_mut()).await?,
            };
            let Some(rows) = page else {
                let _ = app.emit("transfer-progress", Progress { job: job.to_string(), done, total });
                return Ok(done);
            };
            let n = rows.len() as u64;
            for ins in tr::insert_batches(dk, &tref, &names, &cats, &rows, BATCH_ROWS, BATCH_BYTES)? {
                if stop.load(Ordering::Relaxed) {
                    return Err(Error::Database("cópia cancelada".into()));
                }
                dst.execute(&ins, None).await?;
            }
            done += n;
            if last_emit.elapsed() > Duration::from_millis(150) {
                let _ = app.emit("transfer-progress", Progress { job: job.to_string(), done, total });
                last_emit = Instant::now();
            }
        }
    };
    let res: Result<u64> = body.await.map_err(|e| journal_hint(dk, e));
    // cancelada/erro no meio: fecha o cursor que ficou aberto na origem
    if reader.has_cursor() {
        match (&mut src_held, &src_arc) {
            (Some(g), _) => reader.close(g.as_mut()).await,
            (None, Some(a)) => reader.close(a.lock().await.as_mut()).await,
            (None, None) => reader.close(dst.as_mut()).await,
        }
    }
    drop(src_held);
    let extra = if created && !mode.in_user_tx() { " (a tabela criada continua no destino, vazia)" } else { "" };
    let transactional = mode.transactional();
    let in_user_tx = mode.in_user_tx();
    match res {
        Ok(rows) => {
            edit::tx_close(dst.as_mut(), mode, true).await.map_err(|e| journal_hint(dk, e))?;
            Ok(Report { rows, elapsed_ms: 0, created, transactional, in_user_tx })
        }
        Err(e) if !transactional => {
            Err(Error::Database(format!("{e}; sem transação: as linhas já apagadas/inseridas continuam assim no destino")))
        }
        Err(e) => match edit::tx_close(dst.as_mut(), mode, false).await {
            Ok(()) => Err(Error::Database(format!("{e}; {}{extra}", edit::undone_note(mode, true)))),
            Err(r) => Err(Error::Database(format!("{e}; o ROLLBACK também falhou ({r}): confira o destino"))),
        },
    }
}
