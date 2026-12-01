//! Implementações de [`dbviwear_core::driver::Driver`] por banco.
//!
//! Convenção de caminhos do navegador (o mesmo caminho serve para `ddl`):
//! - bancos com schema: `[schema]` -> pastas `tables|views|functions|procedures|sequences`
//!   -> `[schema, "tables", tabela]` -> pastas `columns|indexes` -> itens.
//! - SQLite (sem schema): `["tables", tabela, "columns"]`.

use std::sync::Arc;

use dbviwear_core::driver::DriverRegistry;

mod common;
#[cfg(feature = "db2i")]
pub mod db2i;
#[cfg(feature = "mssql")]
pub mod mssql;
#[cfg(feature = "mysql")]
pub mod mysql;
#[cfg(feature = "postgres")]
pub mod postgres;
#[cfg(feature = "sqlite")]
pub mod sqlite;

pub use common::folder;

/// Registra todos os drivers compilados.
pub fn register_all(r: &mut DriverRegistry) {
    #[cfg(feature = "postgres")]
    r.register(Arc::new(postgres::PgDriver));
    #[cfg(feature = "mysql")]
    {
        r.register(Arc::new(mysql::MyDriver::mysql()));
        r.register(Arc::new(mysql::MyDriver::mariadb()));
    }
    #[cfg(feature = "sqlite")]
    r.register(Arc::new(sqlite::SqliteDriver));
    #[cfg(feature = "db2i")]
    r.register(Arc::new(db2i::Db2iDriver));
    #[cfg(feature = "mssql")]
    r.register(Arc::new(mssql::MsDriver));
    let _ = r;
}
