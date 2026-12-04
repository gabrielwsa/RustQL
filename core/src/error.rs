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
                const LOST: &[&str] = &[
                    "broken pipe", "connection reset", "connection closed", "connection aborted", "early eof",
                    "unexpected eof", "unexpected-eof", "close_notify", "os error 32", "os error 104", "os error 103",
                    "server closed the connection", "lost connection", "has gone away", "conexão encerrada",
                    "the connection is closed",
                    // MySQL (mysql_async): "Connection to the server is closed."
                    "connection to the server is closed",
                    // MSSQL depois de KILL: "Msg 596 ... session is in the kill state"
                    "msg 596", "kill state",
                    // PG: servidor/administrador derrubou a sessão (57P01 admin_shutdown,
                    // 57P02 crash_shutdown, 57P03 cannot_connect_now)
                    "57p01", "57p02", "terminating connection",
                ];
                LOST.iter().any(|w| m.contains(w))
            }
            _ => false,
        }
    }
}

// o Tauri devolve erros ao frontend como texto
impl serde::Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_string())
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
        // casos do teste ponta a ponta
        for m in [
            "Msg 596, Level 21: Cannot continue the execution because the session is in the kill state.",
            "peer closed connection without sending TLS close_notify: https://docs.rs/rustls/latest/rustls/manual/_03_howto/index.html#unexpected-eof",
            "Connection to the server is closed.",
            "db error: FATAL: terminating connection due to administrator command",
            "57P01: terminating connection due to administrator command",
            "Broken pipe (os error 32)",
            "Connection reset by peer (os error 104)",
        ] {
            assert!(Error::Database(m.into()).is_connection_lost(), "{m}");
        }
        assert!(!Error::Database("duplicate key value violates unique constraint".into()).is_connection_lost());
        assert!(!Error::Database("Msg 547, Level 16: The INSERT statement conflicted".into()).is_connection_lost());
        assert!(!Error::Cancelled.is_connection_lost());
    }
}
