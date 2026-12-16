//! Contrato que cada banco implementa. A GUI só fala com estas traits.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde::Serialize;

use crate::entity::{Entity, SchemaFilter};
use crate::model::{ConnectionConfig, DbObject, DriverKind, ObjectPath, QueryResult, Value};
use crate::{Error, Result};

#[async_trait]
pub trait Driver: Send + Sync {
    fn kind(&self) -> DriverKind;

    /// Abre uma sessão. `password` vem do cofre, nunca do JSON de conexões.
    async fn connect(
        &self,
        cfg: &ConnectionConfig,
        password: Option<&str>,
    ) -> Result<Box<dyn Session>>;
}

/// Cancela a consulta em andamento. Fica fora do lock da sessão, porque
/// enquanto a consulta roda a sessão está ocupada.
#[async_trait]
pub trait CancelHandle: Send + Sync {
    async fn cancel(&self) -> Result<()>;
}

#[async_trait]
pub trait Session: Send {
    /// Versão do servidor, para o "Testar conexão" e a barra de status.
    async fn server_version(&mut self) -> Result<String>;

    fn cancel_handle(&self) -> Option<Arc<dyn CancelHandle>>;

    /// Executa uma instrução. `fetch_size` limita as linhas devolvidas;
    /// `None` busca tudo.
    async fn execute(&mut self, sql: &str, fetch_size: Option<usize>) -> Result<QueryResult>;

    /// Próximas `n` linhas do cursor que `execute` deixou aberto (`QueryResult::cursor`).
    /// `None`: o cursor não existe mais (outra operação na sessão) ou o driver não
    /// guarda cursor; quem chamou refaz a consulta com um limite maior.
    async fn fetch_more(&mut self, _cursor: u64, _n: usize) -> Result<Option<QueryResult>> {
        Ok(None)
    }

    /// Fecha o cursor `cursor` se ele ainda for o aberto (chamado pela tela depois de um
    /// tempo sem "buscar mais", para não segurar transação/recursos no servidor).
    async fn close_cursor(&mut self, _cursor: u64) -> Result<()> {
        Ok(())
    }

    /// Filhos de um nó do navegador; caminho vazio = raiz (bancos/schemas).
    async fn children(&mut self, parent: &ObjectPath) -> Result<Vec<DbObject>>;

    /// DDL de um objeto (aba "Source"/"DDL" do DBeaver).
    async fn ddl(&mut self, path: &ObjectPath) -> Result<String>;

    /// Raiz do navegador só com os schemas/bancos que casam com o filtro.
    /// Padrão: lista tudo e filtra aqui; drivers com muitos schemas (IBM i)
    /// sobrescrevem para filtrar no próprio SQL.
    async fn root(&mut self, filter: &SchemaFilter) -> Result<Vec<DbObject>> {
        Ok(filter.apply(self.children(&Vec::new()).await?))
    }

    /// Estrutura de uma tabela/view para o editor de entidade.
    async fn entity(&mut self, path: &ObjectPath) -> Result<Entity> {
        Err(Error::Database(format!("editor de entidade não suportado por este driver ({})", path.join("/"))))
    }

    /// Transação feita pelo driver (protocolo), para bancos onde BEGIN/COMMIT em SQL
    /// não servem (Db2 for i: autocommit + controle de compromisso). `Ok(false)`: o
    /// driver não faz; use o SQL de `edit::transaction`.
    async fn tx_begin(&mut self) -> Result<bool> {
        Ok(false)
    }

    /// Fim da transação aberta por `tx_begin`: COMMIT (`true`) ou ROLLBACK.
    async fn tx_end(&mut self, _commit: bool) -> Result<()> {
        Err(Error::Database("transação do driver não suportada".into()))
    }

    /// Há transação aberta pelo usuário nesta sessão (BEGIN/START TRANSACTION no
    /// editor)? `Ok(None)`: o driver não sabe dizer. Usado para as gravações do grid
    /// não confirmarem nem desfazerem o trabalho do usuário (SAVEPOINT ou recusa).
    async fn in_transaction(&mut self) -> Result<Option<bool>> {
        Ok(None)
    }

    /// (BT4) "Contar linhas": primeiro `SELECT COUNT(*) FROM (<sql>) t`; se o banco
    /// recusar o embrulho (colunas repetidas, coluna sem nome, CTE no SQL Server,
    /// SQL_CALC_FOUND_ROWS...) e `scan` permitir, roda a própria consulta e conta as
    /// linhas ([`Session::count_scan`]). `scan` só vem `true` para consulta de leitura.
    async fn count(&mut self, sql: &str, scan: bool) -> Result<u64> {
        if scan && !self.count_wrap_ok(sql) {
            return self.count_scan(sql).await;
        }
        let err = match self.execute(&count_sql(sql), None).await {
            Ok(r) => match r.rows.first().and_then(|r| r.first()).and_then(count_value) {
                Some(n) => return Ok(n),
                None => Error::Database("COUNT(*) não devolveu um número".into()),
            },
            Err(e) => e,
        };
        // (BT4) conexão caída/cancelamento não tentam de novo
        if !scan || err.is_connection_lost() || matches!(err, Error::Cancelled) {
            return Err(err);
        }
        self.count_scan(sql).await
    }

    /// (BT4) `false`: o embrulho em subconsulta com certeza não serve (vai direto para
    /// [`Session::count_scan`]).
    fn count_wrap_ok(&self, _sql: &str) -> bool {
        true
    }

    /// (BT4) Conta lendo o resultado em páginas pelo cursor de "buscar mais" (só uma
    /// página na memória); driver sem cursor: lê tudo de uma vez.
    async fn count_scan(&mut self, sql: &str) -> Result<u64> {
        let first = self.execute(sql, Some(COUNT_PAGE)).await?;
        let mut n = first.rows.len() as u64;
        let (mut more, mut cur) = (first.has_more, first.cursor);
        while more {
            let page = match cur {
                Some(c) => self.fetch_more(c, COUNT_PAGE).await?,
                None => None,
            };
            let Some(p) = page else {
                return Ok(self.execute(sql, None).await?.rows.len() as u64);
            };
            n += p.rows.len() as u64;
            (more, cur) = (p.has_more, p.cursor);
        }
        Ok(n)
    }

    /// Encerra a conexão; a sessão não deve ser usada depois.
    async fn close(&mut self) -> Result<()>;
}

/// (BT4) Linhas por página em [`Session::count_scan`].
pub const COUNT_PAGE: usize = 5000;

/// (BT4) Número do `COUNT(*)` (inteiro, ou texto/decimal conforme o driver).
pub fn count_value(v: &Value) -> Option<u64> {
    match v {
        Value::Int(n) => u64::try_from(*n).ok(),
        Value::Float(f) if f.is_finite() && *f >= 0.0 => Some(*f as u64),
        Value::Text(t) => {
            let t = t.trim();
            t.parse().ok().or_else(|| t.strip_suffix(".0").and_then(|x| x.parse().ok()))
        }
        _ => None,
    }
}

/// (BT4) `SELECT COUNT(*) FROM (<sql>) t`: sem `;` no fim; o ORDER BY final sai (não
/// muda a contagem e o SQL Server o recusa em subconsulta), a não ser que haja
/// TOP/LIMIT/OFFSET/FETCH; a quebra de linha protege um comentário `--` no fim.
pub fn count_sql(sql: &str) -> String {
    let mut inner = sql.trim();
    while let Some(x) = inner.strip_suffix(';') {
        inner = x.trim_end();
    }
    let low = inner.to_ascii_lowercase();
    let limited = low
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|w| matches!(w, "top" | "limit" | "offset" | "fetch"));
    let mut body = inner;
    if !limited
        && let Some(cut) = order_by_tail(&low)
    {
        body = inner[..cut].trim_end();
    }
    format!("SELECT COUNT(*) FROM (\n{body}\n) t")
}

/// Início do `ORDER BY ...` final (precedido de espaço, sem `(`, `)`, `'` ou `;` até o fim).
fn order_by_tail(low: &str) -> Option<usize> {
    let b = low.as_bytes();
    let mut from = 0;
    while let Some(off) = low[from..].find("order") {
        let p = from + off;
        from = p + 5;
        if p == 0 || !b[p - 1].is_ascii_whitespace() {
            continue;
        }
        let rest = &low[p + 5..];
        let r1 = rest.trim_start();
        if r1.len() == rest.len() || !r1.starts_with("by") {
            continue;
        }
        let r2 = &r1[2..];
        if r2.trim_start().len() == r2.len() || r2.contains(['(', ')', '\'', ';']) {
            continue;
        }
        // volta sobre os espaços antes do ORDER
        return Some(low[..p].trim_end().len());
    }
    None
}

#[derive(Debug, Clone, Serialize)]
pub struct DriverInfo {
    pub kind: DriverKind,
    pub label: &'static str,
    pub default_port: Option<u16>,
    pub file_based: bool,
    /// já existe implementação registrada
    pub available: bool,
}

#[derive(Default, Clone)]
pub struct DriverRegistry {
    drivers: HashMap<DriverKind, Arc<dyn Driver>>,
}

impl DriverRegistry {
    pub fn register(&mut self, d: Arc<dyn Driver>) {
        self.drivers.insert(d.kind(), d);
    }

    pub fn get(&self, kind: DriverKind) -> Result<Arc<dyn Driver>> {
        self.drivers.get(&kind).cloned().ok_or(Error::NoDriver(kind))
    }

    pub fn catalog(&self) -> Vec<DriverInfo> {
        DriverKind::ALL
            .iter()
            .map(|&k| DriverInfo {
                kind: k,
                label: k.label(),
                default_port: k.default_port(),
                file_based: k.is_file_based(),
                available: self.drivers.contains_key(&k),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_registry_reports_missing_driver() {
        let r = DriverRegistry::default();
        assert!(matches!(r.get(DriverKind::Postgres), Err(Error::NoDriver(DriverKind::Postgres))));
        assert_eq!(r.catalog().len(), DriverKind::ALL.len());
        assert!(r.catalog().iter().all(|d| !d.available));
    }

    #[test]
    fn count_sql_wraps() {
        assert_eq!(count_sql("select * from t;"), "SELECT COUNT(*) FROM (\nselect * from t\n) t");
        assert_eq!(count_sql("select * from t order by a, b desc ;; "), "SELECT COUNT(*) FROM (\nselect * from t\n) t");
        // ORDER BY com limite fica; ORDER BY por expressão com parênteses fica
        assert!(count_sql("select top 5 * from t order by a").contains("order by a"));
        assert!(count_sql("select * from t order by a limit 3").contains("limit 3"));
        assert!(count_sql("select * from t order by f(a)").contains("order by f(a)"));
        // comentário no fim não engole o parêntese
        assert_eq!(count_sql("select 1 -- x"), "SELECT COUNT(*) FROM (\nselect 1 -- x\n) t");
        assert_eq!(count_sql("select a as border from t"), "SELECT COUNT(*) FROM (\nselect a as border from t\n) t");
    }

    #[test]
    fn count_value_kinds() {
        assert_eq!(count_value(&Value::Int(7)), Some(7));
        assert_eq!(count_value(&Value::Text("12".into())), Some(12));
        assert_eq!(count_value(&Value::Text("12.0".into())), Some(12));
        assert_eq!(count_value(&Value::Int(-1)), None);
        assert_eq!(count_value(&Value::Null), None);
    }
}
