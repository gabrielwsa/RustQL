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

impl Error {
    /// A conexão já aberta caiu (VPN, servidor reiniciado, socket fechado por inatividade):
    /// dá para reconectar em silêncio e repetir a consulta de leitura.
    pub fn is_connection_lost(&self) -> bool {
        match self {
            Error::Io(_) => true,
            Error::Database(m) => {
                let m = m.to_lowercase();
                const LOST: [&str; 14] = [
                    "broken pipe", "connection reset", "connection closed", "connection aborted", "early eof",
                    "unexpected eof", "os error 32", "os error 104", "os error 103", "server closed the connection",
                    "lost connection", "has gone away", "conexão encerrada", "the connection is closed",
                ];
                LOST.iter().any(|w| m.contains(w))
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_lost() {
        assert!(Error::Io(std::io::Error::from(std::io::ErrorKind::UnexpectedEof)).is_connection_lost());
        assert!(Error::Database("db error: connection closed".into()).is_connection_lost());
        assert!(Error::Database("Lost connection to MySQL server during query".into()).is_connection_lost());
        assert!(!Error::Database("[SQL0204] X not found".into()).is_connection_lost());
        assert!(!Error::Cancelled.is_connection_lost());
    }
}

// o Tauri devolve erros ao frontend como texto
impl serde::Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
    }
}
