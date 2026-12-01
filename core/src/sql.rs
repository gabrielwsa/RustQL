//! Divisão de scripts SQL em instruções, respeitando strings, identificadores
//! entre aspas, comentários e dollar-quoting do PostgreSQL. Base para
//! "Execute script" (Alt+X) e "Execute statement" sob o cursor (Ctrl+Enter).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::model::DriverKind;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Statement {
    pub text: String,
    /// offsets em bytes no script original (fim exclusivo, sem o `;`)
    pub start: usize,
    pub end: usize,
}

pub fn split(script: &str) -> Vec<Statement> {
    let b = script.as_bytes();
    let mut out = Vec::new();
    let mut seg = 0;
    let mut i = 0;

    while i < b.len() {
        match b[i] {
            b'\'' | b'"' | b'`' => i = skip_quoted(b, i, b[i]),
            b'-' if b.get(i + 1) == Some(&b'-') => i = skip_until(b, i, b"\n"),
            b'#' if is_line_start(b, i) => i = skip_until(b, i, b"\n"),
            b'/' if b.get(i + 1) == Some(&b'*') => i = skip_until(b, i + 2, b"*/"),
            b'$' => match dollar_tag(b, i) {
                Some(tag) => i = skip_until(b, i + tag.len(), tag),
                None => i += 1,
            },
            b';' => {
                push(script, seg, i, &mut out);
                i += 1;
                seg = i;
            }
            _ => i += 1,
        }
    }
    push(script, seg, b.len(), &mut out);
    out
}

/// Palavras que começam uma instrução nova numa linha (sem `;` antes).
const STARTERS: &[&str] = &[
    "select", "with", "insert", "update", "delete", "merge", "create", "alter", "drop", "truncate", "call", "values",
    "set", "grant", "revoke", "comment", "label", "rename", "explain", "declare", "commit", "rollback", "show",
    "describe", "use", "exec", "execute", "replace", "upsert", "refresh", "vacuum", "analyze",
];
/// Linha anterior terminando assim: a próxima continua a mesma instrução.
const CONTINUES: &[&str] = &[
    "union", "all", "except", "intersect", "minus", "as", "then", "else", "and", "or", "on", "by", "distinct", "in",
    "not", "exists", "from", "join", "where", "select", "into", "using", "with", "when", "is", "like", "between",
];

fn first_word(s: &str) -> String {
    s.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().to_lowercase()
}

fn last_word(s: &str) -> String {
    let w: String = s.trim_end().chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
    w.chars().rev().collect::<String>().to_lowercase()
}

/// Só o código do trecho (sem comentários nem strings), para olhar palavras e pontuação.
fn code_only(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (a, z) in code_spans(s) {
        out.push_str(&s[a..z]);
        out.push(' ');
    }
    out
}

/// Como `split`, mas também separa instruções sem `;` (modo do editor, como o DBeaver):
/// linha em branco termina a instrução, e uma linha que começa com SELECT, UPDATE...
/// começa outra, a não ser que continue a anterior (UNION, `,`, parênteses abertos,
/// INSERT ... SELECT, CREATE ... AS SELECT).
pub fn split_smart(script: &str) -> Vec<Statement> {
    let b = script.as_bytes();
    // bytes dentro de string/comentário não contam; o fim de linha de um `--` conta
    let mut code = vec![false; b.len()];
    let spans = code_spans(script);
    let mut last = 0;
    for &(a, z) in &spans {
        if script[last..a].starts_with("--") || script[last..a].starts_with('#') {
            if let Some(k) = script[last..a].rfind('\n') {
                code[last + k] = true;
            }
        }
        code[a..z].iter_mut().for_each(|c| *c = true);
        last = z;
    }
    if script[last..].starts_with("--") {
        if let Some(k) = script[last..].rfind('\n') {
            code[last + k] = true;
        }
    }
    let mut out = Vec::new();
    for st in split(script) {
        let (s0, s1) = (st.start, st.end);
        let mut seg = s0;
        let mut depth: i32 = 0;
        let mut blank_before = false;
        for i in s0..s1 {
            if code[i] {
                match b[i] {
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
            }
            // só olha começos de linha fora de string/comentário e de parênteses
            if b[i] != b'\n' || !code[i] || depth > 0 {
                continue;
            }
            let ls = i + 1;
            let le = script[ls..s1].find('\n').map(|k| ls + k).unwrap_or(s1);
            let line = &script[ls..le];
            if line.trim().is_empty() {
                blank_before = true;
                continue;
            }
            let indent = line.len() - line.trim_start().len();
            if !code.get(ls + indent).copied().unwrap_or(false) {
                continue; // linha começa com comentário: fica com a instrução atual
            }
            let prev = code_only(&script[seg..i]);
            if prev.trim().is_empty() {
                blank_before = false;
                continue;
            }
            let fw = first_word(line);
            let head = first_word(&prev);
            let p = prev.trim_end();
            let continues = p.ends_with([',', '(', '=', '+', '-', '|', '*', '/', '<', '>'])
                || CONTINUES.contains(&last_word(p).as_str());
            let nested = matches!(fw.as_str(), "select" | "with" | "values")
                && matches!(head.as_str(), "insert" | "create" | "replace" | "merge" | "declare" | "explain" | "upsert" | "with");
            let starts = STARTERS.contains(&fw.as_str()) && !continues && !nested;
            if blank_before || starts {
                push(script, seg, i, &mut out);
                seg = ls;
            }
            blank_before = false;
        }
        push(script, seg, s1, &mut out);
    }
    out
}

/// Instrução que contém (ou termina logo antes de) `offset` (modo do editor: `split_smart`).
pub fn statement_at(script: &str, offset: usize) -> Option<Statement> {
    let stmts = split_smart(script);
    stmts
        .iter()
        .find(|s| offset >= s.start && offset <= s.end)
        .or_else(|| stmts.iter().rev().find(|s| s.end <= offset))
        .cloned()
}

/// Trechos de código (fora de strings, identificadores entre aspas,
/// comentários e corpos `$tag$`), como pares de offsets em bytes.
fn code_spans(script: &str) -> Vec<(usize, usize)> {
    let b = script.as_bytes();
    let mut out = Vec::new();
    let mut seg = 0;
    let mut i = 0;
    while i < b.len() {
        let skip_to = match b[i] {
            b'\'' | b'"' | b'`' => Some(skip_quoted(b, i, b[i])),
            b'-' if b.get(i + 1) == Some(&b'-') => Some(skip_until(b, i, b"\n")),
            b'#' if is_line_start(b, i) => Some(skip_until(b, i, b"\n")),
            b'/' if b.get(i + 1) == Some(&b'*') => Some(skip_until(b, i + 2, b"*/")),
            b'$' => dollar_tag(b, i).map(|tag| skip_until(b, i + tag.len(), tag)),
            _ => None,
        };
        match skip_to {
            Some(j) => {
                out.push((seg, i));
                i = j;
                seg = j;
            }
            None => i += 1,
        }
    }
    out.push((seg, b.len()));
    out.retain(|(a, z)| z > a);
    out
}

/// Ocorrências de `${nome}` fora de strings/comentários: (início, fim, nome).
fn placeholders(script: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    for (from, to) in code_spans(script) {
        let s = &script[from..to];
        let b = s.as_bytes();
        let mut i = 0;
        while i + 2 < b.len() {
            if b[i] == b'$' && b[i + 1] == b'{' {
                if let Some(close) = s[i + 2..].find('}') {
                    let name = &s[i + 2..i + 2 + close];
                    let ok = name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
                        && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
                    if ok {
                        out.push((from + i, from + i + 3 + close, name));
                        i += 3 + close;
                        continue;
                    }
                }
            }
            i += 1;
        }
    }
    out
}

/// Nomes das variáveis `${var}` do texto, sem repetição, na ordem em que aparecem.
pub fn variables(script: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, _, n) in placeholders(script) {
        if !out.iter().any(|x| x == n) {
            out.push(n.to_string());
        }
    }
    out
}

/// Troca textualmente cada `${var}` pelo valor; variáveis sem valor ficam como estão.
pub fn substitute(script: &str, values: &std::collections::HashMap<String, String>) -> String {
    let mut out = String::with_capacity(script.len());
    let mut last = 0;
    for (a, z, n) in placeholders(script) {
        if let Some(v) = values.get(n) {
            out.push_str(&script[last..a]);
            out.push_str(v);
            last = z;
        }
    }
    out.push_str(&script[last..]);
    out
}

/// Ocorrências de `:nome` fora de strings/comentários; ignora `::tipo`, `:=`,
/// `a:b` e `[1:2]`: (início, fim, nome).
fn named_params(script: &str) -> Vec<(usize, usize, &str)> {
    let b = script.as_bytes();
    let mut out = Vec::new();
    for (from, to) in code_spans(script) {
        let mut i = from;
        while i < to {
            if b[i] != b':' {
                i += 1;
                continue;
            }
            let prev = script[..i].chars().next_back();
            let prev_ok = prev.is_none_or(|c| !(c == ':' || c == '_' || c.is_alphanumeric()));
            let first = script[i + 1..to].chars().next();
            let first_ok = first.is_some_and(|c| c == '_' || c.is_alphabetic());
            if !(prev_ok && first_ok) {
                i += 1;
                continue;
            }
            let len: usize = script[i + 1..to]
                .chars()
                .take_while(|c| *c == '_' || c.is_alphanumeric())
                .map(char::len_utf8)
                .sum();
            out.push((i, i + 1 + len, &script[i + 1..i + 1 + len]));
            i += 1 + len;
        }
    }
    out
}

/// Nomes dos parâmetros `:nome`, sem repetição, na ordem em que aparecem.
pub fn params(script: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, _, n) in named_params(script) {
        if !out.iter().any(|x| x == n) {
            out.push(n.to_string());
        }
    }
    out
}

/// Como o valor de um `:param` entra no texto.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParamMode {
    Null,
    /// texto como digitado (números, expressões)
    Literal,
    /// string entre aspas, escapada conforme o dialeto
    Text,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ParamValue {
    pub value: String,
    pub mode: ParamMode,
}

/// String SQL com aspas simples; MySQL/MariaDB também escapam a barra invertida.
pub fn quote_text(driver: Option<DriverKind>, s: &str) -> String {
    let mut v = s.replace('\'', "''");
    if matches!(driver, Some(DriverKind::MySql | DriverKind::MariaDb)) {
        v = v.replace('\\', "\\\\");
    }
    format!("'{v}'")
}

/// Troca cada `:param` conforme o modo; parâmetros sem valor ficam como estão.
pub fn bind_params(script: &str, values: &HashMap<String, ParamValue>, driver: Option<DriverKind>) -> String {
    let mut out = String::with_capacity(script.len());
    let mut last = 0;
    for (a, z, n) in named_params(script) {
        let Some(v) = values.get(n) else { continue };
        out.push_str(&script[last..a]);
        match v.mode {
            ParamMode::Null => out.push_str("NULL"),
            ParamMode::Literal => out.push_str(&v.value),
            ParamMode::Text => out.push_str(&quote_text(driver, &v.value)),
        }
        last = z;
    }
    out.push_str(&script[last..]);
    out
}

/// Só leitura de dados (SELECT/WITH sem DML/VALUES/TABLE): ANALYZE do explain pode rodar sem pedir.
pub fn is_query(sql: &str) -> bool {
    let code: String = code_spans(sql).iter().map(|&(a, z)| format!("{} ", &sql[a..z])).collect();
    let lower = code.to_ascii_lowercase();
    let words: Vec<&str> = lower.split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).collect();
    match words.first() {
        Some(&("select" | "values" | "table")) => !words.iter().any(|w| *w == "into"),
        Some(&"with") => !words.iter().any(|w| matches!(*w, "insert" | "update" | "delete" | "merge" | "into")),
        _ => false,
    }
}

/// Esconde a string que vem depois de PASSWORD / IDENTIFIED BY (histórico não guarda senhas).
pub fn redact_secrets(sql: &str) -> String {
    let b = sql.as_bytes();
    let lower = sql.to_ascii_lowercase().into_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut last = 0;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\'' | b'"' | b'`' => {
                i = skip_quoted(b, i, b[i]);
                continue;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                i = skip_until(b, i, b"\n");
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = skip_until(b, i + 2, b"*/");
                continue;
            }
            _ => {}
        }
        let word_start = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let kw = ["password", "identified by"].iter().find(|k| word_start && lower[i..].starts_with(k.as_bytes()));
        if let Some(k) = kw {
            let mut j = i + k.len();
            // PASSWORD = 'x', PASSWORD('x'), IDENTIFIED BY PASSWORD 'hash'
            while j < b.len() && (b[j].is_ascii_whitespace() || b[j] == b'=' || b[j] == b'(') {
                j += 1;
            }
            if lower[j..].starts_with(b"password") {
                j += "password".len();
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
            }
            if j < b.len() && (b[j] == b'\'' || b[j] == b'"') {
                let end = skip_quoted(b, j, b[j]);
                out.push_str(&sql[last..j]);
                out.push_str("'***'");
                last = end;
                i = end;
                continue;
            }
            i += k.len();
            continue;
        }
        i += 1;
    }
    out.push_str(&sql[last..]);
    out
}

fn push(script: &str, from: usize, to: usize, out: &mut Vec<Statement>) {
    let raw = &script[from..to];
    let lead = raw.len() - raw.trim_start().len();
    let text = raw.trim();
    if text.is_empty() || only_comments(text) {
        return;
    }
    let start = from + lead;
    out.push(Statement { text: text.to_string(), start, end: start + text.len() });
}

fn only_comments(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
        } else if b[i..].starts_with(b"--") {
            i = skip_until(b, i, b"\n");
        } else if b[i..].starts_with(b"/*") {
            i = skip_until(b, i + 2, b"*/");
        } else {
            return false;
        }
    }
    true
}

fn is_line_start(b: &[u8], i: usize) -> bool {
    b[..i].iter().rev().take_while(|&&c| c != b'\n').all(|c| c.is_ascii_whitespace())
}

/// Pula aspas; aspas dobradas ('it''s') e barra invertida contam como escape.
fn skip_quoted(b: &[u8], start: usize, q: u8) -> usize {
    let mut i = start + 1;
    while i < b.len() {
        if b[i] == b'\\' && q != b'"' {
            i += 2;
        } else if b[i] == q {
            if b.get(i + 1) == Some(&q) {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    b.len()
}

/// Devolve o índice logo após `end` (ou o fim do texto).
fn skip_until(b: &[u8], from: usize, end: &[u8]) -> usize {
    b[from..]
        .windows(end.len())
        .position(|w| w == end)
        .map(|p| from + p + end.len())
        .unwrap_or(b.len())
}

/// `$$` ou `$tag$` no início de um corpo dollar-quoted.
fn dollar_tag(b: &[u8], i: usize) -> Option<&[u8]> {
    if i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_') {
        return None;
    }
    let mut j = i + 1;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
        j += 1;
    }
    if b.get(j) == Some(&b'$') && !b[i + 1..j].first().is_some_and(u8::is_ascii_digit) {
        Some(&b[i..=j])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(s: &str) -> Vec<String> {
        split(s).into_iter().map(|s| s.text).collect()
    }

    #[test]
    fn basic() {
        assert_eq!(texts("select 1; select 2;\n\n select 3"), ["select 1", "select 2", "select 3"]);
    }

    #[test]
    fn semicolons_inside_strings_and_comments() {
        let s = "select 'a;b', \"x;y\", `c;d` -- fim; aqui\nfrom t; /* ; */ select 2";
        assert_eq!(texts(s).len(), 2);
        assert_eq!(texts("select 'it''s; ok'; select 2").len(), 2);
    }

    #[test]
    fn dollar_quoting() {
        let s = "create function f() returns int as $body$ begin return 1; end; $body$ language plpgsql; select $1";
        let t = texts(s);
        assert_eq!(t.len(), 2);
        assert!(t[0].ends_with("plpgsql"));
    }

    #[test]
    fn comment_only_segments_are_dropped() {
        assert_eq!(texts("-- só comentário\n; /* x */ ; select 1"), ["select 1"]);
    }

    #[test]
    fn variables_ignore_strings_and_comments() {
        let s = "select * from ${lib}.t where a = '${x}' -- ${y}\n and b = ${valor} /* ${z} */ and c = ${lib}";
        assert_eq!(variables(s), ["lib", "valor"]);
        assert!(variables("select $1, $$ ${a} $$, ${ nao }, ${9x}").is_empty());
    }

    #[test]
    fn substitute_textually() {
        let mut v = std::collections::HashMap::new();
        v.insert("lib".to_string(), "PRODLIB".to_string());
        v.insert("n".to_string(), "10".to_string());
        let s = "select '${lib}', ${lib}.t from ${lib}/x fetch first ${n} rows only -- ${n}\n${outra}";
        assert_eq!(substitute(s, &v), "select '${lib}', PRODLIB.t from PRODLIB/x fetch first 10 rows only -- ${n}\n${outra}");
        // acentos não quebram os offsets
        assert_eq!(substitute("select 'ção', ${n}", &v), "select 'ção', 10");
    }

    #[test]
    fn secrets_are_redacted() {
        assert_eq!(redact_secrets("ALTER USER x WITH PASSWORD 'seg''redo'"), "ALTER USER x WITH PASSWORD '***'");
        assert_eq!(redact_secrets("create user a identified by \"abc\""), "create user a identified by '***'");
        assert_eq!(redact_secrets("SET PASSWORD = PASSWORD('x')"), "SET PASSWORD = PASSWORD('***')");
        assert_eq!(redact_secrets("-- ção\nalter user x password 'ã'"), "-- ção\nalter user x password '***'");
        assert_eq!(redact_secrets("select password from users where nome = 'password'"), "select password from users where nome = 'password'");
    }

    #[test]
    fn params_skip_casts_assignments_and_quotes() {
        let s = "select a::int, :id, x := 1, @v:=2, ':nao', \"a:b\", `:c` -- :d\n /* :e */ from t where b = :nome and c = :id and arr[1:2] and h = 'x'::text and ts:col";
        assert_eq!(params(s), ["id", "nome"]);
        assert!(params("select $$ :a $$, :1, ::x").is_empty());
        assert_eq!(params("select :ção, (:_x)"), ["ção", "_x"]);
    }

    #[test]
    fn bind_params_by_mode_and_dialect() {
        let mut v = HashMap::new();
        v.insert("id".to_string(), ParamValue { value: "10".into(), mode: ParamMode::Literal });
        v.insert("nome".to_string(), ParamValue { value: "O'Brien \\ x".into(), mode: ParamMode::Text });
        v.insert("z".to_string(), ParamValue { value: "ignorado".into(), mode: ParamMode::Null });
        let s = "select ':id', :id, :nome, :z, :falta, x::int from t";
        assert_eq!(
            bind_params(s, &v, Some(DriverKind::Postgres)),
            "select ':id', 10, 'O''Brien \\ x', NULL, :falta, x::int from t"
        );
        assert_eq!(bind_params(":nome", &v, Some(DriverKind::MariaDb)), "'O''Brien \\\\ x'");
        assert_eq!(bind_params(":nome", &v, Some(DriverKind::Db2i)), "'O''Brien \\ x'");
        assert_eq!(bind_params("select 'ç', :id", &v, None), "select 'ç', 10");
    }

    #[test]
    fn query_detection() {
        assert!(is_query("-- c\nSELECT * from t"));
        assert!(is_query("with x as (select 1) select * from x"));
        assert!(!is_query("with x as (select 1) delete from t"));
        assert!(!is_query("delete from t"));
        assert!(!is_query("select * into nova from t"));
        assert!(is_query("select 'delete' from t"));
    }

    #[test]
    fn cursor_lookup() {
        let s = "select 1;\nselect 2;\n";
        assert_eq!(statement_at(s, 12).unwrap().text, "select 2");
        assert_eq!(statement_at(s, 0).unwrap().text, "select 1");
        assert_eq!(statement_at(s, s.len()).unwrap().text, "select 2");
    }

    #[test]
    fn smart_split_without_semicolons() {
        let s = "SELECT * FROM GXDB.LOTESPRE -- comentario\nSELECT * FROM GXDB.ENTR_INI_VD\nselect * from website.conc_prec;\n\n\nSELECT a\nFROM t\nWHERE x = 1\n\nselect 2";
        let t: Vec<_> = split_smart(s).into_iter().map(|x| x.text).collect();
        assert_eq!(
            t,
            vec![
                "SELECT * FROM GXDB.LOTESPRE -- comentario",
                "SELECT * FROM GXDB.ENTR_INI_VD",
                "select * from website.conc_prec",
                "SELECT a\nFROM t\nWHERE x = 1",
                "select 2",
            ]
        );
        let pos = s.find("ENTR_INI").unwrap();
        assert_eq!(statement_at(s, pos).unwrap().text, "SELECT * FROM GXDB.ENTR_INI_VD");
        // `;` continua funcionando como antes
        assert_eq!(split("select 1;\nselect 2").len(), 2);
    }

    #[test]
    fn smart_split_keeps_continuations() {
        let one = |s: &str| assert_eq!(split_smart(s).len(), 1, "{s}");
        one("select a from t\nunion all\nselect b from u");
        one("select a from t union\nselect b from u");
        one("insert into t (a)\nselect a from u");
        one("create table x as\nselect * from y");
        one("select *\nfrom t\nwhere a in (\n  select a from u\n)");
        one("select a,\n  b\nfrom t");
        one("with c as (select 1)\nselect * from c");
        one("select 'a\n\nselect b' from t");
        one("update t set a = 1\nwhere b = 2");
        one("select a -- x\n-- outro comentario\nfrom t");
    }
}
