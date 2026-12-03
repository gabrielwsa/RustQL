//! Copiar tabela entre conexões (DBeaver: "Data transfer" banco → banco).
//! Parte pura: mapeia tipos de um banco para outro, adapta valores e monta
//! o SELECT paginado e os INSERTs em lote. A orquestração fica na GUI (Tauri).

use serde::{Deserialize, Serialize};

use crate::ddlgen::{ColumnDef, Dialect};
use crate::edit;
use crate::model::{DriverKind, Value};

/// Família do tipo, independente do banco.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cat {
    Bool,
    Small,
    Int,
    Big,
    /// DECIMAL/NUMERIC com (precisão, escala) quando o banco diz
    Dec(Option<(u32, u32)>),
    Real,
    Double,
    Char(Option<u32>),
    Varchar(Option<u32>),
    Text,
    Date,
    Time,
    Timestamp,
    TimestampTz,
    Binary(Option<u32>),
    Blob,
    Json,
    Uuid,
}

impl Cat {
    pub fn numeric(self) -> bool {
        matches!(self, Cat::Small | Cat::Int | Cat::Big | Cat::Dec(_) | Cat::Real | Cat::Double)
    }
}

/// Lê o tipo como o catálogo devolve (`character varying(50)`, `DECIMAL(9,2)`,
/// `VARCHAR(30) CCSID 284`, `int(11) unsigned`, `tinyint(1)`...).
pub fn classify(type_text: &str) -> Cat {
    let low = type_text.trim().to_ascii_lowercase();
    // corta CCSID, unsigned, collate...
    let low = low.split(" ccsid ").next().unwrap_or("").replace(" unsigned", "").replace(" zerofill", "");
    let (base, params) = match low.find('(') {
        Some(i) => {
            let close = low[i..].find(')').map(|k| i + k).unwrap_or(low.len());
            let rest = low[close..].trim_start_matches(')').trim().to_string();
            (format!("{} {rest}", low[..i].trim()).trim().to_string(), low[i + 1..close].to_string())
        }
        None => (low.trim().to_string(), String::new()),
    };
    let nums: Vec<u32> = params.split(',').filter_map(|p| p.trim().parse().ok()).collect();
    let n = nums.first().copied();
    let base = base.trim_end_matches("[]").trim();
    match base {
        "boolean" | "bool" | "bit" => Cat::Bool,
        "tinyint" if n == Some(1) => Cat::Bool,
        "smallint" | "int2" | "tinyint" | "smallserial" => Cat::Small,
        "integer" | "int" | "int4" | "mediumint" | "serial" | "serial4" => Cat::Int,
        "bigint" | "int8" | "bigserial" | "serial8" => Cat::Big,
        "decimal" | "numeric" | "number" | "dec" | "money" | "smallmoney" => {
            Cat::Dec(if nums.len() >= 2 { Some((nums[0], nums[1])) } else { n.map(|p| (p, 0)) })
        }
        "real" | "float4" => Cat::Real,
        "double precision" | "double" | "float8" | "float" | "decfloat" | "binary_double" | "binary_float" => Cat::Double,
        "char" | "character" | "nchar" | "bpchar" | "graphic" => Cat::Char(n),
        "varchar" | "character varying" | "nvarchar" | "vargraphic" | "varchar2" | "nvarchar2" | "char varying" => {
            match n {
                Some(n) => Cat::Varchar(Some(n)),
                None => Cat::Text,
            }
        }
        "text" | "clob" | "dbclob" | "nclob" | "longtext" | "mediumtext" | "tinytext" | "ntext" | "xml" | "citext" | "long varchar" => {
            Cat::Text
        }
        "date" => Cat::Date,
        "time" | "time without time zone" | "timetz" | "time with time zone" => Cat::Time,
        "timestamp" | "timestamp without time zone" | "datetime" | "datetime2" | "smalldatetime" => Cat::Timestamp,
        "timestamptz" | "timestamp with time zone" | "datetimeoffset" | "timestamp with local time zone" => Cat::TimestampTz,
        "binary" | "varbinary" | "char for bit data" | "varchar for bit data" => match n {
            Some(n) => Cat::Binary(Some(n)),
            None => Cat::Blob,
        },
        "bytea" | "blob" | "longblob" | "mediumblob" | "tinyblob" | "image" | "raw" | "long raw" => Cat::Blob,
        "json" | "jsonb" => Cat::Json,
        "uuid" | "uniqueidentifier" => Cat::Uuid,
        // SQLite sem tipo / tipos desconhecidos: texto
        _ => Cat::Text,
    }
}

/// Como `classify`, considerando o banco de origem: no SQLite `REAL` tem 8 bytes (double).
pub fn classify_from(src: DriverKind, type_text: &str) -> Cat {
    match (src, classify(type_text)) {
        (DriverKind::Sqlite, Cat::Real) => Cat::Double,
        (_, c) => c,
    }
}

/// Tipo no banco de destino: (nome, parâmetros sem parênteses).
pub fn target_type(d: Dialect, c: Cat) -> (String, String) {
    let t = |s: &str| (s.to_string(), String::new());
    let p = |s: &str, v: String| (s.to_string(), v);
    match d {
        Dialect::Postgres => match c {
            Cat::Bool => t("boolean"),
            Cat::Small => t("smallint"),
            Cat::Int => t("integer"),
            Cat::Big => t("bigint"),
            Cat::Dec(Some((pr, s))) => p("numeric", format!("{pr},{s}")),
            Cat::Dec(None) => t("numeric"),
            Cat::Real => t("real"),
            Cat::Double => t("double precision"),
            Cat::Char(Some(n)) => p("char", n.to_string()),
            Cat::Char(None) => p("char", "1".into()),
            Cat::Varchar(Some(n)) if n <= 10_485_760 => p("varchar", n.to_string()),
            Cat::Varchar(_) | Cat::Text => t("text"),
            Cat::Date => t("date"),
            Cat::Time => t("time"),
            Cat::Timestamp => t("timestamp"),
            Cat::TimestampTz => t("timestamptz"),
            Cat::Binary(_) | Cat::Blob => t("bytea"),
            Cat::Json => t("jsonb"),
            Cat::Uuid => t("uuid"),
        },
        Dialect::MySql => match c {
            Cat::Bool => t("BOOLEAN"),
            Cat::Small => t("SMALLINT"),
            Cat::Int => t("INT"),
            Cat::Big => t("BIGINT"),
            Cat::Dec(Some((pr, s))) => p("DECIMAL", format!("{},{}", pr.min(65), s.min(30).min(pr.min(65)))),
            Cat::Dec(None) => p("DECIMAL", "38,10".into()),
            Cat::Real => t("FLOAT"),
            Cat::Double => t("DOUBLE"),
            Cat::Char(Some(n)) if n <= 255 => p("CHAR", n.to_string()),
            Cat::Char(None) => p("CHAR", "1".into()),
            Cat::Char(Some(n)) | Cat::Varchar(Some(n)) if n <= 16_000 => p("VARCHAR", n.to_string()),
            Cat::Char(_) | Cat::Varchar(_) | Cat::Text => t("LONGTEXT"),
            Cat::Date => t("DATE"),
            Cat::Time => t("TIME"),
            Cat::Timestamp | Cat::TimestampTz => p("DATETIME", "6".into()),
            Cat::Binary(Some(n)) if n <= 255 => p("VARBINARY", n.to_string()),
            Cat::Binary(_) | Cat::Blob => t("LONGBLOB"),
            Cat::Json => t("JSON"),
            Cat::Uuid => p("CHAR", "36".into()),
        },
        Dialect::Sqlite => match c {
            Cat::Bool | Cat::Small | Cat::Int | Cat::Big => t("INTEGER"),
            Cat::Dec(_) => t("NUMERIC"),
            Cat::Real | Cat::Double => t("REAL"),
            Cat::Binary(_) | Cat::Blob => t("BLOB"),
            _ => t("TEXT"),
        },
        Dialect::Db2i => match c {
            Cat::Bool | Cat::Small => t("SMALLINT"),
            Cat::Int => t("INTEGER"),
            Cat::Big => t("BIGINT"),
            Cat::Dec(Some((pr, s))) => p("DECIMAL", format!("{},{}", pr.clamp(1, 63), s.min(pr.clamp(1, 63)))),
            Cat::Dec(None) => p("DECIMAL", "31,8".into()),
            Cat::Real => t("REAL"),
            Cat::Double => t("DOUBLE"),
            Cat::Char(Some(n)) if n <= 32_765 => p("CHAR", n.max(1).to_string()),
            Cat::Char(None) => p("CHAR", "1".into()),
            Cat::Char(Some(n)) | Cat::Varchar(Some(n)) if n <= 32_739 => p("VARCHAR", n.max(1).to_string()),
            Cat::Char(_) | Cat::Varchar(_) | Cat::Text | Cat::Json => p("CLOB", "1M".into()),
            Cat::Date => t("DATE"),
            Cat::Time => t("TIME"),
            Cat::Timestamp | Cat::TimestampTz => t("TIMESTAMP"),
            Cat::Binary(Some(n)) if n <= 32_740 => p("VARBINARY", n.max(1).to_string()),
            Cat::Binary(_) | Cat::Blob => p("BLOB", "1M".into()),
            Cat::Uuid => p("CHAR", "36".into()),
        },
    }
}

/// Coluna da origem como chega à GUI para o mapeamento.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MapCol {
    pub src_name: String,
    pub src_type: String,
    /// nome no destino (criar: igual ao da origem; adicionar: o da tabela existente)
    pub dst_name: String,
    /// tipo completo no destino, editável (`VARCHAR(50)`); só usado ao criar
    pub dst_type: String,
    pub nullable: bool,
    pub pk: bool,
    /// fora da cópia
    #[serde(default)]
    pub skip: bool,
}

/// `VARCHAR(50)` -> ("VARCHAR", "50"); `double precision` -> (.., "").
pub fn split_type(full: &str) -> (String, String) {
    let f = full.trim();
    match (f.find('('), f.rfind(')')) {
        (Some(a), Some(b)) if b > a => {
            let tail = f[b + 1..].trim();
            let name = if tail.is_empty() { f[..a].trim().to_string() } else { format!("{} {tail}", f[..a].trim()) };
            (name, f[a + 1..b].trim().to_string())
        }
        _ => (f.to_string(), String::new()),
    }
}

/// Definição da coluna para o CREATE TABLE do destino.
pub fn column_def(c: &MapCol) -> ColumnDef {
    let (data_type, params) = split_type(&c.dst_type);
    ColumnDef { name: c.dst_name.clone(), data_type, params, nullable: c.nullable, default: None, pk: c.pk, comment: None, suffix: None }
}

fn is_number(s: &str) -> bool {
    let s = s.trim();
    let s = s.strip_prefix(['-', '+']).unwrap_or(s);
    !s.is_empty() && s.chars().filter(|c| *c == '.').count() <= 1 && s.chars().all(|c| c.is_ascii_digit() || c == '.') && s != "."
}

/// `2024-01-02T10:20:30.5+03:00` -> `2024-01-02 10:20:30.5` (sem fuso: Db2 for i e MySQL não aceitam).
fn plain_timestamp(s: &str) -> String {
    let mut t = s.trim().replacen('T', " ", 1);
    // corta o fuso depois da hora: +hh, +hh:mm, -hh:mm, Z
    if let Some(sp) = t.find(' ') {
        let time = &t[sp + 1..];
        if let Some(k) = time.find(['+', 'Z']).or_else(|| time.rfind('-').filter(|&k| k > 0)) {
            t.truncate(sp + 1 + k);
        }
    }
    t.trim().to_string()
}

/// Literal do valor para o destino, ajustado ao tipo da coluna.
pub fn literal(dst: DriverKind, cat: Cat, v: &Value) -> String {
    match (cat, v) {
        // número que veio como texto (DECIMAL do PG, do Db2): sem aspas
        (c, Value::Text(s)) if c.numeric() && is_number(s) => s.trim().to_string(),
        // bool vindo como 0/1 (tinyint(1), SMALLINT) para bancos com BOOLEAN
        (Cat::Bool, Value::Int(i)) if matches!(dst, DriverKind::Postgres) => (if *i != 0 { "TRUE" } else { "FALSE" }).into(),
        (Cat::Bool, Value::Text(s)) if matches!(dst, DriverKind::Postgres) => {
            let on = matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "t" | "true" | "y" | "yes" | "s");
            (if on { "TRUE" } else { "FALSE" }).into()
        }
        (Cat::Bool, Value::Bool(b)) if matches!(dst, DriverKind::Sqlite) => (if *b { "1" } else { "0" }).into(),
        (Cat::Timestamp | Cat::TimestampTz, Value::Text(s)) if matches!(dst, DriverKind::Db2i | DriverKind::MySql | DriverKind::MariaDb) => {
            edit::literal(dst, &Value::Text(plain_timestamp(s)))
        }
        _ => edit::literal(dst, v),
    }
}

/// SELECT de uma página da origem. `order`: colunas da chave (vazio = sem
/// paginação: busca tudo de uma vez).
pub fn page_sql(src: DriverKind, table: &str, cols: &[String], filter: Option<&str>, order: &[String], offset: u64, limit: u64) -> String {
    let list = cols.iter().map(|c| edit::ident(src, c)).collect::<Vec<_>>().join(", ");
    let mut q = format!("SELECT {list} FROM {table}");
    if let Some(w) = filter.map(str::trim).filter(|w| !w.is_empty()) {
        q.push_str(&format!(" WHERE {w}"));
    }
    if order.is_empty() {
        return q;
    }
    let ob = order.iter().map(|c| edit::ident(src, c)).collect::<Vec<_>>().join(", ");
    q.push_str(&format!(" ORDER BY {ob}"));
    match src {
        DriverKind::Db2i | DriverKind::Db2 => q.push_str(&format!(" OFFSET {offset} ROWS FETCH FIRST {limit} ROWS ONLY")),
        DriverKind::MsSql | DriverKind::Oracle => q.push_str(&format!(" OFFSET {offset} ROWS FETCH NEXT {limit} ROWS ONLY")),
        _ => q.push_str(&format!(" LIMIT {limit} OFFSET {offset}")),
    }
    q
}

/// INSERTs com várias linhas cada: no máximo `max_rows` linhas e ~`max_bytes` por instrução.
pub fn insert_batches(dst: DriverKind, table: &str, cols: &[String], cats: &[Cat], rows: &[Vec<Value>], max_rows: usize, max_bytes: usize) -> Vec<String> {
    let head = format!("INSERT INTO {table} ({}) VALUES ", cols.join(", "));
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut n = 0;
    for row in rows {
        let vals: Vec<String> = row.iter().zip(cats).map(|(v, c)| literal(dst, *c, v)).collect();
        let tuple = format!("({})", vals.join(", "));
        if n > 0 && (n >= max_rows || cur.len() + tuple.len() + 2 > max_bytes) {
            out.push(std::mem::take(&mut cur));
            n = 0;
        }
        if n == 0 {
            cur.push_str(&head);
        } else {
            cur.push_str(", ");
        }
        cur.push_str(&tuple);
        n += 1;
    }
    if n > 0 {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_catalog_types() {
        assert_eq!(classify("character varying(50)"), Cat::Varchar(Some(50)));
        assert_eq!(classify("VARCHAR(30) CCSID 284"), Cat::Varchar(Some(30)));
        assert_eq!(classify("DECIMAL(9,2)"), Cat::Dec(Some((9, 2))));
        assert_eq!(classify("numeric"), Cat::Dec(None));
        assert_eq!(classify("int(11) unsigned"), Cat::Int);
        assert_eq!(classify("tinyint(1)"), Cat::Bool);
        assert_eq!(classify("timestamp without time zone"), Cat::Timestamp);
        assert_eq!(classify("TIMESTAMP"), Cat::Timestamp);
        assert_eq!(classify("timestamp(6) with time zone"), Cat::TimestampTz);
        assert_eq!(classify("GRAPHIC(10) CCSID 1200"), Cat::Char(Some(10)));
        assert_eq!(classify("CLOB(1048576)"), Cat::Text);
        assert_eq!(classify("bytea"), Cat::Blob);
        assert_eq!(classify("double precision"), Cat::Double);
        assert_eq!(classify(""), Cat::Text);
        assert_eq!(classify_from(DriverKind::Sqlite, "REAL"), Cat::Double);
        assert_eq!(classify_from(DriverKind::Postgres, "real"), Cat::Real);
    }

    #[test]
    fn maps_types_between_dialects() {
        assert_eq!(target_type(Dialect::Db2i, Cat::Bool), ("SMALLINT".into(), "".into()));
        assert_eq!(target_type(Dialect::Db2i, Cat::Text), ("CLOB".into(), "1M".into()));
        assert_eq!(target_type(Dialect::Db2i, Cat::Dec(Some((70, 4)))), ("DECIMAL".into(), "63,4".into()));
        assert_eq!(target_type(Dialect::Postgres, Cat::Char(Some(10))), ("char".into(), "10".into()));
        assert_eq!(target_type(Dialect::MySql, Cat::Varchar(Some(40_000))), ("LONGTEXT".into(), "".into()));
        assert_eq!(target_type(Dialect::Sqlite, Cat::Timestamp), ("TEXT".into(), "".into()));
        assert_eq!(split_type("DECIMAL(9,2)"), ("DECIMAL".into(), "9,2".into()));
        assert_eq!(split_type("double precision"), ("double precision".into(), "".into()));
    }

    #[test]
    fn adapts_values() {
        let t = |s: &str| Value::Text(s.into());
        assert_eq!(literal(DriverKind::Db2i, Cat::Dec(None), &t("12.50")), "12.50");
        assert_eq!(literal(DriverKind::Postgres, Cat::Bool, &Value::Int(1)), "TRUE");
        assert_eq!(literal(DriverKind::Db2i, Cat::Bool, &Value::Bool(true)), "1");
        assert_eq!(literal(DriverKind::Db2i, Cat::TimestampTz, &t("2024-01-02 10:20:30.5+03")), "'2024-01-02 10:20:30.5'");
        assert_eq!(literal(DriverKind::MySql, Cat::Timestamp, &t("2024-01-02T10:20:30Z")), "'2024-01-02 10:20:30'");
        assert_eq!(literal(DriverKind::Postgres, Cat::Text, &t("d'agua")), "'d''agua'");
        // texto que não é número fica com aspas
        assert_eq!(literal(DriverKind::Postgres, Cat::Int, &t("abc")), "'abc'");
    }

    #[test]
    fn pages_by_dialect() {
        let c = vec!["ID".to_string()];
        assert_eq!(
            page_sql(DriverKind::Db2i, "LIB.T", &c, Some("ID > 1"), &c, 100, 50),
            "SELECT ID FROM LIB.T WHERE ID > 1 ORDER BY ID OFFSET 100 ROWS FETCH FIRST 50 ROWS ONLY"
        );
        assert_eq!(page_sql(DriverKind::Postgres, "t", &["id".into()], None, &[], 0, 50), "SELECT \"id\" FROM t");
        assert!(page_sql(DriverKind::Sqlite, "t", &["id".into()], None, &["id".into()], 0, 5).ends_with("LIMIT 5 OFFSET 0"));
    }

    #[test]
    fn batches_inserts() {
        let rows: Vec<Vec<Value>> = (0..5).map(|i| vec![Value::Int(i), Value::Text(format!("n{i}"))]).collect();
        let b = insert_batches(DriverKind::Postgres, "t", &["id".into(), "nome".into()], &[Cat::Int, Cat::Text], &rows, 2, 1 << 20);
        assert_eq!(b.len(), 3);
        assert_eq!(b[0], "INSERT INTO t (id, nome) VALUES (0, 'n0'), (1, 'n1')");
        assert_eq!(b[2], "INSERT INTO t (id, nome) VALUES (4, 'n4')");
        // limite de bytes também quebra
        let b = insert_batches(DriverKind::Postgres, "t", &["id".into(), "nome".into()], &[Cat::Int, Cat::Text], &rows, 100, 50);
        assert!(b.len() > 1);
    }
}
