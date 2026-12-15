use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Bancos previstos. A lista vem do catálogo de drivers do DBeaver
/// (docs/FUNCIONALIDADES.md); só existir aqui não significa ter driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DriverKind {
    Postgres,
    MySql,
    MariaDb,
    Sqlite,
    MsSql,
    Oracle,
    Db2,
    /// Db2 for IBM i (AS/400) pelos host servers, o mesmo caminho do jt400
    Db2i,
    ClickHouse,
    DuckDb,
}

impl DriverKind {
    pub const ALL: [DriverKind; 10] = [
        Self::Postgres,
        Self::MySql,
        Self::MariaDb,
        Self::Sqlite,
        Self::MsSql,
        Self::Oracle,
        Self::Db2,
        Self::Db2i,
        Self::ClickHouse,
        Self::DuckDb,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Postgres => "PostgreSQL",
            Self::MySql => "MySQL",
            Self::MariaDb => "MariaDB",
            Self::Sqlite => "SQLite",
            Self::MsSql => "SQL Server",
            Self::Oracle => "Oracle",
            Self::Db2 => "IBM Db2 LUW (Linux/Windows)",
            Self::Db2i => "Db2 for IBM i (AS/400)",
            Self::ClickHouse => "ClickHouse",
            Self::DuckDb => "DuckDB",
        }
    }

    pub fn default_port(self) -> Option<u16> {
        match self {
            Self::Postgres => Some(5432),
            Self::MySql | Self::MariaDb => Some(3306),
            Self::MsSql => Some(1433),
            Self::Oracle => Some(1521),
            Self::Db2 => Some(50000),
            Self::ClickHouse => Some(8123),
            // sem porta: o driver consulta o port mapper (449) e cai para 8471
            Self::Sqlite | Self::DuckDb | Self::Db2i => None,
        }
    }

    /// Bancos de arquivo usam `database` como caminho e não têm host.
    pub fn is_file_based(self) -> bool {
        matches!(self, Self::Sqlite | Self::DuckDb)
    }
}

/// Tipo de conexão antigo (DBeaver: Development / Test / Production). Só é lido
/// para a migração para perfis ([`crate::profile`]); não é mais gravado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionType {
    #[default]
    Dev,
    Test,
    Prod,
}

/// Como autenticar no servidor SSH.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SshAuth {
    #[default]
    Password,
    /// chave privada (`key_path`; vazio = ~/.ssh/id_*)
    Key,
    /// ssh-agent (SSH_AUTH_SOCK)
    Agent,
}

/// Túnel SSH: o banco é acessado a partir do servidor SSH (host/porta da conexão
/// são resolvidos lá). `host` pode ser um alias do ~/.ssh/config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshTunnel {
    pub host: String,
    #[serde(default = "ssh_port")]
    pub port: u16,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub auth: SshAuth,
    /// caminho da chave privada; senha/passphrase ficam no cofre, nunca aqui
    #[serde(default)]
    pub key_path: Option<String>,
}

fn ssh_port() -> u16 {
    22
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionConfig {
    pub id: Uuid,
    pub name: String,
    pub driver: DriverKind,
    #[serde(default)]
    pub host: String,
    pub port: Option<u16>,
    /// nome do banco, ou caminho do arquivo em bancos de arquivo
    #[serde(default)]
    pub database: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub folder: Option<String>,
    /// legado: migrado para `profile_id`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conn_type: Option<ConnectionType>,
    /// perfil (cor + política de alteração); None = neutro
    #[serde(default)]
    pub profile_id: Option<Uuid>,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub ssh: Option<SshTunnel>,
    /// guardar a senha no cofre do sistema (Secret Service / Keychain / Credential Manager)
    #[serde(default)]
    pub save_password: bool,
    /// propriedades específicas do driver (como as "driver properties" do DBeaver).
    /// Db2 for i: `libraries` (lista separada por vírgula), `naming` (`sql`|`system`).
    #[serde(default)]
    pub properties: std::collections::BTreeMap<String, String>,
}

impl ConnectionConfig {
    pub fn new(name: impl Into<String>, driver: DriverKind) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            driver,
            host: if driver.is_file_based() { String::new() } else { "localhost".into() },
            port: driver.default_port(),
            database: String::new(),
            user: String::new(),
            folder: None,
            conn_type: None,
            profile_id: None,
            read_only: false,
            ssh: None,
            save_password: false,
            properties: Default::default(),
        }
    }

    pub fn needs_password(&self) -> bool {
        !self.driver.is_file_based() && !self.user.is_empty()
    }

    /// `postgres://user:senha@host:5432/banco`, `mysql://…`, `sqlite:///caminho.db`.
    /// Devolve a configuração e a senha, se vier na URL.
    pub fn from_url(url: &str) -> crate::Result<(Self, Option<String>)> {
        let bad = || crate::Error::InvalidUrl(url.to_string());
        let url = url.trim();
        let url = url.strip_prefix("jdbc:").unwrap_or(url);
        let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
        let driver = match scheme.to_ascii_lowercase().as_str() {
            "postgres" | "postgresql" => DriverKind::Postgres,
            "mysql" => DriverKind::MySql,
            "mariadb" => DriverKind::MariaDb,
            "sqlite" | "sqlite3" => DriverKind::Sqlite,
            "duckdb" => DriverKind::DuckDb,
            "sqlserver" | "mssql" => DriverKind::MsSql,
            "clickhouse" => DriverKind::ClickHouse,
            "as400" | "db2i" => DriverKind::Db2i,
            "db2" => DriverKind::Db2,
            _ => return Err(bad()),
        };
        let mut c = Self::new("", driver);
        if driver.is_file_based() {
            c.database = rest.to_string();
            c.name = rest.rsplit('/').next().unwrap_or(rest).to_string();
            return Ok((c, None));
        }
        // propriedades: `;naming=system;libraries=A,B` (jt400) ou `?naming=system&...`
        let props: Vec<(String, String)> = rest
            .split_once(['?', ';'])
            .map(|(_, q)| {
                q.split(['&', ';'])
                    .filter_map(|kv| kv.split_once('='))
                    .map(|(k, v)| (k.trim().to_ascii_lowercase(), percent_decode(v.trim())))
                    .collect()
            })
            .unwrap_or_default();
        let rest = rest.split(['?', ';']).next().unwrap_or(rest);
        let (auth, hostpart) = match rest.rsplit_once('@') {
            Some((a, h)) => (Some(a), h),
            None => (None, rest),
        };
        let (hostport, db) = hostpart.split_once('/').unwrap_or((hostpart, ""));
        // "[::1]" sem porta termina em ']'
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !hostport.ends_with(']') => (h, Some(p.parse::<u16>().map_err(|_| bad())?)),
            _ => (hostport, driver.default_port()),
        };
        if host.is_empty() {
            return Err(bad());
        }
        c.host = host.trim_matches(['[', ']']).to_string();
        c.port = port;
        c.database = percent_decode(db);
        let mut password = None;
        if let Some(a) = auth {
            let (u, p) = a.split_once(':').map_or((a, None), |(u, p)| (u, Some(p)));
            c.user = percent_decode(u);
            password = p.map(percent_decode);
        }
        c.name = if c.database.is_empty() { c.host.clone() } else { format!("{}@{}", c.database, c.host) };
        if driver == DriverKind::Db2i {
            // no jt400 o caminho da URL é a biblioteca padrão
            if !c.database.is_empty() {
                c.properties.insert("libraries".into(), std::mem::take(&mut c.database).to_uppercase());
            }
            c.name = c.host.clone();
        }
        // parâmetros na URL: `?user=a&password=b` (PG/MySQL), `;databaseName=x;user=sa;password=y` (SQL Server JDBC)
        for (k, v) in props {
            match k.as_str() {
                "naming" | "libraries" if driver == DriverKind::Db2i => { c.properties.insert(k, v); }
                "user" | "username" if c.user.is_empty() => c.user = v,
                "password" if password.is_none() => password = Some(v),
                "databasename" | "database" | "dbname" if c.database.is_empty() && driver != DriverKind::Db2i => c.database = v,
                _ => {}
            }
        }
        if driver != DriverKind::Db2i {
            c.name = if c.database.is_empty() { c.host.clone() } else { format!("{}@{}", c.database, c.host) };
        }
        Ok((c, password))
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_query_params() {
        let (c, pw) = ConnectionConfig::from_url("postgresql://db.local/vendas?user=a&password=b").unwrap();
        assert_eq!((c.user.as_str(), pw.as_deref(), c.name.as_str()), ("a", Some("b"), "vendas@db.local"));
        let (c, pw) = ConnectionConfig::from_url("jdbc:sqlserver://srv:1433;databaseName=x;user=sa;password=p%3B1").unwrap();
        assert_eq!((c.driver, c.database.as_str(), c.user.as_str(), pw.as_deref()), (DriverKind::MsSql, "x", "sa", Some("p;1")));
        assert_eq!(c.name, "x@srv");
        // usuário/senha antes do @ valem mais que os parâmetros
        let (c, pw) = ConnectionConfig::from_url("mysql://u:s@h/d?user=o&password=o").unwrap();
        assert_eq!((c.user.as_str(), pw.as_deref()), ("u", Some("s")));
    }

    #[test]
    fn url_postgres_full() {
        let (c, pw) = ConnectionConfig::from_url("postgresql://ana:s%40nha@db.local:6543/vendas?sslmode=require").unwrap();
        assert_eq!(c.driver, DriverKind::Postgres);
        assert_eq!((c.host.as_str(), c.port, c.database.as_str(), c.user.as_str()), ("db.local", Some(6543), "vendas", "ana"));
        assert_eq!(pw.as_deref(), Some("s@nha"));
    }

    #[test]
    fn url_defaults_and_jdbc() {
        let (c, pw) = ConnectionConfig::from_url("jdbc:mysql://10.0.0.5/app").unwrap();
        assert_eq!((c.driver, c.port, c.user.as_str()), (DriverKind::MySql, Some(3306), ""));
        assert!(pw.is_none());
        let (c, _) = ConnectionConfig::from_url("sqlite:///home/x/dados.db").unwrap();
        assert_eq!((c.database.as_str(), c.name.as_str()), ("/home/x/dados.db", "dados.db"));
        assert!(ConnectionConfig::from_url("ftp://x").is_err());
        let (c, _) = ConnectionConfig::from_url("jdbc:as400://192.0.2.10/MYLIB;naming=system;prompt=false").unwrap();
        assert_eq!((c.driver, c.port, c.host.as_str(), c.database.as_str()), (DriverKind::Db2i, None, "192.0.2.10", ""));
        assert_eq!(c.properties.get("libraries").map(String::as_str), Some("MYLIB"));
        assert_eq!(c.properties.get("naming").map(String::as_str), Some("system"));
        assert!(ConnectionConfig::from_url("postgres://:5432/x").is_err());
    }
}

/// Caminho de um objeto no navegador: ["banco", "schema", "tabela", ...].
pub type ObjectPath = Vec<String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ObjectKind {
    Database,
    Schema,
    Folder,
    Table,
    View,
    Column,
    Index,
    Constraint,
    ForeignKey,
    Trigger,
    Function,
    Procedure,
    Sequence,
    User,
}

/// Nó da árvore do navegador.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbObject {
    pub name: String,
    pub kind: ObjectKind,
    pub has_children: bool,
    /// detalhe curto exibido ao lado do nome (tipo da coluna, nº de linhas…)
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Column {
    pub name: String,
    pub type_name: String,
}

/// Valor de célula serializável para o grid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "v", rename_all = "lowercase")]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    /// NaN/±infinito vão como texto (`{"t":"float","v":"NaN"}`, `"Infinity"`,
    /// `"-Infinity"`): o JSON não tem esses números e o serde_json os trocaria por null
    Float(#[serde(with = "float_wire")] f64),
    Text(String),
    /// binário em base64; o grid mostra só o tamanho
    Bytes(String),
}

/// f64 no JSON do grid: finito como número; NaN/±infinito como texto.
mod float_wire {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(f: &f64, s: S) -> Result<S::Ok, S::Error> {
        if f.is_finite() {
            s.serialize_f64(*f)
        } else if f.is_nan() {
            s.serialize_str("NaN")
        } else if *f > 0.0 {
            s.serialize_str("Infinity")
        } else {
            s.serialize_str("-Infinity")
        }
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Wire {
        Num(f64),
        Str(String),
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        match Wire::deserialize(d)? {
            Wire::Num(f) => Ok(f),
            Wire::Str(s) => parse(&s).ok_or_else(|| serde::de::Error::custom(format!("número inválido: {s}"))),
        }
    }

    /// Aceita `NaN`, `Infinity`, `-Infinity` (e `inf`, `+inf`...) e número em texto.
    pub fn parse(s: &str) -> Option<f64> {
        let t = s.trim();
        let (neg, body) = match t.strip_prefix('-') {
            Some(b) => (true, b),
            None => (false, t.strip_prefix('+').unwrap_or(t)),
        };
        let v = match body.to_ascii_lowercase().as_str() {
            "nan" => f64::NAN,
            "inf" | "infinity" => f64::INFINITY,
            _ => return t.parse().ok(),
        };
        Some(if neg { -v } else { v })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<Column>,
    pub rows: Vec<Vec<Value>>,
    /// linhas afetadas em INSERT/UPDATE/DELETE
    pub affected: Option<u64>,
    /// há mais linhas além do limite de busca (DBeaver: "Fetch next page")
    pub has_more: bool,
    pub elapsed_ms: u64,
    /// avisos do servidor e do driver para o Log: PRINT/RAISERROR nível <= 10,
    /// RAISE NOTICE, "a instrução devolveu N conjuntos de resultados, só o 1º aparece"
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    /// cursor deixado aberto no servidor (has_more): `Session::fetch_more` continua dele
    /// sem refazer a consulta. Vale até a próxima operação na mesma sessão.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
}

#[cfg(test)]
mod value_tests {
    use super::*;

    #[test]
    fn float_wire_non_finite() {
        let j = |v: Value| serde_json::to_string(&v).unwrap();
        assert_eq!(j(Value::Float(1.5)), r#"{"t":"float","v":1.5}"#);
        assert_eq!(j(Value::Float(f64::NAN)), r#"{"t":"float","v":"NaN"}"#);
        assert_eq!(j(Value::Float(f64::INFINITY)), r#"{"t":"float","v":"Infinity"}"#);
        assert_eq!(j(Value::Float(f64::NEG_INFINITY)), r#"{"t":"float","v":"-Infinity"}"#);
        let back = |s: &str| serde_json::from_str::<Value>(s).unwrap();
        assert_eq!(back(r#"{"t":"float","v":"Infinity"}"#), Value::Float(f64::INFINITY));
        assert_eq!(back(r#"{"t":"float","v":"-Infinity"}"#), Value::Float(f64::NEG_INFINITY));
        assert_eq!(back(r#"{"t":"float","v":"-inf"}"#), Value::Float(f64::NEG_INFINITY));
        assert!(matches!(back(r#"{"t":"float","v":"NaN"}"#), Value::Float(f) if f.is_nan()));
        assert_eq!(back(r#"{"t":"float","v":2.25}"#), Value::Float(2.25));
        assert_eq!(back(r#"{"t":"float","v":"1e308"}"#), Value::Float(1e308));
        assert!(serde_json::from_str::<Value>(r#"{"t":"float","v":"abc"}"#).is_err());
        assert!(serde_json::from_str::<Value>(r#"{"t":"float","v":null}"#).is_err());
        // dentro de um resultado inteiro (o grid recebe QueryResult)
        let r = QueryResult { rows: vec![vec![Value::Float(f64::NAN), Value::Int(1)]], ..Default::default() };
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains(r#"{"t":"float","v":"NaN"}"#), "{s}");
    }
}
