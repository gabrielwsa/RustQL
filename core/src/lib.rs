//! Núcleo do dbviwear: modelo de conexões, contrato dos drivers,
//! armazenamento local e utilitários de SQL. Não depende de nenhum banco;
//! cada banco entra depois como uma implementação de [`driver::Driver`].

pub mod dbeaver;
pub mod ddlgen;
pub mod driver;
pub mod edit;
pub mod entity;
pub mod error;
pub mod model;
pub mod paths;
pub mod profile;
pub mod sql;
pub mod store;
pub mod transfer;

pub use error::{Error, Result};
