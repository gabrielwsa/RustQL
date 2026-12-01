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
}

#[derive(Debug, Clone, Deserialize)]
pub struct Source {
    pub conn_id: Uuid,
    pub path: ObjectPath,
    /// condição extra (sem WHERE)
    #[serde(default)]
    pub filter: Option<String>,
}

#[derive(Serialize)]
pub struct Plan {
    pub columns: Vec<MapCol>,
    /// chave usada para paginar a leitura (vazio = lê tudo de uma vez)
    pub order: Vec<String>,
    pub total: Option<u64>,
    pub warnings: Vec<String>,
}

fn src_table(path: &ObjectPath) -> Result<EditTable> {
    match path.as_slice() {
        [f, t] if f == "tables" || f == "views" => Ok(EditTable { schema: None, name: t.clone() }),
        [s, f, t, ..] if f == "tables" || f == "views" => Ok(EditTable { schema: Some(s.clone()), name: t.clone() }),
        _ => Err(Error::Database("escolha uma tabela ou view".into())),
    }
}

fn system_naming(cfg: &dbviwear_core::model::ConnectionConfig) -> bool {
    cfg.driver == DriverKind::Db2i && cfg.properties.get("naming").is_some_and(|n| n.eq_ignore_ascii_case("system"))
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
            let (n, p) = tr::target_type(dialect, tr::classify_from(src_cfg.driver, &c.data_type));
            let dst_type = if p.is_empty() { n } else { format!("{n}({p})") };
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
    let order: Vec<String> = ent.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()).collect();
    if order.is_empty() {
        warnings.push("a origem não tem chave primária: as linhas são lidas de uma vez (tabelas muito grandes usam mais memória)".into());
    }
    if dialect == Dialect::Db2i && columns.iter().any(|c| c.dst_type.starts_with("CLOB")) {
        warnings.push("Db2 for i: textos acima de 32 KB numa coluna CLOB não cabem num INSERT literal".into());
    }

    // total de linhas para a barra de progresso (não é obrigatório)
    let t = src_table(&source.path)?;
    let tref = edit::table_ref(src_cfg.driver, &t, system_naming(&src_cfg));
    let mut count = format!("SELECT COUNT(*) FROM {tref}");
    if let Some(w) = source.filter.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
        count.push_str(&format!(" WHERE {w}"));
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
    Ok(Plan { columns, order, total, warnings })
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

const PAGE: u64 = 2000;
const BATCH_ROWS: usize = 200;
const BATCH_BYTES: usize = 256 * 1024;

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
    let st = src_table(&source.path)?;
    let src_ref = edit::table_ref(src_cfg.driver, &st, system_naming(&src_cfg));
    let filter = source.filter.as_deref();
    let dk = dst_cfg.driver;

    // política do perfil (bloqueio) vale para tudo que vai ao destino
    for sql in create.iter().chain(std::iter::once(&format!("INSERT INTO {tref} VALUES (0)"))) {
        state.policy_guard(target.conn_id, sql).await?;
    }

    let same = source.conn_id == target.conn_id;
    let dst_arc = state.session(target.conn_id).await?;
    let src_arc = if same { None } else { Some(state.session(source.conn_id).await?) };
    // destino preso durante a cópia toda (transação); origem por página
    let mut dst = dst_arc.lock().await;

    for sql in &create {
        dst.execute(sql, None).await?;
    }
    let created = !create.is_empty();
    let tx = edit::transaction(dk);
    if let Some((begin, _, _)) = tx {
        dst.execute(begin, None).await?;
    }
    let body = async {
        if target.mode == Mode::Replace {
            dst.execute(&format!("DELETE FROM {tref}"), None).await?;
        }
        let mut done: u64 = 0;
        let mut offset: u64 = 0;
        let mut last_emit = Instant::now() - Duration::from_secs(1);
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(Error::Database("cópia cancelada".into()));
            }
            let q = tr::page_sql(src_cfg.driver, &src_ref, &src_cols, filter, order, offset, PAGE);
            let page = match &src_arc {
                Some(a) => a.lock().await.execute(&q, None).await?,
                None => dst.execute(&q, None).await?,
            };
            let n = page.rows.len() as u64;
            for ins in tr::insert_batches(dk, &tref, &names, &cats, &page.rows, BATCH_ROWS, BATCH_BYTES) {
                if stop.load(Ordering::Relaxed) {
                    return Err(Error::Database("cópia cancelada".into()));
                }
                dst.execute(&ins, None).await?;
            }
            done += n;
            offset += n;
            if last_emit.elapsed() > Duration::from_millis(150) || order.is_empty() || n < PAGE {
                let _ = app.emit("transfer-progress", Progress { job: job.to_string(), done, total });
                last_emit = Instant::now();
            }
            // sem chave lê tudo numa página só
            if order.is_empty() || n < PAGE {
                return Ok(done);
            }
        }
    };
    let res: Result<u64> = body.await;
    match (res, tx) {
        (Ok(rows), Some((_, commit, _))) => {
            dst.execute(commit, None).await?;
            Ok(Report { rows, elapsed_ms: 0, created, transactional: true })
        }
        (Ok(rows), None) => Ok(Report { rows, elapsed_ms: 0, created, transactional: false }),
        (Err(e), Some((_, _, rollback))) => {
            let _ = dst.execute(rollback, None).await;
            let extra = if created { " (a tabela criada continua no destino, vazia)" } else { "" };
            Err(Error::Database(format!("{e}; nada foi gravado{extra}")))
        }
        (Err(e), None) => Err(Error::Database(format!("{e}; sem transação neste banco: as linhas já inseridas continuam no destino"))),
    }
}
