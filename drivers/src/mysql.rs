use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use dbviwear_core::driver::{CancelHandle, Driver, Session};
use dbviwear_core::entity::{ConstraintKind, Entity, EntityColumn, EntityConstraint, EntityForeignKey, EntityIndex, EntityTrigger, prop};
use dbviwear_core::model::{Column, ConnectionConfig, DbObject, DriverKind, ObjectKind, ObjectPath, QueryResult, Value};
use dbviwear_core::{Error, Result};
use mysql_async::consts::ColumnType as CT;
use mysql_async::prelude::*;
use mysql_async::{Conn, Opts, OptsBuilder};

use crate::common::{
    KeyType, Page, PageDialect, Pagers, base64, folder, folders, next_page, obj, page_size, page_text, pageable_sql, plan_page, simple_select, table_as_select,
    tie_break, top_order_by, wants_more,
};

/// MySQL e MariaDB falam o mesmo protocolo; só muda o rótulo.
pub struct MyDriver(DriverKind);

impl MyDriver {
    pub fn mysql() -> Self {
        Self(DriverKind::MySql)
    }
    pub fn mariadb() -> Self {
        Self(DriverKind::MariaDb)
    }
}

/// Códigos do servidor que encerram a sessão: 1053 servidor desligando, 1152/1927/3169
/// conexão abortada/morta (KILL), 2006/2013 servidor sumiu/conexão perdida, 4031
/// desconectado por inatividade (wait_timeout, MySQL 8.0.24+).
/// Vindos num pacote de erro do servidor, não bastam: ver `MySession::check_lost`.
const LOST_CODES: &[u16] = &[1053, 1152, 1927, 2006, 2013, 3169, 4031];

/// Mensagem de `my_err` com código de [`LOST_CODES`].
fn lost_code(m: &str) -> bool {
    m.strip_prefix("ERRO ").and_then(|r| r.split(' ').next()).and_then(|c| c.parse::<u16>().ok()).is_some_and(|c| LOST_CODES.contains(&c))
}

fn my_err(e: mysql_async::Error) -> Error {
    use mysql_async::{DriverError as D, Error as E};
    match e {
        E::Server(s) if s.code == 1317 => Error::Cancelled,
        E::Server(s) => {
            let m = format!("ERRO {} ({}): {}", s.code, s.state, s.message);
            Error::Database(m)
        }
        // socket fechado/quebrado; pacote fora de ordem = protocolo dessincronizado
        // ("Packets out of sync" depois do wait_timeout): a sessão não serve mais
        e @ (E::Io(_)
        | E::Driver(D::ConnectionClosed | D::PacketOutOfOrder | D::UnexpectedPacket { .. } | D::BadCompressedPacketHeader)) => {
            Error::ConnectionLost(e.to_string())
        }
        e => Error::Database(e.to_string()),
    }
}

#[async_trait]
impl Driver for MyDriver {
    fn kind(&self) -> DriverKind {
        self.0
    }

    async fn connect(&self, cfg: &ConnectionConfig, password: Option<&str>) -> Result<Box<dyn Session>> {
        let opts: Opts = OptsBuilder::default()
            .ip_or_hostname(cfg.host.clone())
            .tcp_port(cfg.port.unwrap_or(3306))
            .user(Some(cfg.user.clone()).filter(|u| !u.is_empty()))
            .pass(password.map(str::to_string))
            .db_name(Some(cfg.database.clone()).filter(|d| !d.is_empty()))
            // UPDATE que não muda o valor conta a linha (como os outros bancos):
            // sem isso o check_affected do grid vê 0 linhas e desfaz a gravação
            .client_found_rows(true)
            .into();
        let mut conn = Conn::new(opts.clone()).await.map_err(my_err)?;
        // o mysql_async conecta com utf8mb4_general_ci; o servidor (e o DBeaver) usam a
        // collation padrão do utf8mb4 (MySQL 8: utf8mb4_0900_ai_ci). Com a diferente, um
        // literal comparado com coluna de view dá ERRO 1267 (Illegal mix of collations)
        if conn.server_version() >= (5, 5, 3) {
            conn.query_drop("SET NAMES utf8mb4").await.ok();
        }
        if cfg.read_only {
            conn.query_drop("SET SESSION TRANSACTION READ ONLY").await.map_err(my_err)?;
        }
        let cancel = Arc::new(MyCancel { opts, id: conn.id(), requested: AtomicBool::new(false) });
        // MariaDB 10+/11+; o MySQL está em 5.x/8.x/9.x (só decide se vale buscar tipos
        // UUID/INET/JSON no catálogo, B16)
        let ver = conn.server_version();
        let mariadb = ver.0 >= 10;
        // (BT2) `transaction_read_only` só existe no MariaDB 11.1+ e no MySQL 5.7.20+; antes
        // é `tx_read_only` (removida no MySQL 8.0)
        let new_name = if mariadb { ver >= (11, 1, 0) } else { ver >= (5, 7, 20) };
        let ro_var = if new_name { RO_VARS[0] } else { RO_VARS[1] };
        // (BT6) `TABLE t` existe a partir do MySQL 8.0.19 (MariaDB não tem)
        let table_stmt = !mariadb && ver >= (8, 0, 19);
        Ok(Box::new(MySession {
            conn: Some(conn),
            cancel,
            read_only: cfg.read_only,
            pagers: Pagers::default(),
            meta: HashMap::new(),
            mariadb,
            origins: Vec::new(),
            ro_var,
            table_stmt,
        }))
    }
}

/// Cancela abrindo outra conexão e mandando KILL QUERY no id da sessão.
struct MyCancel {
    opts: Opts,
    id: u32,
    /// o usuário pediu cancelamento durante a consulta atual: `SELECT SLEEP(10)`
    /// interrompido volta 1 sem erro, e isso não pode parecer sucesso
    requested: AtomicBool,
}

impl MyCancel {
    async fn kill(&self) -> Result<()> {
        let mut c = Conn::new(self.opts.clone()).await.map_err(my_err)?;
        c.query_drop(format!("KILL QUERY {}", self.id)).await.map_err(my_err)?;
        c.disconnect().await.map_err(my_err)
    }
}

#[async_trait]
impl CancelHandle for MyCancel {
    async fn cancel(&self) -> Result<()> {
        self.requested.store(true, Ordering::SeqCst);
        self.kill().await
    }
}

/// Passado o limite de linhas, quanto tempo ler o resto antes de mandar KILL QUERY
/// (resultado pequeno termina antes; o KILL custa uma conexão a mais).
const DRAIN_BEFORE_KILL: Duration = Duration::from_millis(50);

pub struct MySession {
    conn: Option<Conn>,
    cancel: Arc<MyCancel>,
    read_only: bool,
    /// "buscar mais" por LIMIT/OFFSET: o mysql_async não deixa o resultado aberto
    /// entre chamadas (e largar o resultado no meio baixa o resto inteiro)
    pagers: Pagers,
    /// colunas e chave primária por (schema como escrito, tabela), lidas com SHOW COLUMNS /
    /// SHOW KEYS (resolvem a tabela TEMPORARY que esconde a base, B7). Cache para a 1ª
    /// página não pagar o catálogo a cada execute (B8); zera com qualquer instrução que
    /// não seja um SELECT simples (DDL, USE, CREATE TEMPORARY, CALL...) e expira em
    /// [`META_TTL`] (DDL de outra sessão)
    meta: HashMap<(Option<String>, String), (Instant, Option<TableInfo>)>,
    mariadb: bool,
    /// colunas texto do último resultado com origem numa tabela: (índice, schema,
    /// tabela, coluna), para corrigir o nome do tipo no MariaDB (B16)
    origins: Vec<(usize, String, String, String)>,
    /// (BT2) variável do modo somente leitura neste servidor (ver [`RO_VARS`])
    ro_var: &'static str,
    /// (BT6) o servidor aceita `TABLE t` (MySQL 8.0.19+)
    table_stmt: bool,
}

/// (BT2) Nome novo e antigo da variável de somente leitura da sessão.
const RO_VARS: [&str; 2] = ["transaction_read_only", "tx_read_only"];

/// Colunas (nome, tipo como no SHOW COLUMNS, minúsculo) e chave primária na ordem.
#[derive(Clone, Debug)]
struct TableInfo {
    cols: Vec<(String, String)>,
    pk: Vec<String>,
    /// colunas JSON do MariaDB (LONGTEXT com CHECK json_valid); `None` = ainda não lido
    json: Option<Vec<String>>,
}

const META_TTL: Duration = Duration::from_secs(60);
const META_MAX: usize = 256;

/// Tipo base (`int(11) unsigned` -> `int`).
fn base_type(t: &str) -> &str {
    t.split(['(', ' ']).next().unwrap_or(t)
}

impl MySession {
    fn c(&mut self) -> Result<&mut Conn> {
        self.conn.as_mut().ok_or_else(|| Error::NotConnected("mysql".into()))
    }

    /// Dialeto dos literais da paginação (MySQL e MariaDB escrevem igual).
    fn lit_kind(&self) -> DriverKind {
        DriverKind::MySql
    }

    /// Paginação de `q` (já aceita por `pageable_sql`): SELECT simples de uma tabela com
    /// chave primária vira keyset pela chave ou ganha a chave como desempate (M6/M7/M8).
    /// Catálogo sem resposta: OFFSET como antes.
    async fn page_plan(&mut self, q: &str) -> Result<Page> {
        let plain = Page { sql: q.to_string(), offset: 0, key: None };
        let Some(s) = simple_select(q, PageDialect::MySql) else { return self.tie_plan(q).await };
        let Some(info) = self.table_info(s.schema.clone(), s.table.clone()).await? else { return self.tie_plan(q).await };
        let pk: Option<Vec<(String, KeyType)>> = info
            .pk
            .iter()
            .map(|n| {
                let t = info.cols.iter().find(|(c, _)| c.eq_ignore_ascii_case(n))?;
                let kt = match base_type(&t.1) {
                    "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint" => KeyType::Int,
                    "char" | "varchar" => KeyType::Text,
                    _ => KeyType::Other,
                };
                Some((n.clone(), kt))
            })
            .collect();
        // coluna da chave que o SHOW COLUMNS não mostrou ou sem chave (view): desempate total
        let Some(pk) = pk.filter(|k| !k.is_empty()) else { return self.tie_plan(q).await };
        // `None` com chave = o ORDER BY já tem a chave: único
        Ok(plan_page(&s, &pk, quote).unwrap_or(plain))
    }

    /// (BT3) Sem chave conhecida (view, JOIN, união...) e com ORDER BY: desempata por todas as
    /// colunas do resultado (`, 1, 2, ..., n`), senão o MySQL 8.4 devolve os empates em outra
    /// ordem a cada LIMIT/OFFSET e as páginas repetem e perdem linhas. O número de colunas
    /// vem do PREPARE (não executa a consulta); sem ORDER BY fica como está (ordenar tudo a
    /// cada página custaria caro e o plano sem ordem não muda com o LIMIT).
    async fn tie_plan(&mut self, q: &str) -> Result<Page> {
        let mut page = Page { sql: q.to_string(), offset: 0, key: None };
        if !top_order_by(q, PageDialect::MySql) {
            return Ok(page);
        }
        let c = self.c()?;
        let n = match c.prep(q).await.map_err(my_err) {
            Ok(st) => {
                let n = st.columns().len();
                c.close(st).await.map_err(my_err)?;
                n
            }
            Err(e) if e.is_connection_lost() => return Err(e),
            Err(_) => 0,
        };
        if n > 0 {
            page.sql = tie_break(q, n);
        }
        Ok(page)
    }

    /// Colunas e chave primária da tabela como o servidor a resolve agora (TEMPORARY de
    /// mesmo nome primeiro, B7), com cache (B8). `None` = não deu para ler (view sem
    /// chave dá colunas e chave vazia; tabela inexistente/derivada dá `None`).
    async fn table_info(&mut self, schema: Option<String>, table: String) -> Result<Option<TableInfo>> {
        let key = (schema, table);
        if let Some((at, v)) = self.meta.get(&key)
            && at.elapsed() < META_TTL
        {
            return Ok(v.clone());
        }
        let name = match &key.0 {
            Some(sc) => format!("{}.{}", quote(sc), quote(&key.1)),
            None => quote(&key.1),
        };
        let info = match self.texts(&format!("SHOW COLUMNS FROM {name}"), Vec::new()).await {
            Err(e) if e.is_connection_lost() => return Err(e),
            Err(_) => None,
            Ok(rows) => {
                let cols: Vec<(String, String)> = rows.iter().map(|r| (col(r, 0), col(r, 1).to_ascii_lowercase())).collect();
                // Key_name (2), Seq_in_index (3), Column_name (4)
                let mut pk: Vec<(u32, String)> = match self.texts(&format!("SHOW KEYS FROM {name} WHERE Key_name = 'PRIMARY'"), Vec::new()).await {
                    Err(e) if e.is_connection_lost() => return Err(e),
                    Err(_) => Vec::new(),
                    Ok(k) => k.iter().map(|r| (col(r, 3).parse().unwrap_or(0), col(r, 4))).collect(),
                };
                pk.sort();
                Some(TableInfo { cols, pk: pk.into_iter().map(|(_, n)| n).collect(), json: None })
            }
        };
        if self.meta.len() >= META_MAX {
            self.meta.clear();
        }
        self.meta.insert(key, (Instant::now(), info.clone()));
        Ok(info)
    }

    /// MariaDB: o protocolo manda UUID/INET6/INET4 como CHAR e JSON como LONGTEXT (o tipo
    /// real só vem nos metadados estendidos, que o mysql_async não pede). Corrige o nome
    /// pelo catálogo da tabela de origem de cada coluna (B16). Falha aqui não é erro.
    async fn fix_types(&mut self, out: &mut QueryResult) -> Result<()> {
        let origins = std::mem::take(&mut self.origins);
        for (i, schema, table, name) in origins {
            let Some(mut info) = self.table_info(Some(schema.clone()), table.clone()).await? else { continue };
            let Some(t) = info.cols.iter().find(|(c, _)| c.eq_ignore_ascii_case(&name)).map(|c| c.1.clone()) else { continue };
            let real = match base_type(&t) {
                b @ ("uuid" | "inet6" | "inet4") => Some(b.to_ascii_uppercase()),
                "longtext" => {
                    if info.json.is_none() {
                        info.json = Some(self.json_cols(&schema, &table, &info).await?);
                        if let Some(e) = self.meta.get_mut(&(Some(schema.clone()), table.clone())) {
                            e.1 = Some(info.clone());
                        }
                    }
                    info.json.as_ref().is_some_and(|j| j.iter().any(|c| c.eq_ignore_ascii_case(&name))).then(|| "JSON".to_string())
                }
                _ => None,
            };
            if let (Some(r), Some(c)) = (real, out.columns.get_mut(i)) {
                c.type_name = r;
            }
        }
        Ok(())
    }

    /// Colunas LONGTEXT com `CHECK (json_valid(col))` (o JSON do MariaDB), pelo SHOW CREATE
    /// TABLE (rápido e também vê a TEMPORARY).
    async fn json_cols(&mut self, schema: &str, table: &str, info: &TableInfo) -> Result<Vec<String>> {
        let sql = format!("SHOW CREATE TABLE {}.{}", quote(schema), quote(table));
        let ddl = match self.texts(&sql, Vec::new()).await {
            Ok(r) => r.first().map(|r| col(r, 1)).unwrap_or_default(),
            Err(e) if e.is_connection_lost() => return Err(e),
            Err(_) => String::new(),
        };
        let ddl = ddl.to_ascii_lowercase();
        Ok(info
            .cols
            .iter()
            .filter(|(c, t)| base_type(t) == "longtext" && ddl.contains(&format!("json_valid({})", quote(c).to_ascii_lowercase())))
            .map(|(c, _)| c.clone())
            .collect())
    }

    /// Linhas como texto (NULL = None), para o catálogo.
    async fn texts(&mut self, sql: &str, params: Vec<String>) -> Result<Vec<Vec<Option<String>>>> {
        let rows: Vec<mysql_async::Row> = self.c()?.exec(sql, params).await.map_err(my_err)?;
        Ok(rows.into_iter().map(|r| r.unwrap().into_iter().map(text).collect()).collect())
    }

    async fn pairs(&mut self, sql: &str, params: Vec<String>) -> Result<Vec<(String, Option<String>)>> {
        self.c()?.exec(sql, params).await.map_err(my_err)
    }

    /// Há transação aberta? Sem consultar catálogo nenhum: um SAVEPOINT fora de transação
    /// (autocommit) some na hora e o ROLLBACK TO dele dá erro 1305; dentro dela funciona.
    /// Com autocommit=0 conta como transação (um START TRANSACTION confirmaria o pendente).
    async fn probe_tx(&mut self) -> Result<Option<bool>> {
        const SP: &str = "rustql_probe_sp_3e8b1d";
        let c = self.c()?;
        c.query_drop(format!("SAVEPOINT {SP}")).await.map_err(my_err)?;
        match c.query_drop(format!("ROLLBACK TO SAVEPOINT {SP}")).await.map_err(my_err) {
            Ok(()) => {
                c.query_drop(format!("RELEASE SAVEPOINT {SP}")).await.map_err(my_err)?;
                Ok(Some(true))
            }
            Err(Error::Database(m)) if m.starts_with("ERRO 1305 ") => Ok(Some(false)),
            Err(e) if e.is_connection_lost() => Err(e),
            Err(_) => Ok(None),
        }
    }

    /// Roda o texto (pode ter várias instruções: o editor manda scripts). Mostra o
    /// 1º conjunto com colunas; os demais são lidos e contados num aviso.
    async fn run(&mut self, sql: &str, fetch_size: Option<usize>, cancel: &MyCancel) -> Result<QueryResult> {
        let mut out = QueryResult::default();
        let mut shown = false;
        let (mut extra, mut affected, mut first, mut killed) = (0usize, 0u64, true, false);
        let mut origins = Vec::new();
        let mariadb = self.mariadb;
        let c = self.conn.as_mut().ok_or_else(|| Error::NotConnected("mysql".into()))?;
        let mut res = c.query_iter(sql).await.map_err(my_err)?;
        loop {
            let cols = match res.columns() {
                Some(c) => c,
                None if first => Arc::from(Vec::new()),
                None => break,
            };
            first = false;
            if cols.is_empty() {
                // OK de INSERT/UPDATE/...: soma as linhas afetadas
                affected += res.affected_rows();
                while res.next().await.map_err(my_err)?.is_some() {}
            } else if shown {
                extra += 1;
                while res.next().await.map_err(my_err)?.is_some() {}
            } else {
                shown = true;
                out.columns = cols.iter().map(|c| Column { name: c.name_str().into_owned(), type_name: type_name(c) }).collect();
                if mariadb {
                    origins = cols
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| {
                            matches!(c.column_type(), CT::MYSQL_TYPE_STRING | CT::MYSQL_TYPE_BLOB | CT::MYSQL_TYPE_LONG_BLOB)
                                && !c.org_table_ref().is_empty()
                                && !c.schema_ref().is_empty()
                                && !c.org_name_ref().is_empty()
                        })
                        .map(|(i, c)| (i, c.schema_str().into_owned(), c.org_table_str().into_owned(), c.org_name_str().into_owned()))
                        .collect();
                }
                while let Some(row) = res.next().await.map_err(my_err)? {
                    out.rows.push(row.unwrap().into_iter().zip(cols.iter()).map(|(v, c)| convert(v, c)).collect());
                    if wants_more(out.rows.len(), fetch_size) {
                        out.rows.pop();
                        out.has_more = true;
                        break;
                    }
                }
                if out.has_more {
                    // o protocolo exige ler o resto antes da próxima consulta; resultado
                    // grande: KILL QUERY para o servidor parar de mandar linhas
                    let drain = res.drop_result();
                    tokio::pin!(drain);
                    killed = tokio::select! {
                        r = &mut drain => { r.map_err(my_err)?; false }
                        _ = tokio::time::sleep(DRAIN_BEFORE_KILL) => {
                            let _ = cancel.kill().await;
                            // erro 1317 (interrompida) esperado aqui
                            let _ = drain.await;
                            true
                        }
                    };
                    break;
                }
            }
            if res.columns().is_none() {
                break;
            }
        }
        if killed {
            // se o KILL chegou depois do fim da consulta, não pode valer para a próxima
            let _ = self.c()?.query_drop("DO 0").await;
        }
        self.origins = origins;
        if shown {
            if cancel.requested.load(Ordering::SeqCst) {
                // SLEEP() interrompido devolve 1 sem erro
                return Err(Error::Cancelled);
            }
            if extra > 0 {
                out.notices.push(format!("o lote devolveu {} conjuntos de resultados; só o 1º aparece", extra + 1));
            }
        } else {
            out.affected = Some(affected);
        }
        Ok(out)
    }
}

fn quote(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}

const TABLES_SQL: &str = "SELECT CAST(table_name AS CHAR), CAST(table_rows AS CHAR) FROM information_schema.tables \
     WHERE table_schema = ? AND table_type = ? ORDER BY 1";
const ROUTINES_SQL: &str = "SELECT CAST(routine_name AS CHAR), CAST(dtd_identifier AS CHAR) FROM information_schema.routines \
     WHERE routine_schema = ? AND routine_type = ? ORDER BY 1";
const COLS_SQL: &str = "SELECT CAST(column_name AS CHAR), CAST(CONCAT(column_type, IF(is_nullable = 'NO', ' not null', '')) AS CHAR) \
     FROM information_schema.columns WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position";
const IDX_SQL: &str = "SELECT CAST(index_name AS CHAR), CAST(CONCAT(IF(MAX(non_unique) = 0, 'unique ', ''), '(', \
     GROUP_CONCAT(column_name ORDER BY seq_in_index), ')') AS CHAR) FROM information_schema.statistics \
     WHERE table_schema = ? AND table_name = ? GROUP BY index_name ORDER BY 1";

impl MySession {
    /// Erro com código de queda (1053, 1927, 4031...) que veio do servidor: pode ser um
    /// `SIGNAL ... SET MYSQL_ERRNO = 2013` de procedure/trigger, com a sessão viva. Só é
    /// queda se a conexão não responde mais (o servidor fecha o socket depois do erro
    /// real); o socket fechado/quebrado já vem como queda direto de `my_err`.
    async fn check_lost<T>(&mut self, r: Result<T>) -> Result<T> {
        match r {
            Err(Error::Database(m)) if lost_code(&m) => {
                let alive = match self.conn.as_mut() {
                    Some(c) => matches!(tokio::time::timeout(Duration::from_secs(5), c.ping()).await, Ok(Ok(()))),
                    None => false,
                };
                Err(if alive { Error::Database(m) } else { Error::ConnectionLost(m) })
            }
            r => r,
        }
    }

    async fn execute_inner(&mut self, sql: &str, fetch_size: Option<usize>) -> Result<QueryResult> {
        if self.read_only
            && let Err(w) = read_only_check(sql)
        {
            return Err(Error::Database(format!("conexão somente leitura: {w} não é permitido")));
        }
        // (BT6) `TABLE t [ORDER BY c]` pagina como `SELECT * FROM t ...`
        let tsel = if self.table_stmt { table_as_select(sql) } else { None };
        let src = tsel.as_deref().unwrap_or(sql);
        if pageable_sql(src, PageDialect::MySql).is_none() {
            // DDL, USE, CREATE TEMPORARY, CALL...: colunas/chave em cache podem ter mudado (B8)
            self.meta.clear();
        }
        self.cancel.requested.store(false, Ordering::SeqCst);
        let cancel = self.cancel.clone();
        // limite 0 = 1 linha (como "buscar mais"): página vazia com cursor faria a tela
        // pedir de novo sem sair do lugar
        let fetch_size = fetch_size.map(page_size);
        // SELECT simples com limite: LIMIT fetch+1 no servidor. Sem isso o resto do
        // resultado viria pela rede (ou custaria um KILL QUERY) a cada página
        let mut page = match fetch_size.and_then(|f| pageable_sql(src, PageDialect::MySql).map(|q| (q, f))) {
            Some((q, f)) => {
                let p = self.page_plan(q).await?;
                let rewritten = p.key.is_some() || p.sql != q || tsel.is_some();
                Some((p, f, rewritten))
            }
            None => None,
        };
        let first = match &page {
            Some((p, f, _)) => self.run(&page_text(p, *f), fetch_size, &cancel).await,
            None => self.run(sql, fetch_size, &cancel).await,
        };
        let mut out = match first {
            // o teste de paginação errou (erro de sintaxe só com o LIMIT): roda o original
            // ou a ordem pela chave não serve (agregado sem GROUP BY com ONLY_FULL_GROUP_BY)
            Err(Error::Database(m)) if page.as_ref().is_some_and(|(_, _, rw)| *rw || m.starts_with("ERRO 1064 ")) => {
                page = None;
                self.run(sql, fetch_size, &cancel).await?
            }
            r => r?,
        };
        if let Some((p, _, _)) = page
            && out.has_more
        {
            out.cursor = Some(self.pagers.add(next_page(self.lit_kind(), p, &out)));
        }
        self.fix_types(&mut out).await?;
        Ok(out)
    }

    /// Somente leitura: uma função chamada no SELECT pode rodar `SET SESSION TRANSACTION
    /// READ WRITE` (o texto não mostra). Confere depois de TODO execute/fetch_more, com
    /// ou sem erro, e volta para READ ONLY antes da próxima instrução.
    async fn ro_restore<T: WithNotices>(&mut self, r: Result<T>) -> Result<T> {
        if !self.read_only || r.as_ref().is_err_and(|e| e.is_connection_lost()) {
            return r;
        }
        let ro = self.read_only_now().await?;
        if ro == Some(1) {
            return r;
        }
        self.c()?.query_drop("SET SESSION TRANSACTION READ ONLY").await.map_err(my_err)?;
        r.map(|mut v| {
            v.notice("a sessão voltou a somente leitura".into());
            v
        })
    }

    /// (BT2) Valor da variável de somente leitura; se o nome escolhido pela versão não existir
    /// (1193: servidor com versão anunciada diferente), troca para o outro e guarda.
    async fn read_only_now(&mut self) -> Result<Option<i64>> {
        for _ in 0..2 {
            let q = format!("SELECT @@session.{}", self.ro_var);
            match self.c()?.query_first(q).await.map_err(my_err) {
                Err(Error::Database(m)) if m.starts_with("ERRO 1193 ") => {
                    self.ro_var = if self.ro_var == RO_VARS[0] { RO_VARS[1] } else { RO_VARS[0] };
                }
                r => return r,
            }
        }
        Err(Error::Database(format!("ERRO 1193 variável {} não existe", self.ro_var)))
    }

    /// Próxima página: keyset pela chave primária (`chave > última`) ou a mesma consulta
    /// com `LIMIT n+1 OFFSET k` (sem estado no servidor; outras instruções no meio não
    /// atrapalham).
    async fn fetch_more_inner(&mut self, cursor: u64, n: usize) -> Result<Option<QueryResult>> {
        let Some(page) = self.pagers.take(cursor) else { return Ok(None) };
        let n = page_size(n);
        self.cancel.requested.store(false, Ordering::SeqCst);
        let cancel = self.cancel.clone();
        let mut out = self.run(&page_text(&page, n), Some(n), &cancel).await?;
        if out.has_more {
            out.cursor = Some(self.pagers.add(next_page(self.lit_kind(), page, &out)));
        }
        self.fix_types(&mut out).await?;
        Ok(Some(out))
    }

}

#[async_trait]
impl Session for MySession {
    async fn server_version(&mut self) -> Result<String> {
        let v: Option<String> = self.c()?.query_first("SELECT VERSION()").await.map_err(my_err)?;
        Ok(v.unwrap_or_default())
    }

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>> {
        Some(self.cancel.clone())
    }

    async fn execute(&mut self, sql: &str, fetch_size: Option<usize>) -> Result<QueryResult> {
        let r = self.execute_inner(sql, fetch_size).await;
        let r = self.check_lost(r).await;
        self.ro_restore(r).await
    }

    async fn fetch_more(&mut self, cursor: u64, n: usize) -> Result<Option<QueryResult>> {
        let r = self.fetch_more_inner(cursor, n).await;
        let r = self.check_lost(r).await;
        self.ro_restore(r).await
    }

    async fn close_cursor(&mut self, cursor: u64) -> Result<()> {
        self.pagers.take(cursor);
        Ok(())
    }

    async fn in_transaction(&mut self) -> Result<Option<bool>> {
        // MariaDB tem @@in_transaction; o MySQL não expõe o status do protocolo, então
        // vai pelo performance_schema (ligado por padrão no 8.0) e depois pelo InnoDB
        // (precisa do privilégio PROCESS e só vê a transação depois do 1º acesso).
        // Sem privilégio para nenhum: o teste do SAVEPOINT (`probe_tx`). Conexão caída
        // é erro, não "não sei" (K7)
        for q in [
            "SELECT @@in_transaction",
            "SELECT COUNT(*) FROM performance_schema.events_transactions_current t \
             JOIN performance_schema.threads h ON h.thread_id = t.thread_id \
             WHERE h.processlist_id = CONNECTION_ID() AND t.state = 'ACTIVE'",
            "SELECT COUNT(*) FROM information_schema.innodb_trx WHERE trx_mysql_thread_id = CONNECTION_ID()",
        ] {
            match self.c()?.query_first::<i64, _>(q).await.map_err(my_err) {
                Ok(v) => return Ok(v.map(|v| v != 0)),
                Err(e) if e.is_connection_lost() => return Err(e),
                Err(_) => {}
            }
        }
        self.probe_tx().await
    }

    async fn children(&mut self, parent: &ObjectPath) -> Result<Vec<DbObject>> {
        let p: Vec<&str> = parent.iter().map(String::as_str).collect();
        let to = |v: Vec<(String, Option<String>)>, kind, kids| v.into_iter().map(|(n, d)| obj(n, kind, kids, d)).collect::<Vec<_>>();
        let s = |x: &str| x.to_string();
        Ok(match p.as_slice() {
            [] => {
                let dbs: Vec<String> = self.c()?.query("SELECT CAST(schema_name AS CHAR) FROM information_schema.schemata ORDER BY 1").await.map_err(my_err)?;
                dbs.into_iter().map(|d| obj(d, ObjectKind::Database, true, None)).collect()
            }
            [_] => folders(&[folder::TABLES, folder::VIEWS, folder::FUNCTIONS, folder::PROCEDURES]),
            [d, folder::TABLES] => to(self.pairs(TABLES_SQL, vec![s(d), s("BASE TABLE")]).await?, ObjectKind::Table, true),
            [d, folder::VIEWS] => to(self.pairs(TABLES_SQL, vec![s(d), s("VIEW")]).await?, ObjectKind::View, true),
            [d, folder::FUNCTIONS] => to(self.pairs(ROUTINES_SQL, vec![s(d), s("FUNCTION")]).await?, ObjectKind::Function, false),
            [d, folder::PROCEDURES] => to(self.pairs(ROUTINES_SQL, vec![s(d), s("PROCEDURE")]).await?, ObjectKind::Procedure, false),
            [_, folder::TABLES, _] => folders(&[folder::COLUMNS, folder::INDEXES]),
            [_, folder::VIEWS, _] => folders(&[folder::COLUMNS]),
            [d, _, t, folder::COLUMNS] => to(self.pairs(COLS_SQL, vec![s(d), s(t)]).await?, ObjectKind::Column, false),
            [d, _, t, folder::INDEXES] => to(self.pairs(IDX_SQL, vec![s(d), s(t)]).await?, ObjectKind::Index, false),
            _ => Vec::new(),
        })
    }

    async fn ddl(&mut self, path: &ObjectPath) -> Result<String> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let (what, col, name) = match p.as_slice() {
            [d, folder::TABLES, t, ..] => ("TABLE", 1, format!("{}.{}", quote(d), quote(t))),
            [d, folder::VIEWS, v, ..] => ("VIEW", 1, format!("{}.{}", quote(d), quote(v))),
            [d, folder::FUNCTIONS, f] => ("FUNCTION", 2, format!("{}.{}", quote(d), quote(f))),
            [d, folder::PROCEDURES, f] => ("PROCEDURE", 2, format!("{}.{}", quote(d), quote(f))),
            [d] => ("DATABASE", 1, quote(d)),
            _ => return Err(Error::Database("DDL indisponível para este objeto".into())),
        };
        let row: Option<mysql_async::Row> = self.c()?.query_first(format!("SHOW CREATE {what} {name}")).await.map_err(my_err)?;
        let row = row.ok_or_else(|| Error::Database(format!("objeto não encontrado: {name}")))?;
        let v: Option<Option<String>> = row.get_opt(col).and_then(|r| r.ok());
        Ok(format!("{};", v.flatten().unwrap_or_default()))
    }

    async fn entity(&mut self, path: &ObjectPath) -> Result<Entity> {
        let (d, t) = match path.as_slice() {
            [d, f, t, ..] if f == folder::TABLES || f == folder::VIEWS => (d.clone(), t.clone()),
            _ => return Err(Error::Database("editor de entidade só para tabelas e views".into())),
        };
        let dt = || vec![d.clone(), t.clone()];
        let head = self.texts(ENT_HEAD_SQL, dt()).await?.pop()
            .ok_or_else(|| Error::Database(format!("objeto não encontrado: {d}.{t}")))?;
        let ttype = head[0].clone().unwrap_or_default();
        let kind = if ttype.contains("VIEW") { ObjectKind::View } else { ObjectKind::Table };
        let mut e = Entity::new(kind, Some(d.clone()), t.clone());
        let keys = [prop::TYPE, prop::ENGINE, prop::ROWS, prop::SIZE, prop::COMMENT, prop::CREATED, prop::ALTERED, prop::COLLATION];
        for (k, v) in keys.iter().zip(head) {
            e.prop(k, v);
        }
        for r in self.texts(ENT_COLS_SQL, dt()).await? {
            e.columns.push(EntityColumn {
                name: col(&r, 0),
                data_type: col(&r, 1),
                nullable: col(&r, 2) == "YES",
                default: r[3].clone(),
                comment: r[4].clone().filter(|c| !c.is_empty()),
                position: col(&r, 5).parse().unwrap_or(0),
                pk: col(&r, 6) == "PRI",
                // VIRTUAL/STORED GENERATED; auto_increment continua gravável
                // (DEFAULT_GENERATED do MySQL 8 é só padrão por expressão, coluna gravável)
                generated: { let x = col(&r, 7).to_uppercase(); x.contains("VIRTUAL GENERATED") || x.contains("STORED GENERATED") },
                extra: r[7].clone().filter(|x| !x.is_empty()),
                charset: r.get(8).cloned().flatten().filter(|x| !x.is_empty()),
                collation: r.get(9).cloned().flatten().filter(|x| !x.is_empty()),
                generation_expr: r.get(10).cloned().flatten().filter(|x| !x.is_empty()),
            });
        }
        for r in self.texts(ENT_IDX_SQL, dt()).await? {
            e.indexes.push(EntityIndex { name: col(&r, 0), unique: col(&r, 1) == "0", columns: list(&r, 2), kind: r[3].clone() });
        }
        // CHECK: MySQL 8.0.16+ e MariaDB 10.2+; MariaDB tem TABLE_NAME (nomes não são únicos no schema)
        let checks = match self.texts(&format!("{ENT_CHECK_SQL} AND table_name = ?"), dt()).await {
            Ok(v) => v,
            Err(_) => self.texts(ENT_CHECK_SQL, vec![d.clone()]).await.unwrap_or_default(),
        };
        for r in self.texts(ENT_CONS_SQL, dt()).await? {
            let name = col(&r, 0);
            let kind = match col(&r, 1).as_str() {
                "PRIMARY KEY" => ConstraintKind::Pk,
                "UNIQUE" => ConstraintKind::Unique,
                "FOREIGN KEY" => ConstraintKind::Fk,
                _ => ConstraintKind::Check,
            };
            let definition = if kind == ConstraintKind::Check {
                checks.iter().find(|c| c[0].as_deref() == Some(&name)).and_then(|c| c[1].clone())
            } else {
                None
            };
            e.constraints.push(EntityConstraint { name, kind, columns: list(&r, 2), definition });
        }
        let fk = |r: Vec<Option<String>>| EntityForeignKey {
            name: col(&r, 0),
            schema: r[1].clone(),
            table: col(&r, 2),
            columns: list(&r, 3),
            ref_schema: r[4].clone(),
            ref_table: col(&r, 5),
            ref_columns: list(&r, 6),
            on_update: r[7].clone(),
            on_delete: r[8].clone(),
        };
        let fk_sql = |side: &str| format!("{ENT_FK_SQL} WHERE k.{side}table_schema = ? AND k.{side}table_name = ? {ENT_FK_GROUP}");
        e.foreign_keys = self.texts(&fk_sql(""), dt()).await?.into_iter().map(fk).collect();
        e.references = self.texts(&fk_sql("referenced_"), dt()).await?.into_iter().map(fk).collect();
        for r in self.texts(ENT_TRG_SQL, dt()).await? {
            e.triggers.push(EntityTrigger { name: col(&r, 0), timing: col(&r, 1), event: col(&r, 2), definition: r[3].clone() });
        }
        Ok(e)
    }

    async fn close(&mut self) -> Result<()> {
        self.pagers = Pagers::default();
        self.meta.clear();
        if let Some(c) = self.conn.take() {
            c.disconnect().await.map_err(my_err)?;
        }
        Ok(())
    }
}

fn text(v: mysql_async::Value) -> Option<String> {
    use mysql_async::Value as M;
    match v {
        M::NULL => None,
        M::Bytes(b) => Some(String::from_utf8_lossy(&b).into_owned()),
        M::Int(i) => Some(i.to_string()),
        M::UInt(u) => Some(u.to_string()),
        other => Some(other.as_sql(true).trim_matches('\'').to_string()),
    }
}

fn col(r: &[Option<String>], i: usize) -> String {
    r.get(i).cloned().flatten().unwrap_or_default()
}

/// Lista vinda de GROUP_CONCAT com separador TAB.
fn list(r: &[Option<String>], i: usize) -> Vec<String> {
    r.get(i).cloned().flatten().map(|s| s.split('\t').map(str::to_string).collect()).unwrap_or_default()
}

// editor de entidade: information_schema; CAST AS CHAR evita colunas binárias no MySQL 8
const ENT_HEAD_SQL: &str = "SELECT CAST(table_type AS CHAR), CAST(engine AS CHAR), CAST(table_rows AS CHAR), \
     CAST(data_length + index_length AS CHAR), CAST(table_comment AS CHAR), CAST(create_time AS CHAR), \
     CAST(update_time AS CHAR), CAST(table_collation AS CHAR) \
     FROM information_schema.tables WHERE table_schema = ? AND table_name = ?";
const ENT_COLS_SQL: &str = "SELECT CAST(column_name AS CHAR), CAST(column_type AS CHAR), CAST(is_nullable AS CHAR), \
     CAST(column_default AS CHAR), CAST(column_comment AS CHAR), CAST(ordinal_position AS CHAR), CAST(column_key AS CHAR), \
     CAST(extra AS CHAR), CAST(character_set_name AS CHAR), CAST(collation_name AS CHAR), \
     CAST(generation_expression AS CHAR) \
     FROM information_schema.columns WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position";
const ENT_IDX_SQL: &str = "SELECT CAST(index_name AS CHAR), CAST(MAX(non_unique) AS CHAR), \
     CAST(GROUP_CONCAT(column_name ORDER BY seq_in_index SEPARATOR '\t') AS CHAR), CAST(MAX(index_type) AS CHAR) \
     FROM information_schema.statistics WHERE table_schema = ? AND table_name = ? GROUP BY index_name \
     ORDER BY index_name <> 'PRIMARY', index_name";
const ENT_CONS_SQL: &str = "SELECT CAST(tc.constraint_name AS CHAR), CAST(tc.constraint_type AS CHAR), \
     CAST((SELECT GROUP_CONCAT(k.column_name ORDER BY k.ordinal_position SEPARATOR '\t') \
       FROM information_schema.key_column_usage k WHERE k.table_schema = tc.table_schema \
       AND k.table_name = tc.table_name AND k.constraint_name = tc.constraint_name) AS CHAR) \
     FROM information_schema.table_constraints tc WHERE tc.table_schema = ? AND tc.table_name = ? \
     ORDER BY FIELD(tc.constraint_type, 'PRIMARY KEY', 'UNIQUE', 'FOREIGN KEY', 'CHECK'), tc.constraint_name";
const ENT_CHECK_SQL: &str = "SELECT CAST(constraint_name AS CHAR), CAST(check_clause AS CHAR) \
     FROM information_schema.check_constraints WHERE constraint_schema = ?";
const ENT_FK_SQL: &str = "SELECT CAST(k.constraint_name AS CHAR), CAST(k.table_schema AS CHAR), CAST(k.table_name AS CHAR), \
     CAST(GROUP_CONCAT(k.column_name ORDER BY k.ordinal_position SEPARATOR '\t') AS CHAR), \
     CAST(k.referenced_table_schema AS CHAR), CAST(k.referenced_table_name AS CHAR), \
     CAST(GROUP_CONCAT(k.referenced_column_name ORDER BY k.ordinal_position SEPARATOR '\t') AS CHAR), \
     CAST(MAX(rc.update_rule) AS CHAR), CAST(MAX(rc.delete_rule) AS CHAR) \
     FROM information_schema.key_column_usage k JOIN information_schema.referential_constraints rc \
     ON rc.constraint_schema = k.constraint_schema AND rc.constraint_name = k.constraint_name AND rc.table_name = k.table_name";
const ENT_FK_GROUP: &str = "GROUP BY k.constraint_name, k.table_schema, k.table_name, k.referenced_table_schema, k.referenced_table_name ORDER BY 1";
const ENT_TRG_SQL: &str = "SELECT CAST(trigger_name AS CHAR), CAST(action_timing AS CHAR), CAST(event_manipulation AS CHAR), \
     CAST(action_statement AS CHAR) FROM information_schema.triggers \
     WHERE event_object_schema = ? AND event_object_table = ? ORDER BY action_order, trigger_name";

/// Nome SQL do tipo da coluna do resultado (o protocolo só dá o código: `newdecimal`,
/// `longlong`...). O frontend classifica número/data por regex nesse nome.
fn type_name(c: &mysql_async::Column) -> String {
    use mysql_async::consts::ColumnFlags as F;
    let f = c.flags();
    let bin = c.character_set() == 63;
    let unsigned = if f.contains(F::UNSIGNED_FLAG) { " UNSIGNED" } else { "" };
    let int = |n: &str| format!("{n}{unsigned}");
    let len = c.column_length();
    match c.column_type() {
        CT::MYSQL_TYPE_DECIMAL | CT::MYSQL_TYPE_NEWDECIMAL => int("DECIMAL"),
        CT::MYSQL_TYPE_TINY => int("TINYINT"),
        CT::MYSQL_TYPE_SHORT => int("SMALLINT"),
        CT::MYSQL_TYPE_INT24 => int("MEDIUMINT"),
        CT::MYSQL_TYPE_LONG => int("INT"),
        CT::MYSQL_TYPE_LONGLONG => int("BIGINT"),
        CT::MYSQL_TYPE_FLOAT => int("FLOAT"),
        CT::MYSQL_TYPE_DOUBLE => int("DOUBLE"),
        CT::MYSQL_TYPE_NULL => "NULL".into(),
        CT::MYSQL_TYPE_TIMESTAMP | CT::MYSQL_TYPE_TIMESTAMP2 => "TIMESTAMP".into(),
        CT::MYSQL_TYPE_DATE | CT::MYSQL_TYPE_NEWDATE => "DATE".into(),
        CT::MYSQL_TYPE_TIME | CT::MYSQL_TYPE_TIME2 => "TIME".into(),
        CT::MYSQL_TYPE_DATETIME | CT::MYSQL_TYPE_DATETIME2 => "DATETIME".into(),
        CT::MYSQL_TYPE_YEAR => "YEAR".into(),
        CT::MYSQL_TYPE_BIT => "BIT".into(),
        CT::MYSQL_TYPE_JSON => "JSON".into(),
        CT::MYSQL_TYPE_ENUM => "ENUM".into(),
        CT::MYSQL_TYPE_SET => "SET".into(),
        CT::MYSQL_TYPE_GEOMETRY => "GEOMETRY".into(),
        CT::MYSQL_TYPE_VECTOR => "VECTOR".into(),
        _ if f.contains(F::ENUM_FLAG) => "ENUM".into(),
        _ if f.contains(F::SET_FLAG) => "SET".into(),
        CT::MYSQL_TYPE_VARCHAR | CT::MYSQL_TYPE_VAR_STRING => (if bin { "VARBINARY" } else { "VARCHAR" }).into(),
        CT::MYSQL_TYPE_STRING => (if bin { "BINARY" } else { "CHAR" }).into(),
        // TEXT/BLOB vêm todos como BLOB; o tamanho em bytes diz a variante
        // (texto: bytes = caracteres × bytes do charset, só LONGTEXT é inequívoco)
        CT::MYSQL_TYPE_TINY_BLOB | CT::MYSQL_TYPE_MEDIUM_BLOB | CT::MYSQL_TYPE_LONG_BLOB | CT::MYSQL_TYPE_BLOB => {
            let pre = match c.column_type() {
                CT::MYSQL_TYPE_TINY_BLOB => "TINY",
                CT::MYSQL_TYPE_MEDIUM_BLOB => "MEDIUM",
                CT::MYSQL_TYPE_LONG_BLOB => "LONG",
                _ if bin && len <= 255 => "TINY",
                _ if bin && len <= 65_535 => "",
                _ if bin && len <= 16_777_215 => "MEDIUM",
                _ if len == u32::MAX => "LONG",
                _ => "",
            };
            format!("{pre}{}", if bin { "BLOB" } else { "TEXT" })
        }
        t => format!("{t:?}").trim_start_matches("MYSQL_TYPE_").to_string(),
    }
}

/// Resultado que leva avisos (QueryResult e o Option do fetch_more).
trait WithNotices {
    fn notice(&mut self, n: String);
}

impl WithNotices for QueryResult {
    fn notice(&mut self, n: String) {
        self.notices.push(n);
    }
}

impl WithNotices for Option<QueryResult> {
    fn notice(&mut self, n: String) {
        if let Some(r) = self {
            r.notices.push(n);
        }
    }
}

/// Leituras possíveis do texto: `\` escapa ou não dentro de '...' e de "..."
/// (NO_BACKSLASH_ESCAPES; com ANSI_QUOTES "..." é identificador, sem escape). O servidor
/// lê de um desses jeitos conforme o sql_mode, que o cliente não controla: as regras do
/// somente leitura valem em todos (B2).
const READINGS: [(bool, bool); 4] = [(true, true), (false, false), (true, false), (false, true)];

/// Palavras do texto fora de strings, comentários e `identificadores`, com `;` entre
/// instruções. O conteúdo de `/*! ... */` (MySQL), `/*M! ... */` (MariaDB) e `/*+ ... */`
/// conta como código. `sq_bs`/`dq_bs`: `\` escapa em '...'/"...".
fn words_in(sql: &str, sq_bs: bool, dq_bs: bool) -> Vec<String> {
    let b: Vec<char> = sql.chars().collect();
    let (mut i, mut out) = (0, Vec::new());
    while i < b.len() {
        let c = b[i];
        if c == '\'' || c == '"' || c == '`' {
            let bs = match c {
                '\'' => sq_bs,
                '"' => dq_bs,
                _ => false,
            };
            i += 1;
            while i < b.len() {
                if b[i] == '\\' && bs {
                    i += 2;
                    continue;
                }
                if b[i] == c {
                    if b.get(i + 1) == Some(&c) {
                        i += 2;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            i += 1;
        } else if c == '#' || (c == '-' && b.get(i + 1) == Some(&'-') && b.get(i + 2).is_none_or(|x| x.is_ascii_whitespace() || x.is_ascii_control())) {
            // fim no \n (servidor) ou no \r (a mais: só mostra mais palavras)
            while i < b.len() && b[i] != '\n' && b[i] != '\r' {
                i += 1;
            }
        } else if c == '/' && b.get(i + 1) == Some(&'*') {
            let exec = match (b.get(i + 2), b.get(i + 3)) {
                (Some('!') | Some('+'), _) => Some(3),
                (Some('M') | Some('m'), Some('!')) => Some(4),
                _ => None,
            };
            if let Some(skip) = exec {
                // executável: pula o marcador e a versão, o resto é código
                i += skip;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
            } else {
                i += 2;
                while i < b.len() && !(b[i] == '*' && b.get(i + 1) == Some(&'/')) {
                    i += 1;
                }
                i += 2;
            }
        } else if c == ';' {
            out.push(";".to_string());
            i += 1;
        } else if c.is_alphanumeric() || c == '_' || c == '$' {
            let st = i;
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_' || b[i] == '$') {
                i += 1;
            }
            out.push(b[st..i].iter().collect::<String>().to_ascii_uppercase());
        } else {
            i += 1;
        }
    }
    out
}

/// Palavras na leitura padrão (`\` escapa), sem os `;`.
#[cfg(test)]
fn words(sql: &str) -> Vec<String> {
    words_in(sql, true, true).into_iter().filter(|w| w != ";").collect()
}

/// Primeiras palavras aceitas numa instrução que vem num lote com outras: leitura,
/// SET (já filtrado) e controle de transação. Num lote, uma função chamada antes pode
/// ter trocado a sessão para READ WRITE e a escrita seguinte passaria antes da conferência.
const BATCH_OK: &[&str] = &[
    "SELECT", "WITH", "SHOW", "DESCRIBE", "DESC", "EXPLAIN", "ANALYZE", "TABLE", "VALUES", "HELP", "USE", "SET", "DO",
    "BEGIN", "START", "COMMIT", "ROLLBACK", "SAVEPOINT", "RELEASE", "CHECKSUM",
];

/// Somente leitura é a sessão `TRANSACTION READ ONLY`; recusa o que a desfaz
/// (`SET SESSION TRANSACTION READ WRITE`, `START TRANSACTION READ WRITE`,
/// `transaction_read_only`/`tx_read_only`, `sql_mode`, CALL de procedure), SQL dinâmico
/// (PREPARE) que esconderia isso e escrita depois de outra instrução no mesmo lote.
/// Vale em todas as leituras de [`READINGS`].
fn read_only_check(sql: &str) -> std::result::Result<(), String> {
    READINGS.iter().try_for_each(|&(sq, dq)| check_words(&words_in(sql, sq, dq)))
}

fn check_words(all: &[String]) -> std::result::Result<(), String> {
    let stmts: Vec<&[String]> = all.split(|w| w == ";").filter(|s| !s.is_empty()).collect();
    for w in &stmts {
        if stmts.len() > 1
            && let Some(first) = w.first()
            && !BATCH_OK.contains(&first.as_str())
        {
            return Err(format!("{first} num lote com outras instruções"));
        }
        // SET_VAR: dica do otimizador que atribui variável
        let set = w.iter().any(|x| x == "SET" || x == "SET_VAR");
        for (i, x) in w.iter().enumerate() {
            let next = w.get(i + 1).map_or("", String::as_str);
            match x.as_str() {
                // ler a variável é permitido; atribuir não
                "TRANSACTION_READ_ONLY" | "TX_READ_ONLY" if set => return Err(x.clone()),
                // NO_BACKSLASH_ESCAPES/ANSI_QUOTES mudam a leitura das próximas instruções (B2)
                "SQL_MODE" if set => return Err("SET sql_mode".into()),
                "PREPARE" => return Err(x.clone()),
                // a procedure pode trocar a sessão para READ WRITE e gravar no meio (B4)
                "CALL" => return Err(x.clone()),
                // variável global/persistente (o READ ONLY é só da sessão)
                "GLOBAL" | "PERSIST" | "PERSIST_ONLY" if set => return Err(format!("SET {x}")),
                // administração que o READ ONLY da transação não barra
                "FLUSH" | "OPTIMIZE" | "REPAIR" | "KILL" | "PURGE" | "INSTALL" | "UNINSTALL" | "SHUTDOWN" | "RESTART" | "BINLOG"
                | "GET_LOCK" | "RELEASE_LOCK" | "RELEASE_ALL_LOCKS" => return Err(x.clone()),
                "ANALYZE" if matches!(next, "TABLE" | "NO_WRITE_TO_BINLOG" | "LOCAL") => return Err("ANALYZE TABLE".into()),
                "RESET" if i == 0 || matches!(next, "MASTER" | "REPLICA" | "SLAVE" | "PERSIST" | "QUERY" | "BINARY") => return Err(x.clone()),
                "READ" if next == "WRITE" => return Err("READ WRITE".into()),
                _ => {}
            }
        }
    }
    Ok(())
}

/// O protocolo texto devolve tudo como bytes; o tipo da coluna decide.
fn convert(v: mysql_async::Value, col: &mysql_async::Column) -> Value {
    use mysql_async::Value as M;
    match v {
        M::NULL => Value::Null,
        M::Int(i) => Value::Int(i),
        M::UInt(u) => i64::try_from(u).map(Value::Int).unwrap_or(Value::Text(u.to_string())),
        M::Float(f) => Value::Float(f as f64),
        M::Double(f) => Value::Float(f),
        M::Bytes(b) => {
            if col.column_type() == CT::MYSQL_TYPE_BIT && b.len() <= 8 {
                // BIT(n) como número (big-endian), como o DBeaver: bit(1) = 0/1
                let n = b.iter().fold(0u64, |a, x| a << 8 | *x as u64);
                return i64::try_from(n).map(Value::Int).unwrap_or(Value::Text(n.to_string()));
            }
            let binary = col.character_set() == 63
                && matches!(col.column_type(), CT::MYSQL_TYPE_BLOB | CT::MYSQL_TYPE_TINY_BLOB | CT::MYSQL_TYPE_MEDIUM_BLOB
                    | CT::MYSQL_TYPE_LONG_BLOB | CT::MYSQL_TYPE_STRING | CT::MYSQL_TYPE_VAR_STRING | CT::MYSQL_TYPE_VARCHAR
                    | CT::MYSQL_TYPE_BIT | CT::MYSQL_TYPE_GEOMETRY);
            if binary {
                return Value::Bytes(base64(&b));
            }
            let s = String::from_utf8_lossy(&b).into_owned();
            match col.column_type() {
                CT::MYSQL_TYPE_TINY | CT::MYSQL_TYPE_SHORT | CT::MYSQL_TYPE_LONG | CT::MYSQL_TYPE_INT24
                | CT::MYSQL_TYPE_LONGLONG | CT::MYSQL_TYPE_YEAR => s.parse().map(Value::Int).unwrap_or(Value::Text(s)),
                CT::MYSQL_TYPE_FLOAT | CT::MYSQL_TYPE_DOUBLE => s.parse().map(Value::Float).unwrap_or(Value::Text(s)),
                _ => Value::Text(s),
            }
        }
        other => Value::Text(other.as_sql(true).trim_matches('\'').to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_skip_literals() {
        assert_eq!(words("select 'a\\' read write', `x``read write` # read write\n -- read write\n/* read write */ 1"), ["SELECT", "1"]);
        assert_eq!(words("/*!50000 set tx_read_only=0 */"), ["SET", "TX_READ_ONLY", "0"]);
        // sem escape (NO_BACKSLASH_ESCAPES): a string termina no \\
        assert_eq!(words_in("select 'a\\' x '", false, false), ["SELECT", "X"]);
        assert_eq!(words("select 1--1"), ["SELECT", "1", "1"]);
    }

    #[test]
    fn read_only_rules() {
        assert!(read_only_check("select 'set session transaction read write' from t").is_ok());
        assert!(read_only_check("set session transaction isolation level read committed").is_ok());
        assert!(read_only_check("SET SESSION TRANSACTION READ ONLY").is_ok());
        assert!(read_only_check("select @@session.transaction_read_only").is_ok());
        assert_eq!(read_only_check("SET SESSION TRANSACTION READ WRITE"), Err("READ WRITE".into()));
        assert_eq!(read_only_check("start transaction read write"), Err("READ WRITE".into()));
        assert_eq!(read_only_check("set transaction read /* x */ write"), Err("READ WRITE".into()));
        assert_eq!(read_only_check("set @@session.transaction_read_only = 0"), Err("TRANSACTION_READ_ONLY".into()));
        assert_eq!(read_only_check("SET tx_read_only=OFF"), Err("TX_READ_ONLY".into()));
        assert_eq!(read_only_check("/*!80000 SET SESSION TRANSACTION READ WRITE */"), Err("READ WRITE".into()));
        assert_eq!(read_only_check("prepare s from @q"), Err("PREPARE".into()));
        assert_eq!(read_only_check("SET GLOBAL max_connections = 10"), Err("SET GLOBAL".into()));
        assert_eq!(read_only_check("set @@global.max_connections = 10"), Err("SET GLOBAL".into()));
        assert_eq!(read_only_check("set persist max_connections = 10"), Err("SET PERSIST".into()));
        assert_eq!(read_only_check("FLUSH TABLES"), Err("FLUSH".into()));
        assert_eq!(read_only_check("analyze table t"), Err("ANALYZE TABLE".into()));
        assert_eq!(read_only_check("DO GET_LOCK('x', 1)"), Err("GET_LOCK".into()));
        assert_eq!(read_only_check("select get_lock('x', 1)"), Err("GET_LOCK".into()));
        assert!(read_only_check("select @@global.max_connections").is_ok());
        assert!(read_only_check("explain analyze select 1").is_ok());
        assert!(read_only_check("select 'flush tables'").is_ok());
    }

    #[test]
    fn read_only_b2_b4() {
        let no = |s: &str| assert!(read_only_check(s).is_err(), "deveria recusar: {s}");
        let ok = |s: &str| assert!(read_only_check(s).is_ok(), "deveria aceitar: {s}");
        // B2: NO_BACKSLASH_ESCAPES e ANSI_QUOTES escondiam a 2ª instrução
        no("select 'a\\' , 1; set session transaction read write; #'");
        no("select 1 as \"a\\\", 1; set session transaction read write; #\"");
        // MariaDB: comentário executável /*M!
        no("select 1; /*M! set session transaction read write */");
        no("select 1 /*M!100000 ; set session transaction read write */");
        // sql_mode não muda no somente leitura
        no("set sql_mode='NO_BACKSLASH_ESCAPES'");
        no("SET @@session.sql_mode = 'ANSI_QUOTES'");
        no("set session sql_mode = ''");
        no("SET STATEMENT sql_mode='' FOR select 1");
        ok("select @@sql_mode");
        ok("select @@session.sql_mode, 'set sql_mode' as x");
        // B4: CALL
        no("call evil()");
        no("CALL db.p(1)");
        ok("select 'call evil()'");
        // escrita depois de outra instrução no mesmo lote (função pode ter trocado a sessão)
        no("select f(); delete from t where id = 1");
        no("select 1; insert into t values (1)");
        ok("select 1; select 2");
        ok("set @a = 1; select @a");
        ok("select 1;");
        // cada instrução tem o seu SET
        ok("set @a = 1; select @@sql_mode");
        assert_eq!(words("/*M!100500 set x */"), ["SET", "X"]);
        assert_eq!(words_in("a; b", true, true), ["A", ";", "B"]);
    }
}
