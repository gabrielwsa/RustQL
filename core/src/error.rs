use crate::model::DriverKind;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("driver {} ainda não implementado{}", .0.label(),
        if *.0 == DriverKind::Db2 { " (para AS/400 edite a conexão e escolha \"Db2 for IBM i\")" } else { "" })]
    NoDriver(DriverKind),
    #[error("conexão não encontrada: {0}")]
    ConnectionNotFound(String),
    #[error("sessão não aberta: {0}")]
    NotConnected(String),
    /// Servidor fora de alcance (sem VPN/rede, porta fechada, DNS). O frontend
    /// reconhece o prefixo e mostra um aviso no centro da tela.
    #[error("UNREACHABLE|{target}|{detail}")]
    Unreachable { target: String, detail: String },
    /// O frontend reconhece este texto e pede a senha.
    #[error("PASSWORD_REQUIRED")]
    PasswordRequired,
    #[error("consulta cancelada")]
    Cancelled,
    #[error("URL inválida: {0}")]
    InvalidUrl(String),
    #[error("cofre de senhas: {0}")]
    Vault(String),
    #[error("{0}")]
    Database(String),
    #[error("E/S: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

// o Tauri devolve erros ao frontend como texto
impl serde::Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}
