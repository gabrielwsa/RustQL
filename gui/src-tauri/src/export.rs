//! Exportação do resultado do grid: CSV, JSON, SQL INSERT, Markdown e XLSX.
//! Os formatadores são funções puras (testadas abaixo); o comando só escolhe
//! as linhas (as carregadas no grid ou todas, reexecutando a consulta).

use std::time::Instant;

use dbviwear_core::model::{Column, DriverKind, Value};
use dbviwear_core::{Error, Result};
use rust_xlsxwriter::{Format as XFormat, Workbook};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Csv,
    Json,
    Sql,
    Markdown,
    Xlsx,
}

#[derive(Deserialize)]
pub struct ExportRequest {
    pub path: String,
    pub format: Format,
    /// tabela usada no INSERT
    #[serde(default)]
    pub table: Option<String>,
    pub dialect: Option<DriverKind>,
    pub columns: Vec<Column>,
    #[serde(default)]
    pub rows: Vec<Vec<Value>>,
    /// `Some`: ignora `rows` e reexecuta a consulta buscando tudo
    #[serde(default)]
    pub rerun: Option<Rerun>,
}

#[derive(Deserialize)]
pub struct Rerun {
    pub id: Uuid,
    pub sql: String,
    /// WHERE do diálogo de exportar tabela: conferido aqui (um pedaço só, B9)
    /// antes de juntar ao `sql`
    #[serde(default)]
    pub filter: Option<String>,
    /// o usuário já confirmou o filtro que grava (erro `CONFIRM_WRITE|...`, N2/N3)
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Serialize)]
pub struct ExportInfo {
    pub rows: usize,
    pub elapsed_ms: u64,
}

#[tauri::command]
pub async fn export_result(state: tauri::State<'_, AppState>, req: ExportRequest) -> Result<ExportInfo> {
    let t0 = Instant::now();
    let (columns, rows) = match &req.rerun {
        Some(r) => {
            if !is_query(&r.sql) {
                return Err(Error::Database("só consultas (SELECT/WITH/VALUES) podem ser reexecutadas para exportar".into()));
            }
            let mut sql = r.sql.clone();
            let mut filtered = false;
            if r.filter.as_deref().is_some_and(|w| !w.trim().is_empty()) {
                let driver = state.store.lock().await.get(r.id)?.driver;
                if let Some(w) = dbviwear_core::transfer::check_filter(driver, r.filter.as_deref())? {
                    sql.push_str(&dbviwear_core::transfer::where_clause(&w));
                    filtered = true;
                }
            }
            // N3: o texto final passa pelo perfil. Com o WHERE do diálogo, escrita só
            // depois de confirmar (em qualquer perfil); sem, o Bloquear recusa
            if filtered {
                state.policy_confirm(r.id, &sql, r.confirmed, true).await?;
            } else {
                state.policy_guard(r.id, &sql).await?;
            }
            let s = state.session(r.id).await?;
            let mut s = s.lock().await;
            let res = s.execute(&sql, None).await?;
            (res.columns, res.rows)
        }
        None => (req.columns, req.rows),
    };
    let dialect = req.dialect.unwrap_or(DriverKind::Postgres);
    let table = req.table.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or("tabela");
    write_export(&req.path, req.format, table, dialect, &columns, &rows)?;
    Ok(ExportInfo { rows: rows.len(), elapsed_ms: t0.elapsed().as_millis() as u64 })
}

/// Grava o arquivo no formato pedido.
pub fn write_export(path: &str, format: Format, table: &str, dialect: DriverKind, columns: &[Column], rows: &[Vec<Value>]) -> Result<()> {
    let mut text = match format {
        Format::Xlsx => return write_xlsx(path, columns, rows),
        // BOM: o Excel abre acentos certo
        Format::Csv => format!("\u{feff}{}", to_csv(columns, rows, ',')),
        Format::Json => to_json(columns, rows),
        Format::Sql => to_sql_insert(table, dialect, columns, rows),
        Format::Markdown => to_markdown(columns, rows),
    };
    if !text.ends_with('\n') {
        text.push('\n');
    }
    std::fs::write(path, text)?;
    Ok(())
}

/// Instrução que só lê: SELECT, VALUES, TABLE ou WITH sem DML.
pub fn is_query(sql: &str) -> bool {
    let s = strip_leading_comments(sql).to_ascii_lowercase();
    let first: String = s.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    match first.as_str() {
        "select" | "values" | "table" => true,
        "with" => !s
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|w| matches!(w, "insert" | "update" | "delete" | "merge")),
        _ => false,
    }
}

fn strip_leading_comments(sql: &str) -> &str {
    let mut s = sql.trim_start();
    loop {
        if let Some(r) = s.strip_prefix("--") {
            s = r.split_once('\n').map_or("", |(_, b)| b).trim_start();
        } else if let Some(r) = s.strip_prefix("/*") {
            s = r.split_once("*/").map_or("", |(_, b)| b).trim_start();
        } else {
            return s;
        }
    }
}

/// base64 (padrão, com `=`) para hex minúsculo; inválido vira erro visível.
pub fn b64_to_hex(b64: &str) -> String {
    match b64_decode(b64) {
        Some(bytes) => bytes.iter().map(|b| format!("{b:02x}")).collect(),
        None => "<base64 inválido>".into(),
    }
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let data: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace() && *c != b'=').collect();
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    for chunk in data.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            n |= val(c)? << (18 - 6 * i);
        }
        let bytes = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        match chunk.len() {
            4 => out.extend_from_slice(&bytes),
            3 => out.extend_from_slice(&bytes[..2]),
            2 => out.push(bytes[0]),
            _ => return None,
        }
    }
    Some(out)
}

/// Texto da célula para formatos de texto; NULL vira `None`.
fn plain(v: &Value) -> Option<String> {
    match v {
        Value::Null => None,
        Value::Bool(b) => Some(b.to_string()),
        Value::Int(i) => Some(i.to_string()),
        Value::Float(f) => Some(f.to_string()),
        Value::Text(s) => Some(s.clone()),
        Value::Bytes(b) => Some(b64_to_hex(b)),
    }
}

/// CSV no estilo RFC 4180; NULL fica vazio.
pub fn to_csv(cols: &[Column], rows: &[Vec<Value>], sep: char) -> String {
    let field = |s: &str| {
        if s.contains([sep, '"', '\n', '\r']) || s.starts_with(' ') || s.ends_with(' ') {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    };
    let mut out = String::new();
    let head: Vec<String> = cols.iter().map(|c| field(&c.name)).collect();
    out.push_str(&head.join(&sep.to_string()));
    out.push('\n');
    for r in rows {
        let line: Vec<String> = r.iter().map(|v| plain(v).map(|s| field(&s)).unwrap_or_default()).collect();
        out.push_str(&line.join(&sep.to_string()));
        out.push('\n');
    }
    out
}

fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Nomes repetidos (`id`, `id`) viram `id`, `id_2` para não perder valores no JSON.
fn unique_names(cols: &[Column]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for c in cols {
        let mut name = c.name.clone();
        let mut n = 2;
        while seen.contains(&name) {
            name = format!("{}_{n}", c.name);
            n += 1;
        }
        seen.push(name);
    }
    seen
}

/// Array de objetos; números e booleanos mantêm o tipo, binário vai em hex.
pub fn to_json(cols: &[Column], rows: &[Vec<Value>]) -> String {
    let names: Vec<String> = unique_names(cols).iter().map(|n| json_str(n)).collect();
    let mut out = String::from("[");
    for (i, r) in rows.iter().enumerate() {
        out.push_str(if i == 0 { "\n  {" } else { ",\n  {" });
        for (j, v) in r.iter().enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            out.push_str(names.get(j).map_or("\"?\"", String::as_str));
            out.push_str(": ");
            out.push_str(&match v {
                Value::Null => "null".into(),
                Value::Bool(b) => b.to_string(),
                Value::Int(i) => i.to_string(),
                // NaN/infinito não existem em JSON: vão como texto
                Value::Float(f) if f.is_finite() => f.to_string(),
                Value::Float(f) => json_str(&f.to_string()),
                Value::Text(s) => json_str(s),
                Value::Bytes(b) => json_str(&b64_to_hex(b)),
            });
        }
        out.push('}');
    }
    out.push_str(if rows.is_empty() { "]" } else { "\n]" });
    out
}

/// Identificador entre aspas do dialeto.
pub fn quote_ident(dialect: DriverKind, name: &str) -> String {
    match dialect {
        DriverKind::MySql | DriverKind::MariaDb | DriverKind::ClickHouse => format!("`{}`", name.replace('`', "``")),
        DriverKind::MsSql => format!("[{}]", name.replace(']', "]]")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

/// Literal SQL do valor no dialeto.
pub fn sql_literal(dialect: DriverKind, v: &Value) -> String {
    let mysql = matches!(dialect, DriverKind::MySql | DriverKind::MariaDb);
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => match dialect {
            // Db2/SQL Server/Oracle antigos não têm literal booleano
            DriverKind::Db2i | DriverKind::Db2 | DriverKind::MsSql | DriverKind::Oracle => (if *b { "1" } else { "0" }).into(),
            _ => (if *b { "TRUE" } else { "FALSE" }).into(),
        },
        Value::Int(i) => i.to_string(),
        Value::Float(f) if f.is_finite() => f.to_string(),
        Value::Float(f) => format!("'{f}'"),
        Value::Text(s) => {
            let mut e = s.replace('\'', "''");
            if mysql {
                // no MySQL a barra invertida escapa dentro de strings
                e = e.replace('\\', "\\\\");
            }
            format!("'{e}'")
        }
        Value::Bytes(b) => {
            let h = b64_to_hex(b);
            match dialect {
                DriverKind::Postgres => format!("'\\x{h}'::bytea"),
                DriverKind::Db2i | DriverKind::Db2 => format!("BX'{}'", h.to_ascii_uppercase()),
                DriverKind::MsSql => format!("0x{h}"),
                _ => format!("X'{h}'"),
            }
        }
    }
}

/// Um INSERT por linha. `table` vai como foi escrito (pode ter schema/biblioteca).
pub fn to_sql_insert(table: &str, dialect: DriverKind, cols: &[Column], rows: &[Vec<Value>]) -> String {
    let names: Vec<String> = cols.iter().map(|c| quote_ident(dialect, &c.name)).collect();
    let head = format!("INSERT INTO {table} ({}) VALUES (", names.join(", "));
    let mut out = String::new();
    for r in rows {
        out.push_str(&head);
        let vals: Vec<String> = r.iter().map(|v| sql_literal(dialect, v)).collect();
        out.push_str(&vals.join(", "));
        out.push_str(");\n");
    }
    out
}

/// Tabela Markdown (GFM); `|` escapado e quebras de linha como `<br>`.
pub fn to_markdown(cols: &[Column], rows: &[Vec<Value>]) -> String {
    let cell = |s: &str| s.replace('\\', "\\\\").replace('|', "\\|").replace("\r\n", "<br>").replace(['\n', '\r'], "<br>");
    let mut out = String::from("|");
    for c in cols {
        out.push_str(&format!(" {} |", cell(&c.name)));
    }
    out.push_str("\n|");
    for j in 0..cols.len() {
        // coluna só de números alinha à direita
        let num = rows.iter().all(|r| matches!(r.get(j), Some(Value::Int(_) | Value::Float(_) | Value::Null)));
        out.push_str(if num && !rows.is_empty() { " ---: |" } else { " --- |" });
    }
    out.push('\n');
    for r in rows {
        out.push('|');
        for v in r {
            let s = plain(v).map_or_else(|| "NULL".to_string(), |s| cell(&s));
            out.push_str(&format!(" {s} |"));
        }
        out.push('\n');
    }
    out
}

/// Inteiros cabem num double sem perda até 2^53; acima disso vão como texto.
const MAX_SAFE: i64 = 1 << 53;

pub fn xlsx_bytes(cols: &[Column], rows: &[Vec<Value>]) -> Result<Vec<u8>> {
    let xe = |e: rust_xlsxwriter::XlsxError| Error::Database(format!("XLSX: {e}"));
    if rows.len() >= 1_048_576 {
        return Err(Error::Database(format!("XLSX aceita no máximo 1048575 linhas; o resultado tem {}", rows.len())));
    }
    if cols.len() > 16_384 {
        return Err(Error::Database("XLSX aceita no máximo 16384 colunas".into()));
    }
    let mut wb = Workbook::new();
    let ws = wb.add_worksheet();
    let bold = XFormat::new().set_bold();
    for (j, c) in cols.iter().enumerate() {
        ws.write_string_with_format(0, j as u16, &c.name, &bold).map_err(xe)?;
        ws.set_column_width(j as u16, (c.name.chars().count() as f64 + 4.0).clamp(8.0, 40.0)).map_err(xe)?;
    }
    for (i, r) in rows.iter().enumerate() {
        let row = i as u32 + 1;
        for (j, v) in r.iter().enumerate() {
            let col = j as u16;
            match v {
                Value::Null => {}
                Value::Bool(b) => { ws.write_boolean(row, col, *b).map_err(xe)?; }
                Value::Int(n) if n.abs() <= MAX_SAFE => { ws.write_number(row, col, *n as f64).map_err(xe)?; }
                Value::Int(n) => { ws.write_string(row, col, n.to_string()).map_err(xe)?; }
                Value::Float(f) if f.is_finite() => { ws.write_number(row, col, *f).map_err(xe)?; }
                Value::Float(f) => { ws.write_string(row, col, f.to_string()).map_err(xe)?; }
                Value::Text(s) => {
                    ws.write_string(row, col, s.as_str())
                        .map_err(|e| Error::Database(format!("XLSX, linha {row}, coluna {}: {e}", cols.get(j).map_or("?", |c| c.name.as_str()))))?;
                }
                Value::Bytes(b) => {
                    ws.write_string(row, col, b64_to_hex(b))
                        .map_err(|e| Error::Database(format!("XLSX, linha {row}, coluna {}: {e}", cols.get(j).map_or("?", |c| c.name.as_str()))))?;
                }
            }
        }
    }
    if !cols.is_empty() {
        ws.autofilter(0, 0, rows.len() as u32, cols.len() as u16 - 1).map_err(xe)?;
        ws.set_freeze_panes(1, 0).map_err(xe)?;
    }
    wb.save_to_buffer().map_err(xe)
}

pub fn write_xlsx(path: &str, cols: &[Column], rows: &[Vec<Value>]) -> Result<()> {
    std::fs::write(path, xlsx_bytes(cols, rows)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(names: &[&str]) -> Vec<Column> {
        names.iter().map(|n| Column { name: n.to_string(), type_name: String::new() }).collect()
    }

    #[test]
    fn base64_hex() {
        assert_eq!(b64_to_hex("3q2+7w=="), "deadbeef");
        assert_eq!(b64_to_hex("AAE="), "0001");
        assert_eq!(b64_to_hex("AAEC"), "000102");
        assert_eq!(b64_to_hex(""), "");
        assert_eq!(b64_to_hex("*"), "<base64 inválido>");
    }

    #[test]
    fn csv_quoting() {
        let rows = vec![
            vec![Value::Text("a,b".into()), Value::Text("diz \"oi\"".into()), Value::Null],
            vec![Value::Text("linha\nnova".into()), Value::Int(-5), Value::Bytes("3q2+7w==".into())],
            vec![Value::Text(" espaço".into()), Value::Float(1.5), Value::Bool(true)],
        ];
        let csv = to_csv(&cols(&["x", "y;z", "w"]), &rows, ',');
        assert_eq!(
            csv,
            "x,y;z,w\n\"a,b\",\"diz \"\"oi\"\"\",\n\"linha\nnova\",-5,deadbeef\n\" espaço\",1.5,true\n"
        );
        let tsv = to_csv(&cols(&["a"]), &[vec![Value::Text("t\tab".into())]], '\t');
        assert_eq!(tsv, "a\n\"t\tab\"\n");
    }

    #[test]
    fn json_types() {
        let rows = vec![vec![
            Value::Int(1),
            Value::Float(2.5),
            Value::Bool(false),
            Value::Null,
            Value::Text("a\"b\\c\nd\u{1}".into()),
            Value::Bytes("AAE=".into()),
            Value::Float(f64::NAN),
        ]];
        let j = to_json(&cols(&["i", "f", "b", "n", "t", "x", "i"]), &rows);
        assert_eq!(
            j,
            "[\n  {\"i\": 1, \"f\": 2.5, \"b\": false, \"n\": null, \"t\": \"a\\\"b\\\\c\\nd\\u0001\", \"x\": \"0001\", \"i_2\": \"NaN\"}\n]"
        );
        assert_eq!(to_json(&cols(&["a"]), &[]), "[]");
    }

    #[test]
    fn sql_insert_dialects() {
        let c = cols(&["id", "nome", "dados", "ok"]);
        let rows = vec![vec![Value::Int(7), Value::Text("O'Brien \\ x".into()), Value::Bytes("3q2+7w==".into()), Value::Bool(true)]];
        assert_eq!(
            to_sql_insert("public.t", DriverKind::Postgres, &c, &rows),
            "INSERT INTO public.t (\"id\", \"nome\", \"dados\", \"ok\") VALUES (7, 'O''Brien \\ x', '\\xdeadbeef'::bytea, TRUE);\n"
        );
        assert_eq!(
            to_sql_insert("t", DriverKind::MySql, &c, &rows),
            "INSERT INTO t (`id`, `nome`, `dados`, `ok`) VALUES (7, 'O''Brien \\\\ x', X'deadbeef', TRUE);\n"
        );
        assert_eq!(
            to_sql_insert("LIB.ARQ", DriverKind::Db2i, &c, &rows),
            "INSERT INTO LIB.ARQ (\"id\", \"nome\", \"dados\", \"ok\") VALUES (7, 'O''Brien \\ x', BX'DEADBEEF', 1);\n"
        );
        assert_eq!(quote_ident(DriverKind::Sqlite, "a\"b"), "\"a\"\"b\"");
        assert_eq!(quote_ident(DriverKind::MariaDb, "a`b"), "`a``b`");
        assert_eq!(sql_literal(DriverKind::Sqlite, &Value::Null), "NULL");
        assert_eq!(sql_literal(DriverKind::Sqlite, &Value::Bytes("AAE=".into())), "X'0001'");
    }

    #[test]
    fn markdown_escape() {
        let rows = vec![vec![Value::Int(1), Value::Text("a|b\nc".into())], vec![Value::Null, Value::Null]];
        assert_eq!(to_markdown(&cols(&["n", "t"]), &rows), "| n | t |\n| ---: | --- |\n| 1 | a\\|b<br>c |\n| NULL | NULL |\n");
    }

    #[test]
    fn query_detection() {
        assert!(is_query("select 1"));
        assert!(is_query("  -- x\n/* y */ WITH a AS (SELECT 1) SELECT * FROM a"));
        assert!(is_query("VALUES (1)"));
        assert!(!is_query("with a as (delete from t returning *) select * from a"));
        assert!(!is_query("update t set x=1"));
        assert!(!is_query("selection"));
    }

    #[test]
    fn xlsx_builds() {
        let rows = vec![
            vec![Value::Int(1), Value::Text("a".into()), Value::Float(1.5), Value::Null, Value::Int(i64::MAX)],
            vec![Value::Int(2), Value::Bytes("AAE=".into()), Value::Bool(true), Value::Null, Value::Int(3)],
        ];
        let b = xlsx_bytes(&cols(&["id", "t", "f", "n", "big"]), &rows).unwrap();
        assert_eq!(&b[..2], b"PK");
        assert!(xlsx_bytes(&cols(&["a"]), &[vec![Value::Text("x".repeat(40_000))]]).is_err());
    }

    #[test]
    fn writes_every_format() {
        let dir = std::env::temp_dir().join("dbviwear-export-test");
        std::fs::create_dir_all(&dir).unwrap();
        let c = cols(&["id", "nome", "valor"]);
        let rows = vec![
            vec![Value::Int(1), Value::Text("año".into()), Value::Float(2.5)],
            vec![Value::Int(2), Value::Null, Value::Int(9_007_199_254_740_993)],
        ];
        for (f, ext) in [(Format::Csv, "csv"), (Format::Json, "json"), (Format::Sql, "sql"), (Format::Markdown, "md"), (Format::Xlsx, "xlsx")] {
            let p = dir.join(format!("t.{ext}"));
            write_export(p.to_str().unwrap(), f, "LIB.ARQ", DriverKind::Db2i, &c, &rows).unwrap();
            let b = std::fs::read(&p).unwrap();
            match f {
                Format::Csv => assert!(b.starts_with("\u{feff}id,nome,valor\n1,año,2.5\n".as_bytes())),
                Format::Xlsx => assert_eq!(&b[..2], b"PK"),
                Format::Sql => assert!(String::from_utf8(b).unwrap().starts_with("INSERT INTO LIB.ARQ (\"id\"")),
                _ => assert!(!b.is_empty()),
            }
        }
    }
}
