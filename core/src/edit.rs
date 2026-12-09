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

/// Número real como literal: notação comum na faixa usual e científica fora dela
/// (`1e308` em vez de 309 dígitos, que o MySQL leria como DECIMAL). Só valores finitos.
pub fn float_sql(f: f64) -> String {
    let a = f.abs();
    if a == 0.0 || (1e-5..1e16).contains(&a) {
        f.to_string()
    } else {
        format!("{f:e}")
    }
}

/// NaN/±infinito no dialeto, ou o motivo de não caber.
/// PG: `'NaN'::float8`; SQLite: `9e999` (infinito; NaN vira NULL lá, então recusa);
/// MySQL, SQL Server, Db2: o tipo não guarda esses valores.
pub fn non_finite_sql(d: DriverKind, f: f64) -> Result<String> {
    let name = if f.is_nan() { "NaN" } else if f > 0.0 { "Infinity" } else { "-Infinity" };
    match d {
        DriverKind::Postgres => Ok(format!("'{name}'::float8")),
        DriverKind::Sqlite if !f.is_nan() => Ok((if f > 0.0 { "9e999" } else { "-9e999" }).into()),
        _ => Err(Error::Database(format!("{} não guarda o valor {name} em colunas numéricas", d.label()))),
    }
}

/// O valor cabe no dialeto? (hoje só NaN/±infinito podem não caber)
pub fn check_value(d: DriverKind, v: &Value) -> Result<()> {
    match v {
        Value::Float(f) if !f.is_finite() => non_finite_sql(d, *f).map(|_| ()),
        _ => Ok(()),
    }
}

/// Literal SQL do valor no dialeto. NaN/±infinito sem representação no dialeto
/// saem como texto: confira antes com [`check_value`] (`statements` já confere).
pub fn literal(d: DriverKind, v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => match d {
            DriverKind::Db2i | DriverKind::Db2 | DriverKind::MsSql | DriverKind::Oracle => (if *b { "1" } else { "0" }).into(),
            _ => (if *b { "TRUE" } else { "FALSE" }).into(),
        },
        Value::Int(i) => i.to_string(),
        Value::Float(f) if f.is_finite() => float_sql(*f),
        Value::Float(f) => non_finite_sql(d, *f).unwrap_or_else(|_| format!("'{f}'")),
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
    // NaN/±infinito que o banco não guarda: erro claro antes de gerar qualquer SQL
    for ch in &req.changes {
        let (keys, cells): (&[(String, Value)], &[(String, CellValue)]) = match ch {
            RowChange::Update { key, set } => (key, set),
            RowChange::Insert { values } => (&[], values),
            RowChange::Delete { key } => (key, &[]),
        };
        let vals = keys.iter().map(|(c, v)| (c, v)).chain(cells.iter().filter_map(|(c, v)| match v {
            CellValue::Value(v) => Some((c, v)),
            CellValue::Special(_) => None,
        }));
        for (c, v) in vals {
            check_value(d, v).map_err(|e| Error::Database(format!("coluna {c}: {e}")))?;
        }
    }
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

/// Encerra a transação que o USUÁRIO abriu no editor (fechar a última aba da conexão
/// ou desconectar com transação aberta): COMMIT (`true`) ou ROLLBACK. No SQL Server
/// `BEGIN TRAN` aninhado soma em @@TRANCOUNT e um COMMIT só desce um nível, então
/// confirma até zerar. `None`: o banco não tem transação do usuário a encerrar.
pub fn end_user_tx(d: DriverKind, commit: bool) -> Option<&'static str> {
    match (d, commit) {
        (DriverKind::MsSql, true) => Some("WHILE @@TRANCOUNT > 0 COMMIT TRANSACTION"),
        (DriverKind::MsSql, false) => Some("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION"),
        (DriverKind::Postgres | DriverKind::Sqlite | DriverKind::MySql | DriverKind::MariaDb, true) => Some("COMMIT"),
        (DriverKind::Postgres | DriverKind::Sqlite | DriverKind::MySql | DriverKind::MariaDb, false) => Some("ROLLBACK"),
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
    /// havia transação aberta pelo usuário na sessão (BEGIN no editor): a gravação
    /// rodou num SAVEPOINT e NÃO foi confirmada; fica pendente do COMMIT do usuário
    pub in_user_tx: bool,
}

/// Nome do SAVEPOINT das gravações do grid: improvável num script do usuário (um
/// SAVEPOINT dele com o mesmo nome seria substituído e o ROLLBACK TO dele falharia).
/// Até 32 caracteres (limite do SAVE TRANSACTION do SQL Server).
pub const GRID_SAVEPOINT: &str = "rustql_grid_sp_7c41e9";

/// SAVEPOINT para gravar dentro da transação do usuário: (criar, desfazer até ele, liberar).
/// SQL Server não libera savepoint (some no COMMIT/ROLLBACK da transação).
pub fn savepoint(d: DriverKind) -> Option<(&'static str, &'static str, Option<&'static str>)> {
    match d {
        DriverKind::Postgres | DriverKind::MySql | DriverKind::MariaDb | DriverKind::Sqlite => Some((
            "SAVEPOINT rustql_grid_sp_7c41e9",
            "ROLLBACK TO SAVEPOINT rustql_grid_sp_7c41e9",
            Some("RELEASE SAVEPOINT rustql_grid_sp_7c41e9"),
        )),
        DriverKind::MsSql => Some(("SAVE TRANSACTION rustql_grid_sp_7c41e9", "ROLLBACK TRANSACTION rustql_grid_sp_7c41e9", None)),
        DriverKind::Db2i | DriverKind::Db2 => Some((
            "SAVEPOINT rustql_grid_sp_7c41e9 ON ROLLBACK RETAIN CURSORS",
            "ROLLBACK TO SAVEPOINT rustql_grid_sp_7c41e9",
            Some("RELEASE SAVEPOINT rustql_grid_sp_7c41e9"),
        )),
        _ => None,
    }
}

/// Como uma gravação (grid, cópia de tabela) protege o que faz.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxMode {
    /// BEGIN / COMMIT / ROLLBACK em SQL (de [`transaction`])
    Sql(&'static str, &'static str, &'static str),
    /// o usuário já tem transação aberta na sessão (editor e grid dividem a sessão):
    /// SAVEPOINT, sem COMMIT nem ROLLBACK da transação dele (de [`savepoint`])
    Savepoint(&'static str, &'static str, Option<&'static str>),
    /// `Session::tx_begin/tx_end` (Db2 for i, pelo protocolo)
    Driver,
    /// sem transação (o usuário aceitou: tabela sem journal no IBM i)
    None,
}

impl TxMode {
    pub fn transactional(self) -> bool {
        self != TxMode::None
    }
    pub fn in_user_tx(self) -> bool {
        matches!(self, TxMode::Savepoint(..))
    }
}

/// Abre a proteção da gravação. Antes de qualquer BEGIN pergunta ao driver se o
/// usuário já tem transação aberta: no PG um ROLLBACK nosso desfaria o trabalho dele
/// e no MySQL o START TRANSACTION faria COMMIT implícito dele. `None` do driver
/// (não sabe): no MySQL/MariaDB testa com o próprio SAVEPOINT (ver [`mysql_probe`]);
/// nos demais (Db2 for i) mantém o caminho de sempre.
pub async fn tx_open(s: &mut dyn Session, d: DriverKind, no_tx: bool) -> Result<TxMode> {
    if no_tx {
        return Ok(TxMode::None);
    }
    let in_tx = s.in_transaction().await?;
    if in_tx.is_none()
        && is_mysql(d)
        && let Some(m) = mysql_probe(s, d).await?
    {
        return Ok(m);
    }
    if in_tx == Some(true) {
        let Some((begin, rollback, release)) = savepoint(d) else {
            return Err(Error::Database(
                "há uma transação aberta nesta conexão e este banco não tem SAVEPOINT: faça COMMIT ou ROLLBACK no editor antes de gravar".into(),
            ));
        };
        s.execute(begin, None).await?;
        return Ok(TxMode::Savepoint(begin, rollback, release));
    }
    if let Some((begin, commit, rollback)) = transaction(d) {
        s.execute(begin, None).await?;
        return Ok(TxMode::Sql(begin, commit, rollback));
    }
    Ok(if s.tx_begin().await? { TxMode::Driver } else { TxMode::None })
}

/// O usuário tem transação aberta nesta sessão (BEGIN no editor)? Como [`tx_open`]:
/// pergunta ao driver e, no MySQL/MariaDB que não sabe dizer, testa com o SAVEPOINT
/// (que é liberado). `false` também quando ninguém sabe dizer (Db2 for i).
pub async fn user_tx_open(s: &mut dyn Session, d: DriverKind) -> Result<bool> {
    match s.in_transaction().await? {
        Some(b) => Ok(b),
        None if is_mysql(d) => match mysql_probe(s, d).await? {
            Some(TxMode::Savepoint(_, _, Some(release))) => {
                s.execute(release, None).await.ok();
                Ok(true)
            }
            Some(_) => Ok(true),
            None => Ok(false),
        },
        None => Ok(false),
    }
}

/// MySQL sem como saber se há transação (usuário sem acesso ao performance_schema e
/// sem PROCESS): cria o SAVEPOINT da gravação e volta até ele. Dentro de uma transação
/// (ou com autocommit=0) o ROLLBACK TO funciona e o SAVEPOINT continua valendo: a
/// gravação segue nele, sem START TRANSACTION (que faria COMMIT implícito do usuário).
/// Fora de transação o SAVEPOINT some com o autocommit e o ROLLBACK TO dá erro 1305:
/// `None`, e o caminho normal (START TRANSACTION) é seguro.
async fn mysql_probe(s: &mut dyn Session, d: DriverKind) -> Result<Option<TxMode>> {
    let Some((begin, rollback, release)) = savepoint(d) else { return Ok(None) };
    s.execute(begin, None).await?;
    match s.execute(rollback, None).await {
        Ok(_) => Ok(Some(TxMode::Savepoint(begin, rollback, release))),
        Err(e) if e.is_connection_lost() => Err(e),
        Err(_) => Ok(None),
    }
}

/// Fecha a proteção: `ok` confirma (COMMIT, ou só libera o SAVEPOINT), senão desfaz
/// (ROLLBACK, ou ROLLBACK TO SAVEPOINT: o que o usuário fez antes continua pendente).
pub async fn tx_close(s: &mut dyn Session, m: TxMode, ok: bool) -> Result<()> {
    match (m, ok) {
        (TxMode::Sql(_, commit, rollback), true) => {
            if let Err(e) = s.execute(commit, None).await {
                s.execute(rollback, None).await.ok();
                return Err(e);
            }
        }
        (TxMode::Sql(_, _, rollback), false) => {
            s.execute(rollback, None).await?;
        }
        (TxMode::Savepoint(_, _, release), true) => {
            if let Some(rel) = release {
                s.execute(rel, None).await?;
            }
        }
        (TxMode::Savepoint(_, rollback, release), false) => {
            s.execute(rollback, None).await?;
            if let Some(rel) = release {
                s.execute(rel, None).await.ok();
            }
        }
        (TxMode::Driver, ok) => s.tx_end(ok).await?,
        (TxMode::None, _) => {}
    }
    Ok(())
}

/// Texto do "desfeito" conforme o modo (a GUI procura "nada foi gravado").
pub fn undone_note(m: TxMode, rollback_ok: bool) -> &'static str {
    match (rollback_ok, m.in_user_tx()) {
        (true, false) => "nada foi gravado",
        (true, true) => "nada foi gravado; a transação aberta no editor continua pendente",
        (false, _) => "ROLLBACK falhou",
    }
}

/// Roda tudo numa transação: SQL (BEGIN/COMMIT), SAVEPOINT dentro da transação
/// que o usuário abriu no editor (sem COMMIT), ou a do driver (Db2 for i, pelo
/// protocolo). Qualquer erro ou contagem diferente de 1 desfaz tudo.
/// `no_tx`: o usuário aceitou gravar sem transação (tabela sem journal no IBM i).
pub async fn apply(s: &mut dyn Session, d: DriverKind, stmts: &[EditStatement], no_tx: bool) -> Result<ApplyReport> {
    let mode = tx_open(s, d, no_tx).await?;
    if mode == TxMode::None {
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
        return Ok(ApplyReport { applied: stmts.len(), transactional: false, in_user_tx: false });
    }
    let mut failed = None;
    for (i, st) in stmts.iter().enumerate() {
        if let Err(e) = s.execute(&st.sql, None).await.and_then(|r| check_affected(st, r.affected)) {
            failed = Some(format!("instrução {} de {}: {e}", i + 1, stmts.len()));
            break;
        }
    }
    if let Some(msg) = failed {
        let ok = tx_close(s, mode, false).await.is_ok();
        return Err(Error::Database(format!("{msg} ({})", undone_note(mode, ok))));
    }
    tx_close(s, mode, true).await?;
    Ok(ApplyReport { applied: stmts.len(), transactional: true, in_user_tx: mode.in_user_tx() })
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
    fn end_user_tx_por_banco() {
        // B1: fechar a última aba / desconectar com transação aberta
        for d in [DriverKind::Postgres, DriverKind::Sqlite, DriverKind::MySql, DriverKind::MariaDb] {
            assert_eq!(end_user_tx(d, true), Some("COMMIT"));
            assert_eq!(end_user_tx(d, false), Some("ROLLBACK"));
        }
        // SQL Server: BEGIN TRAN aninhado; COMMIT até zerar o @@TRANCOUNT
        assert_eq!(end_user_tx(DriverKind::MsSql, true), Some("WHILE @@TRANCOUNT > 0 COMMIT TRANSACTION"));
        assert_eq!(end_user_tx(DriverKind::MsSql, false), Some("IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION"));
        // Db2 for i: autocommit (*NONE), sem transação do usuário a encerrar
        assert_eq!(end_user_tx(DriverKind::Db2i, true), None);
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
        assert_eq!(literal(DriverKind::Postgres, &Value::Float(f64::NAN)), "'NaN'::float8");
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
    fn float_literals_and_non_finite() {
        let f = |d, x: f64| literal(d, &Value::Float(x));
        assert_eq!(f(DriverKind::MySql, 1e308), "1e308");
        assert_eq!(f(DriverKind::MySql, -1.5e300), "-1.5e300");
        assert_eq!(f(DriverKind::MySql, 1e16), "1e16");
        assert_eq!(f(DriverKind::MySql, 9999999999999998.0), "9999999999999998");
        assert_eq!(f(DriverKind::MySql, 1.5e-7), "1.5e-7");
        assert_eq!(f(DriverKind::MySql, 0.00001), "0.00001");
        assert_eq!(f(DriverKind::MySql, 0.0), "0");
        assert_eq!(f(DriverKind::MySql, 0.1), "0.1");
        assert_eq!(f(DriverKind::MySql, f64::MIN_POSITIVE), "2.2250738585072014e-308");
        // o literal volta exatamente ao mesmo f64
        for x in [1e308, 1.7976931348623157e308, 5e-324, 1.5e-7, 123456.789, -0.5] {
            assert_eq!(f(DriverKind::Postgres, x).parse::<f64>().unwrap(), x);
        }
        assert_eq!(f(DriverKind::Postgres, f64::INFINITY), "'Infinity'::float8");
        assert_eq!(f(DriverKind::Postgres, f64::NEG_INFINITY), "'-Infinity'::float8");
        assert_eq!(f(DriverKind::Sqlite, f64::INFINITY), "9e999");
        assert_eq!(f(DriverKind::Sqlite, f64::NEG_INFINITY), "-9e999");
        // sem representação: erro claro em statements
        let upd = |d, x: f64| statements(&req(d, None, vec![RowChange::Update { key: vec![kv("id", Value::Int(1))], set: vec![kv("v", Value::Float(x))] }]));
        assert!(upd(DriverKind::Postgres, f64::NAN).unwrap()[0].sql.ends_with(r#"SET "v" = 'NaN'::float8 WHERE "id" = 1"#));
        let e = upd(DriverKind::MySql, f64::INFINITY).unwrap_err().to_string();
        assert!(e.contains("coluna v") && e.contains("Infinity"), "{e}");
        assert!(upd(DriverKind::Sqlite, f64::NAN).is_err());
        assert!(upd(DriverKind::Db2i, f64::NAN).is_err());
        // chave com NaN também é conferida
        let del = statements(&req(DriverKind::MySql, None, vec![RowChange::Delete { key: vec![kv("v", Value::Float(f64::NAN))] }]));
        assert!(del.is_err());
        // pelo JSON do frontend
        let r: EditRequest = serde_json::from_str(
            r#"{"dialect":"postgres","table":{"name":"t"},"changes":[{"op":"insert","values":[["v",{"t":"float","v":"-Infinity"}]]}]}"#,
        )
        .unwrap();
        assert_eq!(statements(&r).unwrap()[0].sql, r#"INSERT INTO "t" ("v") VALUES ('-Infinity'::float8)"#);
    }

    // --- sessão de mentira para o roteiro de transação ---
    use crate::entity::Entity;
    use crate::model::{DbObject, ObjectPath, QueryResult};
    use std::sync::Arc;

    struct Fake {
        in_tx: Option<bool>,
        fail_on: Option<&'static str>,
        log: Vec<String>,
    }

    #[async_trait::async_trait]
    impl Session for Fake {
        async fn server_version(&mut self) -> Result<String> {
            Ok("fake".into())
        }
        fn cancel_handle(&self) -> Option<Arc<dyn crate::driver::CancelHandle>> {
            None
        }
        async fn execute(&mut self, sql: &str, _f: Option<usize>) -> Result<QueryResult> {
            self.log.push(sql.to_string());
            if self.fail_on.is_some_and(|f| sql.contains(f)) {
                return Err(Error::Database("falhou".into()));
            }
            Ok(QueryResult { affected: Some(1), ..Default::default() })
        }
        async fn children(&mut self, _p: &ObjectPath) -> Result<Vec<DbObject>> {
            Ok(vec![])
        }
        async fn ddl(&mut self, _p: &ObjectPath) -> Result<String> {
            Ok(String::new())
        }
        async fn entity(&mut self, _p: &ObjectPath) -> Result<Entity> {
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

    const SP: &str = "SAVEPOINT rustql_grid_sp_7c41e9";
    const SP_BACK: &str = "ROLLBACK TO SAVEPOINT rustql_grid_sp_7c41e9";
    const SP_REL: &str = "RELEASE SAVEPOINT rustql_grid_sp_7c41e9";

    #[test]
    fn apply_respects_user_transaction() {
        let st = |sql: &str| EditStatement { sql: sql.into(), expect_one: true };
        let stmts = vec![st("UPDATE a"), st("UPDATE b")];
        let run = |d, in_tx, fail_on| {
            let mut s = Fake { in_tx, fail_on, log: vec![] };
            let r = block_on(apply(&mut s, d, &stmts, false));
            (r, s.log)
        };
        // sem transação do usuário: BEGIN/COMMIT de sempre
        let (r, log) = run(DriverKind::Postgres, Some(false), None);
        assert!(!r.unwrap().in_user_tx);
        assert_eq!(log, ["BEGIN", "UPDATE a", "UPDATE b", "COMMIT"]);
        // driver não sabe (None), PG: igual
        let (_, log) = run(DriverKind::Postgres, None, None);
        assert_eq!(log, ["BEGIN", "UPDATE a", "UPDATE b", "COMMIT"]);
        // K3: MySQL sem saber e fora de transação: o SAVEPOINT de teste some no autocommit
        // (ROLLBACK TO falha com 1305) e aí o START TRANSACTION é seguro
        let (_, log) = run(DriverKind::MySql, None, Some("ROLLBACK TO"));
        assert_eq!(log, [SP, SP_BACK, "START TRANSACTION", "UPDATE a", "UPDATE b", "COMMIT"]);
        // K3: MySQL sem saber e DENTRO da transação do usuário: grava no SAVEPOINT, sem
        // START TRANSACTION (COMMIT implícito) nem COMMIT
        let (r, log) = run(DriverKind::MySql, None, None);
        assert!(r.unwrap().in_user_tx);
        assert_eq!(log, [SP, SP_BACK, "UPDATE a", "UPDATE b", SP_REL]);
        let (r, log) = run(DriverKind::MariaDb, None, Some("UPDATE b"));
        assert!(r.unwrap_err().to_string().contains("continua pendente"));
        assert_eq!(log, [SP, SP_BACK, "UPDATE a", "UPDATE b", SP_BACK, SP_REL]);
        // transação aberta no editor: SAVEPOINT, sem COMMIT
        let (r, log) = run(DriverKind::MySql, Some(true), None);
        let r = r.unwrap();
        assert!(r.in_user_tx && r.transactional);
        assert_eq!(log, [SP, "UPDATE a", "UPDATE b", SP_REL]);
        // falha: volta só até o SAVEPOINT, sem ROLLBACK da transação do usuário
        let (r, log) = run(DriverKind::Postgres, Some(true), Some("UPDATE b"));
        let e = r.unwrap_err().to_string();
        assert!(e.contains("nada foi gravado") && e.contains("continua pendente"), "{e}");
        assert_eq!(log, [SP, "UPDATE a", "UPDATE b", SP_BACK, SP_REL]);
        assert!(!log.iter().any(|l| l == "ROLLBACK" || l == "COMMIT"));
        // SQL Server: SAVE TRANSACTION / ROLLBACK TRANSACTION nome, sem release
        let (_, log) = run(DriverKind::MsSql, Some(true), Some("UPDATE a"));
        assert_eq!(log, ["SAVE TRANSACTION rustql_grid_sp_7c41e9", "UPDATE a", "ROLLBACK TRANSACTION rustql_grid_sp_7c41e9"]);
        // nome improvável (um SAVEPOINT rustql_grid do usuário não é mais destruído)
        assert!(savepoint(DriverKind::MySql).unwrap().0.ends_with(GRID_SAVEPOINT) && GRID_SAVEPOINT.len() <= 32);
        // sem transação do usuário e falha: ROLLBACK completo
        let (r, log) = run(DriverKind::Sqlite, Some(false), Some("UPDATE a"));
        assert!(r.unwrap_err().to_string().ends_with("(nada foi gravado)"));
        assert_eq!(log.last().unwrap(), "ROLLBACK");
        // no_tx ignora tudo
        let mut s = Fake { in_tx: Some(true), fail_on: None, log: vec![] };
        let r = block_on(apply(&mut s, DriverKind::Postgres, &stmts, true)).unwrap();
        assert!(!r.transactional && !r.in_user_tx);
        assert_eq!(s.log, ["UPDATE a", "UPDATE b"]);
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
