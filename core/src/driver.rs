//! Contrato que cada banco implementa. A GUI só fala com estas traits.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use serde::Serialize;

use crate::entity::{Entity, SchemaFilter};
use crate::model::{ConnectionConfig, DbObject, DriverKind, ObjectPath, QueryResult};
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

    /// Encerra a conexão; a sessão não deve ser usada depois.
    async fn close(&mut self) -> Result<()>;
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
}
