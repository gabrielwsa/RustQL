//! Gerador de DDL por dialeto: criar / renomear / excluir objetos.
//! Puro (sem banco): a GUI mostra o script antes de executar. `run_script` roda
//! o script do editor de colunas (transação onde o DDL é transacional).

use serde::{Deserialize, Serialize};

use crate::model::{ConnectionConfig, DriverKind};
use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    MySql,
    Sqlite,
    Db2i,
}

impl Dialect {
    pub fn of(kind: DriverKind) -> Result<Self> {
        Ok(match kind {
            DriverKind::Postgres => Self::Postgres,
            DriverKind::MySql | DriverKind::MariaDb => Self::MySql,
            DriverKind::Sqlite => Self::Sqlite,
            DriverKind::Db2i => Self::Db2i,
            k => return Err(bad(format!("geração de DDL ainda não suportada para {}", k.label()))),
        })
    }
}

/// Tipo oferecido na lista do diálogo. `params`: dica dos parâmetros ("n", "p,s").
#[derive(Debug, Clone, Serialize)]
pub struct TypeInfo {
    pub name: &'static str,
    pub params: Option<&'static str>,
    /// valor inicial dos parâmetros ao escolher o tipo
    pub default_params: Option<&'static str>,
    /// texto depois dos parâmetros (ex.: `CCSID 1200`)
    pub suffix: Option<&'static str>,
}

const fn ty(name: &'static str, params: Option<&'static str>, default_params: Option<&'static str>) -> TypeInfo {
    TypeInfo { name, params, default_params, suffix: None }
}

const N: Option<&str> = Some("n");
const PS: Option<&str> = Some("p,s");

pub fn types(d: Dialect) -> Vec<TypeInfo> {
    match d {
        Dialect::Db2i => vec![
            ty("CHAR", N, Some("10")),
            ty("VARCHAR", N, Some("50")),
            ty("DECIMAL", PS, Some("9,2")),
            ty("NUMERIC", PS, Some("9,0")),
            ty("INTEGER", None, None),
            ty("SMALLINT", None, None),
            ty("BIGINT", None, None),
            ty("DATE", None, None),
            ty("TIME", None, None),
            ty("TIMESTAMP", None, None),
            ty("CLOB", N, Some("1M")),
            ty("BLOB", N, Some("1M")),
            TypeInfo { name: "GRAPHIC", params: N, default_params: Some("10"), suffix: Some("CCSID 1200") },
            TypeInfo { name: "VARGRAPHIC", params: N, default_params: Some("50"), suffix: Some("CCSID 1200") },
        ],
        Dialect::Postgres => vec![
            ty("integer", None, None),
            ty("bigint", None, None),
            ty("smallint", None, None),
            ty("serial", None, None),
            ty("bigserial", None, None),
            ty("numeric", PS, Some("12,2")),
            ty("real", None, None),
            ty("double precision", None, None),
            ty("boolean", None, None),
            ty("varchar", N, Some("100")),
            ty("char", N, Some("10")),
            ty("text", None, None),
            ty("date", None, None),
            ty("time", None, None),
            ty("timestamp", None, None),
            ty("timestamptz", None, None),
            ty("uuid", None, None),
            ty("json", None, None),
            ty("jsonb", None, None),
            ty("bytea", None, None),
        ],
        Dialect::MySql => vec![
            ty("INT", None, None),
            ty("BIGINT", None, None),
            ty("SMALLINT", None, None),
            ty("TINYINT", None, None),
            ty("DECIMAL", PS, Some("12,2")),
            ty("DOUBLE", None, None),
            ty("FLOAT", None, None),
            ty("VARCHAR", N, Some("100")),
            ty("CHAR", N, Some("10")),
            ty("TEXT", None, None),
            ty("LONGTEXT", None, None),
            ty("DATE", None, None),
            ty("DATETIME", None, None),
            ty("TIMESTAMP", None, None),
            ty("TIME", None, None),
            ty("BOOLEAN", None, None),
            ty("BLOB", None, None),
            ty("LONGBLOB", None, None),
            ty("JSON", None, None),
        ],
        Dialect::Sqlite => vec![
            ty("INTEGER", None, None),
            ty("TEXT", None, None),
            ty("REAL", None, None),
            ty("NUMERIC", None, None),
            ty("BLOB", None, None),
        ],
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ColumnDef {
    pub name: String,
    /// nome do tipo (da lista ou digitado)
    pub data_type: String,
    /// parâmetros sem parênteses: `50`, `9,2`, `1M`
    #[serde(default)]
    pub params: String,
    #[serde(default = "yes")]
    pub nullable: bool,
    /// expressão SQL do valor padrão, usada como está
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub pk: bool,
    #[serde(default)]
    pub comment: Option<String>,
    /// texto depois dos parâmetros vindo do catálogo (ex.: `CCSID 37`, `unsigned`);
    /// ausente = o da lista de tipos
    #[serde(default)]
    pub suffix: Option<String>,
}

fn yes() -> bool {
    true
}

/// Operação pedida pela GUI. `schema` vazio/ausente = sem qualificação (SQLite).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DdlOp {
    CreateTable {
        schema: Option<String>,
        name: String,
        columns: Vec<ColumnDef>,
        /// Db2 for i: FOR SYSTEM NAME (até 10 caracteres)
        #[serde(default)]
        system_name: Option<String>,
        /// texto da tabela (LABEL ON / COMMENT)
        #[serde(default)]
        comment: Option<String>,
    },
    AddColumn { schema: Option<String>, table: String, column: ColumnDef },
    DropColumn {
        schema: Option<String>,
        table: String,
        column: String,
        #[serde(default)]
        cascade: bool,
    },
    RenameColumn { schema: Option<String>, table: String, column: String, new_name: String },
    /// Alterar coluna existente: `from` como está no catálogo, `to` como ficou no editor.
    /// Só o que mudou vira instrução.
    AlterColumn {
        schema: Option<String>,
        table: String,
        from: ColumnDef,
        to: ColumnDef,
        /// tipo exatamente como veio do catálogo (MySQL reescreve a definição inteira)
        #[serde(default)]
        from_type: Option<String>,
        /// MySQL: coluna `extra` (auto_increment, on update ..., VIRTUAL/STORED
        /// GENERATED, INVISIBLE), mantida no CHANGE
        #[serde(default)]
        extra: Option<String>,
        /// MySQL: charset/collation da coluna como estão (`EntityColumn.charset` /
        /// `collation`); sem eles o CHANGE troca pelo padrão da tabela
        #[serde(default)]
        from_charset: Option<String>,
        #[serde(default)]
        from_collation: Option<String>,
        /// MySQL: expressão da coluna gerada (`EntityColumn.generation_expr`)
        #[serde(default)]
        generation_expr: Option<String>,
    },
    RenameTable { schema: Option<String>, table: String, new_name: String },
    /// Propriedade da tabela editada nos detalhes: `comment`, `long_comment` (IBM i),
    /// `engine` / `collation` (MySQL), `owner` (PostgreSQL). `value` vazio = remover.
    SetTableProp {
        schema: Option<String>,
        table: String,
        prop: String,
        #[serde(default)]
        value: Option<String>,
    },
    DropTable {
        schema: Option<String>,
        name: String,
        #[serde(default)]
        view: bool,
        #[serde(default)]
        cascade: bool,
    },
    CreateIndex {
        schema: Option<String>,
        table: String,
        name: String,
        columns: Vec<String>,
        #[serde(default)]
        unique: bool,
    },
    DropIndex { schema: Option<String>, table: String, name: String },
    CreateSchema { name: String },
    Truncate { schema: Option<String>, table: String },
}

/// O que o CHANGE COLUMN do MySQL precisa manter da coluna como está no catálogo.
#[derive(Debug, Default, Clone, Copy)]
struct MyKeep<'a> {
    from_type: Option<&'a str>,
    extra: Option<&'a str>,
    charset: Option<&'a str>,
    collation: Option<&'a str>,
    generation_expr: Option<&'a str>,
}

/// Gerador para uma conexão (dialeto + nomenclatura do IBM i).
#[derive(Debug, Clone, Copy)]
pub struct Ddl {
    pub dialect: Dialect,
    /// Db2 for i com naming=system: `LIB/ARQUIVO`
    pub system_naming: bool,
}

fn bad(msg: impl Into<String>) -> Error {
    Error::Database(msg.into())
}

// palavras que sempre vão entre aspas (reservadas em algum dos bancos)
const RESERVED_ANY: &[&str] = &[
    "ADD", "ALL", "ALTER", "AND", "ANY", "AS", "ASC", "BETWEEN", "BY", "CASE", "CHECK", "COLUMN", "CONSTRAINT",
    "CREATE", "CROSS", "CURRENT", "DATE", "DEFAULT", "DELETE", "DESC", "DISTINCT", "DROP", "ELSE", "END", "EXISTS",
    "FALSE", "FOR", "FOREIGN", "FROM", "FULL", "GRANT", "GROUP", "HAVING", "IN", "INDEX", "INNER", "INSERT", "INTO",
    "IS", "JOIN", "KEY", "LEFT", "LIKE", "LIMIT", "NOT", "NULL", "OFFSET", "ON", "OR", "ORDER", "OUTER", "PRIMARY",
    "REFERENCES", "RIGHT", "ROW", "ROWS", "SELECT", "SET", "TABLE", "THEN", "TIME", "TIMESTAMP", "TO", "TRUE",
    "UNION", "UNIQUE", "UPDATE", "USER", "USING", "VALUES", "VIEW", "WHEN", "WHERE", "WITH",
];

// PostgreSQL (apêndice "SQL Key Words"): "reserved" e "reserved (can be function
// or type)". As "non-reserved (cannot be function or type)" (between, row, time...)
// valem como nome de coluna/tabela.
const RESERVED_PG: &[&str] = &[
    "ALL", "ANALYSE", "ANALYZE", "AND", "ANY", "ARRAY", "AS", "ASC", "ASYMMETRIC", "AUTHORIZATION", "BINARY", "BOTH",
    "CASE", "CAST", "CHECK", "COLLATE", "COLLATION", "COLUMN", "CONCURRENTLY", "CONSTRAINT", "CREATE", "CROSS",
    "CURRENT_CATALOG", "CURRENT_DATE", "CURRENT_ROLE", "CURRENT_SCHEMA", "CURRENT_TIME", "CURRENT_TIMESTAMP",
    "CURRENT_USER", "DEFAULT", "DEFERRABLE", "DESC", "DISTINCT", "DO", "ELSE", "END", "EXCEPT", "FALSE", "FETCH", "FOR",
    "FOREIGN", "FREEZE", "FROM", "FULL", "GRANT", "GROUP", "HAVING", "ILIKE", "IN", "INITIALLY", "INNER", "INTERSECT",
    "INTO", "IS", "ISNULL", "JOIN", "LATERAL", "LEADING", "LEFT", "LIKE", "LIMIT", "LOCALTIME", "LOCALTIMESTAMP",
    "NATURAL", "NOT", "NOTNULL", "NULL", "OFFSET", "ON", "ONLY", "OR", "ORDER", "OUTER", "OVERLAPS", "PLACING",
    "PRIMARY", "REFERENCES", "RETURNING", "RIGHT", "SELECT", "SESSION_USER", "SIMILAR", "SOME", "SYMMETRIC",
    "SYSTEM_USER", "TABLE", "TABLESAMPLE", "THEN", "TO", "TRAILING", "TRUE", "UNION", "UNIQUE", "USER", "USING",
    "VARIADIC", "VERBOSE", "WHEN", "WHERE", "WINDOW", "WITH",
];

// SQLite: lista oficial de palavras-chave (aspas não mudam o nome: é sem distinção de maiúsculas)
const RESERVED_SQLITE: &[&str] = &[
    "ABORT", "ACTION", "ADD", "AFTER", "ALL", "ALTER", "ALWAYS", "ANALYZE", "AND", "AS", "ASC", "ATTACH",
    "AUTOINCREMENT", "BEFORE", "BEGIN", "BETWEEN", "BY", "CASCADE", "CASE", "CAST", "CHECK", "COLLATE", "COLUMN",
    "COMMIT", "CONFLICT", "CONSTRAINT", "CREATE", "CROSS", "CURRENT", "CURRENT_DATE", "CURRENT_TIME",
    "CURRENT_TIMESTAMP", "DATABASE", "DEFAULT", "DEFERRABLE", "DEFERRED", "DELETE", "DESC", "DETACH", "DISTINCT", "DO",
    "DROP", "EACH", "ELSE", "END", "ESCAPE", "EXCEPT", "EXCLUDE", "EXCLUSIVE", "EXISTS", "EXPLAIN", "FAIL", "FILTER",
    "FIRST", "FOLLOWING", "FOR", "FOREIGN", "FROM", "FULL", "GENERATED", "GLOB", "GROUP", "GROUPS", "HAVING", "IF",
    "IGNORE", "IMMEDIATE", "IN", "INDEX", "INDEXED", "INITIALLY", "INNER", "INSERT", "INSTEAD", "INTERSECT", "INTO",
    "IS", "ISNULL", "JOIN", "KEY", "LAST", "LEFT", "LIKE", "LIMIT", "MATCH", "MATERIALIZED", "NATURAL", "NO", "NOT",
    "NOTHING", "NOTNULL", "NULL", "NULLS", "OF", "OFFSET", "ON", "OR", "ORDER", "OTHERS", "OUTER", "OVER", "PARTITION",
    "PLAN", "PRAGMA", "PRECEDING", "PRIMARY", "QUERY", "RAISE", "RANGE", "RECURSIVE", "REFERENCES", "REGEXP",
    "REINDEX", "RELEASE", "RENAME", "REPLACE", "RESTRICT", "RETURNING", "RIGHT", "ROLLBACK", "ROW", "ROWS",
    "SAVEPOINT", "SELECT", "SET", "TABLE", "TEMP", "TEMPORARY", "THEN", "TIES", "TO", "TRANSACTION", "TRIGGER",
    "UNBOUNDED", "UNION", "UNIQUE", "UPDATE", "USING", "VACUUM", "VALUES", "VIEW", "VIRTUAL", "WHEN", "WHERE", "WINDOW",
    "WITH", "WITHOUT",
];

// Db2 for i: palavras reservadas do SQL Reference (aspas num nome maiúsculo não mudam o nome)
const RESERVED_DB2I: &[&str] = &[
    "ACTIVATE", "ADD", "AFTER", "ALIAS", "ALL", "ALLOCATE", "ALLOW", "ALTER", "AND", "ANY", "APPEND", "AS",
    "ASENSITIVE", "AT", "ATTRIBUTES", "AUTHORIZATION", "BEFORE", "BEGIN", "BETWEEN", "BINARY", "BIND", "BY", "CACHE",
    "CALL", "CALLED", "CARDINALITY", "CASE", "CAST", "CCSID", "CHAR", "CHARACTER", "CHECK", "CLOSE", "COLLECTION",
    "COLUMN", "COMMENT", "COMMIT", "CONCAT", "CONDITION", "CONNECT", "CONNECTION", "CONSTRAINT", "CONTAINS", "CONTENT",
    "CONTINUE", "COUNT", "COUNT_BIG", "CREATE", "CROSS", "CURRENT", "CURRENT_DATE", "CURRENT_PATH", "CURRENT_SCHEMA",
    "CURRENT_SERVER", "CURRENT_TIME", "CURRENT_TIMESTAMP", "CURRENT_TIMEZONE", "CURRENT_USER", "CURSOR", "CYCLE",
    "DATA", "DATABASE", "DATAPARTITIONNAME", "DATAPARTITIONNUM", "DATE", "DAY", "DAYS", "DBINFO", "DBPARTITIONNAME",
    "DBPARTITIONNUM", "DEALLOCATE", "DECLARE", "DEFAULT", "DEFAULTS", "DEFINITION", "DELETE", "DENSERANK",
    "DENSE_RANK", "DESCRIBE", "DESCRIPTOR", "DETERMINISTIC", "DIAGNOSTICS", "DISABLE", "DISALLOW", "DISCONNECT",
    "DISTINCT", "DO", "DOUBLE", "DROP", "DYNAMIC", "EACH", "ELSE", "ELSEIF", "ENABLE", "ENCRYPTION", "END", "ENDING",
    "ESCAPE", "EVERY", "EXCEPT", "EXCEPTION", "EXCLUDING", "EXCLUSIVE", "EXECUTE", "EXISTS", "EXIT", "EXTEND",
    "EXTERNAL", "EXTRACT", "FENCED", "FETCH", "FIELDPROC", "FILE", "FINAL", "FOR", "FOREIGN", "FREE", "FROM", "FULL",
    "FUNCTION", "GENERAL", "GENERATED", "GET", "GLOBAL", "GO", "GOTO", "GRANT", "GRAPHIC", "GROUP", "HANDLER", "HASH",
    "HASHED_VALUE", "HAVING", "HINT", "HOLD", "HOUR", "HOURS", "IDENTITY", "IF", "IGNORE", "IMMEDIATE", "IN",
    "INCLUDING", "INCLUSIVE", "INCREMENT", "INDEX", "INDICATOR", "INF", "INFINITY", "INHERIT", "INNER", "INOUT",
    "INSENSITIVE", "INSERT", "INTEGRITY", "INTERSECT", "INTO", "IS", "ISOLATION", "ITERATE", "JAVA", "JOIN", "KEEP",
    "KEY", "LABEL", "LANGUAGE", "LATERAL", "LC_CTYPE", "LEAVE", "LEFT", "LIKE", "LIMIT", "LINKTYPE", "LOCAL",
    "LOCALDATE", "LOCALE", "LOCALTIME", "LOCALTIMESTAMP", "LOCATOR", "LOCATORS", "LOCK", "LOCKMAX", "LOCKSIZE", "LONG",
    "LOOP", "MAINTAINED", "MATERIALIZED", "MAXVALUE", "MICROSECOND", "MICROSECONDS", "MINUTE", "MINUTES", "MINVALUE",
    "MODE", "MODIFIES", "MONTH", "MONTHS", "NAN", "NEW", "NEW_TABLE", "NEXTVAL", "NO", "NOCACHE", "NOCYCLE",
    "NODENAME", "NODENUMBER", "NOMAXVALUE", "NOMINVALUE", "NONE", "NOORDER", "NORMALIZED", "NOT", "NULL", "NULLS",
    "NUMPARTS", "OBID", "OF", "OFFSET", "OLD", "OLD_TABLE", "ON", "OPEN", "OPTIMIZATION", "OPTIMIZE", "OPTION", "OR",
    "ORDER", "OUT", "OUTER", "OVER", "OVERRIDING", "PACKAGE", "PADDED", "PAGESIZE", "PARAMETER", "PART", "PARTITION",
    "PARTITIONED", "PARTITIONING", "PARTITIONS", "PASSWORD", "PATH", "PCTFREE", "PIECESIZE", "PLAN", "POSITION",
    "PRECISION", "PREPARE", "PREVVAL", "PRIMARY", "PRIQTY", "PRIVILEGES", "PROCEDURE", "PROGRAM", "PSID", "PUBLIC",
    "QUERY", "QUERYNO", "RANGE", "RANK", "RCDFMT", "READ", "READS", "RECOVERY", "REFERENCES", "REFERENCING", "REFRESH",
    "RELEASE", "RENAME", "REPEAT", "RESET", "RESIGNAL", "RESTART", "RESTRICT", "RESULT", "RESULT_SET_LOCATOR",
    "RETURN", "RETURNS", "REVOKE", "RID", "RIGHT", "ROLE", "ROLLBACK", "ROUTINE", "ROW", "ROWNUMBER", "ROWS", "ROWSET",
    "ROW_NUMBER", "RRN", "RUN", "SAVEPOINT", "SBCS", "SCHEMA", "SCRATCHPAD", "SCROLL", "SEARCH", "SECOND", "SECONDS",
    "SECQTY", "SECURITY", "SELECT", "SENSITIVE", "SEQUENCE", "SESSION", "SESSION_USER", "SET", "SIGNAL", "SIMPLE",
    "SKIP", "SNAN", "SOME", "SOURCE", "SPECIFIC", "SQL", "SQLID", "STACKED", "STANDARD", "START", "STARTING",
    "STATEMENT", "STATIC", "STAY", "STOGROUP", "STORES", "STYLE", "SUBSTRING", "SUMMARY", "SYNONYM", "SYSFUN",
    "SYSIBM", "SYSPROC", "SYSTEM", "SYSTEM_USER", "TABLE", "TABLESPACE", "THEN", "TO", "TRANSACTION", "TRIGGER",
    "TRIM", "TRUNCATE", "TYPE", "UNDO", "UNION", "UNIQUE", "UNTIL", "UPDATE", "USAGE", "USER", "USING", "VALIDPROC",
    "VALUE", "VALUES", "VARIABLE", "VARIANT", "VCAT", "VERSION", "VIEW", "VOLATILE", "VOLUMES", "WHEN", "WHENEVER",
    "WHERE", "WHILE", "WITH", "WITHOUT", "WLM", "WRITE", "YEAR", "YEARS",
];

fn reserved(d: Dialect, s: &str) -> bool {
    let list = match d {
        Dialect::Postgres => RESERVED_PG,
        Dialect::Sqlite => RESERVED_SQLITE,
        Dialect::Db2i => RESERVED_DB2I,
        Dialect::MySql => &[],
    };
    RESERVED_ANY.iter().chain(list).any(|r| r.eq_ignore_ascii_case(s))
}

/// `information_schema.columns.generation_expression` do MySQL vem com as aspas
/// escapadas (`concat(`a`,_utf8mb4\'-x\')`): desfaz quando TODAS as aspas estão
/// escapadas (forma do catálogo); expressão já limpa fica como está.
fn mysql_catalog_expr(e: &str) -> String {
    let b = e.as_bytes();
    let escaped_form = e.contains("\\'") && (0..b.len()).all(|i| b[i] != b'\'' || (i > 0 && b[i - 1] == b'\\'));
    if !escaped_form {
        return e.to_string();
    }
    let mut out = String::with_capacity(e.len());
    let mut it = e.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('\'') => out.push('\''),
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    out.push(o);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `;` ou comentário (`--`, `/*`) fora de literais: um valor padrão não pode
/// terminar a instrução nem esconder o resto dela. `backslash`: no MySQL `\` escapa
/// dentro de aspas.
fn unsafe_outside_strings(s: &str, backslash: bool) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) => {
                if backslash && c == b'\\' {
                    i += 1;
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                b'\'' | b'"' | b'`' => quote = Some(c),
                b';' => return true,
                b'-' if b.get(i + 1) == Some(&b'-') => return true,
                b'/' if b.get(i + 1) == Some(&b'*') => return true,
                // MySQL: # também comenta
                b'#' if backslash => return true,
                _ => {}
            },
        }
        i += 1;
    }
    // aspas sem fechar engoliriam o resto da instrução
    quote.is_some()
}

fn ordinary(s: &str, first: impl Fn(char) -> bool, rest: impl Fn(char) -> bool) -> bool {
    let mut it = s.chars();
    it.next().is_some_and(first) && it.all(rest)
}

fn db2_first(c: char) -> bool {
    c.is_ascii_alphabetic() || "#@$".contains(c)
}
fn db2_rest(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_#@$".contains(c)
}
fn std_first(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}
fn std_rest(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn opt(s: &Option<String>) -> Option<&str> {
    s.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

impl Ddl {
    pub fn new(dialect: Dialect) -> Self {
        Self { dialect, system_naming: false }
    }

    pub fn for_conn(cfg: &ConnectionConfig) -> Result<Self> {
        let dialect = Dialect::of(cfg.driver)?;
        let system_naming = dialect == Dialect::Db2i && cfg.properties.get("naming").is_some_and(|n| n.eq_ignore_ascii_case("system"));
        Ok(Self { dialect, system_naming })
    }

    /// Nome que já existe no banco: aspas só quando precisa.
    pub fn quote(&self, s: &str) -> String {
        let plain = match self.dialect {
            Dialect::MySql => false,
            Dialect::Postgres => ordinary(s, |c| c.is_ascii_lowercase() || c == '_', |c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
            Dialect::Sqlite => ordinary(s, std_first, std_rest),
            Dialect::Db2i => ordinary(s, |c| c.is_ascii_uppercase() || "#@$".contains(c), |c| c.is_ascii_uppercase() || c.is_ascii_digit() || "_#@$".contains(c)),
        };
        if plain && !reserved(self.dialect, s) {
            return s.to_string();
        }
        match self.dialect {
            Dialect::MySql => format!("`{}`", s.replace('`', "``")),
            _ => format!("\"{}\"", s.replace('"', "\"\"")),
        }
    }

    /// Nome novo digitado: no Db2 for i vira maiúsculo e no PostgreSQL
    /// minúsculo quando é um identificador comum (como o banco faria sem aspas).
    pub fn new_name(&self, s: &str) -> Result<String> {
        let s = s.trim();
        if s.is_empty() {
            return Err(bad("informe o nome"));
        }
        let norm = match self.dialect {
            Dialect::Db2i if ordinary(s, db2_first, db2_rest) => s.to_ascii_uppercase(),
            Dialect::Postgres if ordinary(s, std_first, |c| std_rest(c) || c == '$') => s.to_ascii_lowercase(),
            _ => s.to_string(),
        };
        Ok(self.quote(&norm))
    }

    /// `schema.tabela` (ou `LIB/ARQUIVO` no naming system do IBM i).
    pub fn table(&self, schema: Option<&str>, name: &str) -> String {
        match schema {
            Some(s) if !s.is_empty() => {
                let sep = if self.system_naming { "/" } else { "." };
                format!("{}{sep}{}", self.quote(s), self.quote(name))
            }
            _ => self.quote(name),
        }
    }

    fn table_opt(&self, schema: &Option<String>, name: &str) -> String {
        self.table(opt(schema), name)
    }

    pub fn literal(&self, s: &str) -> String {
        let mut v = s.replace('\'', "''");
        if self.dialect == Dialect::MySql {
            v = v.replace('\\', "\\\\");
        }
        format!("'{v}'")
    }

    /// Tipo completo: nome + (parâmetros) + sufixo da lista.
    pub fn column_type(&self, c: &ColumnDef) -> Result<String> {
        let name = c.data_type.trim();
        if name.is_empty() {
            return Err(bad(format!("coluna {}: informe o tipo", c.name.trim())));
        }
        if name.contains([';', '\'', '"', '`']) || name.contains("--") {
            return Err(bad(format!("tipo inválido: {name}")));
        }
        let p = c.params.trim();
        if !p.chars().all(|ch| ch.is_ascii_digit() || matches!(ch, ',' | ' ' | 'K' | 'M' | 'G' | 'k' | 'm' | 'g')) {
            return Err(bad(format!("parâmetros inválidos no tipo {name}: {p}")));
        }
        let known = types(self.dialect).into_iter().find(|t| t.name.eq_ignore_ascii_case(name));
        let mut out = known.as_ref().map_or(name.to_string(), |t| t.name.to_string());
        if !p.is_empty() {
            out = format!("{out}({})", p.replace(' ', ""));
        }
        match opt(&c.suffix) {
            Some(sfx) => {
                if !sfx.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, ' ' | '_')) {
                    return Err(bad(format!("complemento inválido no tipo {name}: {sfx}")));
                }
                out = format!("{out} {sfx}");
            }
            None => {
                if let Some(sfx) = known.and_then(|t| t.suffix) {
                    out = format!("{out} {sfx}");
                }
            }
        }
        Ok(out)
    }

    fn column(&self, c: &ColumnDef) -> Result<String> {
        let mut s = format!("{} {}", self.new_name(&c.name)?, self.column_type(c)?);
        if !c.nullable || c.pk {
            s.push_str(" NOT NULL");
        }
        if let Some(d) = opt(&c.default) {
            self.check_default(&c.name, d)?;
            s.push_str(" DEFAULT ");
            s.push_str(d);
        }
        if let (Dialect::MySql, Some(t)) = (self.dialect, opt(&c.comment)) {
            s.push_str(" COMMENT ");
            s.push_str(&self.literal(t));
        }
        Ok(s)
    }

    /// Valor padrão (expressão SQL usada como está): sem `;`/comentário fora de strings.
    fn check_default(&self, col: &str, d: &str) -> Result<()> {
        if unsafe_outside_strings(d, self.dialect == Dialect::MySql) {
            return Err(bad(format!("coluna {}: valor padrão com ';', comentário ou aspas sem fechar fora de uma string", col.trim())));
        }
        Ok(())
    }

    fn check_text(&self, what: &str, text: &str) -> Result<()> {
        match self.dialect {
            Dialect::Sqlite => Err(bad("o SQLite não guarda comentários de tabela/coluna")),
            // LABEL ON ... TEXT IS: até 50 caracteres
            Dialect::Db2i if text.chars().count() > 50 => Err(bad(format!("texto de {what} passa de 50 caracteres"))),
            _ => Ok(()),
        }
    }

    /// Script da operação, uma instrução por item (sem `;`).
    pub fn script(&self, op: &DdlOp) -> Result<Vec<String>> {
        let d = self.dialect;
        Ok(match op {
            DdlOp::CreateTable { schema, name, columns, system_name, comment } => {
                if columns.is_empty() {
                    return Err(bad("a tabela precisa de pelo menos uma coluna"));
                }
                let tname = self.new_name(name)?;
                let full = match opt(schema) {
                    Some(s) => format!("{}{}{tname}", self.quote(s), if self.system_naming { "/" } else { "." }),
                    None => tname,
                };
                let mut head = format!("CREATE TABLE {full}");
                if let Some(sys) = opt(system_name) {
                    if d != Dialect::Db2i {
                        return Err(bad("FOR SYSTEM NAME só existe no Db2 for i"));
                    }
                    if sys.len() > 10 || !ordinary(sys, db2_first, db2_rest) {
                        return Err(bad("nome de sistema: até 10 caracteres, letras/números/_#@$"));
                    }
                    head.push_str(&format!(" FOR SYSTEM NAME {}", sys.to_ascii_uppercase()));
                }
                let mut lines = Vec::new();
                let mut seen = std::collections::HashSet::new();
                for c in columns {
                    let cname = self.new_name(&c.name)?;
                    if !seen.insert(cname.clone()) {
                        return Err(bad(format!("coluna repetida: {cname}")));
                    }
                    if let Some(t) = opt(&c.comment) {
                        self.check_text("coluna", t)?;
                    }
                    lines.push(format!("    {}", self.column(c)?));
                }
                let pk: Vec<String> = columns.iter().filter(|c| c.pk).map(|c| self.new_name(&c.name)).collect::<Result<_>>()?;
                if !pk.is_empty() {
                    lines.push(format!("    PRIMARY KEY ({})", pk.join(", ")));
                }
                let mut create = format!("{head} (\n{}\n)", lines.join(",\n"));
                let mut out = Vec::new();
                if let Some(t) = opt(comment) {
                    self.check_text("tabela", t)?;
                    if d == Dialect::MySql {
                        create.push_str(&format!(" COMMENT = {}", self.literal(t)));
                    }
                }
                out.push(create);
                out.extend(self.comments(&full, opt(comment), columns)?);
                out
            }
            DdlOp::AddColumn { schema, table, column } => {
                if column.pk {
                    return Err(bad("chave primária não é criada por \"Nova coluna\""));
                }
                if let Some(t) = opt(&column.comment) {
                    self.check_text("coluna", t)?;
                }
                let full = self.table_opt(schema, table);
                let mut out = vec![format!("ALTER TABLE {full} ADD COLUMN {}", self.column(column)?)];
                out.extend(self.comments(&full, None, std::slice::from_ref(column))?);
                out
            }
            DdlOp::DropColumn { schema, table, column, cascade } => {
                let mut s = format!("ALTER TABLE {} DROP COLUMN {}", self.table_opt(schema, table), self.quote(column));
                match d {
                    Dialect::Postgres if *cascade => s.push_str(" CASCADE"),
                    // no IBM i o padrão é CASCADE: deixa explícito
                    Dialect::Db2i => s.push_str(if *cascade { " CASCADE" } else { " RESTRICT" }),
                    _ if *cascade => return Err(bad("CASCADE não suportado neste banco")),
                    _ => {}
                }
                vec![s]
            }
            DdlOp::RenameColumn { schema, table, column, new_name } => {
                if d == Dialect::Db2i {
                    return Err(bad("o Db2 for i não tem RENAME COLUMN; crie a coluna nova, copie os dados e exclua a antiga"));
                }
                vec![format!(
                    "ALTER TABLE {} RENAME COLUMN {} TO {}",
                    self.table_opt(schema, table),
                    self.quote(column),
                    self.new_name(new_name)?
                )]
            }
            DdlOp::AlterColumn { schema, table, from, to, from_type, extra, from_charset, from_collation, generation_expr } => {
                let my = MyKeep { from_type: opt(from_type), extra: opt(extra), charset: opt(from_charset), collation: opt(from_collation), generation_expr: opt(generation_expr) };
                self.alter_column(schema, table, from, to, &my)?
            }
            DdlOp::SetTableProp { schema, table, prop, value } => {
                let full = self.table_opt(schema, table);
                let v = opt(value);
                let word = |v: Option<&str>| -> Result<String> {
                    match v {
                        Some(w) if w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => Ok(w.to_string()),
                        Some(w) => Err(bad(format!("valor inválido: {w}"))),
                        None => Err(bad("informe o valor")),
                    }
                };
                vec![match (prop.as_str(), d) {
                    ("comment", Dialect::Postgres) => format!("COMMENT ON TABLE {full} IS {}", v.map_or("NULL".into(), |t| self.literal(t))),
                    ("comment", Dialect::MySql) => format!("ALTER TABLE {full} COMMENT = {}", self.literal(v.unwrap_or(""))),
                    ("comment", Dialect::Db2i) => {
                        if let Some(t) = v {
                            self.check_text("tabela", t)?;
                        }
                        format!("LABEL ON TABLE {full} IS {}", self.literal(v.unwrap_or("")))
                    }
                    ("long_comment", Dialect::Db2i) => {
                        if v.is_some_and(|t| t.chars().count() > 2000) {
                            return Err(bad("comentário passa de 2000 caracteres"));
                        }
                        format!("COMMENT ON TABLE {full} IS {}", self.literal(v.unwrap_or("")))
                    }
                    ("engine", Dialect::MySql) => format!("ALTER TABLE {full} ENGINE = {}", word(v)?),
                    ("collation", Dialect::MySql) => format!("ALTER TABLE {full} COLLATE = {}", word(v)?),
                    ("owner", Dialect::Postgres) => format!("ALTER TABLE {full} OWNER TO {}", self.quote(&word(v)?)),
                    (p, _) => return Err(bad(format!("a propriedade {p} não pode ser alterada neste banco"))),
                }]
            }
            DdlOp::RenameTable { schema, table, new_name } => {
                let from = self.table_opt(schema, table);
                let to = self.new_name(new_name)?;
                vec![match d {
                    // o nome novo não leva biblioteca (fica na mesma)
                    Dialect::Db2i => format!("RENAME TABLE {from} TO {to}"),
                    Dialect::MySql => format!("RENAME TABLE {from} TO {}", match opt(schema) {
                        Some(s) => format!("{}.{to}", self.quote(s)),
                        None => to,
                    }),
                    Dialect::Postgres | Dialect::Sqlite => format!("ALTER TABLE {from} RENAME TO {to}"),
                }]
            }
            DdlOp::DropTable { schema, name, view, cascade } => {
                let what = if *view { "VIEW" } else { "TABLE" };
                let mut s = format!("DROP {what} {}", self.table_opt(schema, name));
                match d {
                    Dialect::Postgres if *cascade => s.push_str(" CASCADE"),
                    // no IBM i o padrão é CASCADE (leva views/índices junto)
                    Dialect::Db2i => s.push_str(if *cascade { " CASCADE" } else { " RESTRICT" }),
                    _ if *cascade => return Err(bad("CASCADE não suportado neste banco")),
                    _ => {}
                }
                vec![s]
            }
            DdlOp::CreateIndex { schema, table, name, columns, unique } => {
                if columns.is_empty() {
                    return Err(bad("escolha pelo menos uma coluna"));
                }
                let idx = self.new_name(name)?;
                // Db2 for i: índice sem biblioteca iria para a biblioteca padrão
                let idx = match (d, opt(schema)) {
                    (Dialect::Db2i, Some(s)) => format!("{}{}{idx}", self.quote(s), if self.system_naming { "/" } else { "." }),
                    _ => idx,
                };
                let cols: Vec<String> = columns.iter().map(|c| self.quote(c)).collect();
                vec![format!(
                    "CREATE {}INDEX {idx} ON {} ({})",
                    if *unique { "UNIQUE " } else { "" },
                    self.table_opt(schema, table),
                    cols.join(", ")
                )]
            }
            DdlOp::DropIndex { schema, table, name } => vec![match d {
                Dialect::MySql => format!("DROP INDEX {} ON {}", self.quote(name), self.table_opt(schema, table)),
                Dialect::Sqlite => format!("DROP INDEX {}", self.quote(name)),
                Dialect::Postgres | Dialect::Db2i => format!("DROP INDEX {}", self.table_opt(schema, name)),
            }],
            DdlOp::CreateSchema { name } => vec![match d {
                Dialect::Sqlite => return Err(bad("o SQLite não tem schemas (use ATTACH DATABASE)")),
                Dialect::MySql => format!("CREATE DATABASE {}", self.new_name(name)?),
                Dialect::Postgres => format!("CREATE SCHEMA {}", self.new_name(name)?),
                Dialect::Db2i => {
                    let n = self.new_name(name)?;
                    if n.trim_matches('"').len() > 10 {
                        return Err(bad("no IBM i o schema é uma biblioteca: use até 10 caracteres"));
                    }
                    format!("CREATE SCHEMA {n}")
                }
            }],
            DdlOp::Truncate { schema, table } => {
                let t = self.table_opt(schema, table);
                vec![match d {
                    Dialect::Sqlite => format!("DELETE FROM {t}"),
                    // IBM i: padrões DROP STORAGE / IGNORE DELETE TRIGGERS / CONTINUE IDENTITY;
                    // IMMEDIATE: não depende de COMMIT nem pode ser desfeito
                    Dialect::Db2i => format!("TRUNCATE TABLE {t} IMMEDIATE"),
                    Dialect::Postgres | Dialect::MySql => format!("TRUNCATE TABLE {t}"),
                }]
            }
        })
    }

    /// ALTER de uma coluna: só o que mudou entre `from` e `to`.
    fn alter_column(&self, schema: &Option<String>, table: &str, from: &ColumnDef, to: &ColumnDef, my: &MyKeep) -> Result<Vec<String>> {
        let (from_type, extra) = (my.from_type, my.extra);
        let d = self.dialect;
        let full = self.table_opt(schema, table);
        let norm = |c: &ColumnDef| {
            let s = format!("{}({}){}", c.data_type.trim(), c.params.replace(' ', ""), opt(&c.suffix).unwrap_or(""));
            s.to_ascii_lowercase()
        };
        let renamed = to.name.trim() != from.name;
        let typed = norm(from) != norm(to);
        let nulled = from.nullable != to.nullable;
        let defaulted = opt(&from.default) != opt(&to.default);
        let commented = opt(&from.comment) != opt(&to.comment);
        if !(renamed || typed || nulled || defaulted || commented) {
            return Ok(vec![]);
        }
        // só o padrão que mudou é conferido: um padrão antigo não trava outras alterações
        if let (true, Some(dv)) = (defaulted, opt(&to.default)) {
            self.check_default(&to.name, dv)?;
        }
        if commented
            && let Some(t) = opt(&to.comment)
                && d != Dialect::Sqlite {
                    self.check_text("coluna", t)?;
                }
        let old = self.quote(&from.name);
        let mut out = Vec::new();
        match d {
            Dialect::MySql => {
                // CHANGE reescreve a definição inteira (tipo, charset/collation, nulo, padrão,
                // comentário, gerada, auto_increment, on update, invisível): o que não está
                // aqui o MySQL troca pelo padrão
                let x = extra.unwrap_or("").to_ascii_lowercase();
                let generated = if x.contains("virtual generated") {
                    Some("VIRTUAL")
                } else if x.contains("stored generated") {
                    Some("STORED")
                } else {
                    None
                };
                let mut def = to.clone();
                def.pk = false;
                let ty = if typed {
                    self.column_type(&def)?
                } else {
                    match from_type {
                        Some(s) if s.contains(';') => return Err(bad("tipo inválido")),
                        Some(s) => s.to_string(),
                        None => self.column_type(&def)?,
                    }
                };
                let mut s = format!("{} {ty}", self.new_name(&def.name)?);
                // charset/collation só em tipo texto (num INT seriam erro)
                let base = ty.split(['(', ' ']).next().unwrap_or("").to_ascii_lowercase();
                let texty = matches!(base.as_str(), "char" | "varchar" | "tinytext" | "text" | "mediumtext" | "longtext" | "enum" | "set");
                let word = |w: &str| w.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if texty {
                    if let Some(cs) = my.charset.filter(|w| word(w)) {
                        s.push_str(&format!(" CHARACTER SET {cs}"));
                    }
                    if let Some(co) = my.collation.filter(|w| word(w)) {
                        s.push_str(&format!(" COLLATE {co}"));
                    }
                }
                if let Some(kind) = generated {
                    let Some(expr) = my.generation_expr else {
                        return Err(bad(format!("coluna {}: coluna gerada sem a expressão (recarregue a estrutura)", from.name)));
                    };
                    let expr = mysql_catalog_expr(expr);
                    s.push_str(&format!(" GENERATED ALWAYS AS ({expr}) {kind}"));
                }
                if !def.nullable {
                    s.push_str(" NOT NULL");
                }
                // coluna gerada não tem DEFAULT
                if let (None, Some(dv)) = (generated, opt(&def.default)) {
                    s.push_str(" DEFAULT ");
                    s.push_str(dv);
                }
                if let Some(t) = opt(&def.comment) {
                    s.push_str(" COMMENT ");
                    s.push_str(&self.literal(t));
                }
                if x.contains("auto_increment") {
                    s.push_str(" AUTO_INCREMENT");
                }
                if let Some(i) = x.find("on update ") {
                    let rest = extra.unwrap()[i + 10..].split_whitespace().next().unwrap_or("");
                    if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || "_()".contains(c)) {
                        s.push_str(&format!(" ON UPDATE {rest}"));
                    }
                }
                if x.contains("invisible") {
                    s.push_str(" INVISIBLE");
                }
                out.push(format!("ALTER TABLE {full} CHANGE COLUMN {old} {s}"));
            }
            Dialect::Sqlite => {
                if typed || nulled || defaulted {
                    return Err(bad("o SQLite não altera tipo, nulo ou padrão de coluna existente (só renomeia); recrie a tabela"));
                }
                if commented {
                    return Err(bad("o SQLite não guarda comentários de coluna"));
                }
                out.push(format!("ALTER TABLE {full} RENAME COLUMN {old} TO {}", self.new_name(&to.name)?));
            }
            Dialect::Postgres | Dialect::Db2i => {
                let mut col = old.clone();
                if renamed {
                    if d == Dialect::Db2i {
                        return Err(bad("o Db2 for i não tem RENAME COLUMN; crie a coluna nova, copie os dados e exclua a antiga"));
                    }
                    let nn = self.new_name(&to.name)?;
                    out.push(format!("ALTER TABLE {full} RENAME COLUMN {old} TO {nn}"));
                    col = nn;
                }
                let alter = |what: String| format!("ALTER TABLE {full} ALTER COLUMN {col} {what}");
                if typed {
                    let ty = self.column_type(to)?;
                    out.push(alter(if d == Dialect::Postgres { format!("TYPE {ty} USING {col}::{ty}") } else { format!("SET DATA TYPE {ty}") }));
                }
                if nulled {
                    out.push(alter(if to.nullable { "DROP NOT NULL".into() } else { "SET NOT NULL".into() }));
                }
                if defaulted {
                    out.push(alter(match opt(&to.default) {
                        Some(dv) => format!("SET DEFAULT {dv}"),
                        None => "DROP DEFAULT".into(),
                    }));
                }
                if commented {
                    let t = opt(&to.comment);
                    out.push(if d == Dialect::Postgres {
                        format!("COMMENT ON COLUMN {full}.{col} IS {}", t.map_or("NULL".into(), |t| self.literal(t)))
                    } else {
                        format!("LABEL ON COLUMN {full} ({col} TEXT IS {})", self.literal(t.unwrap_or("")))
                    });
                }
            }
        }
        Ok(out)
    }

    /// Textos de tabela/coluna fora do CREATE (PG: COMMENT ON; IBM i: LABEL ON).
    fn comments(&self, full: &str, table: Option<&str>, cols: &[ColumnDef]) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let cols: Vec<(String, &str)> = cols
            .iter()
            .filter_map(|c| opt(&c.comment).map(|t| (c, t)))
            .map(|(c, t)| Ok((self.new_name(&c.name)?, t)))
            .collect::<Result<_>>()?;
        match self.dialect {
            Dialect::Postgres => {
                if let Some(t) = table {
                    out.push(format!("COMMENT ON TABLE {full} IS {}", self.literal(t)));
                }
                for (c, t) in cols {
                    out.push(format!("COMMENT ON COLUMN {full}.{c} IS {}", self.literal(t)));
                }
            }
            Dialect::Db2i => {
                if let Some(t) = table {
                    out.push(format!("LABEL ON TABLE {full} IS {}", self.literal(t)));
                }
                if !cols.is_empty() {
                    let list: Vec<String> = cols.iter().map(|(c, t)| format!("{c} TEXT IS {}", self.literal(t))).collect();
                    out.push(format!("LABEL ON COLUMN {full} ({})", list.join(", ")));
                }
            }
            Dialect::MySql | Dialect::Sqlite => {}
        }
        Ok(out)
    }

    /// Script para o preview/editor: instruções terminadas em `;`.
    pub fn join(stmts: &[String]) -> String {
        stmts.iter().map(|s| format!("{s};")).collect::<Vec<_>>().join("\n\n")
    }
}

/// Resultado de [`run_script`]: quantas instruções ficaram valendo e o erro, se houve.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ScriptRun {
    /// instruções que ficaram gravadas (0 quando a transação foi desfeita)
    pub done: usize,
    pub total: usize,
    /// rodou numa transação (tudo ou nada)
    pub transactional: bool,
    /// rodou num SAVEPOINT dentro da transação aberta no editor (falta o COMMIT dele)
    pub in_user_tx: bool,
    /// o erro desfez também a transação aberta no editor (SQL Server: erro que aborta o
    /// lote, ex. Msg 245): o que o usuário tinha feito nela antes se perdeu (M4)
    pub user_tx_lost: bool,
    pub error: Option<String>,
}

/// Erro do editor de colunas no MySQL/MariaDB com transação aberta no editor (M3).
pub const MYSQL_DDL_IN_TX: &str = "há uma transação aberta no editor desta conexão e cada ALTER do MySQL/MariaDB faz COMMIT dela: faça COMMIT ou ROLLBACK antes de aplicar";

/// BEGIN/COMMIT/ROLLBACK para DDL: só onde o DDL é transacional (PG, SQLite,
/// SQL Server). MySQL faz COMMIT implícito a cada DDL e o Db2 for i roda sem
/// controle de compromisso: nesses o script para no primeiro erro.
pub fn ddl_transaction(d: DriverKind) -> Option<(&'static str, &'static str, &'static str)> {
    match d {
        DriverKind::Postgres | DriverKind::Sqlite => Some(("BEGIN", "COMMIT", "ROLLBACK")),
        DriverKind::MsSql => Some(("BEGIN TRANSACTION", "COMMIT TRANSACTION", "ROLLBACK TRANSACTION")),
        _ => None,
    }
}

/// Roda o script do editor de colunas (B5). Com DDL transacional: tudo numa
/// transação (ou SAVEPOINT, se o usuário tem uma aberta no editor) e um erro desfaz
/// tudo. Sem: para no primeiro erro. Erro nunca some: vem em `error`, com `done`
/// dizendo quantas instruções ficaram valendo (as outras continuam pendentes na tela).
pub async fn run_script(s: &mut dyn crate::driver::Session, d: DriverKind, stmts: &[String]) -> Result<ScriptRun> {
    use crate::edit::{TxMode, savepoint, tx_close, undone_note, user_tx_open};
    let total = stmts.len();
    // M3: DDL do MySQL/MariaDB faz COMMIT implícito: a transação do usuário seria
    // confirmada sem ele pedir (como a cópia, `gui/src-tauri/src/transfer.rs`)
    if matches!(d, DriverKind::MySql | DriverKind::MariaDb) && user_tx_open(s, d).await? {
        return Err(Error::Database(MYSQL_DDL_IN_TX.into()));
    }
    let mode = match ddl_transaction(d) {
        None => TxMode::None,
        Some(_) if s.in_transaction().await? == Some(true) => match savepoint(d) {
            Some((begin, rollback, release)) => {
                s.execute(begin, None).await?;
                TxMode::Savepoint(begin, rollback, release)
            }
            None => TxMode::None,
        },
        Some((begin, commit, rollback)) => {
            s.execute(begin, None).await?;
            TxMode::Sql(begin, commit, rollback)
        }
    };
    let mut failed = None;
    let mut done = 0;
    for (i, st) in stmts.iter().enumerate() {
        if let Err(e) = s.execute(st, None).await {
            failed = Some(format!("instrução {} de {total}: {e}", i + 1));
            break;
        }
        done += 1;
    }
    let transactional = mode.transactional();
    let in_user_tx = mode.in_user_tx();
    let mut user_tx_lost = false;
    let error = match (failed, transactional) {
        (None, _) => {
            if let Err(e) = tx_close(s, mode, true).await {
                return Ok(ScriptRun { done: 0, total, transactional, in_user_tx, user_tx_lost, error: Some(format!("COMMIT falhou: {e}")) });
            }
            None
        }
        (Some(msg), true) => {
            let closed = tx_close(s, mode, false).await.is_ok();
            // SQL Server desfaz sozinho a transação INTEIRA em erros que abortam o lote
            // (245, conversão): o ROLLBACK (ou ROLLBACK até o SAVEPOINT) falha, mas não há
            // mais transação aberta: nada ficou gravado, nem o que o usuário fez antes
            let gone = !closed && s.in_transaction().await.ok().flatten() == Some(false);
            user_tx_lost = gone && in_user_tx;
            done = if closed || gone { 0 } else { done };
            let note = match (closed, gone, in_user_tx) {
                (true, ..) => undone_note(mode, true),
                (false, true, false) => "nada foi gravado",
                (false, true, true) => "nada foi gravado; o banco desfez também a transação aberta no editor: o que ela tinha feito antes foi perdido",
                (false, false, _) => undone_note(mode, false),
            };
            Some(format!("{msg} ({note})"))
        }
        (Some(msg), false) => Some(format!("{msg} (sem transação: {done} já aplicadas, as outras não rodaram)")),
    };
    Ok(ScriptRun { done, total, transactional, in_user_tx, user_tx_lost, error })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, ty: &str, params: &str) -> ColumnDef {
        ColumnDef { name: name.into(), data_type: ty.into(), params: params.into(), nullable: true, ..Default::default() }
    }

    fn s(x: &str) -> Option<String> {
        Some(x.into())
    }

    fn one(d: &Ddl, op: DdlOp) -> String {
        let v = d.script(&op).unwrap();
        assert_eq!(v.len(), 1, "{v:?}");
        v.into_iter().next().unwrap()
    }

    const PG: Ddl = Ddl { dialect: Dialect::Postgres, system_naming: false };
    const MY: Ddl = Ddl { dialect: Dialect::MySql, system_naming: false };
    const LITE: Ddl = Ddl { dialect: Dialect::Sqlite, system_naming: false };
    const DB2: Ddl = Ddl { dialect: Dialect::Db2i, system_naming: false };
    const DB2SYS: Ddl = Ddl { dialect: Dialect::Db2i, system_naming: true };

    fn sample_cols() -> Vec<ColumnDef> {
        let mut id = col("id", "INTEGER", "");
        id.pk = true;
        let mut nome = col("nome", "VARCHAR", "50");
        nome.nullable = false;
        nome.default = s("'x'");
        vec![id, nome]
    }

    #[test]
    fn quoting_per_dialect() {
        assert_eq!(PG.quote("clientes"), "clientes");
        assert_eq!(PG.quote("Clientes"), "\"Clientes\"");
        assert_eq!(PG.quote("order"), "\"order\"");
        assert_eq!(MY.quote("a`b"), "`a``b`");
        assert_eq!(LITE.quote("Nome"), "Nome");
        assert_eq!(LITE.quote("meu nome"), "\"meu nome\"");
        assert_eq!(DB2.quote("CLIENTES"), "CLIENTES");
        assert_eq!(DB2.quote("clientes"), "\"clientes\"");
        assert_eq!(DB2.quote("#ARQ@1"), "#ARQ@1");
        assert_eq!(DB2.new_name("clientes").unwrap(), "CLIENTES");
        assert_eq!(PG.new_name("Clientes").unwrap(), "clientes");
        assert_eq!(PG.new_name("meu nome").unwrap(), "\"meu nome\"");
        assert!(PG.new_name("  ").is_err());
        assert_eq!(DB2SYS.table(Some("LIB"), "ARQ"), "LIB/ARQ");
        assert_eq!(DB2.table(Some("LIB"), "ARQ"), "LIB.ARQ");
        assert_eq!(MY.literal("a'b\\c"), "'a''b\\\\c'");
        assert_eq!(PG.literal("a'b\\c"), "'a''b\\c'");
    }

    #[test]
    fn types_compose() {
        assert_eq!(DB2.column_type(&col("x", "vargraphic", "100")).unwrap(), "VARGRAPHIC(100) CCSID 1200");
        assert_eq!(DB2.column_type(&col("x", "DECIMAL", "9, 2")).unwrap(), "DECIMAL(9,2)");
        assert_eq!(DB2.column_type(&col("x", "CLOB", "1M")).unwrap(), "CLOB(1M)");
        assert_eq!(PG.column_type(&col("x", "double precision", "")).unwrap(), "double precision");
        assert!(PG.column_type(&col("x", "int; drop table x", "")).is_err());
        assert!(PG.column_type(&col("x", "varchar", "1);x")).is_err());
        assert!(DB2.column_type(&col("x", "", "")).is_err());
        for d in [Dialect::Postgres, Dialect::MySql, Dialect::Sqlite, Dialect::Db2i] {
            assert!(!types(d).is_empty());
        }
        let names: Vec<_> = types(Dialect::Db2i).iter().map(|t| t.name).collect();
        for n in ["CHAR", "VARCHAR", "DECIMAL", "NUMERIC", "INTEGER", "SMALLINT", "BIGINT", "DATE", "TIME", "TIMESTAMP", "CLOB", "BLOB", "GRAPHIC", "VARGRAPHIC"] {
            assert!(names.contains(&n), "{n}");
        }
    }

    #[test]
    fn create_table_pg_with_comments() {
        let mut cols = sample_cols();
        cols[1].comment = s("nome do cliente");
        let v = PG
            .script(&DdlOp::CreateTable { schema: s("public"), name: "Clientes".into(), columns: cols, system_name: None, comment: s("cadastro") })
            .unwrap();
        assert_eq!(
            v[0],
            "CREATE TABLE public.clientes (\n    id integer NOT NULL,\n    nome varchar(50) NOT NULL DEFAULT 'x',\n    PRIMARY KEY (id)\n)"
        );
        assert_eq!(v[1], "COMMENT ON TABLE public.clientes IS 'cadastro'");
        assert_eq!(v[2], "COMMENT ON COLUMN public.clientes.nome IS 'nome do cliente'");
    }

    #[test]
    fn create_table_db2i() {
        let mut cols = sample_cols();
        cols.push(col("descr", "VARGRAPHIC", "60"));
        cols[2].comment = s("Descrição");
        let v = DB2
            .script(&DdlOp::CreateTable { schema: s("APPLIB"), name: "clientes_ativos".into(), columns: cols, system_name: s("cliativ"), comment: s("Clientes ativos") })
            .unwrap();
        assert_eq!(
            v[0],
            "CREATE TABLE APPLIB.CLIENTES_ATIVOS FOR SYSTEM NAME CLIATIV (\n    ID INTEGER NOT NULL,\n    NOME VARCHAR(50) NOT NULL DEFAULT 'x',\n    DESCR VARGRAPHIC(60) CCSID 1200,\n    PRIMARY KEY (ID)\n)"
        );
        assert_eq!(v[1], "LABEL ON TABLE APPLIB.CLIENTES_ATIVOS IS 'Clientes ativos'");
        assert_eq!(v[2], "LABEL ON COLUMN APPLIB.CLIENTES_ATIVOS (DESCR TEXT IS 'Descrição')");
        let long = DdlOp::CreateTable { schema: s("L"), name: "T".into(), columns: sample_cols(), system_name: s("NOMEMUITOLONGO"), comment: None };
        assert!(DB2.script(&long).is_err());
        let txt = DdlOp::CreateTable { schema: s("L"), name: "T".into(), columns: sample_cols(), system_name: None, comment: s(&"x".repeat(51)) };
        assert!(DB2.script(&txt).is_err());
        let sys = DB2SYS
            .script(&DdlOp::CreateTable { schema: s("LIB"), name: "T".into(), columns: vec![col("a", "CHAR", "1")], system_name: None, comment: None })
            .unwrap();
        assert_eq!(sys[0], "CREATE TABLE LIB/T (\n    A CHAR(1)\n)");
    }

    #[test]
    fn create_table_mysql_and_sqlite() {
        let mut cols = sample_cols();
        cols[1].comment = s("nome");
        let v = MY.script(&DdlOp::CreateTable { schema: s("app"), name: "cli".into(), columns: cols, system_name: None, comment: s("tab") }).unwrap();
        assert_eq!(v, vec![
            "CREATE TABLE `app`.`cli` (\n    `id` INTEGER NOT NULL,\n    `nome` VARCHAR(50) NOT NULL DEFAULT 'x' COMMENT 'nome',\n    PRIMARY KEY (`id`)\n) COMMENT = 'tab'".to_string()
        ]);
        // INTEGER do MySQL não está na lista: vai como digitado
        let v = LITE.script(&DdlOp::CreateTable { schema: None, name: "cli".into(), columns: sample_cols(), system_name: None, comment: None }).unwrap();
        assert_eq!(v[0], "CREATE TABLE cli (\n    id INTEGER NOT NULL,\n    nome VARCHAR(50) NOT NULL DEFAULT 'x',\n    PRIMARY KEY (id)\n)");
        assert!(LITE.script(&DdlOp::CreateTable { schema: None, name: "x".into(), columns: sample_cols(), system_name: None, comment: s("c") }).is_err());
        assert!(PG.script(&DdlOp::CreateTable { schema: None, name: "x".into(), columns: sample_cols(), system_name: s("X"), comment: None }).is_err());
        assert!(PG.script(&DdlOp::CreateTable { schema: None, name: "x".into(), columns: vec![], system_name: None, comment: None }).is_err());
        let dup = vec![col("a", "int", ""), col("A", "int", "")];
        assert!(PG.script(&DdlOp::CreateTable { schema: None, name: "x".into(), columns: dup, system_name: None, comment: None }).is_err());
    }

    #[test]
    fn columns() {
        let add = |d: &Ddl, c: ColumnDef| d.script(&DdlOp::AddColumn { schema: s("S"), table: "T".into(), column: c });
        let mut c = col("obs", "VARCHAR", "200");
        c.comment = s("observação");
        assert_eq!(add(&DB2, c.clone()).unwrap(), vec![
            "ALTER TABLE S.T ADD COLUMN OBS VARCHAR(200)".to_string(),
            "LABEL ON COLUMN S.T (OBS TEXT IS 'observação')".to_string(),
        ]);
        assert_eq!(add(&PG, c.clone()).unwrap()[1], "COMMENT ON COLUMN \"S\".\"T\".obs IS 'observação'");
        let mut pk = col("x", "int", "");
        pk.pk = true;
        assert!(add(&PG, pk).is_err());

        let drop = |d: &Ddl, cascade| one(d, DdlOp::DropColumn { schema: s("s"), table: "t".into(), column: "c".into(), cascade });
        assert_eq!(drop(&PG, true), "ALTER TABLE s.t DROP COLUMN c CASCADE");
        assert_eq!(drop(&MY, false), "ALTER TABLE `s`.`t` DROP COLUMN `c`");
        assert_eq!(one(&DB2, DdlOp::DropColumn { schema: s("L"), table: "T".into(), column: "C".into(), cascade: false }), "ALTER TABLE L.T DROP COLUMN C RESTRICT");
        assert!(MY.script(&DdlOp::DropColumn { schema: None, table: "t".into(), column: "c".into(), cascade: true }).is_err());

        let ren = |d: &Ddl| d.script(&DdlOp::RenameColumn { schema: None, table: "t".into(), column: "a".into(), new_name: "b".into() });
        assert_eq!(ren(&LITE).unwrap()[0], "ALTER TABLE t RENAME COLUMN a TO b");
        assert_eq!(ren(&MY).unwrap()[0], "ALTER TABLE `t` RENAME COLUMN `a` TO `b`");
        assert!(ren(&DB2).is_err());
    }

    #[test]
    fn alter_column() {
        let alt = |d: &Ddl, from: &ColumnDef, to: &ColumnDef| {
            d.script(&DdlOp::AlterColumn {
                schema: s("S"),
                table: "T".into(),
                from: from.clone(),
                to: to.clone(),
                from_type: None,
                extra: None,
                from_charset: None,
                from_collation: None,
                generation_expr: None,
            })
        };
        let mut a = col("NOME", "VARCHAR", "50");
        a.suffix = s("CCSID 37");
        // nada mudou: nenhuma instrução
        assert!(alt(&DB2, &a, &a).unwrap().is_empty());
        let mut b = a.clone();
        b.params = "100".into();
        b.nullable = false;
        b.default = s("''");
        b.comment = s("Nome do cliente");
        assert_eq!(alt(&DB2, &a, &b).unwrap(), vec![
            "ALTER TABLE S.T ALTER COLUMN NOME SET DATA TYPE VARCHAR(100) CCSID 37".to_string(),
            "ALTER TABLE S.T ALTER COLUMN NOME SET NOT NULL".to_string(),
            "ALTER TABLE S.T ALTER COLUMN NOME SET DEFAULT ''".to_string(),
            "LABEL ON COLUMN S.T (NOME TEXT IS 'Nome do cliente')".to_string(),
        ]);
        let mut r = a.clone();
        r.name = "NOME2".into();
        assert!(alt(&DB2, &a, &r).is_err());

        let p = col("nome", "varchar", "50");
        let mut q = p.clone();
        q.name = "nome_cli".into();
        q.params = "80".into();
        q.default = s("'x'");
        assert_eq!(alt(&PG, &p, &q).unwrap(), vec![
            "ALTER TABLE \"S\".\"T\" RENAME COLUMN nome TO nome_cli".to_string(),
            "ALTER TABLE \"S\".\"T\" ALTER COLUMN nome_cli TYPE varchar(80) USING nome_cli::varchar(80)".to_string(),
            "ALTER TABLE \"S\".\"T\" ALTER COLUMN nome_cli SET DEFAULT 'x'".to_string(),
        ]);
        let mut d = p.clone();
        d.default = s("1");
        let mut e = d.clone();
        e.default = None;
        e.nullable = false;
        assert_eq!(alt(&PG, &d, &e).unwrap(), vec![
            "ALTER TABLE \"S\".\"T\" ALTER COLUMN nome SET NOT NULL".to_string(),
            "ALTER TABLE \"S\".\"T\" ALTER COLUMN nome DROP DEFAULT".to_string(),
        ]);

        // MySQL: CHANGE com a definição inteira; tipo original mantido; auto_increment preservado
        let m = col("id", "int", "");
        let mut m2 = m.clone();
        m2.comment = s("chave");
        m2.nullable = false;
        let v = MY
            .script(&DdlOp::AlterColumn {
                schema: s("app"),
                table: "t".into(),
                from: m.clone(),
                to: m2,
                from_type: s("int unsigned"),
                extra: s("auto_increment"),
                from_charset: None,
                from_collation: None,
                generation_expr: None,
            })
            .unwrap();
        assert_eq!(v, vec!["ALTER TABLE `app`.`t` CHANGE COLUMN `id` `id` int unsigned NOT NULL COMMENT 'chave' AUTO_INCREMENT".to_string()]);

        // SQLite: só renomeia
        let mut l = m.clone();
        l.name = "codigo".into();
        assert_eq!(alt(&LITE, &m, &l).unwrap(), vec!["ALTER TABLE S.T RENAME COLUMN id TO codigo".to_string()]);
        let mut l2 = m.clone();
        l2.params = "5".into();
        assert!(alt(&LITE, &m, &l2).is_err());
    }

    #[test]
    fn mysql_change_keeps_charset_generated_invisible() {
        let my = |from: &ColumnDef, to: &ColumnDef, ty: &str, extra: Option<&str>, cs: Option<&str>, co: Option<&str>, gen_expr: Option<&str>| {
            MY.script(&DdlOp::AlterColumn {
                schema: s("app"),
                table: "t".into(),
                from: from.clone(),
                to: to.clone(),
                from_type: s(ty),
                extra: extra.map(String::from),
                from_charset: cs.map(String::from),
                from_collation: co.map(String::from),
                generation_expr: gen_expr.map(String::from),
            })
        };
        // só o comentário mudou: charset/collation da coluna ficam
        let a = col("nome", "varchar", "20");
        let mut b = a.clone();
        b.comment = s("novo");
        assert_eq!(
            my(&a, &b, "varchar(20)", None, Some("latin1"), Some("latin1_bin"), None).unwrap(),
            vec!["ALTER TABLE `app`.`t` CHANGE COLUMN `nome` `nome` varchar(20) CHARACTER SET latin1 COLLATE latin1_bin COMMENT 'novo'".to_string()]
        );
        // tipo novo numérico: sem charset
        let mut n = a.clone();
        n.data_type = "INT".into();
        n.params = String::new();
        assert_eq!(my(&a, &n, "varchar(20)", None, Some("latin1"), Some("latin1_bin"), None).unwrap()[0], "ALTER TABLE `app`.`t` CHANGE COLUMN `nome` `nome` INT");
        // gerada: mantém a expressão, sem DEFAULT
        let g = col("dobro", "int", "");
        let mut g2 = g.clone();
        g2.comment = s("x2");
        assert_eq!(
            my(&g, &g2, "int", Some("VIRTUAL GENERATED"), None, None, Some("(`a` * 2)")).unwrap()[0],
            "ALTER TABLE `app`.`t` CHANGE COLUMN `dobro` `dobro` int GENERATED ALWAYS AS ((`a` * 2)) VIRTUAL COMMENT 'x2'"
        );
        assert!(my(&g, &g2, "int", Some("STORED GENERATED"), None, None, None).is_err());
        assert!(my(&g, &g2, "int", Some("STORED GENERATED INVISIBLE"), None, None, Some("a+1")).unwrap()[0].ends_with("AS (a+1) STORED COMMENT 'x2' INVISIBLE"));
        // DEFAULT_GENERATED não é coluna gerada; on update e invisível ficam
        let mut t = col("upd", "timestamp", "");
        t.default = s("CURRENT_TIMESTAMP");
        let mut t2 = t.clone();
        t2.comment = s("c");
        assert_eq!(
            my(&t, &t2, "timestamp", Some("DEFAULT_GENERATED on update CURRENT_TIMESTAMP INVISIBLE"), None, None, None).unwrap()[0],
            "ALTER TABLE `app`.`t` CHANGE COLUMN `upd` `upd` timestamp DEFAULT CURRENT_TIMESTAMP COMMENT 'c' ON UPDATE CURRENT_TIMESTAMP INVISIBLE"
        );
        // nomes de charset estranhos são ignorados
        assert!(!my(&a, &b, "varchar(20)", None, Some("x; drop"), None, None).unwrap()[0].contains("drop"));
    }

    #[test]
    fn mysql_generation_expr_from_catalog() {
        assert_eq!(mysql_catalog_expr(r"concat(`nome`,_utf8mb4\'-x\')"), "concat(`nome`,_utf8mb4'-x')");
        assert_eq!(mysql_catalog_expr(r"replace(`a`,_utf8mb4\'\\\\\',_utf8mb4\'/\')"), r"replace(`a`,_utf8mb4'\\',_utf8mb4'/')");
        // já limpa: fica igual
        assert_eq!(mysql_catalog_expr("concat(`a`,'x')"), "concat(`a`,'x')");
        assert_eq!(mysql_catalog_expr("(`a` * 2)"), "(`a` * 2)");
    }

    #[test]
    fn defaults_with_semicolon_in_strings() {
        let mut c = col("a", "varchar", "10");
        c.default = s("'a;b'");
        let ct = |d: &Ddl, c: &ColumnDef| d.script(&DdlOp::CreateTable { schema: None, name: "t".into(), columns: vec![c.clone()], system_name: None, comment: None });
        assert!(ct(&PG, &c).unwrap()[0].contains("DEFAULT 'a;b'"));
        c.default = s("'it''s; ok'");
        assert!(ct(&PG, &c).is_ok());
        for bad_default in ["1; drop table x", "'a'; drop table x", "1 -- x", "1 /* x */", "'aberta"] {
            c.default = s(bad_default);
            assert!(ct(&PG, &c).is_err(), "{bad_default}");
        }
        // MySQL: \' não fecha a string
        c.default = s(r"'a\';b'");
        assert!(ct(&MY, &c).is_ok());
        assert!(ct(&PG, &c).is_err());
        // coluna que JÁ tem padrão com ';' (ou estranho): alterar só o comentário passa
        let mut from = col("a", "varchar", "10");
        from.default = s("1;2");
        let mut to = from.clone();
        to.comment = s("c");
        let alt = |d: &Ddl, from: &ColumnDef, to: &ColumnDef| {
            d.script(&DdlOp::AlterColumn {
                schema: None,
                table: "t".into(),
                from: from.clone(),
                to: to.clone(),
                from_type: None,
                extra: None,
                from_charset: None,
                from_collation: None,
                generation_expr: None,
            })
        };
        assert_eq!(alt(&PG, &from, &to).unwrap(), vec!["COMMENT ON COLUMN t.a IS 'c'".to_string()]);
        // mudar o padrão para algo com ';' fora de string continua recusado
        to.default = s("3;4");
        assert!(alt(&PG, &from, &to).is_err());
        to.default = s("'3;4'");
        assert!(alt(&PG, &from, &to).unwrap().iter().any(|x| x.ends_with("SET DEFAULT '3;4'")));
    }

    #[test]
    fn reserved_words_per_dialect() {
        for w in ["window", "array", "both", "cast", "user", "order", "limit", "analyze", "verbose", "similar", "collation", "freeze", "variadic", "lateral"] {
            assert_eq!(PG.quote(w), format!("\"{w}\""), "{w}");
            assert_eq!(PG.new_name(w).unwrap(), format!("\"{w}\""), "{w}");
        }
        // não reservadas no PG (valem como nome de coluna) ficam sem aspas
        for w in ["name", "type", "value", "data", "between_x", "row_id"] {
            assert_eq!(PG.quote(w), w, "{w}");
        }
        let v = PG.script(&DdlOp::RenameColumn { schema: None, table: "t".into(), column: "window".into(), new_name: "array".into() }).unwrap();
        assert_eq!(v[0], "ALTER TABLE t RENAME COLUMN \"window\" TO \"array\"");
        assert_eq!(LITE.quote("pragma"), "\"pragma\"");
        assert_eq!(LITE.quote("vacuum"), "\"vacuum\"");
        assert_eq!(DB2.quote("RRN"), "\"RRN\"");
        assert_eq!(DB2.new_name("label").unwrap(), "\"LABEL\"");
        assert_eq!(DB2.quote("CLIENTE"), "CLIENTE");
        assert_eq!(MY.quote("window"), "`window`");
    }

    #[test]
    fn table_props() {
        let p = |d: &Ddl, prop: &str, v: Option<&str>| d.script(&DdlOp::SetTableProp { schema: s("S"), table: "T".into(), prop: prop.into(), value: v.map(String::from) });
        assert_eq!(p(&DB2, "comment", Some("Agenda")).unwrap(), vec!["LABEL ON TABLE S.T IS 'Agenda'".to_string()]);
        assert_eq!(p(&DB2, "comment", None).unwrap(), vec!["LABEL ON TABLE S.T IS ''".to_string()]);
        assert!(p(&DB2, "comment", Some(&"x".repeat(51))).is_err());
        assert_eq!(p(&DB2, "long_comment", Some("texto")).unwrap(), vec!["COMMENT ON TABLE S.T IS 'texto'".to_string()]);
        assert_eq!(p(&PG, "comment", None).unwrap(), vec!["COMMENT ON TABLE \"S\".\"T\" IS NULL".to_string()]);
        assert_eq!(p(&PG, "owner", Some("app")).unwrap(), vec!["ALTER TABLE \"S\".\"T\" OWNER TO app".to_string()]);
        assert_eq!(p(&MY, "engine", Some("InnoDB")).unwrap(), vec!["ALTER TABLE `S`.`T` ENGINE = InnoDB".to_string()]);
        assert!(p(&MY, "engine", Some("x; drop")).is_err());
        assert_eq!(p(&MY, "comment", Some("c")).unwrap(), vec!["ALTER TABLE `S`.`T` COMMENT = 'c'".to_string()]);
        assert!(p(&LITE, "comment", Some("c")).is_err());
        assert!(p(&DB2, "engine", Some("x")).is_err());
    }

    #[test]
    fn tables_and_indexes() {
        let ren = |d: &Ddl, sch: Option<String>| one(d, DdlOp::RenameTable { schema: sch, table: "old".into(), new_name: "novo".into() });
        assert_eq!(ren(&DB2, s("LIB")), "RENAME TABLE LIB.\"old\" TO NOVO");
        assert_eq!(ren(&DB2SYS, s("LIB")), "RENAME TABLE LIB/\"old\" TO NOVO");
        assert_eq!(ren(&PG, s("public")), "ALTER TABLE public.old RENAME TO novo");
        assert_eq!(ren(&LITE, None), "ALTER TABLE old RENAME TO novo");
        assert_eq!(ren(&MY, s("app")), "RENAME TABLE `app`.`old` TO `app`.`novo`");

        let drop = |d: &Ddl, view, cascade| one(d, DdlOp::DropTable { schema: s("S"), name: "T".into(), view, cascade });
        assert_eq!(drop(&PG, false, true), "DROP TABLE \"S\".\"T\" CASCADE");
        assert_eq!(drop(&PG, true, false), "DROP VIEW \"S\".\"T\"");
        assert_eq!(drop(&DB2, false, false), "DROP TABLE S.T RESTRICT");
        assert_eq!(drop(&MY, false, false), "DROP TABLE `S`.`T`");

        let idx = |d: &Ddl| one(d, DdlOp::CreateIndex { schema: s("S"), table: "T".into(), name: "ix_t".into(), columns: vec!["A".into(), "B".into()], unique: true });
        assert_eq!(idx(&DB2), "CREATE UNIQUE INDEX S.IX_T ON S.T (A, B)");
        assert_eq!(idx(&PG), "CREATE UNIQUE INDEX ix_t ON \"S\".\"T\" (\"A\", \"B\")");
        assert_eq!(idx(&MY), "CREATE UNIQUE INDEX `ix_t` ON `S`.`T` (`A`, `B`)");
        assert!(PG.script(&DdlOp::CreateIndex { schema: None, table: "t".into(), name: "i".into(), columns: vec![], unique: false }).is_err());

        let di = |d: &Ddl, sch: Option<String>| one(d, DdlOp::DropIndex { schema: sch, table: "t".into(), name: "ix".into() });
        assert_eq!(di(&PG, s("public")), "DROP INDEX public.ix");
        assert_eq!(di(&MY, s("app")), "DROP INDEX `ix` ON `app`.`t`");
        assert_eq!(di(&LITE, None), "DROP INDEX ix");
        assert_eq!(one(&DB2, DdlOp::DropIndex { schema: s("LIB"), table: "T".into(), name: "IX".into() }), "DROP INDEX LIB.IX");
    }

    #[test]
    fn schema_and_truncate() {
        let cs = |d: &Ddl, n: &str| d.script(&DdlOp::CreateSchema { name: n.into() });
        assert_eq!(cs(&PG, "vendas").unwrap()[0], "CREATE SCHEMA vendas");
        assert_eq!(cs(&MY, "vendas").unwrap()[0], "CREATE DATABASE `vendas`");
        assert_eq!(cs(&DB2, "vendas").unwrap()[0], "CREATE SCHEMA VENDAS");
        assert!(cs(&DB2, "vendas_2026_x").is_err());
        assert!(cs(&LITE, "x").is_err());

        let tr = |d: &Ddl, sch: Option<String>| one(d, DdlOp::Truncate { schema: sch, table: "t".into() });
        assert_eq!(tr(&LITE, None), "DELETE FROM t");
        assert_eq!(tr(&PG, s("public")), "TRUNCATE TABLE public.t");
        assert_eq!(tr(&MY, s("app")), "TRUNCATE TABLE `app`.`t`");
        assert_eq!(one(&DB2, DdlOp::Truncate { schema: s("LIB"), table: "T".into() }), "TRUNCATE TABLE LIB.T IMMEDIATE");
        assert_eq!(Ddl::join(&["A".into(), "B".into()]), "A;\n\nB;");
    }

    #[test]
    fn op_json_from_gui() {
        let op: DdlOp = serde_json::from_str(
            r#"{"op":"create_table","schema":"public","name":"t","columns":[{"name":"id","data_type":"integer","pk":true}]}"#,
        )
        .unwrap();
        assert_eq!(PG.script(&op).unwrap()[0], "CREATE TABLE public.t (\n    id integer NOT NULL,\n    PRIMARY KEY (id)\n)");
        let mut cfg = ConnectionConfig::new("x", DriverKind::Db2i);
        cfg.properties.insert("naming".into(), "system".into());
        assert!(Ddl::for_conn(&cfg).unwrap().system_naming);
        assert!(Ddl::for_conn(&ConnectionConfig::new("x", DriverKind::Oracle)).is_err());
        assert_eq!(Ddl::for_conn(&ConnectionConfig::new("x", DriverKind::MariaDb)).unwrap().dialect, Dialect::MySql);
    }

    // --- run_script (B5) com sessão de mentira ---
    struct Fake {
        in_tx: Option<bool>,
        fail_on: Option<&'static str>,
        log: Vec<String>,
        /// o erro desfaz a transação inteira (SQL Server, Msg 245): ROLLBACK depois falha
        abort: bool,
    }

    #[async_trait::async_trait]
    impl crate::driver::Session for Fake {
        async fn server_version(&mut self) -> Result<String> {
            Ok("x".into())
        }
        fn cancel_handle(&self) -> Option<std::sync::Arc<dyn crate::driver::CancelHandle>> {
            None
        }
        async fn execute(&mut self, sql: &str, _f: Option<usize>) -> Result<crate::model::QueryResult> {
            self.log.push(sql.to_string());
            if self.fail_on.is_some_and(|f| sql.contains(f)) {
                if self.abort {
                    self.in_tx = Some(false);
                }
                return Err(Error::Database("falhou".into()));
            }
            if self.abort && self.in_tx == Some(false) && sql.starts_with("ROLLBACK") {
                return Err(Error::Database("Msg 3903: sem transação".into()));
            }
            Ok(Default::default())
        }
        async fn children(&mut self, _p: &crate::model::ObjectPath) -> Result<Vec<crate::model::DbObject>> {
            Ok(vec![])
        }
        async fn ddl(&mut self, _p: &crate::model::ObjectPath) -> Result<String> {
            Ok(String::new())
        }
        async fn entity(&mut self, _p: &crate::model::ObjectPath) -> Result<crate::entity::Entity> {
            Err(Error::Database("x".into()))
        }
        async fn in_transaction(&mut self) -> Result<Option<bool>> {
            Ok(self.in_tx)
        }
        async fn close(&mut self) -> Result<()> {
            Ok(())
        }
    }

    fn block_on<F: std::future::Future>(f: F) -> F::Output {
        let mut f = std::pin::pin!(f);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn run_script_transaction_or_stop() {
        let stmts = vec!["ALTER TABLE t DROP COLUMN b".to_string(), "ALTER TABLE t ADD COLUMN nova".to_string(), "COMMENT x".to_string()];
        let run = |d, in_tx, fail_on| {
            let mut s = Fake { in_tx, fail_on, log: vec![], abort: false };
            let r = block_on(run_script(&mut s, d, &stmts)).unwrap();
            (r, s.log)
        };
        // PG: o ADD falha -> ROLLBACK, o DROP não vale (nada aplicado) e o erro volta
        let (r, log) = run(DriverKind::Postgres, Some(false), Some("ADD COLUMN"));
        assert_eq!((r.done, r.total, r.transactional), (0, 3, true));
        assert!(r.error.as_deref().is_some_and(|e| e.contains("instrução 2 de 3") && e.contains("nada foi gravado")), "{r:?}");
        assert_eq!(log, ["BEGIN", "ALTER TABLE t DROP COLUMN b", "ALTER TABLE t ADD COLUMN nova", "ROLLBACK"]);
        // tudo certo: COMMIT
        let (r, log) = run(DriverKind::Sqlite, None, None);
        assert_eq!((r.done, r.error.is_none()), (3, true));
        assert_eq!(log.first().map(String::as_str), Some("BEGIN"));
        assert_eq!(log.last().map(String::as_str), Some("COMMIT"));
        // SQL Server
        let (_, log) = run(DriverKind::MsSql, Some(false), Some("ADD"));
        assert_eq!(log.last().map(String::as_str), Some("ROLLBACK TRANSACTION"));
        // transação aberta no editor: SAVEPOINT, sem COMMIT/ROLLBACK dela
        let (r, log) = run(DriverKind::Postgres, Some(true), Some("ADD"));
        assert!(r.in_user_tx && r.done == 0);
        assert!(!log.iter().any(|l| l == "ROLLBACK" || l == "COMMIT" || l == "BEGIN"), "{log:?}");
        // MySQL / Db2 for i: sem transação, para no 1º erro e diz quantas valeram
        for d in [DriverKind::MySql, DriverKind::Db2i] {
            let (r, log) = run(d, Some(false), Some("ADD"));
            assert_eq!((r.done, r.transactional), (1, false));
            assert!(r.error.as_deref().is_some_and(|e| e.contains("instrução 2 de 3")));
            assert_eq!(log.len(), 2, "{log:?}");
        }
    }

    #[test]
    fn run_script_mysql_refuses_user_tx() {
        // M3: o ALTER faria COMMIT implícito da transação do usuário: recusa sem rodar nada
        let stmts = vec!["ALTER TABLE t DROP COLUMN b".to_string()];
        for d in [DriverKind::MySql, DriverKind::MariaDb] {
            let mut s = Fake { in_tx: Some(true), fail_on: None, log: vec![], abort: false };
            let e = block_on(run_script(&mut s, d, &stmts)).unwrap_err();
            assert_eq!(e.to_string(), MYSQL_DDL_IN_TX);
            assert!(s.log.is_empty(), "{:?}", s.log);
            // o driver não sabe dizer: o SAVEPOINT de teste acusa a transação
            let mut s = Fake { in_tx: None, fail_on: None, log: vec![], abort: false };
            assert!(block_on(run_script(&mut s, d, &stmts)).is_err());
            assert!(!s.log.iter().any(|l| l.starts_with("ALTER")), "{:?}", s.log);
        }
    }

    #[test]
    fn run_script_mssql_batch_abort() {
        // M4: erro que aborta o lote dentro da transação do usuário: nada fica gravado e a
        // transação dele também foi desfeita; o relatório diz isso (não "ROLLBACK falhou")
        let stmts = vec!["ALTER TABLE t DROP COLUMN b".to_string(), "ALTER TABLE t ADD c AS 1/'x'".to_string()];
        let mut s = Fake { in_tx: Some(true), fail_on: Some("ADD"), log: vec![], abort: true };
        let r = block_on(run_script(&mut s, DriverKind::MsSql, &stmts)).unwrap();
        assert_eq!((r.done, r.in_user_tx, r.user_tx_lost), (0, true, true), "{r:?}");
        let e = r.error.unwrap();
        assert!(e.contains("nada foi gravado") && e.contains("transação aberta no editor") && !e.contains("ROLLBACK falhou"), "{e}");
        // sem transação do usuário: só "nada foi gravado"
        let mut s = Fake { in_tx: Some(false), fail_on: Some("ADD"), log: vec![], abort: true };
        let r = block_on(run_script(&mut s, DriverKind::MsSql, &stmts)).unwrap();
        assert_eq!((r.done, r.user_tx_lost), (0, false));
        assert!(r.error.unwrap().ends_with("(nada foi gravado)"));
    }
}
