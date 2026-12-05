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
    /// A conexão com o banco caiu (socket fechado, sessão derrubada pelo servidor).
    /// Cada driver decide pelo tipo/código do erro, nunca pelo texto da mensagem:
    /// `RAISE EXCEPTION 'connection closed'` ou uma tabela "broken pipe" são erros comuns.
    #[error("{0}")]
    ConnectionLost(String),
    #[error("E/S: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// A conexão já aberta caiu (VPN, servidor reiniciado, socket fechado por inatividade).
    /// Só pelo tipo do erro: E/S ou [`Error::ConnectionLost`], que os drivers montam a
    /// partir do código (SQLSTATE 57P0x/FATAL no PG, 2006/2013/4031 no MySQL, Msg 596 e
    /// nível >= 20 no SQL Server, erro de E/S da biblioteca). O texto da mensagem não conta.
    pub fn is_connection_lost(&self) -> bool {
        matches!(self, Error::Io(_) | Error::ConnectionLost(_))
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
        assert!(Error::ConnectionLost("Msg 596, Nível 21: session is in the kill state".into()).is_connection_lost());
        // K6: mensagem com cara de queda, mas é erro comum (RAISE, tabela com esse nome,
        // FDW/dblink): a sessão está viva e não pode ser fechada
        for m in [
            "ERROR: connection closed by peer [P0001]",
            "ERROR: relation \"lost connection\" does not exist [42P01]",
            "ERROR: server closed the connection unexpectedly [08006]",
            "ERRO 1644 (45000): Lost connection to MySQL server during query",
            "ERRO 1146 (42S02): Table 'x.has gone away' doesn't exist",
            "Msg 50000, Nível 16, Estado 1, Linha 1: Connection reset by peer",
            "no such table: broken pipe",
            "57P01: terminating connection due to administrator command",
        ] {
            assert!(!Error::Database(m.into()).is_connection_lost(), "{m}");
        }
        assert!(!Error::Cancelled.is_connection_lost());
        // o texto continua o da mensagem original
        assert_eq!(Error::ConnectionLost("x".into()).to_string(), "x");
    }
}
