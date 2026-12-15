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
    /// array do PostgreSQL (`integer[]`): PG->PG mantém o tipo; nos outros vira texto
    /// no formato do PG (`{1,2,3}`)
    Array,
    /// duração: TIME do MySQL (-838:59:59 a 838:59:59, não é hora do dia) e interval
    /// do PG. Vai para interval no PG e texto nos outros (MySQL->MySQL mantém TIME)
    Interval,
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
    if low.contains("[]") {
        return Cat::Array;
    }
    let unsigned = low.contains(" unsigned");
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
    let base = base.trim();
    match base {
        // MySQL bit(n>1) é campo de bits (chega como bytes), não booleano
        "bit" if n.is_some_and(|n| n > 1) => Cat::Binary(n.map(|n| n.div_ceil(8))),
        "boolean" | "bool" | "bit" => Cat::Bool,
        "tinyint" if n == Some(1) => Cat::Bool,
        // MySQL unsigned: um degrau acima; bigint unsigned (até 18446744073709551615)
        // não cabe em bigint nenhum: decimal(20,0)
        "tinyint" if unsigned => Cat::Int,
        "smallint" | "mediumint" | "int" | "integer" if unsigned => Cat::Big,
        "bigint" if unsigned => Cat::Dec(Some((20, 0))),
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
        "interval" => Cat::Interval,
        // SQLite sem tipo / tipos desconhecidos: texto
        _ => Cat::Text,
    }
}

/// Como `classify`, considerando o banco de origem: no SQLite `REAL` tem 8 bytes
/// (double); no MySQL `TIME` é duração (vai até 838:59:59 e pode ser negativo).
pub fn classify_from(src: DriverKind, type_text: &str) -> Cat {
    match (src, classify(type_text)) {
        (DriverKind::Sqlite, Cat::Real) => Cat::Double,
        (DriverKind::MySql | DriverKind::MariaDb, Cat::Time) => Cat::Interval,
        (_, c) => c,
    }
}

/// Tipo sugerido no destino para uma coluna da origem (texto completo, editável na GUI).
/// Mesmo dialeto: arrays, durações e inteiros unsigned ficam como na origem
/// (`integer[]`, `time`, `bigint unsigned`).
pub fn suggest_type(src: DriverKind, dst: Dialect, src_type: &str) -> String {
    let c = classify_from(src, src_type);
    let same = Dialect::of(src).ok() == Some(dst);
    // o catálogo do PG/MySQL pode trazer " not null" junto; aqui vem só o tipo
    if same && (matches!(c, Cat::Array | Cat::Interval) || src_type.to_ascii_lowercase().contains(" unsigned")) {
        return src_type.trim().to_string();
    }
    let (n, p) = target_type(dst, c);
    if p.is_empty() { n } else { format!("{n}({p})") }
}

/// Avisos do plano de cópia sobre valores que mudam no caminho.
pub fn plan_notes(src: DriverKind, dst: Dialect, src_types: &[&str]) -> Vec<String> {
    let cats: Vec<Cat> = src_types.iter().map(|t| classify_from(src, t)).collect();
    let mysql_src = matches!(src, DriverKind::MySql | DriverKind::MariaDb);
    let mut out = Vec::new();
    if mysql_src && dst != Dialect::MySql && cats.iter().any(|c| matches!(c, Cat::Date | Cat::Timestamp | Cat::TimestampTz)) {
        out.push("datas zero do MySQL (0000-00-00, mês ou dia 00) não existem no destino: viram NULL".into());
    }
    if cats.contains(&Cat::TimestampTz) && dst != Dialect::Postgres {
        out.push("datas com fuso (timestamptz/datetimeoffset): o destino não guarda fuso, são gravadas convertidas para UTC".into());
    }
    if src == DriverKind::Postgres && dst != Dialect::Postgres && cats.contains(&Cat::Array) {
        out.push("arrays do PostgreSQL viram texto no formato {a,b,c}".into());
    }
    if src == DriverKind::Postgres && dst != Dialect::Postgres && cats.iter().any(|c| matches!(c, Cat::Date | Cat::Timestamp | Cat::TimestampTz)) {
        out.push("datas antes de Cristo (BC) do PostgreSQL não cabem no destino: a cópia para com erro se houver alguma".into());
    }
    if mysql_src && dst != Dialect::MySql && cats.contains(&Cat::Interval) {
        out.push(if dst == Dialect::Postgres {
            "TIME do MySQL é duração (pode passar de 24h ou ser negativo): vai para interval".into()
        } else {
            "TIME do MySQL é duração (pode passar de 24h ou ser negativo): vai como texto".into()
        });
    }
    out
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
            // sem o tipo do elemento (suggest_type mantém o original de PG para PG)
            Cat::Array => t("text[]"),
            Cat::Interval => t("interval"),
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
            Cat::Array => t("LONGTEXT"),
            Cat::Interval => p("VARCHAR", "40".into()),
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
            Cat::Char(_) | Cat::Varchar(_) | Cat::Text | Cat::Json | Cat::Array => p("CLOB", "1M".into()),
            Cat::Interval => p("VARCHAR", "40".into()),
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

/// Dias desde 1970-01-01 (calendário gregoriano proleptico; Howard Hinnant).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// Data/hora com fuso -> o mesmo instante em UTC, sem fuso:
/// `2024-01-02T10:20:30.5+03:00` -> `2024-01-02 07:20:30.5`;
/// `2024-01-02 01:00:00.0000000 +03:00` (datetimeoffset) -> `2024-01-01 22:00:00.0000000`.
/// Sem fuso no texto: só troca o `T` por espaço. `None`: formato não reconhecido.
fn utc_timestamp(s: &str) -> Option<String> {
    let t = s.trim().replacen('T', " ", 1);
    let (date, rest) = t.split_once(' ')?;
    let num = |x: &str| x.parse::<i64>().ok();
    let dp: Vec<&str> = date.split('-').collect();
    let [y, mo, d] = dp.as_slice() else { return None };
    let (y, mo, d) = (num(y)?, num(mo)?, num(d)?);
    let rest = rest.trim();
    // fim da hora: primeiro +, -, Z ou espaço depois de hh:mm:ss[.f]
    let k = rest.find(['+', '-', 'Z', 'z', ' ']).unwrap_or(rest.len());
    let (time, zone) = (&rest[..k], rest[k..].trim());
    let tp: Vec<&str> = time.split(':').collect();
    let (h, mi, sec) = match tp.as_slice() {
        [h, mi] => (num(h)?, num(mi)?, "00"),
        [h, mi, s] => (num(h)?, num(mi)?, *s),
        _ => return None,
    };
    let (whole, frac) = sec.split_once('.').map_or((sec, ""), |(a, b)| (a, b));
    let sec_i = num(whole)?;
    let offset = match zone {
        "" => return Some(format!("{date} {time}")),
        "Z" | "z" => 0,
        z => {
            let (sign, body) = match z.as_bytes()[0] {
                b'+' => (1, &z[1..]),
                b'-' => (-1, &z[1..]),
                _ => return None,
            };
            let parts: Vec<&str> = if body.contains(':') { body.split(':').collect() } else if body.len() == 4 { vec![&body[..2], &body[2..]] } else { vec![body] };
            let mut secs = 0;
            for (i, p) in parts.iter().enumerate().take(3) {
                secs += num(p)? * [3600, 60, 1][i];
            }
            sign * secs
        }
    };
    let total = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec_i - offset;
    let (days, sod) = (total.div_euclid(86_400), total.rem_euclid(86_400));
    let (y2, m2, d2) = civil_from_days(days);
    let frac = if frac.is_empty() { String::new() } else { format!(".{frac}") };
    Some(format!("{y2:04}-{m2:02}-{d2:02} {:02}:{:02}:{:02}{frac}", sod / 3600, sod % 3600 / 60, sod % 60))
}

/// Data zero do MySQL (`0000-00-00`, mês ou dia 00): não existe em outros bancos.
fn zero_date(s: &str) -> bool {
    let b = s.trim().as_bytes();
    b.len() >= 10 && b[4] == b'-' && b[7] == b'-' && (&b[0..4] == b"0000" || &b[5..7] == b"00" || &b[8..10] == b"00")
}

/// Data antes de Cristo como o PG escreve (`0044-03-15 BC`, `... 10:00:00+00 BC`).
fn bc_date(s: &str) -> bool {
    s.trim_end().ends_with(" BC")
}

fn b64_bytes(b64: &str) -> Vec<u8> {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0u32);
    for c in b64.bytes() {
        let Some(v) = A.iter().position(|&x| x == c) else { continue };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xff) as u8);
        }
    }
    out
}

/// Literal do valor para o destino, ajustado ao tipo da coluna de destino (`cat`).
///
/// Regras que mudam o valor (os avisos saem em [`plan_notes`]):
/// - fuso: destino com fuso (timestamptz do PG) recebe o texto com o deslocamento
///   original; destino sem fuso (timestamp do PG, DATETIME do MySQL, TIMESTAMP do
///   IBM i) recebe o MESMO INSTANTE em UTC, sem fuso. Assim PG timestamptz (que já
///   chega em UTC) e datetimeoffset do SQL Server (hora local + offset) dão o mesmo
///   resultado. O SQLite guarda texto e recebe o valor como veio;
/// - data zero do MySQL vira NULL fora do MySQL;
/// - data BC do PG: só o PG aceita; nos outros é erro (não inventamos outra data);
/// - bit(1) do MySQL (bytes 0x00/0x01) em coluna booleana vira TRUE/FALSE;
/// - NaN/infinito onde o banco não guarda: erro.
pub fn literal(dst: DriverKind, cat: Cat, v: &Value) -> crate::Result<String> {
    edit::check_value(dst, v)?;
    let not_mysql = !matches!(dst, DriverKind::MySql | DriverKind::MariaDb);
    Ok(match (cat, v) {
        // número que veio como texto (DECIMAL do PG, do Db2): sem aspas
        (c, Value::Text(s)) if c.numeric() && is_number(s) => s.trim().to_string(),
        // bool vindo como 0/1 (tinyint(1), SMALLINT) para bancos com BOOLEAN
        (Cat::Bool, Value::Int(i)) if matches!(dst, DriverKind::Postgres) => (if *i != 0 { "TRUE" } else { "FALSE" }).into(),
        (Cat::Bool, Value::Text(s)) if matches!(dst, DriverKind::Postgres) => {
            let on = matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "t" | "true" | "y" | "yes" | "s");
            (if on { "TRUE" } else { "FALSE" }).into()
        }
        // bit(1) do MySQL chega como bytes
        (Cat::Bool, Value::Bytes(b)) => return literal(dst, cat, &Value::Bool(b64_bytes(b).iter().any(|&x| x != 0))),
        (Cat::Bool, Value::Bool(b)) if matches!(dst, DriverKind::Sqlite) => (if *b { "1" } else { "0" }).into(),
        (Cat::Date | Cat::Timestamp | Cat::TimestampTz, Value::Text(s)) if not_mysql && zero_date(s) => "NULL".into(),
        (Cat::Date | Cat::Timestamp | Cat::TimestampTz, Value::Text(s)) if bc_date(s) => {
            if dst != DriverKind::Postgres {
                return Err(crate::Error::Database(format!("data antes de Cristo ({s}) não cabe em {}", dst.label())));
            }
            edit::literal(dst, v)
        }
        // destino sem fuso: o instante em UTC (só o timestamptz do PG guarda o deslocamento)
        (Cat::Timestamp | Cat::TimestampTz, Value::Text(s)) if !(cat == Cat::TimestampTz && dst == DriverKind::Postgres) => {
            edit::literal(dst, &Value::Text(utc_timestamp(s).unwrap_or_else(|| s.clone())))
        }
        _ => edit::literal(dst, v),
    })
}

/// SELECT de uma página da origem. `order`: colunas da chave (vazio = sem
/// paginação: busca tudo de uma vez).
pub fn page_sql(src: DriverKind, table: &str, cols: &[String], filter: Option<&str>, order: &[String], offset: u64, limit: u64) -> String {
    let list = cols.iter().map(|c| edit::ident(src, c)).collect::<Vec<_>>().join(", ");
    let mut q = format!("SELECT {list} FROM {table}");
    if let Some(w) = filter.map(str::trim).filter(|w| !w.is_empty()) {
        q.push_str(&where_clause(w));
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

/// Erro do filtro (WHERE) da exportação/cópia com outra instrução junto.
pub const FILTER_ERR: &str = "o WHERE aceita só uma condição: tire o ; (outra instrução não roda aqui)";
/// Erro do filtro com parênteses que não fecham (`id < 60) or (1=1`).
pub const FILTER_PARENS: &str = "o WHERE tem parênteses que não fecham: confira os ( e )";

/// Confere o WHERE digitado no diálogo de exportar/copiar: tem de ser um pedaço só
/// (`1=1; drop table x` viraria outra instrução no COUNT, na cópia e na exportação)
/// e com os parênteses fechados (`id < 60) or (1=1` sairia do parêntese em volta e
/// anularia a condição do keyset: linhas relidas). Vazio = sem filtro.
pub fn check_filter(src: DriverKind, filter: Option<&str>) -> crate::Result<Option<String>> {
    match filter.map(str::trim).filter(|w| !w.is_empty()) {
        None => Ok(None),
        Some(w) if !crate::sql::is_single_fragment(w, Some(src)) => Err(crate::Error::Database(FILTER_ERR.into())),
        Some(w) if !parens_balanced(src, w) => Err(crate::Error::Database(FILTER_PARENS.into())),
        Some(w) => Ok(Some(w.to_string())),
    }
}

/// ` WHERE (filtro\n)`: entre parênteses (um `OR` não escapa das outras condições) e com
/// quebra de linha antes do `)`, para um `-- comentário` no fim não engolir o resto.
pub fn where_clause(filter: &str) -> String {
    format!(" WHERE ({}\n)", filter.trim())
}

/// Parênteses do código (fora de strings, identificadores entre aspas e comentários)
/// abrem e fecham na ordem. Só depois de [`crate::sql::is_single_fragment`] (que já
/// recusa string/comentário sem fechar).
/// PG: `E'...'` sempre tem `\` como escape (B14); o `'...'` comum só com
/// `standard_conforming_strings=off`, que não sabemos daqui: as duas leituras têm de
/// fechar os parênteses (na dúvida, recusa).
fn parens_balanced(src: DriverKind, w: &str) -> bool {
    match src {
        DriverKind::Postgres => parens_scan(src, w, false) && parens_scan(src, w, true),
        _ => parens_scan(src, w, false),
    }
}

/// `pg_bs`: no PG, ler `\` como escape também nas strings `'...'` comuns.
fn parens_scan(src: DriverKind, w: &str, pg_bs: bool) -> bool {
    let my = matches!(src, DriverKind::MySql | DriverKind::MariaDb);
    let pg = src == DriverKind::Postgres;
    let nested = matches!(src, DriverKind::Postgres | DriverKind::MsSql);
    let b = w.as_bytes();
    let (mut i, mut depth) = (0usize, 0i64);
    // fim da linha do comentário `--`/`#`: \n, ou \r no PG/SQL Server
    let eol = |i: usize| {
        let mut j = i;
        while j < b.len() && b[j] != b'\n' && !(b[j] == b'\r' && !my) {
            j += 1;
        }
        j
    };
    while i < b.len() {
        let c = b[i];
        match c {
            b'\'' | b'"' | b'`' => {
                // E'...' do PG: o E vem solto (não é fim de um identificador como `nome'`)
                let e_str = pg && c == b'\'' && i > 0 && matches!(b[i - 1], b'E' | b'e') && (i < 2 || !(b[i - 2].is_ascii_alphanumeric() || b[i - 2] == b'_' || b[i - 2] == b'$'));
                let escapes = (my && c != b'`') || e_str || (pg_bs && c == b'\'');
                i += 1;
                while i < b.len() {
                    if escapes && b[i] == b'\\' {
                        i += 2;
                        continue;
                    }
                    if b[i] == c {
                        if b.get(i + 1) == Some(&c) {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'[' if matches!(src, DriverKind::MsSql | DriverKind::Sqlite) => {
                while i < b.len() && b[i] != b']' {
                    i += 1;
                }
                i += 1;
            }
            b'#' if my => i = eol(i),
            b'-' if b.get(i + 1) == Some(&b'-') && (!my || b.get(i + 2).is_none_or(|x| x.is_ascii_whitespace() || x.is_ascii_control())) => i = eol(i),
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut level = 1;
                i += 2;
                while i < b.len() && level > 0 {
                    if nested && b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                        level += 1;
                        i += 2;
                    } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                        level -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            // $tag$ ... $tag$ do PG
            b'$' if pg => {
                let t = b[i + 1..].iter().take_while(|x| x.is_ascii_alphanumeric() || **x == b'_').count();
                if b.get(i + 1 + t) == Some(&b'$') && !b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    let tag = &w[i..i + t + 2];
                    match w[i + t + 2..].find(tag) {
                        Some(k) => i = i + t + 2 + k + tag.len(),
                        None => return false,
                    }
                } else {
                    i += 1;
                }
            }
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    depth == 0
}

/// SELECT da origem inteira (uma consulta só, continuada por cursor). Com chave,
/// ordenado por ela: se o cursor se perder no meio, a leitura segue por keyset.
pub fn select_sql(src: DriverKind, table: &str, cols: &[String], filter: Option<&str>, order: &[String]) -> String {
    page_sql(src, table, cols, filter, &[], 0, 0) + &order_by(src, order)
}

fn order_by(src: DriverKind, order: &[String]) -> String {
    if order.is_empty() {
        return String::new();
    }
    format!(" ORDER BY {}", order.iter().map(|c| edit::ident(src, c)).collect::<Vec<_>>().join(", "))
}

/// Próximo bloco por keyset: `WHERE (filtro) AND (chave > última) ORDER BY chave` com
/// limite. Custo constante por bloco (LIMIT/OFFSET relê tudo que já passou).
/// `after`: literais da última chave lida (`None` = do começo).
pub fn keyset_sql(src: DriverKind, table: &str, cols: &[String], filter: Option<&str>, order: &[String], after: Option<&[String]>, limit: u64) -> String {
    let list = cols.iter().map(|c| edit::ident(src, c)).collect::<Vec<_>>().join(", ");
    let mut conds = Vec::new();
    if let Some(w) = filter.map(str::trim).filter(|w| !w.is_empty()) {
        conds.push(format!("({w}\n)"));
    }
    if let Some(v) = after.filter(|v| !v.is_empty() && v.len() == order.len()) {
        // (a, b) > (x, y) sem comparação de linha (o SQL Server não tem):
        // a > x OR (a = x AND b > y)
        let k: Vec<String> = order.iter().map(|c| edit::ident(src, c)).collect();
        let alts: Vec<String> = (0..k.len())
            .map(|i| {
                let mut p: Vec<String> = (0..i).map(|j| format!("{} = {}", k[j], v[j])).collect();
                p.push(format!("{} > {}", k[i], v[i]));
                p.join(" AND ")
            })
            .collect();
        conds.push(if alts.len() == 1 { alts[0].clone() } else { format!("({})", alts.join(" OR ")) });
    }
    let mut q = match src {
        DriverKind::MsSql => format!("SELECT TOP ({limit}) {list} FROM {table}"),
        _ => format!("SELECT {list} FROM {table}"),
    };
    if !conds.is_empty() {
        q.push_str(&format!(" WHERE {}", conds.join(" AND ")));
    }
    q.push_str(&order_by(src, order));
    match src {
        DriverKind::MsSql => {}
        DriverKind::Db2i | DriverKind::Db2 | DriverKind::Oracle => q.push_str(&format!(" FETCH FIRST {limit} ROWS ONLY")),
        _ => q.push_str(&format!(" LIMIT {limit}")),
    }
    q
}

/// Como ler a origem na cópia.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadMode {
    /// uma consulta só, continuada com `Session::fetch_more`
    Cursor,
    /// blocos `chave > última` (precisa de chave)
    Keyset,
    /// tudo de uma vez (sem chave e sem cursor possível)
    All,
}

/// Escolhe a leitura: cursor do servidor quando existe; MySQL/SQLite só têm o
/// paginador LIMIT/OFFSET (custo cresce a cada página), então com chave vão de
/// keyset. Mesma sessão da origem e do destino: os INSERTs fecham o cursor do
/// PG/Db2 (fica keyset, ou tudo de uma vez sem chave).
pub fn read_mode(src: DriverKind, has_key: bool, same_session: bool) -> ReadMode {
    let stateless = matches!(src, DriverKind::MySql | DriverKind::MariaDb | DriverKind::Sqlite);
    match (has_key, stateless, same_session) {
        (true, true, _) | (true, _, true) => ReadMode::Keyset,
        (false, false, true) => ReadMode::All,
        _ => ReadMode::Cursor,
    }
}

/// Leitura da origem em blocos para a cópia (P4): sem LIMIT/OFFSET crescente.
/// Cursor: uma consulta e `fetch_more` por bloco; se o driver não devolver cursor
/// (ou ele se perder por outra operação na sessão) segue por keyset a partir da
/// última chave lida; sem chave, relê tudo de uma vez só se nada foi entregue ainda.
pub struct Reader {
    src: DriverKind,
    table: String,
    /// colunas lidas: as da cópia e, no fim, as da chave que ficaram de fora
    cols: Vec<String>,
    filter: Option<String>,
    order: Vec<String>,
    key_idx: Vec<usize>,
    key_numeric: Vec<bool>,
    /// ENUM/SET do MySQL na chave: membros na ordem (o ORDER BY usa a posição; `e > 'z'`
    /// compararia o texto e perderia linhas, M5). A última chave vai como número.
    key_members: Vec<Option<(bool, Vec<String>)>>,
    page: usize,
    pub mode: ReadMode,
    started: bool,
    done: bool,
    cursor: Option<u64>,
    last_key: Option<Vec<String>>,
    /// consultas executadas (execute), para os testes: cursor = 1
    pub queries: u32,
    /// blocos continuados com `fetch_more`
    pub fetches: u32,
}

impl Reader {
    /// `cols`: colunas da cópia na ordem do INSERT; `keys`: (nome, tipo) da chave.
    /// O filtro é conferido aqui (B9).
    pub fn new(src: DriverKind, table: &str, cols: &[String], filter: Option<&str>, keys: &[(String, String)], page: usize, mode: ReadMode) -> crate::Result<Self> {
        let filter = check_filter(src, filter)?;
        let mut cols = cols.to_vec();
        let mut key_idx = Vec::new();
        for (k, _) in keys {
            let i = match cols.iter().position(|c| c == k) {
                Some(i) => i,
                None => {
                    cols.push(k.clone());
                    cols.len() - 1
                }
            };
            key_idx.push(i);
        }
        let mode = if keys.is_empty() && mode == ReadMode::Keyset { ReadMode::Cursor } else { mode };
        Ok(Reader {
            src,
            table: table.to_string(),
            cols,
            filter,
            order: keys.iter().map(|(k, _)| k.clone()).collect(),
            key_idx,
            key_numeric: keys.iter().map(|(_, t)| classify_from(src, t).numeric()).collect(),
            key_members: keys
                .iter()
                .map(|(_, t)| if matches!(src, DriverKind::MySql | DriverKind::MariaDb) { enum_members(t) } else { None })
                .collect(),
            page: page.max(1),
            mode,
            started: false,
            done: false,
            cursor: None,
            last_key: None,
            queries: 0,
            fetches: 0,
        })
    }

    /// SQL da leitura de uma vez só (cursor / tudo).
    pub fn select(&self) -> String {
        select_sql(self.src, &self.table, &self.cols, self.filter.as_deref(), &self.order)
    }

    fn keyset(&self) -> String {
        keyset_sql(self.src, &self.table, &self.cols, self.filter.as_deref(), &self.order, self.last_key.as_deref(), self.page as u64)
    }

    fn remember(&mut self, rows: &[Vec<Value>]) {
        if self.key_idx.is_empty() {
            return;
        }
        if let Some(r) = rows.last() {
            self.last_key = Some(
                self.key_idx
                    .iter()
                    .zip(&self.key_numeric)
                    .zip(&self.key_members)
                    .map(|((&i, &num), members)| match (&r[i], members) {
                        // ENUM/SET: a posição (o mesmo critério do ORDER BY)
                        (Value::Text(s), Some((set, m))) => member_index(*set, m, s).map_or_else(|| edit::literal(self.src, &r[i]), |n| n.to_string()),
                        // DECIMAL que chega como texto: sem aspas (Db2 for i não converte)
                        (Value::Text(s), _) if num && is_number(s) => s.trim().to_string(),
                        (v, _) => edit::literal(self.src, v),
                    })
                    .collect(),
            );
        }
    }

    /// Próximo bloco (`None` = acabou). As linhas podem trazer colunas de chave
    /// extras no fim: quem grava usa só as primeiras.
    pub async fn next(&mut self, s: &mut dyn crate::driver::Session) -> crate::Result<Option<Vec<Vec<Value>>>> {
        if self.done {
            return Ok(None);
        }
        let rows = loop {
            break match self.mode {
                ReadMode::All => {
                    self.done = true;
                    self.queries += 1;
                    s.execute(&self.select(), None).await?.rows
                }
                ReadMode::Keyset => {
                    self.queries += 1;
                    let r = s.execute(&self.keyset(), None).await?;
                    if r.rows.len() < self.page {
                        self.done = true;
                    }
                    r.rows
                }
                ReadMode::Cursor => {
                    let r = if !self.started {
                        self.started = true;
                        self.queries += 1;
                        let r = s.execute(&self.select(), Some(self.page)).await?;
                        if r.has_more && r.cursor.is_none() && self.key_idx.is_empty() {
                            // o driver não continua esta consulta e não há chave: tudo de uma vez
                            // (nada foi entregue ainda)
                            self.queries += 1;
                            self.done = true;
                            let all = s.execute(&self.select(), None).await?.rows;
                            self.remember(&all);
                            return Ok(Some(all));
                        }
                        Some(r)
                    } else if let Some(c) = self.cursor.take() {
                        self.fetches += 1;
                        s.fetch_more(c, self.page).await?
                    } else {
                        None
                    };
                    match r {
                        Some(r) => {
                            self.cursor = r.cursor;
                            if !r.has_more {
                                self.done = true;
                            } else if r.cursor.is_none() {
                                // sem cursor para continuar: próximo bloco por keyset
                                self.mode = ReadMode::Keyset;
                            }
                            r.rows
                        }
                        // cursor perdido (outra operação na sessão da origem)
                        None if !self.key_idx.is_empty() => {
                            self.mode = ReadMode::Keyset;
                            continue;
                        }
                        None => {
                            return Err(crate::Error::Database(
                                "a leitura da origem foi interrompida por outra operação na conexão e a tabela não tem chave para continuar; copie de novo".into(),
                            ));
                        }
                    }
                }
            };
        };
        self.remember(&rows);
        if rows.is_empty() && self.done {
            return Ok(None);
        }
        Ok(Some(rows))
    }

    /// Fecha o cursor que ficou aberto (cópia cancelada ou com erro).
    pub async fn close(&mut self, s: &mut dyn crate::driver::Session) {
        if let Some(c) = self.cursor.take() {
            s.close_cursor(c).await.ok();
        }
        self.done = true;
    }

    /// Ainda tem cursor aberto na sessão da origem.
    pub fn has_cursor(&self) -> bool {
        self.cursor.is_some()
    }
}

/// Membros de `enum('a','b')` / `set('x','y')` (tipo do catálogo do MySQL), na ordem;
/// `(true, ..)` = SET. `None` para os outros tipos.
pub fn enum_members(type_text: &str) -> Option<(bool, Vec<String>)> {
    let t = type_text.trim();
    let low = t.to_ascii_lowercase();
    let (set, rest) = if low.starts_with("enum(") {
        (false, &t[5..])
    } else if low.starts_with("set(") {
        (true, &t[4..])
    } else {
        return None;
    };
    let b: Vec<char> = rest.chars().collect();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        match b[i] {
            '\'' => {
                let mut v = String::new();
                i += 1;
                while i < b.len() {
                    match b[i] {
                        '\'' if b.get(i + 1) == Some(&'\'') => {
                            v.push('\'');
                            i += 2;
                        }
                        '\'' => break,
                        '\\' if i + 1 < b.len() => {
                            v.push(b[i + 1]);
                            i += 2;
                        }
                        c => {
                            v.push(c);
                            i += 1;
                        }
                    }
                }
                out.push(v);
                i += 1;
            }
            ')' => break,
            _ => i += 1,
        }
    }
    Some((set, out))
}

/// Valor numérico do ENUM (posição, 1 = primeiro; '' inválido = 0) ou do SET (bits).
/// `None` se o texto não é membro (comparação como texto).
/// O servidor devolve o membro com a grafia do tipo: compara exato. Sem igual exato,
/// aceita a caixa diferente só se um único membro bate (`enum('a','A')` em collation
/// `_bin` tem dois: escolher o errado relia/pulava linhas no keyset, B6).
fn member_index(set: bool, members: &[String], v: &str) -> Option<u64> {
    let pos = |x: &str| {
        members.iter().position(|m| m == x).or_else(|| {
            let mut it = members.iter().enumerate().filter(|(_, m)| m.eq_ignore_ascii_case(x));
            match (it.next(), it.next()) {
                (Some((p, _)), None) => Some(p),
                _ => None,
            }
        })
    };
    if !set {
        return if v.is_empty() { Some(0) } else { pos(v).map(|p| p as u64 + 1) };
    }
    let mut n = 0u64;
    for part in v.split(',').filter(|p| !p.is_empty()) {
        n |= 1u64.checked_shl(pos(part)? as u32)?;
    }
    Some(n)
}

/// INSERTs com várias linhas cada: no máximo `max_rows` linhas e ~`max_bytes` por instrução.
pub fn insert_batches(dst: DriverKind, table: &str, cols: &[String], cats: &[Cat], rows: &[Vec<Value>], max_rows: usize, max_bytes: usize) -> crate::Result<Vec<String>> {
    let head = format!("INSERT INTO {table} ({}) VALUES ", cols.join(", "));
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut n = 0;
    for row in rows {
        let vals: Vec<String> = row
            .iter()
            .zip(cats)
            .zip(cols)
            .map(|((v, c), name)| literal(dst, *c, v).map_err(|e| crate::Error::Database(format!("coluna {name}: {e}"))))
            .collect::<crate::Result<_>>()?;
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
    Ok(out)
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
        assert_eq!(classify("int(11) unsigned"), Cat::Big);
        assert_eq!(classify("bigint unsigned"), Cat::Dec(Some((20, 0))));
        assert_eq!(classify("tinyint unsigned"), Cat::Int);
        assert_eq!(classify("bit(1)"), Cat::Bool);
        assert_eq!(classify("bit"), Cat::Bool);
        assert_eq!(classify("bit(10)"), Cat::Binary(Some(2)));
        assert_eq!(classify("integer[]"), Cat::Array);
        assert_eq!(classify("character varying(10)[]"), Cat::Array);
        assert_eq!(classify("interval"), Cat::Interval);
        assert_eq!(classify_from(DriverKind::MySql, "time"), Cat::Interval);
        assert_eq!(classify_from(DriverKind::MsSql, "time(7)"), Cat::Time);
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
        let lit = |d, c, v: &Value| literal(d, c, v).unwrap();
        assert_eq!(lit(DriverKind::Db2i, Cat::Dec(None), &t("12.50")), "12.50");
        assert_eq!(lit(DriverKind::Postgres, Cat::Bool, &Value::Int(1)), "TRUE");
        assert_eq!(lit(DriverKind::Db2i, Cat::Bool, &Value::Bool(true)), "1");
        // destino sem fuso: o instante em UTC
        assert_eq!(lit(DriverKind::Db2i, Cat::TimestampTz, &t("2024-01-02 10:20:30.5+03")), "'2024-01-02 07:20:30.5'");
        assert_eq!(lit(DriverKind::MySql, Cat::Timestamp, &t("2024-01-02T10:20:30Z")), "'2024-01-02 10:20:30'");
        assert_eq!(lit(DriverKind::Postgres, Cat::Text, &t("d'agua")), "'d''agua'");
        // texto que não é número fica com aspas
        assert_eq!(lit(DriverKind::Postgres, Cat::Int, &t("abc")), "'abc'");
    }

    #[test]
    fn timezones_follow_one_rule() {
        let t = |s: &str| Value::Text(s.into());
        let lit = |d, c, v: &Value| literal(d, c, v).unwrap();
        // PG timestamptz (driver manda RFC 3339 em UTC) e datetimeoffset do SQL Server
        // (hora local + offset) chegam ao MySQL como o mesmo instante em UTC
        assert_eq!(lit(DriverKind::MySql, Cat::Timestamp, &t("2026-12-04T12:05:26.271452+00:00")), "'2026-12-04 12:05:26.271452'");
        assert_eq!(lit(DriverKind::MySql, Cat::Timestamp, &t("2024-01-01 01:30:00.1234567 +03:00")), "'2023-12-31 22:30:00.1234567'");
        assert_eq!(lit(DriverKind::MySql, Cat::Timestamp, &t("2024-02-28 23:00:00 -02:00")), "'2024-02-29 01:00:00'");
        assert_eq!(lit(DriverKind::Postgres, Cat::Timestamp, &t("2024-01-01 00:00:00+0530")), "'2023-12-31 18:30:00'");
        // sem fuso: igual
        assert_eq!(lit(DriverKind::MySql, Cat::Timestamp, &t("2024-01-01 10:00:00")), "'2024-01-01 10:00:00'");
        // PG timestamptz guarda o deslocamento: vai como veio
        assert_eq!(lit(DriverKind::Postgres, Cat::TimestampTz, &t("2024-01-01 01:30:00.1234567 +03:00")), "'2024-01-01 01:30:00.1234567 +03:00'");
        // calendário
        for (y, m, d) in [(1970, 1, 1), (2000, 2, 29), (1, 1, 1), (9999, 12, 31), (1900, 3, 1)] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
        }
    }

    #[test]
    fn mysql_and_pg_specials() {
        let t = |s: &str| Value::Text(s.into());
        let lit = |d, c, v: &Value| literal(d, c, v);
        // bit(1) do MySQL (bytes) em boolean do PG
        assert_eq!(lit(DriverKind::Postgres, Cat::Bool, &Value::Bytes("AQ==".into())).unwrap(), "TRUE");
        assert_eq!(lit(DriverKind::Postgres, Cat::Bool, &Value::Bytes("AA==".into())).unwrap(), "FALSE");
        assert_eq!(lit(DriverKind::Sqlite, Cat::Bool, &Value::Bytes("AQ==".into())).unwrap(), "1");
        // unsigned máximo: numeric sem aspas
        assert_eq!(lit(DriverKind::Postgres, Cat::Dec(Some((20, 0))), &t("18446744073709551615")).unwrap(), "18446744073709551615");
        assert_eq!(suggest_type(DriverKind::MySql, Dialect::Postgres, "bigint unsigned"), "numeric(20,0)");
        assert_eq!(suggest_type(DriverKind::MySql, Dialect::Db2i, "bigint unsigned"), "DECIMAL(20,0)");
        assert_eq!(suggest_type(DriverKind::MySql, Dialect::MySql, "bigint unsigned"), "bigint unsigned");
        assert_eq!(suggest_type(DriverKind::MySql, Dialect::Postgres, "int unsigned"), "bigint");
        // data zero: NULL fora do MySQL
        assert_eq!(lit(DriverKind::Postgres, Cat::Date, &t("0000-00-00")).unwrap(), "NULL");
        assert_eq!(lit(DriverKind::Postgres, Cat::Timestamp, &t("0000-00-00 00:00:00")).unwrap(), "NULL");
        assert_eq!(lit(DriverKind::Postgres, Cat::Date, &t("2024-00-10")).unwrap(), "NULL");
        assert_eq!(lit(DriverKind::MySql, Cat::Date, &t("0000-00-00")).unwrap(), "'0000-00-00'");
        assert_eq!(lit(DriverKind::Postgres, Cat::Date, &t("2024-05-10")).unwrap(), "'2024-05-10'");
        // TIME do MySQL é duração: interval no PG, texto nos outros, TIME no MySQL
        assert_eq!(suggest_type(DriverKind::MySql, Dialect::Postgres, "time"), "interval");
        assert_eq!(suggest_type(DriverKind::MySql, Dialect::Sqlite, "time"), "TEXT");
        assert_eq!(suggest_type(DriverKind::MySql, Dialect::Db2i, "time"), "VARCHAR(40)");
        assert_eq!(suggest_type(DriverKind::MySql, Dialect::MySql, "time"), "time");
        assert_eq!(lit(DriverKind::Postgres, classify("interval"), &t("-838:59:59")).unwrap(), "'-838:59:59'");
        // arrays do PG: PG->PG mantém o tipo; outros, texto
        assert_eq!(suggest_type(DriverKind::Postgres, Dialect::Postgres, "integer[]"), "integer[]");
        assert_eq!(suggest_type(DriverKind::Postgres, Dialect::MySql, "integer[]"), "LONGTEXT");
        assert_eq!(suggest_type(DriverKind::Postgres, Dialect::Sqlite, "text[]"), "TEXT");
        assert_eq!(lit(DriverKind::Postgres, classify("integer[]"), &t("{1,2,3}")).unwrap(), "'{1,2,3}'");
        // data BC: PG aceita o texto; outros, erro
        assert_eq!(lit(DriverKind::Postgres, Cat::Date, &t("0044-03-15 BC")).unwrap(), "'0044-03-15 BC'");
        assert!(lit(DriverKind::MySql, Cat::Date, &t("0044-03-15 BC")).unwrap_err().to_string().contains("antes de Cristo"));
        assert!(lit(DriverKind::Db2i, Cat::Timestamp, &t("0044-03-15 10:00:00 BC")).is_err());
        // NaN/infinito
        assert_eq!(lit(DriverKind::Postgres, Cat::Double, &Value::Float(f64::NAN)).unwrap(), "'NaN'::float8");
        assert!(lit(DriverKind::MySql, Cat::Double, &Value::Float(f64::INFINITY)).is_err());
        let e = insert_batches(DriverKind::MySql, "t", &["v".into()], &[Cat::Double], &[vec![Value::Float(f64::NAN)]], 10, 1000).unwrap_err();
        assert!(e.to_string().contains("coluna v"), "{e}");
        // avisos do plano
        let n = plan_notes(DriverKind::MySql, Dialect::Postgres, &["date", "time", "int"]);
        assert!(n.iter().any(|x| x.contains("datas zero")) && n.iter().any(|x| x.contains("interval")), "{n:?}");
        assert!(plan_notes(DriverKind::MySql, Dialect::MySql, &["date"]).is_empty());
        let n = plan_notes(DriverKind::MsSql, Dialect::MySql, &["datetimeoffset(7)"]);
        assert!(n.iter().any(|x| x.contains("UTC")), "{n:?}");
        assert!(plan_notes(DriverKind::Postgres, Dialect::Postgres, &["timestamp with time zone", "integer[]"]).is_empty());
    }

    #[test]
    fn pages_by_dialect() {
        let c = vec!["ID".to_string()];
        assert_eq!(
            page_sql(DriverKind::Db2i, "LIB.T", &c, Some("ID > 1"), &c, 100, 50),
            "SELECT ID FROM LIB.T WHERE (ID > 1\n) ORDER BY ID OFFSET 100 ROWS FETCH FIRST 50 ROWS ONLY"
        );
        assert_eq!(page_sql(DriverKind::Postgres, "t", &["id".into()], None, &[], 0, 50), "SELECT \"id\" FROM t");
        assert!(page_sql(DriverKind::Sqlite, "t", &["id".into()], None, &["id".into()], 0, 5).ends_with("LIMIT 5 OFFSET 0"));
    }

    #[test]
    fn filter_must_be_one_fragment() {
        // B9: `1=1; drop table` não pode virar outra instrução (COUNT, cópia, arquivo)
        for d in [DriverKind::Postgres, DriverKind::MySql, DriverKind::Sqlite, DriverKind::MsSql, DriverKind::Db2i] {
            assert!(check_filter(d, Some("1=1; drop table e2e_gui.pedido")).is_err(), "{d:?}");
            assert!(check_filter(d, Some("a = 'x")).is_err(), "{d:?}");
            assert_eq!(check_filter(d, Some("  nome like 'a;%' ")).unwrap().as_deref(), Some("nome like 'a;%'"));
            assert_eq!(check_filter(d, Some("  ")).unwrap(), None);
            assert_eq!(check_filter(d, None).unwrap(), None);
            assert!(Reader::new(d, "t", &["id".into()], Some("1=1; delete from t"), &[], 10, ReadMode::Cursor).is_err());
            // parênteses: desbalanceado sairia do ( ) em volta e anularia o keyset
            for bad in ["id < 60) or (1=1", "(a = 1", "a = 1)", ") or (", "f(a))"] {
                assert_eq!(check_filter(d, Some(bad)).unwrap_err().to_string(), FILTER_PARENS, "{d:?} {bad}");
            }
            for ok in ["(a = 1 or b = 2) and c in (1, 2)", "nome = ')' or nome = '('", "x = 1 /* ( */", "x = 1 -- )"] {
                assert!(check_filter(d, Some(ok)).is_ok(), "{d:?} {ok}");
            }
        }
        assert!(check_filter(DriverKind::MsSql, Some("[a)] = 1")).is_ok());
        assert!(check_filter(DriverKind::MySql, Some("`a)` = 1 # (")).is_ok());
        // (`\'` depende do sql_mode: o classificador recusa a leitura ambígua, M2)
        assert!(check_filter(DriverKind::MySql, Some("a = 'it''s )'")).is_ok());
        assert!(check_filter(DriverKind::Postgres, Some("a = $$ ) $$")).is_ok());
        assert!(check_filter(DriverKind::Postgres, Some("a = $x$ ) $x$ or (b = 1")).is_err());
        // B14: E'\'' fecha só no segundo ', e o \' da string seguinte esconderia o resto
        assert_eq!(
            check_filter(DriverKind::Postgres, Some("id < 60 or v = E'\\'' ) or (1=1 or v = 'a\\' --'")).unwrap_err().to_string(),
            FILTER_PARENS
        );
        assert_eq!(check_filter(DriverKind::Postgres, Some("v = e'\\'' ) or (1=1")).unwrap_err().to_string(), FILTER_PARENS);
        assert!(check_filter(DriverKind::Postgres, Some("v = E'it\\'s )' and (a = 1)")).is_ok());
        assert!(check_filter(DriverKind::Postgres, Some("v = E'a''b (' or v = ')'")).is_ok());
        // nome terminado em e antes da aspa não é E-string
        assert!(check_filter(DriverKind::Postgres, Some("nome = '(' or tipe = 'x'")).is_ok());
        // standard_conforming_strings=off: '\'' esconderia o ) numa das leituras
        assert!(check_filter(DriverKind::Postgres, Some("v = 'a\\'' ) or (1=1 --'")).is_err());
        // no MySQL `E'` não é nada especial (e o \ já é escape)
        assert!(check_filter(DriverKind::MySql, Some("v = E'x' and (a = 1)")).is_ok());
        // comentário de linha no fim: o ) do keyset fica na linha de baixo
        let q = keyset_sql(DriverKind::MySql, "t", &["id".into()], Some("id > 3 -- só os novos"), &["id".into()], Some(&["10".into()]), 5);
        assert_eq!(q, "SELECT `id` FROM t WHERE (id > 3 -- só os novos\n) AND `id` > 10 ORDER BY `id` LIMIT 5");
        assert_eq!(where_clause(" a = 1 "), " WHERE (a = 1\n)");
    }

    #[test]
    fn enum_keys_compare_by_position() {
        // M5: ORDER BY e usa a posição do ENUM; a última chave vai como número
        assert_eq!(enum_members("enum('z','a','it''s')"), Some((false, vec!["z".into(), "a".into(), "it's".into()])));
        assert_eq!(enum_members("set('x','y')"), Some((true, vec!["x".into(), "y".into()])));
        assert_eq!(enum_members("varchar(10)"), None);
        assert_eq!(member_index(false, &["z".into(), "a".into()], "a"), Some(2));
        assert_eq!(member_index(false, &["z".into(), "a".into()], ""), Some(0));
        assert_eq!(member_index(true, &["x".into(), "y".into()], "x,y"), Some(3));
        assert_eq!(member_index(false, &["z".into()], "q"), None);
        // B6: membros que só diferem na caixa (utf8mb4_bin): posição exata de cada um
        let m: Vec<String> = vec!["a".into(), "A".into(), "b".into()];
        assert_eq!(member_index(false, &m, "a"), Some(1));
        assert_eq!(member_index(false, &m, "A"), Some(2));
        assert_eq!(member_index(false, &m, "b"), Some(3));
        assert_eq!(member_index(true, &m, "A,b"), Some(6));
        // caixa diferente: só quando um único membro bate
        assert_eq!(member_index(false, &m, "B"), Some(3));
        assert_eq!(member_index(false, &["X".into(), "y".into()], "x"), Some(1));
        let keys = vec![("e".to_string(), "enum('a','A','b')".to_string()), ("id".to_string(), "int".to_string())];
        let mut r = Reader::new(DriverKind::MySql, "t", &["e".into(), "id".into()], None, &keys, 2, ReadMode::Keyset).unwrap();
        r.remember(&[vec![Value::Text("A".into()), Value::Int(9)]]);
        assert!(r.keyset().contains("(`e` > 2 OR `e` = 2 AND `id` > 9)"), "{}", r.keyset());
        let keys = vec![("e".to_string(), "enum('z','a')".to_string()), ("id".to_string(), "int".to_string())];
        let mut r = Reader::new(DriverKind::MySql, "t", &["e".into(), "id".into()], None, &keys, 2, ReadMode::Keyset).unwrap();
        r.remember(&[vec![Value::Text("z".into()), Value::Int(7)]]);
        assert_eq!(r.keyset(), "SELECT `e`, `id` FROM t WHERE (`e` > 1 OR `e` = 1 AND `id` > 7) ORDER BY `e`, `id` LIMIT 2");
        // fora do MySQL o texto continua texto
        let mut r = Reader::new(DriverKind::Postgres, "t", &["e".into()], None, &keys[..1], 2, ReadMode::Keyset).unwrap();
        r.remember(&[vec![Value::Text("z".into())]]);
        assert!(r.keyset().contains("> 'z'"), "{}", r.keyset());
    }

    #[test]
    fn keyset_by_dialect() {
        let c = vec!["id".to_string(), "nome".to_string()];
        let k = vec!["id".to_string()];
        assert_eq!(keyset_sql(DriverKind::Postgres, "t", &c, None, &k, None, 10), "SELECT \"id\", \"nome\" FROM t ORDER BY \"id\" LIMIT 10");
        assert_eq!(
            keyset_sql(DriverKind::Postgres, "t", &c, Some("a = 1 or b = 2"), &k, Some(&["5".into()]), 10),
            "SELECT \"id\", \"nome\" FROM t WHERE (a = 1 or b = 2\n) AND \"id\" > 5 ORDER BY \"id\" LIMIT 10"
        );
        let k2 = vec!["a".to_string(), "b".to_string()];
        assert_eq!(
            keyset_sql(DriverKind::MsSql, "t", &k2, None, &k2, Some(&["1".into(), "'x'".into()]), 7),
            r#"SELECT TOP (7) "a", "b" FROM t WHERE ("a" > 1 OR "a" = 1 AND "b" > 'x') ORDER BY "a", "b""#
        );
        assert!(keyset_sql(DriverKind::Db2i, "L.T", &k, None, &k, None, 3).ends_with(" FETCH FIRST 3 ROWS ONLY"));
        assert_eq!(select_sql(DriverKind::MySql, "t", &k, Some("x > 1"), &k), "SELECT `id` FROM t WHERE (x > 1\n) ORDER BY `id`");
        assert_eq!(read_mode(DriverKind::Postgres, true, false), ReadMode::Cursor);
        assert_eq!(read_mode(DriverKind::MsSql, false, false), ReadMode::Cursor);
        assert_eq!(read_mode(DriverKind::MySql, true, false), ReadMode::Keyset);
        assert_eq!(read_mode(DriverKind::Sqlite, false, false), ReadMode::Cursor);
        assert_eq!(read_mode(DriverKind::Postgres, true, true), ReadMode::Keyset);
        assert_eq!(read_mode(DriverKind::Postgres, false, true), ReadMode::All);
    }

    // --- origem de mentira: ids 0..n, cursor opcional ---
    use crate::entity::Entity;
    use crate::model::{DbObject, ObjectPath, QueryResult};

    struct Src {
        n: i64,
        cursors: bool,
        /// fetch_more devolve None a partir deste bloco (cursor perdido)
        lose_at: Option<u32>,
        pos: i64,
        fetched: u32,
        log: Vec<String>,
    }

    impl Src {
        fn res(&self, from: i64, to: i64, more: bool, cursor: Option<u64>) -> QueryResult {
            QueryResult {
                rows: (from..to).map(|i| vec![Value::Int(i)]).collect(),
                has_more: more,
                cursor,
                ..Default::default()
            }
        }
    }

    #[async_trait::async_trait]
    impl crate::driver::Session for Src {
        async fn server_version(&mut self) -> crate::Result<String> {
            Ok("src".into())
        }
        fn cancel_handle(&self) -> Option<std::sync::Arc<dyn crate::driver::CancelHandle>> {
            None
        }
        async fn execute(&mut self, sql: &str, f: Option<usize>) -> crate::Result<QueryResult> {
            self.log.push(sql.to_string());
            // keyset: "id" > k ... LIMIT m
            let after = sql.split("\"id\" > ").nth(1).and_then(|r| r.split(' ').next()).and_then(|x| x.parse::<i64>().ok());
            let lim = sql.split(" LIMIT ").nth(1).and_then(|x| x.parse::<i64>().ok());
            let from = after.map_or(0, |a| a + 1);
            let to = match (lim, f) {
                (Some(l), _) => (from + l).min(self.n),
                (None, Some(f)) => (from + f as i64).min(self.n),
                (None, None) => self.n,
            };
            let more = to < self.n && f.is_some() && lim.is_none();
            self.pos = to;
            Ok(self.res(from, to, more, (more && self.cursors).then_some(1)))
        }
        async fn fetch_more(&mut self, c: u64, n: usize) -> crate::Result<Option<QueryResult>> {
            self.fetched += 1;
            if c != 1 || self.lose_at.is_some_and(|l| self.fetched >= l) {
                return Ok(None);
            }
            let (from, to) = (self.pos, (self.pos + n as i64).min(self.n));
            self.pos = to;
            let more = to < self.n;
            Ok(Some(self.res(from, to, more, more.then_some(1))))
        }
        async fn children(&mut self, _p: &ObjectPath) -> crate::Result<Vec<DbObject>> {
            Ok(vec![])
        }
        async fn ddl(&mut self, _p: &ObjectPath) -> crate::Result<String> {
            Ok(String::new())
        }
        async fn entity(&mut self, _p: &ObjectPath) -> crate::Result<Entity> {
            Err(crate::Error::Database("x".into()))
        }
        async fn close(&mut self) -> crate::Result<()> {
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

    fn read_all(s: &mut Src, keys: &[(String, String)], mode: ReadMode) -> (Vec<i64>, Reader) {
        let mut r = Reader::new(DriverKind::Postgres, "t", &["id".into()], None, keys, 10, mode).unwrap();
        let mut ids = Vec::new();
        block_on(async {
            while let Some(rows) = r.next(s).await.unwrap() {
                ids.extend(rows.iter().map(|r| match r[0] {
                    Value::Int(i) => i,
                    _ => -1,
                }));
            }
        });
        (ids, r)
    }

    #[test]
    fn reader_uses_one_query_and_cursor() {
        // P4: uma consulta só, o resto por fetch_more
        let key = vec![("id".to_string(), "integer".to_string())];
        let mut s = Src { n: 95, cursors: true, lose_at: None, pos: 0, fetched: 0, log: vec![] };
        let (ids, r) = read_all(&mut s, &key, ReadMode::Cursor);
        assert_eq!(ids, (0..95).collect::<Vec<_>>());
        assert_eq!((r.queries, r.fetches), (1, 9));
        assert!(!s.log[0].contains("LIMIT") && !s.log[0].contains("OFFSET"), "{:?}", s.log);
        // cursor perdido no meio: segue por keyset da última chave, sem repetir nem pular
        let mut s = Src { n: 95, cursors: true, lose_at: Some(3), pos: 0, fetched: 0, log: vec![] };
        let (ids, r) = read_all(&mut s, &key, ReadMode::Cursor);
        assert_eq!(ids, (0..95).collect::<Vec<_>>());
        assert_eq!(r.mode, ReadMode::Keyset);
        assert!(s.log.iter().any(|q| q.contains("\"id\" > 29")), "{:?}", s.log);
        assert!(s.log.iter().all(|q| !q.contains("OFFSET")));
        // driver sem cursor e com chave: keyset desde o 2º bloco
        let mut s = Src { n: 25, cursors: false, lose_at: None, pos: 0, fetched: 0, log: vec![] };
        let (ids, _) = read_all(&mut s, &key, ReadMode::Cursor);
        assert_eq!(ids, (0..25).collect::<Vec<_>>());
        // sem cursor e sem chave: relê tudo de uma vez antes de entregar qualquer linha
        let mut s = Src { n: 25, cursors: false, lose_at: None, pos: 0, fetched: 0, log: vec![] };
        let (ids, r) = read_all(&mut s, &[], ReadMode::Cursor);
        assert_eq!(ids, (0..25).collect::<Vec<_>>());
        assert_eq!(r.queries, 2);
        // sem chave e cursor perdido: erro (não dá para continuar sem repetir/pular)
        let mut s = Src { n: 95, cursors: true, lose_at: Some(2), pos: 0, fetched: 0, log: vec![] };
        let mut r = Reader::new(DriverKind::Postgres, "t", &["id".into()], None, &[], 10, ReadMode::Cursor).unwrap();
        let e = block_on(async {
            loop {
                match r.next(&mut s).await {
                    Ok(Some(_)) => {}
                    Ok(None) => break None,
                    Err(e) => break Some(e),
                }
            }
        });
        assert!(e.is_some_and(|e| e.to_string().contains("interrompida")));
        // keyset puro (MySQL/SQLite): limite constante, nunca OFFSET
        let mut s = Src { n: 30, cursors: false, lose_at: None, pos: 0, fetched: 0, log: vec![] };
        let (ids, r) = read_all(&mut s, &key, ReadMode::Keyset);
        assert_eq!(ids, (0..30).collect::<Vec<_>>());
        assert_eq!(r.queries, 4);
        assert!(s.log.iter().all(|q| q.ends_with("LIMIT 10")), "{:?}", s.log);
    }

    #[test]
    fn batches_inserts() {
        let rows: Vec<Vec<Value>> = (0..5).map(|i| vec![Value::Int(i), Value::Text(format!("n{i}"))]).collect();
        let b = insert_batches(DriverKind::Postgres, "t", &["id".into(), "nome".into()], &[Cat::Int, Cat::Text], &rows, 2, 1 << 20).unwrap();
        assert_eq!(b.len(), 3);
        assert_eq!(b[0], "INSERT INTO t (id, nome) VALUES (0, 'n0'), (1, 'n1')");
        assert_eq!(b[2], "INSERT INTO t (id, nome) VALUES (4, 'n4')");
        // limite de bytes também quebra
        let b = insert_batches(DriverKind::Postgres, "t", &["id".into(), "nome".into()], &[Cat::Int, Cat::Text], &rows, 100, 50).unwrap();
        assert!(b.len() > 1);
    }
}
