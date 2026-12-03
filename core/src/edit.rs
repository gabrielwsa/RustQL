//! Edição de dados no grid: gera UPDATE/INSERT/DELETE com literais
//! escapados por dialeto e define como aplicar (transação ou não).

use serde::{Deserialize, Serialize};

use crate::driver::Session;
use crate::model::{DriverKind, Value};
use crate::{Error, Result};

/// Tabela editada, já resolvida (schema real e nome como no catálogo).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditTable {
    pub schema: Option<String>,
    pub name: String,
}

/// Expressões permitidas como valor novo (lista fechada: a UI nunca manda SQL livre).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SqlExpr {
    CurrentTimestamp,
    CurrentDate,
    CurrentTime,
}

/// Valor especial: DEFAULT da coluna ou uma expressão da lista.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", content = "v", rename_all = "lowercase")]
pub enum Special {
    Default,
    Expr(SqlExpr),
}

/// Valor novo de uma célula: literal tipado (inclui NULL), DEFAULT ou expressão.
/// JSON: `{"t":"int","v":1}`, `{"t":"null"}`, `{"t":"default"}`, `{"t":"expr","v":"current_date"}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum CellValue {
    Value(Value),
    Special(Special),
}

impl From<Value> for CellValue {
    fn from(v: Value) -> Self {
        CellValue::Value(v)
    }
}

impl CellValue {
    pub const DEFAULT: CellValue = CellValue::Special(Special::Default);
    pub fn expr(e: SqlExpr) -> Self {
        CellValue::Special(Special::Expr(e))
    }
    fn is_default(&self) -> bool {
        matches!(self, CellValue::Special(Special::Default))
    }
}

/// Uma linha alterada. `key` traz os valores ORIGINAIS da chave.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum RowChange {
    Update { key: Vec<(String, Value)>, set: Vec<(String, CellValue)> },
    Insert { values: Vec<(String, CellValue)> },
    Delete { key: Vec<(String, Value)> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditRequest {
    pub dialect: DriverKind,
    pub table: EditTable,
    /// Db2 for i com naming=system: `LIB/ARQ`
    #[serde(default)]
    pub system_naming: bool,
    pub changes: Vec<RowChange>,
}

/// Instrução pronta; `expect_one` = UPDATE/DELETE que deve afetar 1 linha.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditStatement {
    pub sql: String,
    pub expect_one: bool,
}

/// Dialetos com edição suportada.
pub fn supported(d: DriverKind) -> bool {
    matches!(d, DriverKind::Postgres | DriverKind::MySql | DriverKind::MariaDb | DriverKind::Sqlite | DriverKind::Db2i)
}

fn is_mysql(d: DriverKind) -> bool {
    matches!(d, DriverKind::MySql | DriverKind::MariaDb)
}

/// Identificador entre aspas; no IBM i nomes simples maiúsculos vão sem aspas.
pub fn ident(d: DriverKind, name: &str) -> String {
    if is_mysql(d) {
        return format!("`{}`", name.replace('`', "``"));
    }
    if d == DriverKind::Db2i {
        let mut ch = name.chars();
        let simple = ch.next().is_some_and(|c| c.is_ascii_uppercase() || "#@$".contains(c))
            && ch.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || "_#@$".contains(c));
        if simple {
            return name.to_string();
        }
    }
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Nome qualificado da tabela.
pub fn table_ref(d: DriverKind, t: &EditTable, system_naming: bool) -> String {
    match t.schema.as_deref().filter(|s| !s.is_empty()) {
        Some(s) => {
            let sep = if d == DriverKind::Db2i && system_naming { "/" } else { "." };
            format!("{}{sep}{}", ident(d, s), ident(d, &t.name))
        }
        None => ident(d, &t.name),
    }
}

/// Literal SQL do valor no dialeto.
pub fn literal(d: DriverKind, v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => match d {
            DriverKind::Db2i | DriverKind::Db2 | DriverKind::MsSql | DriverKind::Oracle => (if *b { "1" } else { "0" }).into(),
            _ => (if *b { "TRUE" } else { "FALSE" }).into(),
        },
        Value::Int(i) => i.to_string(),
        Value::Float(f) if f.is_finite() => f.to_string(),
        Value::Float(f) => format!("'{f}'"),
        Value::Text(s) => {
            let mut e = s.replace('\'', "''");
            if is_mysql(d) {
                // no MySQL a barra invertida escapa dentro de strings
                e = e.replace('\\', "\\\\");
            }
            format!("'{e}'")
        }
        Value::Bytes(b) => {
            let h = b64_to_hex(b);
            match d {
                DriverKind::Postgres => format!("'\\x{h}'::bytea"),
                DriverKind::Db2i | DriverKind::Db2 => format!("BX'{}'", h.to_ascii_uppercase()),
                DriverKind::MsSql => format!("0x{h}"),
                _ => format!("X'{h}'"),
            }
        }
    }
}

/// Expressão no dialeto.
pub fn expr_sql(d: DriverKind, e: SqlExpr) -> &'static str {
    match (d, e) {
        (DriverKind::Db2i | DriverKind::Db2, SqlExpr::CurrentTimestamp) => "CURRENT TIMESTAMP",
        (DriverKind::Db2i | DriverKind::Db2, SqlExpr::CurrentDate) => "CURRENT DATE",
        (DriverKind::Db2i | DriverKind::Db2, SqlExpr::CurrentTime) => "CURRENT TIME",
        (DriverKind::MsSql, SqlExpr::CurrentTimestamp) => "SYSDATETIME()",
        (DriverKind::MsSql, SqlExpr::CurrentDate) => "CAST(GETDATE() AS DATE)",
        (DriverKind::MsSql, SqlExpr::CurrentTime) => "CAST(GETDATE() AS TIME)",
        (_, SqlExpr::CurrentTimestamp) => "CURRENT_TIMESTAMP",
        (_, SqlExpr::CurrentDate) => "CURRENT_DATE",
        (_, SqlExpr::CurrentTime) => "CURRENT_TIME",
    }
}

/// SQL do valor novo: literal, DEFAULT ou expressão.
pub fn cell_sql(d: DriverKind, v: &CellValue) -> String {
    match v {
        CellValue::Value(v) => literal(d, v),
        CellValue::Special(Special::Default) => "DEFAULT".into(),
        CellValue::Special(Special::Expr(e)) => expr_sql(d, *e).into(),
    }
}

/// base64 -> hex minúsculo (caracteres inválidos são ignorados)
fn b64_to_hex(b64: &str) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in b64.bytes() {
        let Some(v) = A.iter().position(|&x| x == c) else { continue };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push_str(&format!("{:02x}", (acc >> bits) & 0xff));
        }
    }
    out
}

fn where_clause(d: DriverKind, key: &[(String, Value)]) -> String {
    key.iter()
        .map(|(c, v)| match v {
            Value::Null => format!("{} IS NULL", ident(d, c)),
            _ => format!("{} = {}", ident(d, c), literal(d, v)),
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// Instruções na ordem DELETE, UPDATE, INSERT (excluir antes libera chaves únicas).
pub fn statements(req: &EditRequest) -> Result<Vec<EditStatement>> {
    let d = req.dialect;
    if !supported(d) {
        return Err(Error::Database(format!("edição de dados não suportada para {}", d.label())));
    }
    let t = table_ref(d, &req.table, req.system_naming);
    let need_key = |k: &[(String, Value)]| {
        if k.is_empty() { Err(Error::Database("linha sem chave primária".into())) } else { Ok(()) }
    };
    let (mut del, mut upd, mut ins) = (Vec::new(), Vec::new(), Vec::new());
    for ch in &req.changes {
        match ch {
            RowChange::Delete { key } => {
                need_key(key)?;
                del.push(EditStatement { sql: format!("DELETE FROM {t} WHERE {}", where_clause(d, key)), expect_one: true });
            }
            RowChange::Update { key, set } => {
                need_key(key)?;
                if set.is_empty() {
                    continue;
                }
                if d == DriverKind::Sqlite && set.iter().any(|(_, v)| v.is_default()) {
                    return Err(Error::Database("SQLite não aceita DEFAULT em UPDATE".into()));
                }
                let s = set.iter().map(|(c, v)| format!("{} = {}", ident(d, c), cell_sql(d, v))).collect::<Vec<_>>().join(", ");
                upd.push(EditStatement { sql: format!("UPDATE {t} SET {s} WHERE {}", where_clause(d, key)), expect_one: true });
            }
            // SQLite não aceita DEFAULT em VALUES: a coluna sai do INSERT
            RowChange::Insert { values } if d == DriverKind::Sqlite && values.iter().any(|(_, v)| v.is_default()) => {
                let values: Vec<_> = values.iter().filter(|(_, v)| !v.is_default()).cloned().collect();
                let one = EditRequest { dialect: d, table: req.table.clone(), system_naming: req.system_naming, changes: vec![RowChange::Insert { values }] };
                ins.extend(statements(&one)?);
            }
            RowChange::Insert { values } if values.is_empty() => {
                let sql = match d {
                    DriverKind::MySql | DriverKind::MariaDb => format!("INSERT INTO {t} () VALUES ()"),
                    DriverKind::Db2i => return Err(Error::Database("linha nova sem nenhum valor".into())),
                    _ => format!("INSERT INTO {t} DEFAULT VALUES"),
                };
                ins.push(EditStatement { sql, expect_one: false });
            }
            RowChange::Insert { values } => {
                let cols = values.iter().map(|(c, _)| ident(d, c)).collect::<Vec<_>>().join(", ");
                let vals = values.iter().map(|(_, v)| cell_sql(d, v)).collect::<Vec<_>>().join(", ");
                ins.push(EditStatement { sql: format!("INSERT INTO {t} ({cols}) VALUES ({vals})"), expect_one: false });
            }
        }
    }
    del.extend(upd);
    del.extend(ins);
    Ok(del)
}

/// Script para mostrar/copiar.
pub fn script(stmts: &[EditStatement]) -> String {
    stmts.iter().map(|s| format!("{};\n", s.sql)).collect()
}

/// Comandos de transação; `None` = sem transação (Db2 for i roda com
/// autocommit e controle de compromisso *NONE).
pub fn transaction(d: DriverKind) -> Option<(&'static str, &'static str, &'static str)> {
    match d {
        DriverKind::Postgres | DriverKind::Sqlite => Some(("BEGIN", "COMMIT", "ROLLBACK")),
        DriverKind::MySql | DriverKind::MariaDb => Some(("START TRANSACTION", "COMMIT", "ROLLBACK")),
        _ => None,
    }
}

/// Confere as linhas afetadas de uma instrução.
pub fn check_affected(st: &EditStatement, affected: Option<u64>) -> Result<()> {
    if !st.expect_one || affected == Some(1) {
        return Ok(());
    }
    let n = affected.map(|n| n.to_string()).unwrap_or_else(|| "?".into());
    Err(Error::Database(format!("a instrução afetou {n} linhas (esperado 1): {}", st.sql)))
}

/// Resultado de `apply`.
#[derive(Debug, Clone, Serialize)]
pub struct ApplyReport {
    pub applied: usize,
    pub transactional: bool,
}

/// Roda tudo numa transação: SQL (BEGIN/COMMIT) ou a do driver (Db2 for i, pelo
/// protocolo). Qualquer erro ou contagem diferente de 1 desfaz tudo.
/// `no_tx`: o usuário aceitou gravar sem transação (tabela sem journal no IBM i).
pub async fn apply(s: &mut dyn Session, d: DriverKind, stmts: &[EditStatement], no_tx: bool) -> Result<ApplyReport> {
    let sql_tx = if no_tx { None } else { transaction(d) };
    let driver_tx = !no_tx && sql_tx.is_none() && s.tx_begin().await?;
    if let Some((begin, _, _)) = sql_tx {
        s.execute(begin, None).await?;
    }
    if sql_tx.is_none() && !driver_tx {
        // sem transação: para no primeiro erro e diz quantas já foram gravadas
        for (i, st) in stmts.iter().enumerate() {
            let r = s.execute(&st.sql, None).await.and_then(|r| check_affected(st, r.affected));
            if let Err(e) = r {
                return Err(Error::Database(format!(
                    "parou na instrução {} de {}; {} já gravadas (sem transação): {e}",
                    i + 1,
                    stmts.len(),
                    i
                )));
            }
        }
        return Ok(ApplyReport { applied: stmts.len(), transactional: false });
    }
    let mut failed = None;
    for (i, st) in stmts.iter().enumerate() {
        if let Err(e) = s.execute(&st.sql, None).await.and_then(|r| check_affected(st, r.affected)) {
            failed = Some(format!("instrução {} de {}: {e}", i + 1, stmts.len()));
            break;
        }
    }
    match (failed, sql_tx) {
        (None, Some((_, commit, rollback))) => {
            if let Err(e) = s.execute(commit, None).await {
                s.execute(rollback, None).await.ok();
                return Err(e);
            }
        }
        (None, None) => s.tx_end(true).await?,
        (Some(msg), Some((_, _, rollback))) => {
            let note = if s.execute(rollback, None).await.is_ok() { "nada foi gravado" } else { "ROLLBACK falhou" };
            return Err(Error::Database(format!("{msg} ({note})")));
        }
        (Some(msg), None) => {
            let note = if s.tx_end(false).await.is_ok() { "nada foi gravado" } else { "ROLLBACK falhou" };
            return Err(Error::Database(format!("{msg} ({note})")));
        }
    }
    Ok(ApplyReport { applied: stmts.len(), transactional: true })
}

#[cfg(test)]
mod tests {
    use super::*;

    // serve para chave (Value) e para valor novo (CellValue)
    fn kv<V: From<Value>>(c: &str, v: Value) -> (String, V) {
        (c.to_string(), v.into())
    }

    fn sp(c: &str, v: CellValue) -> (String, CellValue) {
        (c.to_string(), v)
    }

    fn req(d: DriverKind, schema: Option<&str>, changes: Vec<RowChange>) -> EditRequest {
        EditRequest { dialect: d, table: EditTable { schema: schema.map(Into::into), name: "t".into() }, system_naming: false, changes }
    }

    #[test]
    fn postgres_update_insert_delete() {
        let r = req(DriverKind::Postgres, Some("public"), vec![
            RowChange::Insert { values: vec![kv("id", Value::Int(3)), kv("nome", Value::Text("o'k".into()))] },
            RowChange::Update { key: vec![kv("id", Value::Int(1))], set: vec![kv("nome", Value::Null), kv("ok", Value::Bool(true))] },
            RowChange::Delete { key: vec![kv("id", Value::Int(2))] },
        ]);
        let s = statements(&r).unwrap();
        assert_eq!(s.iter().map(|x| x.sql.as_str()).collect::<Vec<_>>(), [
            r#"DELETE FROM "public"."t" WHERE "id" = 2"#,
            r#"UPDATE "public"."t" SET "nome" = NULL, "ok" = TRUE WHERE "id" = 1"#,
            r#"INSERT INTO "public"."t" ("id", "nome") VALUES (3, 'o''k')"#,
        ]);
        assert_eq!(s.iter().map(|x| x.expect_one).collect::<Vec<_>>(), [true, true, false]);
        assert!(script(&s).ends_with("'o''k');\n"));
    }

    #[test]
    fn mysql_escapes_backslash_and_backticks() {
        let r = req(DriverKind::MariaDb, Some("app"), vec![RowChange::Update {
            key: vec![kv("a`b", Value::Text("x\\y".into()))],
            set: vec![kv("v", Value::Text("c:\\d'e".into()))],
        }]);
        assert_eq!(statements(&r).unwrap()[0].sql, r"UPDATE `app`.`t` SET `v` = 'c:\\d''e' WHERE `a``b` = 'x\\y'");
    }

    #[test]
    fn null_key_uses_is_null_and_bytes_per_dialect() {
        let key = vec![kv("id", Value::Int(1)), kv("k2", Value::Null)];
        let set = vec![kv("b", Value::Bytes("AP8=".into()))];
        let sql = |d| statements(&req(d, None, vec![RowChange::Update { key: key.clone(), set: set.clone() }])).unwrap()[0].sql.clone();
        assert_eq!(sql(DriverKind::Sqlite), r#"UPDATE "t" SET "b" = X'00ff' WHERE "id" = 1 AND "k2" IS NULL"#);
        assert_eq!(sql(DriverKind::Postgres), r#"UPDATE "t" SET "b" = '\x00ff'::bytea WHERE "id" = 1 AND "k2" IS NULL"#);
        assert_eq!(sql(DriverKind::MySql), "UPDATE `t` SET `b` = X'00ff' WHERE `id` = 1 AND `k2` IS NULL");
        assert_eq!(sql(DriverKind::Db2i), r#"UPDATE "t" SET "b" = BX'00FF' WHERE "id" = 1 AND "k2" IS NULL"#);
    }

    #[test]
    fn db2i_naming_and_plain_uppercase_names() {
        let mut r = req(DriverKind::Db2i, Some("MYLIB"), vec![RowChange::Delete { key: vec![kv("CODIGO", Value::Text("A".into())), kv("Mixed", Value::Bool(false))] }]);
        r.table.name = "CLIENTES".into();
        assert_eq!(statements(&r).unwrap()[0].sql, r#"DELETE FROM MYLIB.CLIENTES WHERE CODIGO = 'A' AND "Mixed" = 0"#);
        r.system_naming = true;
        assert_eq!(statements(&r).unwrap()[0].sql, r#"DELETE FROM MYLIB/CLIENTES WHERE CODIGO = 'A' AND "Mixed" = 0"#);
    }

    #[test]
    fn floats_empty_insert_and_errors() {
        assert_eq!(literal(DriverKind::Postgres, &Value::Float(3.25)), "3.25");
        assert_eq!(literal(DriverKind::Postgres, &Value::Float(f64::NAN)), "'NaN'");
        let ins = |d| statements(&req(d, None, vec![RowChange::Insert { values: vec![] }]));
        assert_eq!(ins(DriverKind::Postgres).unwrap()[0].sql, r#"INSERT INTO "t" DEFAULT VALUES"#);
        assert_eq!(ins(DriverKind::MySql).unwrap()[0].sql, "INSERT INTO `t` () VALUES ()");
        assert!(ins(DriverKind::Db2i).is_err());
        assert!(statements(&req(DriverKind::Oracle, None, vec![])).is_err());
        assert!(statements(&req(DriverKind::Sqlite, None, vec![RowChange::Delete { key: vec![] }])).is_err());
        // UPDATE sem colunas não gera nada
        let r = req(DriverKind::Sqlite, None, vec![RowChange::Update { key: vec![kv("id", Value::Int(1))], set: vec![] }]);
        assert!(statements(&r).unwrap().is_empty());
    }

    #[test]
    fn affected_check_and_transactions() {
        let st = EditStatement { sql: "UPDATE t SET a = 1 WHERE id = 1".into(), expect_one: true };
        assert!(check_affected(&st, Some(1)).is_ok());
        assert!(check_affected(&st, Some(0)).unwrap_err().to_string().contains("afetou 0"));
        assert!(check_affected(&st, Some(2)).is_err());
        assert!(check_affected(&EditStatement { expect_one: false, ..st }, Some(5)).is_ok());
        assert_eq!(transaction(DriverKind::MariaDb).unwrap().0, "START TRANSACTION");
        assert!(transaction(DriverKind::Db2i).is_none());
    }

    #[test]
    fn request_json_shape() {
        let j = r#"{"dialect":"postgres","table":{"schema":"public","name":"t"},
            "changes":[{"op":"update","key":[["id",{"t":"int","v":1}]],"set":[["n",{"t":"null"}]]}]}"#;
        let r: EditRequest = serde_json::from_str(j).unwrap();
        assert_eq!(statements(&r).unwrap()[0].sql, r#"UPDATE "public"."t" SET "n" = NULL WHERE "id" = 1"#);
    }

    #[test]
    fn default_and_expressions_per_dialect() {
        let ts = CellValue::expr(SqlExpr::CurrentTimestamp);
        let upd = |d| {
            let r = req(d, None, vec![RowChange::Update {
                key: vec![kv("ID", Value::Int(1))],
                set: vec![sp("A", CellValue::DEFAULT), sp("B", ts.clone()), sp("C", CellValue::expr(SqlExpr::CurrentDate)), sp("D", CellValue::expr(SqlExpr::CurrentTime)), kv("E", Value::Null)],
            }]);
            statements(&r).map(|s| s[0].sql.clone())
        };
        assert_eq!(upd(DriverKind::Postgres).unwrap(), r#"UPDATE "t" SET "A" = DEFAULT, "B" = CURRENT_TIMESTAMP, "C" = CURRENT_DATE, "D" = CURRENT_TIME, "E" = NULL WHERE "ID" = 1"#);
        assert_eq!(upd(DriverKind::MySql).unwrap(), "UPDATE `t` SET `A` = DEFAULT, `B` = CURRENT_TIMESTAMP, `C` = CURRENT_DATE, `D` = CURRENT_TIME, `E` = NULL WHERE `ID` = 1");
        assert_eq!(upd(DriverKind::MariaDb).unwrap(), upd(DriverKind::MySql).unwrap());
        assert_eq!(upd(DriverKind::Db2i).unwrap(), r#"UPDATE "t" SET A = DEFAULT, B = CURRENT TIMESTAMP, C = CURRENT DATE, D = CURRENT TIME, E = NULL WHERE ID = 1"#);
        // SQLite não tem DEFAULT em UPDATE
        assert!(upd(DriverKind::Sqlite).unwrap_err().to_string().contains("DEFAULT"));
        let r = req(DriverKind::Sqlite, None, vec![RowChange::Update { key: vec![kv("id", Value::Int(1))], set: vec![sp("b", ts.clone())] }]);
        assert_eq!(statements(&r).unwrap()[0].sql, r#"UPDATE "t" SET "b" = CURRENT_TIMESTAMP WHERE "id" = 1"#);
        // MSSQL: só a renderização (edição ainda não suportada)
        assert_eq!(cell_sql(DriverKind::MsSql, &ts), "SYSDATETIME()");
        assert_eq!(cell_sql(DriverKind::MsSql, &CellValue::expr(SqlExpr::CurrentDate)), "CAST(GETDATE() AS DATE)");
        assert_eq!(cell_sql(DriverKind::MsSql, &CellValue::expr(SqlExpr::CurrentTime)), "CAST(GETDATE() AS TIME)");
        assert_eq!(cell_sql(DriverKind::MsSql, &CellValue::DEFAULT), "DEFAULT");
    }

    #[test]
    fn insert_with_default() {
        let ins = |d, values: Vec<(String, CellValue)>| statements(&req(d, None, vec![RowChange::Insert { values }])).unwrap()[0].sql.clone();
        let v = || vec![kv("id", Value::Int(5)), sp("criado", CellValue::DEFAULT), sp("hora", CellValue::expr(SqlExpr::CurrentTimestamp))];
        assert_eq!(ins(DriverKind::Postgres, v()), r#"INSERT INTO "t" ("id", "criado", "hora") VALUES (5, DEFAULT, CURRENT_TIMESTAMP)"#);
        assert_eq!(ins(DriverKind::MySql, v()), "INSERT INTO `t` (`id`, `criado`, `hora`) VALUES (5, DEFAULT, CURRENT_TIMESTAMP)");
        assert_eq!(ins(DriverKind::MariaDb, v()), ins(DriverKind::MySql, v()));
        assert_eq!(ins(DriverKind::Db2i, v()), r#"INSERT INTO "t" ("id", "criado", "hora") VALUES (5, DEFAULT, CURRENT TIMESTAMP)"#);
        // SQLite: coluna DEFAULT sai do INSERT; só DEFAULT vira DEFAULT VALUES
        assert_eq!(ins(DriverKind::Sqlite, v()), r#"INSERT INTO "t" ("id", "hora") VALUES (5, CURRENT_TIMESTAMP)"#);
        assert_eq!(ins(DriverKind::Sqlite, vec![sp("criado", CellValue::DEFAULT)]), r#"INSERT INTO "t" DEFAULT VALUES"#);
        assert_eq!(ins(DriverKind::Postgres, vec![sp("criado", CellValue::DEFAULT)]), r#"INSERT INTO "t" ("criado") VALUES (DEFAULT)"#);
    }

    #[test]
    fn cell_value_json() {
        let j = r#"{"dialect":"db2i","table":{"schema":"LIB","name":"T"},
            "changes":[{"op":"update","key":[["ID",{"t":"int","v":1}]],
              "set":[["A",{"t":"default"}],["B",{"t":"expr","v":"current_date"}],["C",{"t":"text","v":"x"}],["D",{"t":"null"}]]},
              {"op":"insert","values":[["E",{"t":"expr","v":"current_timestamp"}]]}]}"#;
        let r: EditRequest = serde_json::from_str(j).unwrap();
        let s = statements(&r).unwrap();
        assert_eq!(s[0].sql, "UPDATE LIB.T SET A = DEFAULT, B = CURRENT DATE, C = 'x', D = NULL WHERE ID = 1");
        assert_eq!(s[1].sql, "INSERT INTO LIB.T (E) VALUES (CURRENT TIMESTAMP)");
        // expressão fora da lista é recusada
        assert!(serde_json::from_str::<CellValue>(r#"{"t":"expr","v":"drop table x"}"#).is_err());
        assert!(serde_json::from_str::<CellValue>(r#"{"t":"sql","v":"1"}"#).is_err());
        assert_eq!(serde_json::to_string(&CellValue::expr(SqlExpr::CurrentTime)).unwrap(), r#"{"t":"expr","v":"current_time"}"#);
    }
}
