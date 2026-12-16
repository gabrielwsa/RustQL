//! Divisão de scripts SQL em instruções, respeitando strings, identificadores
//! entre aspas, comentários e dollar-quoting do PostgreSQL. Base para
//! "Execute script" (Alt+X) e "Execute statement" sob o cursor (Ctrl+Enter).
//!
//! As regras léxicas dependem do dialeto (`Option<DriverKind>`; `None` = SQL
//! padrão, sem `\` como escape): crase e `\` só no MySQL, `[ ]` no SQL Server e
//! no SQLite, comentário aninhado no PG e no SQL Server, `GO` do SQL Server,
//! `DELIMITER` do MySQL, corpos BEGIN...END (triggers, procedures) inteiros.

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

// ---------------------------------------------------------------- dialeto

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Fam {
    #[default]
    Generic,
    MySql,
    Postgres,
    Sqlite,
    MsSql,
    Db2,
}

#[derive(Debug, Clone, Copy, Default)]
struct Dialect {
    f: Fam,
    /// `\` escapa dentro de '...' (MySQL sem NO_BACKSLASH_ESCAPES; PG com
    /// standard_conforming_strings=off)
    backslash: bool,
    /// `\` escapa também dentro de "..." (MySQL sem ANSI_QUOTES)
    dq_backslash: bool,
    /// CR sozinho termina comentário `--` (PG, T-SQL)
    cr: bool,
    /// PG: `;` dentro de parênteses de um CREATE não separa (`create rule ... do also (a; b)`)
    parens: bool,
    /// (BT6a) E'...' com `\` como escape também fora do PG (params sem driver)
    estr: bool,
}

impl Dialect {
    fn of(driver: Option<DriverKind>) -> Self {
        let f = match driver {
            Some(DriverKind::Postgres) => Fam::Postgres,
            Some(DriverKind::MySql | DriverKind::MariaDb) => Fam::MySql,
            Some(DriverKind::Sqlite) => Fam::Sqlite,
            Some(DriverKind::MsSql) => Fam::MsSql,
            Some(DriverKind::Db2 | DriverKind::Db2i) => Fam::Db2,
            _ => Fam::Generic,
        };
        let mysql = f == Fam::MySql;
        Self { f, backslash: mysql, dq_backslash: mysql, cr: matches!(f, Fam::Postgres | Fam::MsSql), parens: f == Fam::Postgres, estr: false }
    }
    fn mysql(self) -> bool {
        self.f == Fam::MySql
    }
    fn backtick(self) -> bool {
        matches!(self.f, Fam::MySql | Fam::Sqlite | Fam::Generic)
    }
    fn brackets(self) -> bool {
        matches!(self.f, Fam::MsSql | Fam::Sqlite)
    }
    fn nested(self) -> bool {
        matches!(self.f, Fam::Postgres | Fam::MsSql)
    }
    fn dollar(self) -> bool {
        matches!(self.f, Fam::Postgres | Fam::Generic)
    }
    /// `END IF`/`END LOOP`... fecham construções que não abrem com BEGIN
    fn end_if(self) -> bool {
        !matches!(self.f, Fam::MsSql | Fam::Sqlite)
    }
    /// Leituras do servidor que mudam o significado de `\` e de CR: MySQL com/sem
    /// NO_BACKSLASH_ESCAPES e ANSI_QUOTES, PG com standard_conforming_strings off,
    /// dialeto desconhecido em todas. A checagem de segurança tem de passar em todas
    /// (quando as leituras discordam sobre onde termina a instrução, uma delas mostra
    /// a escrita). `cr`: o texto tem CR, então CR terminando `--` também é testado nos
    /// dialetos em que o servidor não está confirmado (Generic, Db2).
    fn variants(self, cr: bool) -> Vec<Dialect> {
        let mut v = vec![self];
        match self.f {
            Fam::MySql | Fam::Generic => {
                // sem escape nenhum (NO_BACKSLASH_ESCAPES) e escape só em '...' (ANSI_QUOTES)
                v.push(Dialect { backslash: false, dq_backslash: false, ..self });
                v.push(Dialect { backslash: true, dq_backslash: false, ..self });
                if self.f == Fam::Generic {
                    v.push(Dialect { backslash: true, dq_backslash: true, ..self });
                }
            }
            Fam::Postgres => v.push(Dialect { backslash: true, ..self }),
            _ => {}
        }
        if cr && matches!(self.f, Fam::Generic | Fam::Db2) {
            let more: Vec<Dialect> = v.iter().map(|d| Dialect { cr: !d.cr, ..*d }).collect();
            v.extend(more);
        }
        v
    }
}

/// Espaço Unicode que o SQL Server (e outros) tratam como separador: todo
/// `char::is_whitespace` fora do ASCII mais os de largura zero.
fn uni_space(c: char) -> bool {
    !c.is_ascii() && (c.is_whitespace() || matches!(c, '\u{180e}' | '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}'))
}

/// Leituras do texto para a checagem de segurança: o próprio texto (PG trata esses
/// caracteres como parte do nome) e, se houver espaço Unicode fora do ASCII, o texto
/// com eles virando espaço, e com NEL/LS/PS virando quebra de linha (terminam `--`
/// em algum servidor?). Mesmo tamanho em bytes: os offsets continuam valendo.
fn text_readings(sql: &str) -> Vec<std::borrow::Cow<'_, str>> {
    use std::borrow::Cow;
    let mut out = vec![Cow::Borrowed(sql)];
    if sql.is_ascii() || !sql.chars().any(uni_space) {
        return out;
    }
    for lines in [false, true] {
        let mut s = String::with_capacity(sql.len());
        for c in sql.chars() {
            if uni_space(c) {
                let brk = lines && matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}');
                s.push(if brk { '\n' } else { ' ' });
                s.extend(std::iter::repeat_n(' ', c.len_utf8() - 1));
            } else {
                s.push(c);
            }
        }
        out.push(Cow::Owned(s));
    }
    out
}

/// Todas as leituras (texto x dialeto) que a checagem de segurança tem de aprovar.
fn readings(sql: &str, driver: Option<DriverKind>) -> Vec<(std::borrow::Cow<'_, str>, Dialect)> {
    let mut ds = Dialect::of(driver).variants(sql.contains('\r'));
    // sem `\` no texto as leituras de escape são iguais: uma só (custo linear, M9)
    if !sql.contains('\\') {
        let base = ds[0];
        let mut uniq: Vec<Dialect> = Vec::new();
        for d in ds {
            let d = Dialect { backslash: base.backslash, dq_backslash: base.dq_backslash, ..d };
            if !uniq.iter().any(|u| u.cr == d.cr) {
                uniq.push(d);
            }
        }
        ds = uniq;
    }
    text_readings(sql).into_iter().flat_map(|t| ds.iter().map(move |d| (t.clone(), *d))).collect()
}

// ---------------------------------------------------------------- análise léxica

const CODE: u8 = 0;
const QUOTED: u8 = 1;
const COMMENT: u8 = 2;
const KIND: u8 = 0x0f;
/// byte dentro de BEGIN...END ou de região com DELIMITER próprio: o modo do
/// editor não separa por linha aí
const QUIET: u8 = 0x10;
/// primeiro byte de uma ficha QUOTED (abre string, identificador ou `$tag$`): só
/// aí um `"`, `` ` `` ou `[` abre identificador; os mesmos bytes no meio de uma
/// string '...' são texto (B1)
const QSTART: u8 = 0x20;

struct Scan {
    /// por byte: CODE / QUOTED / COMMENT (+ QUIET)
    kinds: Vec<u8>,
    /// trechos crus entre separadores (`;`, delimitador próprio, linhas GO/DELIMITER)
    segs: Vec<(usize, usize)>,
    /// paralelo a `segs`: 0 = termina em `;`/delimitador; n >= 1 = fecha um lote
    /// (linha GO/DELIMITER ou fim do texto) que roda n vezes (`GO n` do SQL Server)
    reps: Vec<u32>,
    /// separadores encontrados, incluindo linhas GO/DELIMITER
    seps: usize,
    /// `;` no código em qualquer profundidade (também dentro de BEGIN...END)
    semis: usize,
    /// string, identificador ou comentário sem fechar
    unterminated: bool,
}

fn is_word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80
}

/// Uma passada só pelo texto: classifica cada byte e acha os separadores.
fn scan(script: &str, d: Dialect) -> Scan {
    let b = script.as_bytes();
    let n = b.len();
    let mut k = vec![CODE; n];
    let mut segs = Vec::new();
    let mut reps = Vec::new();
    let (mut seg, mut seps, mut semis, mut unterminated) = (0, 0, 0, false);
    // a instrução atual já tem código (o cliente mysql só aceita DELIMITER com o buffer vazio)
    let mut stmt_code = false;
    // último byte de código que não é espaço (`w` = palavra, `'` = string)
    let mut prev_code = b';';
    // DELIMITER próprio (MySQL); None = `;`
    let mut delim: Option<Vec<u8>> = None;
    let mut depth = 0u32;
    // palavras de código já vistas na instrução atual
    let mut words = 0usize;
    let mut skip_word = false;
    // dentro de /*! ... */ do MySQL (o servidor executa o conteúdo)
    let mut exec = false;
    // última palavra de código (início, fim)
    let mut pw = (0usize, 0usize);
    // PG: instrução CREATE [OR REPLACE] RULE e parênteses abertos nela (`;` dentro
    // não separa). Só RULE tem ações entre parênteses separadas por `;`; em qualquer
    // outro CREATE um parêntese sem fechar engoliria o resto do script (B15)
    let (mut create_stmt, mut rule_stmt, mut paren) = (false, false, 0u32);
    let mut i = 0;
    while i < n {
        let start = i;
        if (i == 0 || b[i - 1] == b'\n') && !exec
            && let Some((eol, dir, times)) = directive(script, i, d, !stmt_code) {
                segs.push((seg, i));
                reps.push(times);
                seps += 1;
                k[i..eol].fill(COMMENT);
                if let Some(x) = dir {
                    delim = if x == b";" { None } else { Some(x) };
                }
                (seg, i, depth, words, skip_word, stmt_code, prev_code) = (eol, eol, 0, 0, false, false, b';');
                (create_stmt, rule_stmt, paren) = (false, false, 0);
                continue;
            }
        let c = b[i];
        if c == b';' {
            semis += 1;
        }
        if let Some(dl) = &delim {
            if b[i..].starts_with(dl) {
                segs.push((seg, i));
                reps.push(0);
                seps += 1;
                i += dl.len();
                (seg, words, stmt_code, prev_code) = (i, 0, false, b';');
                (create_stmt, rule_stmt, paren) = (false, false, 0);
                continue;
            }
        } else if c == b';' && depth == 0 && (paren == 0 || blank_after(b, i + 1)) {
            // RULE com parêntese sem fechar: `;` seguido de linha em branco separa mesmo assim
            segs.push((seg, i));
            reps.push(0);
            seps += 1;
            i += 1;
            (seg, words, skip_word, stmt_code, prev_code) = (i, 0, false, false, b';');
            (create_stmt, rule_stmt, paren) = (false, false, 0);
            continue;
        }
        let next = b.get(i + 1).copied();
        let skipped: Option<(usize, u8, bool)> = match c {
            b'\'' => {
                let esc = d.backslash || ((d.f == Fam::Postgres || d.estr) && e_prefix(b, i));
                let (e, ok) = skip_quoted(b, i, c, esc);
                Some((e, QUOTED, ok))
            }
            b'"' => {
                let (e, ok) = skip_quoted(b, i, c, d.backslash && d.dq_backslash);
                Some((e, QUOTED, ok))
            }
            b'`' if d.backtick() => {
                let (e, ok) = skip_quoted(b, i, c, false);
                Some((e, QUOTED, ok))
            }
            b'[' if d.brackets() => {
                let (e, ok) = skip_quoted(b, i, b']', false);
                Some((e, QUOTED, ok))
            }
            // MySQL: `--` só é comentário seguido de espaço/controle (`2--1` é conta)
            b'-' if next == Some(b'-')
                && (!d.mysql() || b.get(i + 2).is_none_or(|x| x.is_ascii_whitespace() || x.is_ascii_control())) =>
            {
                Some((line_end(b, i, d.cr), COMMENT, true))
            }
            b'#' if d.mysql() || (d.f == Fam::Generic && is_line_start(b, i)) => Some((line_end(b, i, d.cr), COMMENT, true)),
            b'/' if next == Some(b'*') => {
                if d.mysql() && (b.get(i + 2) == Some(&b'!') || b[i + 2..].starts_with(b"M!")) {
                    // /*!50000 ... */: só o prefixo é comentário
                    let mut e = i + 3 + usize::from(b[i + 2] == b'M');
                    while e < n && b[e].is_ascii_digit() {
                        e += 1;
                    }
                    exec = true;
                    Some((e.min(n), COMMENT, true))
                } else {
                    let (e, ok) = skip_block_comment(b, i, d.nested());
                    Some((e, COMMENT, ok))
                }
            }
            b'*' if exec && next == Some(b'/') => {
                exec = false;
                Some((i + 2, COMMENT, true))
            }
            b'$' if d.dollar() && delim.is_none() => dollar_tag_at(b, i).map(|t| match find_from(b, i + t.len(), t) {
                Some(p) => (p + t.len(), QUOTED, true),
                None => (n, QUOTED, false),
            }),
            _ => None,
        };
        if let Some((e, kind, ok)) = skipped {
            unterminated |= !ok;
            if kind == QUOTED {
                (stmt_code, prev_code) = (true, b'\'');
            }
            k[i..e].fill(kind);
            if kind == QUOTED && e > i {
                k[i] |= QSTART;
            }
            i = e;
        } else if is_word_byte(c) {
            // PG: número/parâmetro termina antes de `$` (`1$a$` = 1 seguido de $a$...$a$)
            let num = d.dollar() && (c.is_ascii_digit() || (c == b'$' && next.is_some_and(|x| x.is_ascii_digit())));
            let mut j = i;
            while j < n
                && is_word_byte(b[j])
                && !(num && j > i && b[j] == b'$')
                && !delim.as_ref().is_some_and(|dl| b[j..].starts_with(dl))
            {
                j += 1;
            }
            if delim.is_none() {
                let w = &script[i..j];
                let after_dot = i > 0 && b[i - 1] == b'.';
                if words == 0 && w.eq_ignore_ascii_case("create") {
                    create_stmt = true;
                } else if create_stmt && (words == 1 || words == 3) && w.eq_ignore_ascii_case("rule") {
                    // CREATE RULE / CREATE OR REPLACE RULE
                    rule_stmt = words == 1 || script[pw.0..pw.1].eq_ignore_ascii_case("replace");
                }
                if skip_word {
                    skip_word = false;
                } else if !after_dot {
                    // `(begin int, ...)`, `a, begin`, `add column begin`, `select begin`: nome
                    let named = matches!(prev_code, b'(' | b',') || (prev_code == b'w' && names_begin(&script[pw.0..pw.1], d));
                    if w.eq_ignore_ascii_case("begin") && !named {
                        let (n1, n2) = next_words(b, j, d);
                        if begin_opens(&n1, &n2, words == 0, depth > 0, d) {
                            depth += 1;
                        }
                    } else if depth > 0 && w.eq_ignore_ascii_case("case") {
                        depth += 1;
                    } else if depth > 0 && w.eq_ignore_ascii_case("end") {
                        let (n1, _) = next_words(b, j, d);
                        if d.end_if() && matches!(n1.as_str(), "if" | "loop" | "while" | "repeat" | "for") {
                            skip_word = true;
                        } else {
                            skip_word = n1 == "case";
                            depth -= 1;
                        }
                    }
                }
            }
            words += 1;
            (stmt_code, prev_code, pw) = (true, b'w', (i, j));
            i = j;
        } else {
            if !c.is_ascii_whitespace() {
                (stmt_code, prev_code) = (true, c);
                if d.parens && rule_stmt {
                    match c {
                        b'(' => paren += 1,
                        b')' => paren = paren.saturating_sub(1),
                        _ => {}
                    }
                }
            }
            i += 1;
        }
        if depth > 0 || delim.is_some() {
            k[start..i].iter_mut().for_each(|x| *x |= QUIET);
        }
    }
    segs.push((seg, n));
    reps.push(1);
    Scan { kinds: k, segs, reps, seps, semis, unterminated: unterminated || exec }
}

/// Depois de `i`: só espaço/comentário `--` até o fim da linha e, em seguida, uma
/// linha em branco (ou o fim do texto).
fn blank_after(b: &[u8], mut i: usize) -> bool {
    let sp = |i: &mut usize| {
        while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\r') {
            *i += 1;
        }
    };
    sp(&mut i);
    if b[i..].starts_with(b"--") {
        i = line_end(b, i, false);
    }
    if i >= b.len() {
        return true;
    }
    if b[i] != b'\n' {
        return false;
    }
    i += 1;
    sp(&mut i);
    i >= b.len() || b[i] == b'\n'
}

/// Linha `GO [n]` (SQL Server) ou `DELIMITER x` (MySQL) começando em `i`:
/// (fim da linha sem o `\n`, novo delimitador, vezes que o lote roda).
/// `empty`: a instrução atual ainda não tem código (o cliente mysql só aceita
/// DELIMITER assim; fora disso é, por exemplo, uma coluna chamada `delimiter`).
fn directive(script: &str, i: usize, d: Dialect, empty: bool) -> Option<(usize, Option<Vec<u8>>, u32)> {
    if !matches!(d.f, Fam::MsSql | Fam::MySql) {
        return None;
    }
    let eol = script[i..].find('\n').map_or(script.len(), |p| i + p);
    let line = script[i..eol].trim();
    if d.f == Fam::MsSql {
        // `GO`, `GO 5`, `GO -- x`, `GO /* x */`: comentários da linha não contam
        let code = strip_line_comments(line);
        let mut it = code.split_whitespace();
        if it.next().is_some_and(|w| w.eq_ignore_ascii_case("go")) {
            let rest: Vec<&str> = it.collect();
            if rest.is_empty() {
                return Some((eol, None, 1));
            }
            if rest.len() == 1 && let Ok(t) = rest[0].parse::<u32>() && t >= 1 {
                return Some((eol, None, t));
            }
        }
    } else if empty {
        let mut it = line.split_whitespace();
        if it.next().is_some_and(|w| w.eq_ignore_ascii_case("delimiter"))
            && let Some(x) = it.next() {
                return Some((eol, Some(x.as_bytes().to_vec()), 1));
            }
    }
    None
}

/// Linha sem comentários `--` e `/* */` (só para reconhecer `GO`).
fn strip_line_comments(line: &str) -> String {
    let b = line.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < b.len() {
        if b[i..].starts_with(b"--") {
            break;
        }
        if b[i..].starts_with(b"/*") {
            let (e, _) = skip_block_comment(b, i, true);
            out.push(' ');
            i = e;
            continue;
        }
        let c = line[i..].chars().next().unwrap_or(' ');
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// BEGIN abre corpo (até END) ou é início de transação?
fn begin_opens(n1: &str, n2: &str, at_start: bool, in_body: bool, d: Dialect) -> bool {
    const TX: &[&str] =
        &["transaction", "tran", "work", "deferred", "immediate", "exclusive", "distributed", "isolation", "read", "dialog", "conversation"];
    if n1.is_empty() || TX.contains(&n1) {
        return false;
    }
    if n1 == "not" {
        return n2 == "atomic"; // MariaDB BEGIN NOT ATOMIC
    }
    if in_body && n1 == "end" {
        return true; // `begin end` vazio dentro de um corpo
    }
    if at_start {
        // PG/MySQL/SQLite: BEGIN no começo da instrução é transação
        return matches!(d.f, Fam::MsSql | Fam::Db2) || n1 == "atomic";
    }
    if d.f == Fam::Postgres {
        // fora de $$...$$ o PG só tem corpo BEGIN ATOMIC (tratado acima)
        return n1 == "atomic";
    }
    // `begin` usado como nome de coluna
    !matches!(
        n1,
        "from" | "as" | "and" | "or" | "is" | "in" | "between" | "like" | "then" | "else" | "when" | "end" | "asc" | "desc" | "on"
            | "where" | "group" | "order" | "limit" | "union"
    )
}

/// Palavra antes de `begin` que faz dele nome de coluna/tabela (`add column begin int`,
/// `rename column begin to x`, `select begin x from t`). T-SQL: BEGIN é reservada.
fn names_begin(prev: &str, d: Dialect) -> bool {
    if prev.eq_ignore_ascii_case("as") {
        return matches!(d.f, Fam::MySql | Fam::Sqlite);
    }
    d.f != Fam::MsSql
        && [
            "column", "add", "rename", "alter", "modify", "change", "drop", "select", "distinct", "by", "to", "set", "from",
            "join", "into", "update", "table",
        ]
        .iter()
        .any(|w| prev.eq_ignore_ascii_case(w))
}

/// Próximas duas palavras depois de `i` (pulando espaços e comentários), minúsculas;
/// vazia quando vem pontuação.
fn next_words(b: &[u8], mut i: usize, d: Dialect) -> (String, String) {
    let mut out = [String::new(), String::new()];
    for slot in out.iter_mut() {
        loop {
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if b[i..].starts_with(b"--") || (d.mysql() && b.get(i) == Some(&b'#')) {
                i = line_end(b, i, d.cr);
            } else if b[i..].starts_with(b"/*") {
                i = skip_block_comment(b, i, d.nested()).0;
            } else {
                break;
            }
        }
        let s = i;
        while i < b.len() && is_word_byte(b[i]) {
            i += 1;
        }
        if s == i {
            break;
        }
        *slot = String::from_utf8_lossy(&b[s..i]).to_ascii_lowercase();
    }
    let [a, z] = out;
    (a, z)
}

fn statements(script: &str, sc: &Scan) -> Vec<Statement> {
    let mut out = Vec::new();
    for &(a, z) in &sc.segs {
        push(script, &sc.kinds, a, z, &mut out);
    }
    out
}

/// Instruções separadas por `;` (e GO / DELIMITER conforme o dialeto).
pub fn split(script: &str, driver: Option<DriverKind>) -> Vec<Statement> {
    statements(script, &scan(script, Dialect::of(driver)))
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
    "update", "set",
];
/// Instrução principal de um WITH.
const DML: &[&str] = &["select", "insert", "update", "delete", "merge", "values"];

fn first_word(s: &str) -> String {
    s.trim_start().chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<String>().to_lowercase()
}

/// Estado da instrução corrente no modo do editor (atualizado byte a byte).
#[derive(Default)]
struct Cur {
    head: String,
    last_word: Option<String>,
    last_ch: u8,
    has_code: bool,
    /// WITH já tem a instrução principal (fora dos parênteses)
    with_main: bool,
    depth: i32,
    /// T-SQL com DECLARE/IF/WHILE...: não separa por linha nem por `;` até o GO
    batch: bool,
    /// CREATE TRIGGER: `EXECUTE FUNCTION f()` numa linha própria continua a instrução
    trigger: bool,
}

/// Como `split`, mas também separa instruções sem `;` (modo do editor, como o DBeaver):
/// linha em branco termina a instrução, e uma linha que começa com SELECT, UPDATE...
/// começa outra, a não ser que continue a anterior (UNION, `,`, parênteses abertos,
/// INSERT ... SELECT, CREATE ... AS SELECT, UPDATE ... SET, WITH ... INSERT,
/// ON CONFLICT DO UPDATE, ON DUPLICATE KEY UPDATE, ALTER TABLE ... ALTER COLUMN).
/// Corpos BEGIN...END e regiões com DELIMITER próprio não são separados por linha.
/// T-SQL com variáveis ou controle de fluxo (DECLARE, IF, WHILE...) vai como um lote
/// só até o próximo GO (as variáveis valem só dentro do lote).
pub fn split_smart(script: &str, driver: Option<DriverKind>) -> Vec<Statement> {
    smart(script, driver, false)
}

/// `split_smart` para rodar o script inteiro: o lote antes de `GO n` (SQL Server)
/// aparece n vezes, como no sqlcmd/SSMS.
pub fn split_script(script: &str, driver: Option<DriverKind>) -> Vec<Statement> {
    smart(script, driver, true)
}

/// Palavras T-SQL que fazem do trecho um lote (variáveis, controle de fluxo).
const TSQL_BATCH: &[&str] = &["declare", "if", "while", "else", "goto", "return"];
/// Segunda palavra de `ALTER/DROP/ADD x` que indica instrução nova (e não uma
/// cláusula de ALTER TABLE, como `ALTER COLUMN`, `DROP CONSTRAINT`).
const OBJECT_KINDS: &[&str] = &[
    "table", "view", "index", "sequence", "schema", "database", "function", "procedure", "proc", "trigger", "user", "role",
    "type", "domain", "materialized", "extension", "login", "server", "event", "tablespace", "owned", "policy", "rule",
    "publication", "subscription", "aggregate", "operator", "collation", "conversion", "foreign", "unique", "or",
    "statistics", "synonym", "assembly", "certificate", "group", "language", "routine", "text", "transform",
];

fn smart(script: &str, driver: Option<DriverKind>, repeat: bool) -> Vec<Statement> {
    let b = script.as_bytes();
    let d = Dialect::of(driver);
    let tsql = d.f == Fam::MsSql;
    let sc = scan(script, d);
    let k = &sc.kinds;
    let mut out = Vec::new();
    // início (em `out`) do lote atual, para repetir com `GO n`
    let mut batch = 0;
    let mut seg = 0;
    let mut cur = Cur::default();
    let mut carry = false;
    for (si, &(s0, s1)) in sc.segs.iter().enumerate() {
        if !carry {
            seg = s0;
            cur = Cur::default();
        }
        let mut word: Option<usize> = None;
        let mut blank_before = false;
        let finish = |cur: &mut Cur, word: &mut Option<usize>, i: usize| {
            if let Some(ws) = word.take() {
                let w = script[ws..i].to_lowercase();
                if cur.head.is_empty() {
                    cur.head = w.clone();
                } else if cur.head == "with" && cur.depth == 0 && DML.contains(&w.as_str()) {
                    cur.with_main = true;
                }
                if tsql && TSQL_BATCH.contains(&w.as_str()) {
                    cur.batch = true;
                }
                if cur.head == "create" && w == "trigger" {
                    cur.trigger = true;
                }
                cur.last_word = Some(w);
                cur.last_ch = b[i - 1];
                cur.has_code = true;
            }
        };
        for i in s0..s1 {
            let kind = k[i] & KIND;
            match kind {
                CODE if is_word_byte(b[i]) => {
                    word.get_or_insert(i);
                }
                CODE => {
                    finish(&mut cur, &mut word, i);
                    if !b[i].is_ascii_whitespace() {
                        cur.last_ch = b[i];
                        cur.last_word = None;
                        cur.has_code = true;
                        match b[i] {
                            b'(' => cur.depth += 1,
                            b')' => cur.depth -= 1,
                            _ => {}
                        }
                    }
                }
                QUOTED => {
                    finish(&mut cur, &mut word, i);
                    cur.last_ch = b'\'';
                    cur.last_word = None;
                    cur.has_code = true;
                }
                _ => finish(&mut cur, &mut word, i),
            }
            // só olha começos de linha fora de string/comentário, parênteses, blocos e lotes T-SQL
            if b[i] != b'\n' || kind != CODE || k[i] & QUIET != 0 || cur.depth > 0 || cur.batch {
                continue;
            }
            let ls = i + 1;
            let le = script[ls..s1].find('\n').map_or(s1, |p| ls + p);
            let line = &script[ls..le];
            if line.trim().is_empty() {
                blank_before = true;
                continue;
            }
            let indent = line.len() - line.trim_start().len();
            if k.get(ls + indent).is_none_or(|x| x & KIND != CODE) {
                continue; // linha começa com comentário: fica com a instrução atual
            }
            if !cur.has_code {
                blank_before = false;
                continue;
            }
            let fw = first_word(line);
            let head = cur.head.as_str();
            let last = cur.last_word.as_deref();
            let continues = match last {
                Some(w) => CONTINUES.contains(&w),
                None => matches!(cur.last_ch, b',' | b'(' | b'=' | b'+' | b'-' | b'|' | b'*' | b'/' | b'<' | b'>'),
            };
            let nested = (matches!(fw.as_str(), "select" | "with" | "values")
                && matches!(head, "insert" | "create" | "replace" | "merge" | "declare" | "explain" | "upsert"))
                || (head == "with" && !cur.with_main && (DML.contains(&fw.as_str()) || fw == "with"));
            // UPDATE t\nSET ..., INSERT ... SET (MySQL), ALTER ... SET DEFAULT
            let set_cont = fw == "set" && matches!(head, "update" | "insert" | "replace" | "merge" | "alter" | "create" | "with");
            // ON CONFLICT ... DO\nUPDATE (PG), ON DUPLICATE KEY\nUPDATE (MySQL)
            let upsert = matches!(fw.as_str(), "update" | "set") && matches!(last, Some("do" | "key"));
            // ALTER TABLE t\nALTER COLUMN a / DROP CONSTRAINT x / ADD b int
            let clause = head == "alter"
                && matches!(fw.as_str(), "alter" | "drop" | "add" | "rename")
                && !OBJECT_KINDS.contains(&first_word(&line.trim_start()[fw.len()..]).as_str());
            // CREATE TRIGGER ...\nEXECUTE FUNCTION f() (PG); CREATE RULE ... DO [ALSO|INSTEAD]\nUPDATE ...
            let create_cont = head == "create"
                && ((cur.trigger && fw == "execute") || matches!(last, Some("do" | "also" | "instead")));
            let starts = STARTERS.contains(&fw.as_str()) && !continues && !nested && !set_cont && !upsert && !clause && !create_cont;
            if blank_before || starts {
                push(script, k, seg, i, &mut out);
                seg = ls;
                cur = Cur::default();
            }
            blank_before = false;
        }
        finish(&mut cur, &mut word, s1);
        let reps = sc.reps[si];
        // lote T-SQL (DECLARE, IF...) continua depois do `;` até o GO
        carry = tsql && cur.batch && reps == 0 && si + 1 < sc.segs.len();
        if carry {
            cur.last_ch = b';';
            cur.last_word = None;
            continue;
        }
        push(script, k, seg, s1, &mut out);
        if reps >= 1 {
            if repeat && reps > 1 {
                let one: Vec<Statement> = out[batch..].to_vec();
                for _ in 1..reps {
                    out.extend(one.iter().cloned());
                }
            }
            batch = out.len();
        }
    }
    out
}

/// Instrução que contém (ou termina logo antes de) `offset` (modo do editor: `split_smart`).
pub fn statement_at(script: &str, offset: usize, driver: Option<DriverKind>) -> Option<Statement> {
    let stmts = split_smart(script, driver);
    stmts
        .iter()
        .find(|s| offset >= s.start && offset <= s.end)
        .or_else(|| stmts.iter().rev().find(|s| s.end <= offset))
        .cloned()
}

/// Trecho de WHERE/ORDER BY (aba de dados) sem segunda instrução: nenhum `;`,
/// linha GO/DELIMITER, nem string/comentário sem fechar fora de strings e comentários.
pub fn is_single_fragment(fragment: &str, driver: Option<DriverKind>) -> bool {
    readings(fragment, driver).iter().all(|(t, d)| {
        let sc = scan(t, *d);
        !sc.unterminated && sc.semis == 0 && sc.seps == 0
    })
}

/// Trechos de código (fora de strings, identificadores entre aspas,
/// comentários e corpos `$tag$`), como pares de offsets em bytes.
fn code_spans(script: &str, d: Dialect) -> Vec<(usize, usize)> {
    let k = scan(script, d).kinds;
    let mut out = Vec::new();
    let mut i = 0;
    while i < k.len() {
        if k[i] & KIND != CODE {
            i += 1;
            continue;
        }
        let a = i;
        while i < k.len() && k[i] & KIND == CODE {
            i += 1;
        }
        out.push((a, i));
    }
    out
}

/// Ocorrências de `${nome}` fora de strings/comentários: (início, fim, nome).
fn placeholders(script: &str) -> Vec<(usize, usize, &str)> {
    let mut out = Vec::new();
    for (from, to) in code_spans(script, Dialect::default()) {
        let s = &script[from..to];
        let b = s.as_bytes();
        let mut i = 0;
        while i + 2 < b.len() {
            if b[i] == b'$' && b[i + 1] == b'{'
                && let Some(close) = s[i + 2..].find('}') {
                    let name = &s[i + 2..i + 2 + close];
                    let ok = name.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
                        && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.');
                    if ok {
                        out.push((from + i, from + i + 3 + close, name));
                        i += 3 + close;
                        continue;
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
fn named_params(script: &str, d: Dialect) -> Vec<(usize, usize, &str)> {
    let b = script.as_bytes();
    let mut out = Vec::new();
    for (from, to) in code_spans(script, d) {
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
    // (BT6a) sem o driver aqui: a leitura genérica também entende E'...' com `\'`
    // (senão `E'it\'s :nao'` pede `:nao`)
    let mut out: Vec<String> = Vec::new();
    for (_, _, n) in named_params(script, Dialect { estr: true, ..Dialect::default() }) {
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
    for (a, z, n) in named_params(script, Dialect::of(driver)) {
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


/// Palavras que alteram dados, estrutura, sessão ou executam código, em qualquer
/// posição (T-SQL não exige `;` entre instruções: `select 1 delete from t`).
const WRITE_WORDS: &[&str] = &[
    "insert", "update", "delete", "merge", "upsert", "replace", "drop", "create", "alter", "truncate", "rename",
    "grant", "revoke", "deny", "exec", "execute", "call", "do", "set", "into", "copy", "vacuum", "reindex", "cluster",
    "load", "handler", "import", "lock", "unlock", "refresh", "dbcc", "kill", "shutdown", "backup", "restore",
    "checkpoint", "reconfigure", "enable", "disable", "updatetext", "writetext", "receive", "send", "attach",
    "detach", "notify", "openquery", "openrowset", "opendatasource",
    // funções com efeito colateral (PG)
    "setval", "nextval", "set_config", "dblink_exec", "pg_terminate_backend", "pg_cancel_backend", "pg_reload_conf",
    "lo_import", "lo_export", "lo_unlink",
];
/// Também nomes de função comuns: só contam quando NÃO vêm seguidas de `(`.
const FUNC_OK: &[&str] = &["replace", "insert", "truncate"];
/// Contam só seguidas de ON (COMMENT ON / LABEL ON).
const ON_WORDS: &[&str] = &["comment", "label"];

/// Próximo byte de código (pulando espaços e comentários); `'` para string.
fn next_code_byte(b: &[u8], k: &[u8], mut i: usize) -> Option<u8> {
    while i < b.len() {
        match k[i] & KIND {
            QUOTED => return Some(b'\''),
            CODE if !b[i].is_ascii_whitespace() => return Some(b[i]),
            _ => i += 1,
        }
    }
    None
}

/// T-SQL: também estas, em qualquer posição (o lote não exige `;`): transação,
/// troca de banco/contexto, BULK, Service Broker, WAITFOR, OPENXML.
const TSQL_WRITE: &[&str] = &[
    "commit", "rollback", "use", "setuser", "revert", "bulk", "waitfor", "move", "get", "add", "conversation", "openxml",
];
/// Funções com efeito colateral: contam seguidas de `(`, também entre aspas
/// (`"setval"(...)`) ou qualificadas (`pg_catalog.setval`).
const WRITE_FUNCS: &[&str] = &[
    "setval", "nextval", "set_config", "dblink", "dblink_exec", "dblink_send_query", "pg_terminate_backend",
    "pg_cancel_backend", "pg_reload_conf", "lo_import", "lo_export", "lo_unlink", "lo_from_bytea", "lo_create", "lo_creat",
    "lo_put", "lo_truncate", "lo_truncate64", "lo_open", "lowrite", "pg_switch_wal", "pg_switch_xlog", "pg_promote",
    "pg_create_restore_point", "pg_rotate_logfile", "pg_logical_emit_message", "pg_notify", "pg_backup_start",
    "pg_backup_stop", "pg_start_backup", "pg_stop_backup", "pg_wal_replay_pause", "pg_wal_replay_resume",
    "pg_create_physical_replication_slot", "pg_create_logical_replication_slot", "pg_drop_replication_slot",
    "pg_replication_slot_advance", "pg_file_write", "pg_file_unlink", "pg_file_rename", "pg_import_system_collations",
    "pg_log_backend_memory_contexts",
    // SQLite, MySQL
    "load_extension", "get_lock", "release_lock", "release_all_locks",
];
/// Prefixos de famílias de funções com efeito (advisory locks, reset de estatísticas...).
const WRITE_FUNC_PREFIX: &[&str] = &[
    "pg_advisory", "pg_try_advisory", "pg_stat_reset", "pg_replication_origin", "pg_wal_replay",
    // dblink abre outra conexão (fora do READ ONLY da sessão); binary_upgrade_* mexe no catálogo
    "dblink", "binary_upgrade_", "pg_logical_slot_get_", "pg_stat_statements_reset",
];

fn write_func(name: &str) -> bool {
    WRITE_FUNCS.contains(&name) || WRITE_FUNC_PREFIX.iter().any(|p| name.starts_with(p))
}

/// Palavra colada a um literal numérico/money (`1e0delete`, `1.e0delete`, `$1delete`,
/// `€delete`, `0xdelete`): T-SQL separa o número da palavra seguinte, então a
/// palavra inteira é suspeita se contiver qualquer palavra de escrita.
fn glued(sql: &str, words: &[(String, usize, usize)], n: usize) -> bool {
    let (w, a, _) = &words[n];
    let first = w.chars().next().unwrap_or(' ');
    if first.is_ascii_digit() || first == '$' || (!first.is_ascii() && !first.is_alphabetic()) {
        return true;
    }
    // `1.e0delete`: a palavra vem logo depois de `<número>.`
    *a > 0
        && sql.as_bytes()[a - 1] == b'.'
        && n > 0
        && words[n - 1].2 == a - 1
        && words[n - 1].0.starts_with(|c: char| c.is_ascii_digit() || c == '$')
}

/// Identificador entre aspas em `i` (`"x"`, `` `x` ``, `[x]`, PG `U&"x"` com ou sem
/// UESCAPE), em minúsculas e decodificado: (nome, fim, incluindo o UESCAPE '?').
fn quoted_ident(sql: &str, k: &[u8], i: usize, d: Dialect) -> (String, usize) {
    let b = sql.as_bytes();
    let close = if b[i] == b'[' { b']' } else { b[i] };
    let z = skip_quoted(b, i, close, false).0.min(b.len());
    let raw = sql[i + 1..z.saturating_sub(1).max(i + 1)].replace(if close == b']' { "]]" } else if close == b'`' { "``" } else { "\"\"" }, &(close as char).to_string());
    let uamp = matches!(d.f, Fam::Postgres | Fam::Generic)
        && b[i] == b'"'
        && i >= 2
        && b[i - 1] == b'&'
        && matches!(b[i - 2], b'U' | b'u')
        && (i < 3 || !is_word_byte(b[i - 3]));
    if !uamp {
        return (raw.to_lowercase(), z);
    }
    let (esc, z) = uescape(b, k, z).unwrap_or(('\\', z));
    (pg_unescape(&raw, esc).to_lowercase(), z)
}

/// `UESCAPE 'c'` depois de um `U&"..."`: (caractere, fim).
fn uescape(b: &[u8], k: &[u8], mut j: usize) -> Option<(char, usize)> {
    while j < b.len() && (k[j] & KIND == COMMENT || (k[j] & KIND == CODE && b[j].is_ascii_whitespace())) {
        j += 1;
    }
    if !(b.len() >= j + 7 && b[j..j + 7].eq_ignore_ascii_case(b"uescape") && !b.get(j + 7).is_some_and(|c| is_word_byte(*c))) {
        return None;
    }
    j += 7;
    while j < b.len() && (k[j] & KIND == COMMENT || (k[j] & KIND == CODE && b[j].is_ascii_whitespace())) {
        j += 1;
    }
    if b.get(j) != Some(&b'\'') {
        return None;
    }
    let e = skip_quoted(b, j, b'\'', false).0;
    let lit = std::str::from_utf8(&b[j + 1..e.saturating_sub(1).max(j + 1)]).ok()?.replace("''", "'");
    let mut cs = lit.chars();
    match (cs.next(), cs.next()) {
        (Some(c), None) => Some((c, e)),
        _ => None,
    }
}

/// Decodifica o corpo de `U&"..."`: `\XXXX`, `\+XXXXXX` e `\\` (com `esc` no lugar de `\`).
fn pg_unescape(raw: &str, esc: char) -> String {
    let cs: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let hex = |from: usize, n: usize| -> Option<char> {
        let h: String = cs.get(from..from + n)?.iter().collect();
        char::from_u32(u32::from_str_radix(&h, 16).ok()?)
    };
    let mut i = 0;
    while i < cs.len() {
        if cs[i] != esc {
            out.push(cs[i]);
            i += 1;
        } else if cs.get(i + 1) == Some(&esc) {
            out.push(esc);
            i += 2;
        } else if cs.get(i + 1) == Some(&'+') && let Some(c) = hex(i + 2, 6) {
            out.push(c);
            i += 8;
        } else if let Some(c) = hex(i + 1, 4) {
            out.push(c);
            i += 5;
        } else {
            out.push(cs[i]);
            i += 1;
        }
    }
    out
}

/// Fim da ficha QUOTED que começa em `a` (até o próximo byte que não é QUOTED ou
/// que abre outra ficha).
fn quoted_end(k: &[u8], a: usize) -> usize {
    let mut i = a + 1;
    while i < k.len() && k[i] & KIND == QUOTED && k[i] & QSTART == 0 {
        i += 1;
    }
    i
}

/// (BT6c) Procedures de sistema do SQL Server que só consultam catálogo/sessões.
/// sp_spaceused só com um argumento e sem @updateusage (esse roda DBCC UPDATEUSAGE).
const TSQL_SAFE_PROCS: &[&str] = &[
    "sp_help", "sp_helptext", "sp_helpindex", "sp_helpconstraint", "sp_helptrigger", "sp_helpdb", "sp_columns",
    "sp_tables", "sp_pkeys", "sp_fkeys", "sp_stored_procedures", "sp_sproc_columns", "sp_statistics",
    "sp_special_columns", "sp_databases", "sp_depends", "sp_who", "sp_who2", "sp_spaceused",
];

/// (BT6c) Logo depois de `z` vem uma variável `@x` (não `@@x`).
fn at_var(b: &[u8], k: &[u8], z: usize) -> bool {
    let mut i = z;
    while i < b.len() && (k[i] & KIND == COMMENT || (k[i] & KIND == CODE && b[i].is_ascii_whitespace())) {
        i += 1;
    }
    i + 1 < b.len() && k[i] & KIND == CODE && b[i] == b'@' && k[i + 1] & KIND == CODE && is_word_byte(b[i + 1]) && b[i + 1] != b'$'
}

/// (BT6c) `DECLARE @x tipo [= expr], ...`: só variável escalar (sem TABLE/CURSOR).
fn tsql_declare_ok(b: &[u8], k: &[u8], words: &[(String, usize, usize)], wi: usize, end: usize) -> bool {
    at_var(b, k, words[wi].2) && !words[wi..].iter().take_while(|w| w.1 < end).any(|w| matches!(w.0.as_str(), "table" | "cursor"))
}

/// (BT6c) Fichas de código em a..z: palavra minúscula, `'` (string), `id` ([x]/"x") ou o byte.
fn code_toks(sql: &str, k: &[u8], a: usize, z: usize) -> Vec<String> {
    let b = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = a;
    while i < z {
        match k[i] & KIND {
            QUOTED => {
                out.push(if b[i] == b'\'' { "'".into() } else { "id".into() });
                i = quoted_end(k, i);
            }
            CODE if is_word_byte(b[i]) => {
                let s = i;
                while i < z && k[i] & KIND == CODE && is_word_byte(b[i]) {
                    i += 1;
                }
                out.push(sql[s..i].to_lowercase());
            }
            CODE if !b[i].is_ascii_whitespace() => {
                out.push((b[i] as char).to_string());
                i += 1;
            }
            _ => i += 1,
        }
    }
    out
}

/// (BT6c) Opções de sessão do T-SQL que só mudam o comportamento da conexão.
const TSQL_SAFE_SET: &[&str] = &[
    "nocount", "ansi_nulls", "ansi_warnings", "ansi_padding", "ansi_null_dflt_on", "quoted_identifier", "arithabort",
    "arithignore", "concat_null_yields_null", "numeric_roundabort", "xact_abort", "datefirst", "dateformat",
    "language", "textsize", "lock_timeout", "deadlock_priority", "statistics", "showplan_text", "showplan_all",
    "showplan_xml", "fmtonly", "noexec", "parseonly", "transaction",
];

/// (BT6c) `SET <opção de sessão> valor`: opção da lista e só palavras, números e strings
/// depois (`SET TRANSACTION` só com ISOLATION LEVEL). As palavras seguintes continuam
/// passando pela busca de escrita.
fn tsql_set_ok(t: &[String]) -> bool {
    let tk = |i: usize| t.get(i).map_or("", String::as_str);
    if !TSQL_SAFE_SET.contains(&tk(0)) || (tk(0) == "transaction" && (tk(1), tk(2)) != ("isolation", "level")) {
        return false;
    }
    t[1..].iter().all(|x| x == "'" || x == "," || x == "-" || x.bytes().next().is_some_and(is_word_byte))
}

/// (BT6c) Fichas depois do EXEC: `[sys.]sp_x [[@p =] valor [OUTPUT]] [, ...]` e nada mais
/// (valor = string, N'...', número, @var, nome ou [nome]). EXEC('...'), sp_executesql,
/// xp_*, `@rc = proc` e qualquer coisa a mais na instrução: não.
fn tsql_exec_ok(t: &[String]) -> bool {
    let tk = |i: usize| t.get(i).map_or("", String::as_str);
    let mut i = 0;
    if tk(0) == "sys" && tk(1) == "." {
        i = 2;
    }
    let name = tk(i);
    if !TSQL_SAFE_PROCS.contains(&name) {
        return false;
    }
    if name == "sp_spaceused" && t.iter().any(|x| x == "," || x == "updateusage") {
        return false;
    }
    i += 1;
    let word = |s: &str| s.bytes().next().is_some_and(is_word_byte);
    while i < t.len() {
        if tk(i) == "@" && tk(i + 2) == "=" {
            if !word(tk(i + 1)) {
                return false;
            }
            i += 3;
        }
        match tk(i) {
            "'" | "id" => i += 1,
            "n" if tk(i + 1) == "'" => i += 2,
            "@" if word(tk(i + 1)) => i += 2,
            "-" | "+" if tk(i + 1).starts_with(|c: char| c.is_ascii_digit()) => i += 2,
            w if word(w) => i += 1,
            _ => return false,
        }
        if matches!(tk(i), "output" | "out") {
            i += 1;
        }
        match tk(i) {
            "" => return true,
            "," => i += 1,
            _ => return false,
        }
    }
    true
}

/// Primeira violação de somente leitura (palavra em maiúsculas), ou None.
fn write_with(sql: &str, d: Dialect, first_ok: &[&str]) -> Option<String> {
    let sc = scan(sql, d);
    if sc.unterminated {
        return Some("STRING/COMENTÁRIO SEM FECHAR".into());
    }
    let b = sql.as_bytes();
    let k = &sc.kinds;
    let tsql = d.f == Fam::MsSql;
    // palavras de código: (texto minúsculo, início, fim)
    let mut words: Vec<(String, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let kind = k[i] & KIND;
        if kind == CODE && is_word_byte(b[i]) {
            let a = i;
            while i < b.len() && k[i] & KIND == CODE && is_word_byte(b[i]) {
                i += 1;
            }
            words.push((sql[a..i].to_lowercase(), a, i));
        } else if kind == QUOTED && k[i] & QSTART != 0 && matches!(b[i], b'"' | b'`' | b'[') {
            // identificador entre aspas chamado como função: `"setval"(...)`. Só no
            // começo de uma ficha: `[`/`"`/crase dentro de '...' é texto, e o `scan` só
            // abre crase/colchete nos dialetos que os têm (B1)
            let a = i;
            let (name, z) = quoted_ident(sql, k, i, d);
            if next_code_byte(b, k, z) == Some(b'(') && write_func(&name) {
                return Some(name.to_uppercase());
            }
            // `z` passa do fim da ficha só com o UESCAPE '?' do PG
            i = quoted_end(k, a).max(z);
        } else {
            i += 1;
        }
    }
    // cada instrução começa com uma palavra de leitura (instruções e palavras em ordem:
    // um cursor só, linear)
    let mut wi = 0;
    // (BT6c) EXEC de procedure de sistema só de consulta: esse EXEC não conta como escrita
    let mut exec_ok: Vec<usize> = Vec::new();
    // (BT6c) SET de opção de sessão (NOCOUNT, ANSI_WARNINGS, ...) validado
    let mut set_ok: Vec<usize> = Vec::new();
    for st in statements(sql, &sc) {
        while wi < words.len() && words[wi].1 < st.start {
            wi += 1;
        }
        let first = words.get(wi).filter(|w| w.1 < st.end).map(|w| w.0.as_str());
        match first {
            Some(f) if first_ok.contains(&f) => {}
            // (BT6c) T-SQL: DECLARE de variável escalar, SET @var e EXEC sp_help* liberados;
            // o resto do texto continua passando pela busca de palavras de escrita abaixo
            Some("declare") if tsql && tsql_declare_ok(b, k, &words, wi, st.end) => {}
            Some("set") if tsql && at_var(b, k, words[wi].2) => {}
            Some("set") if tsql && tsql_set_ok(&code_toks(sql, k, words[wi].2, st.end)) => set_ok.push(wi),
            Some("exec" | "execute") if tsql && tsql_exec_ok(&code_toks(sql, k, words[wi].2, st.end)) => exec_ok.push(wi),
            Some(f) => return Some(f.to_uppercase()),
            None => return Some(st.text.chars().take(20).collect::<String>().to_uppercase()),
        }
    }
    let word = |n: usize| words.get(n).map_or("", |x| x.0.as_str());
    for (n, (w, _, z)) in words.iter().enumerate() {
        let prev = n.checked_sub(1).map(|p| words[p].0.as_str());
        // (BT6c) EXEC já validado; `SET @var = ...` só muda variável
        if exec_ok.contains(&n) || set_ok.contains(&n) || (tsql && w == "set" && at_var(b, k, *z)) {
            continue;
        }
        let hit = if glued(sql, &words, n) {
            WRITE_WORDS.iter().chain(ON_WORDS).chain(if tsql { TSQL_WRITE } else { &[] }).any(|x| w.contains(x))
                || (tsql && (w.contains("begin") || w.contains("save")))
        } else if ON_WORDS.contains(&w.as_str()) {
            word(n + 1) == "on"
        } else if WRITE_WORDS.contains(&w.as_str()) {
            !(FUNC_OK.contains(&w.as_str()) && next_code_byte(b, k, *z) == Some(b'('))
                // CHARACTER SET utf8 (CAST/CONVERT)
                && !(w == "set" && matches!(prev, Some("character" | "char")))
        } else if tsql && TSQL_WRITE.contains(&w.as_str()) {
            true
        } else if tsql && matches!(w.as_str(), "begin" | "save") {
            // BEGIN TRAN / SAVE TRAN (sem `;`: `select 1 begin tran`)
            matches!(word(n + 1), "tran" | "transaction" | "distributed")
        } else if w == "next" {
            // NEXT VALUE FOR seq (SQL Server, Db2) incrementa a sequência
            word(n + 1) == "value" && word(n + 2) == "for"
        } else {
            write_func(w) && next_code_byte(b, k, *z) == Some(b'(')
        };
        if hit {
            return Some(w.to_uppercase());
        }
    }
    None
}

/// Só leitura: toda instrução começa com SELECT/WITH/VALUES/TABLE (ou uma das
/// `extra`, ex. SHOW) e nenhuma palavra de escrita/DDL/EXEC aparece fora de strings
/// e comentários, em todas as leituras possíveis de `\` no dialeto. Texto sem
/// instrução nenhuma (vazio, só comentários) conta como leitura.
pub fn is_read_only(sql: &str, driver: Option<DriverKind>, extra: &[&str]) -> bool {
    write_word(sql, driver, extra).is_none()
}

/// Mesma regra de `is_read_only`, devolvendo a palavra que impede (para a mensagem
/// de erro). Classificador único: perfil (guard/Confirmar) e conexão somente
/// leitura do SQL Server usam este.
pub fn write_word(sql: &str, driver: Option<DriverKind>, extra: &[&str]) -> Option<String> {
    let mut ok: Vec<&str> = vec!["select", "with", "values", "table"];
    ok.extend_from_slice(extra);
    readings(sql, driver).iter().find_map(|(t, d)| write_with(t, *d, &ok))
}

/// Parâmetros que uma sessão somente leitura do PG pode mudar com SET/RESET (nenhum
/// mexe em `transaction_read_only`/`default_transaction_read_only`).
const PG_SAFE_SET: &[&str] = &[
    "search_path", "timezone", "time", "datestyle", "intervalstyle", "extra_float_digits", "statement_timeout",
    "lock_timeout", "idle_in_transaction_session_timeout", "application_name", "client_min_messages", "work_mem",
    "bytea_output", "client_encoding", "names",
];

/// PG somente leitura (`READ ONLY` da sessão): o que poderia desfazê-lo ou escapar
/// dele. SET/RESET fora de [`PG_SAFE_SET`] (nome decodificado: `U&"..."` e UESCAPE),
/// `SET TRANSACTION`/`SESSION CHARACTERISTICS` com READ WRITE, DISCARD, DO, LOAD,
/// ALTER SYSTEM, `set_config`, dblink e as demais funções com efeito fora da
/// transação, em todas as leituras de `\`. Devolve a palavra que impede.
pub fn pg_ro_violation(sql: &str) -> Option<String> {
    readings(sql, Some(DriverKind::Postgres)).iter().find_map(|(t, d)| pg_ro_with(t, *d))
}

fn pg_ro_with(sql: &str, d: Dialect) -> Option<String> {
    let sc = scan(sql, d);
    if sc.unterminated {
        return Some("STRING/COMENTÁRIO SEM FECHAR".into());
    }
    let b = sql.as_bytes();
    let k = &sc.kinds;
    // fichas de código: (texto minúsculo decodificado, início, fim)
    let mut toks: Vec<(String, usize, usize)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let kind = k[i] & KIND;
        if kind == CODE && is_word_byte(b[i]) {
            let a = i;
            while i < b.len() && k[i] & KIND == CODE && is_word_byte(b[i]) {
                i += 1;
            }
            toks.push((sql[a..i].to_lowercase(), a, i));
        } else if kind == QUOTED && k[i] & QSTART != 0 && b[i] == b'"' {
            let a = i;
            let (name, z) = quoted_ident(sql, k, i, d);
            // `U&` antes das aspas não é uma palavra à parte
            if toks.last().is_some_and(|t| t.0 == "u" && t.2 + 1 == a) {
                toks.pop();
            }
            toks.push((name, a, z.max(a + 1)));
            i = quoted_end(k, a).max(z);
        } else if kind == QUOTED {
            // string: pula a ficha inteira, marcando a posição (um valor, não um nome)
            let a = i;
            i = quoted_end(k, a);
            toks.push(("'".into(), a, i));
        } else {
            i += 1;
        }
    }
    let tok = |n: usize| toks.get(n).map_or("", |t| t.0.as_str());
    let mut ti = 0;
    for st in statements(sql, &sc) {
        while ti < toks.len() && toks[ti].1 < st.start {
            ti += 1;
        }
        let f = ti;
        if toks.get(f).is_none_or(|t| t.1 >= st.end) {
            continue;
        }
        let first = tok(f);
        let in_st = || toks.get(f..).unwrap_or(&[]).iter().take_while(|t| t.1 < st.end);
        let bad = match first {
            "discard" | "do" | "load" | "notify" => true,
            // COPY ... TO/FROM PROGRAM roda comando no servidor; COPY ... TO 'arquivo'
            // grava no disco do servidor (COPY TO STDOUT / FROM STDIN seguem liberados)
            "copy" => {
                let ts: Vec<&str> = in_st().map(|t| t.0.as_str()).collect();
                ts.iter().enumerate().any(|(n, w)| {
                    *w == "program"
                        || (matches!(*w, "to" | "from")
                            && match ts.get(n + 1).copied() {
                                Some("'") => true,
                                // E'...', U&'...'
                                Some("e" | "u") => ts.get(n + 2) == Some(&"'"),
                                _ => false,
                            })
                })
            }
            "alter" => tok(f + 1) == "system",
            "set" | "reset" => {
                let mut n = f + 1;
                if matches!(tok(n), "session" | "local") && first == "set" {
                    n += 1;
                }
                match tok(n) {
                    "transaction" | "characteristics" => {
                        // só nível de isolamento / READ ONLY / DEFERRABLE
                        toks.get(n..).unwrap_or(&[]).iter().take_while(|t| t.1 < st.end).any(|t| t.0 == "write")
                    }
                    "session" if tok(n + 1) == "characteristics" => {
                        toks.get(n..).unwrap_or(&[]).iter().take_while(|t| t.1 < st.end).any(|t| t.0 == "write")
                    }
                    name => !PG_SAFE_SET.contains(&name) || (name == "time" && tok(n + 1) != "zone"),
                }
            }
            _ => false,
        };
        if bad {
            return Some(first.to_uppercase());
        }
    }
    // funções com efeito (set_config, dblink...) em qualquer ponto, também entre aspas
    for (n, (w, _, z)) in toks.iter().enumerate() {
        if (write_func(w) || w == "set_config") && next_code_byte(b, k, *z) == Some(b'(') {
            return Some(w.to_uppercase());
        }
        // `begin read write`, `start transaction read write`
        if w == "read" && tok(n + 1) == "write" {
            return Some("READ WRITE".into());
        }
    }
    None
}

/// Só leitura de dados (SELECT/WITH sem DML/VALUES/TABLE): ANALYZE do explain pode
/// rodar sem pedir, e a consulta pode ser repetida depois de reconectar.
pub fn is_query(sql: &str, driver: Option<DriverKind>) -> bool {
    !split(sql, driver).is_empty() && is_read_only(sql, driver, &[])
}

/// Palavra antes de UPDATE/DELETE que faz deles parte de outra coisa, não uma
/// instrução: `FOR UPDATE`, `ON DELETE CASCADE`, `ON CONFLICT DO UPDATE`,
/// `ON DUPLICATE KEY UPDATE`, MERGE `THEN UPDATE`, gatilho `BEFORE/AFTER/OF/OR`,
/// `GRANT/REVOKE/DENY UPDATE`.
const NOT_DML_AFTER: &[&str] =
    &["for", "on", "do", "key", "then", "before", "after", "of", "or", "grant", "revoke", "deny", "references"];
/// Palavras que, na mesma profundidade, começam outra instrução (T-SQL dispensa `;`).
const DML_ENDERS: &[&str] = &[
    "select", "insert", "update", "delete", "merge", "end", "else", "exec", "execute", "declare", "if", "while", "return",
    "print", "begin", "commit", "rollback", "truncate", "drop", "create", "alter", "go",
];

/// R5: alguma instrução do texto é UPDATE ou DELETE sem WHERE no próprio nível
/// (WHERE de subconsulta não conta; strings e comentários são ignorados). Vale
/// também para DML dentro de WITH (`WITH x AS (...) DELETE FROM t`, CTE com
/// `DELETE ... RETURNING`) e para MySQL `DELETE ... LIMIT n`. TRUNCATE não entra.
/// Corpos de CREATE/ALTER (gatilhos, procedures) não rodam ao criar: ficam de fora.
pub fn missing_where(sql: &str, driver: Option<DriverKind>) -> bool {
    let d = Dialect::of(driver);
    let sc = scan(sql, d);
    let b = sql.as_bytes();
    let k = &sc.kinds;
    split_smart(sql, driver).iter().any(|st| {
        // fichas de código da instrução: palavra minúscula ou pontuação (`(`, `)`, `,`, `.`, `;`)
        let mut toks: Vec<String> = Vec::new();
        let mut i = st.start;
        while i < st.end {
            let kind = k[i] & KIND;
            if kind == CODE && is_word_byte(b[i]) {
                let a = i;
                while i < st.end && k[i] & KIND == CODE && is_word_byte(b[i]) {
                    i += 1;
                }
                toks.push(sql[a..i].to_lowercase());
                continue;
            }
            if kind == QUOTED && k[i] & QSTART != 0 {
                toks.push("'".into());
            } else if kind == CODE && matches!(b[i], b'(' | b')' | b',' | b'.' | b';') {
                toks.push((b[i] as char).to_string());
            }
            i += 1;
        }
        if matches!(toks.first().map(String::as_str), Some("create" | "alter" | "grant" | "revoke" | "deny" | "comment")) {
            return false;
        }
        let mut depth = 0i32;
        for (n, t) in toks.iter().enumerate() {
            match t.as_str() {
                "(" => depth += 1,
                ")" => depth -= 1,
                "update" | "delete" => {
                    let prev = n.checked_sub(1).map(|p| toks[p].as_str());
                    let next = toks.get(n + 1).map(String::as_str);
                    // `t.update`, `a, delete`, T-SQL `UPDATE(col)`, `UPDATE STATISTICS`
                    if prev.is_some_and(|p| NOT_DML_AFTER.contains(&p) || p == "," || p == ".")
                        || matches!(next, Some("(" | "." | "statistics"))
                    {
                        continue;
                    }
                    let mut dd = depth;
                    let mut has_where = false;
                    for w in &toks[n + 1..] {
                        match w.as_str() {
                            "(" => dd += 1,
                            ")" => {
                                dd -= 1;
                                if dd < depth {
                                    break;
                                }
                            }
                            ";" if dd == depth => break,
                            "where" if dd == depth => {
                                has_where = true;
                                break;
                            }
                            x if dd == depth && DML_ENDERS.contains(&x) => break,
                            _ => {}
                        }
                    }
                    if !has_where {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    })
}

/// Valor (string, `$$...$$` ou, com `bare`, palavra solta) a partir de `p`, pulando
/// espaços, `=`, `(` e um PASSWORD opcional: (início, fim) do trecho a esconder.
fn secret_value(b: &[u8], p: usize, bare: bool) -> Option<(usize, usize)> {
    let skip = |mut j: usize| {
        while j < b.len() && (b[j].is_ascii_whitespace() || b[j] == b'=' || b[j] == b'(') {
            j += 1;
        }
        j
    };
    let mut j = skip(p);
    let word_at = |j: usize, w: &[u8]| {
        b.len() >= j + w.len()
            && b[j..j + w.len()].eq_ignore_ascii_case(w)
            && !b.get(j + w.len()).is_some_and(|c| is_word_byte(*c))
    };
    // IDENTIFIED BY PASSWORD 'hash', SET PASSWORD = PASSWORD('x')
    if word_at(j, b"password") {
        j = skip(j + 8);
    }
    // N'...' (SQL Server), E'...' (PG)
    if matches!(b.get(j), Some(b'N' | b'n' | b'E' | b'e')) && b.get(j + 1) == Some(&b'\'') {
        j += 1;
    }
    match b.get(j)? {
        &q @ (b'\'' | b'"') => {
            // sem saber o dialeto: o fim mais longo entre ler `\` como escape ou não
            let z = skip_quoted(b, j, q, true).0.max(skip_quoted(b, j, q, false).0);
            Some((j, z))
        }
        b'$' => {
            let t = dollar_tag(b, j)?;
            let z = find_from(b, j + t.len(), t).map_or(b.len(), |e| e + t.len());
            Some((j, z))
        }
        c if bare && is_word_byte(*c) && !word_at(j, b"random") => {
            let mut z = j;
            while z < b.len() && is_word_byte(b[z]) {
                z += 1;
            }
            Some((j, z))
        }
        _ => None,
    }
}

/// Depois de IDENTIFIED: `BY`, ou `WITH plugin BY/AS` (MySQL); posição do valor.
fn after_identified(b: &[u8], mut j: usize) -> Option<usize> {
    let ws = |mut j: usize| {
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        j
    };
    let word = |j: usize| {
        let mut z = j;
        while z < b.len() && is_word_byte(b[z]) {
            z += 1;
        }
        (String::from_utf8_lossy(&b[j..z]).to_ascii_lowercase(), z)
    };
    j = ws(j);
    let (w, z) = word(j);
    match w.as_str() {
        "by" => Some(z),
        "with" => {
            let j = ws(z);
            // nome do plugin, solto ou entre aspas
            let z = match b.get(j) {
                Some(&q @ (b'\'' | b'"' | b'`')) => skip_quoted(b, j, q, false).0,
                _ => word(j).1,
            };
            let (w, z) = word(ws(z));
            matches!(w.as_str(), "by" | "as").then_some(z)
        }
        _ => None,
    }
}

/// `PASSWORD FOR usuário@host =` (MySQL): posição do `=` depois do usuário.
fn after_for(b: &[u8], mut j: usize) -> Option<usize> {
    while j < b.len() && b[j].is_ascii_whitespace() {
        j += 1;
    }
    if !(b.len() >= j + 3 && b[j..j + 3].eq_ignore_ascii_case(b"for") && !b.get(j + 3).is_some_and(|c| is_word_byte(*c))) {
        return None;
    }
    j += 3;
    while j < b.len() {
        match b[j] {
            b'=' => return Some(j),
            q @ (b'\'' | b'"' | b'`') => j = skip_quoted(b, j, q, true).0,
            c if c.is_ascii_whitespace() || is_word_byte(c) || matches!(c, b'@' | b'.' | b'%' | b'-') => j += 1,
            _ => return None,
        }
    }
    None
}

/// Esconde a senha depois de PASSWORD / IDENTIFIED BY / IDENTIFIED WITH x BY / SECRET
/// (histórico não guarda senhas).
pub fn redact_secrets(sql: &str) -> String {
    let b = sql.as_bytes();
    let k = scan(sql, Dialect::default()).kinds;
    let mut out = String::with_capacity(sql.len());
    let mut last = 0;
    let mut i = 0;
    while i < b.len() {
        if k[i] & KIND != CODE || !is_word_byte(b[i]) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < b.len() && is_word_byte(b[j]) {
            j += 1;
        }
        let w = sql[i..j].to_ascii_lowercase();
        let found = match w.as_str() {
            // MySQL SET PASSWORD FOR u@h = '...'
            "password" if let Some(e) = after_for(b, j) => secret_value(b, e, false),
            "password" | "old_password" | "secret" => secret_value(b, j, false),
            // CHANGE REPLICATION SOURCE TO SOURCE_PASSWORD = '...' (MASTER_PASSWORD...)
            x if x.ends_with("_password") => secret_value(b, j, false),
            "identified" => after_identified(b, j).and_then(|p| secret_value(b, p, true)),
            _ => None,
        };
        let Some((a, z)) = found else {
            i = j;
            continue;
        };
        out.push_str(&sql[last..a]);
        out.push_str("'***'");
        (last, i) = (z, z);
        // MySQL: IDENTIFIED BY 'nova' REPLACE 'antiga'
        let mut r = z;
        while r < b.len() && b[r].is_ascii_whitespace() {
            r += 1;
        }
        if w == "identified" && b.len() >= r + 7 && b[r..r + 7].eq_ignore_ascii_case(b"replace")
            && let Some((a, z)) = secret_value(b, r + 7, false) {
                out.push_str(&sql[last..a]);
                out.push_str("'***'");
                (last, i) = (z, z);
            }
    }
    out.push_str(&sql[last..]);
    redact_conn_strings(&out)
}

/// Senha dentro de string de conexão (`dblink_connect('host=x password=y')`,
/// `'...;PWD=y;'`): o valor vira `***`.
fn redact_conn_strings(sql: &str) -> String {
    let b = sql.as_bytes();
    let k = scan(sql, Dialect::default()).kinds;
    let mut out = String::with_capacity(sql.len());
    let mut last = 0;
    let mut i = 0;
    while i < b.len() {
        if k[i] & KIND != QUOTED || b[i] != b'\'' {
            i += 1;
            continue;
        }
        let a = i;
        while i < b.len() && k[i] & KIND == QUOTED {
            i += 1;
        }
        // dentro da string: chave=valor
        let mut j = a + 1;
        while j < i {
            let key = [&b"password"[..], b"pwd"].into_iter().find(|w| {
                b.len() >= j + w.len() && b[j..j + w.len()].eq_ignore_ascii_case(w) && !is_word_byte(b[j - 1])
            });
            let Some(key) = key else {
                j += 1;
                continue;
            };
            let mut v = j + key.len();
            while v < i && b[v] == b' ' {
                v += 1;
            }
            if b.get(v) != Some(&b'=') {
                j += key.len();
                continue;
            }
            v += 1;
            while v < i && b[v] == b' ' {
                v += 1;
            }
            // valor: `''entre aspas''` (aspas dobradas dentro da string) ou até espaço/;/'
            let e = if b[v..].starts_with(b"''") {
                find_from(b, v + 2, b"''").map_or(i, |p| p + 2).min(i)
            } else {
                let mut e = v;
                while e < i && !matches!(b[e], b' ' | b';' | b'\'' | b'\t' | b'\n' | b'\r') {
                    e += 1;
                }
                e
            };
            if e > v {
                out.push_str(&sql[last..v]);
                out.push_str("***");
                last = e;
            }
            j = e.max(j + 1);
        }
    }
    out.push_str(&sql[last..]);
    out
}

/// Empilha o trecho aparado, se tiver código (só comentários/espaços não vale).
fn push(script: &str, k: &[u8], from: usize, to: usize, out: &mut Vec<Statement>) {
    let b = script.as_bytes();
    let has_code = (from..to).any(|i| match k[i] & KIND {
        CODE => !b[i].is_ascii_whitespace(),
        QUOTED => true,
        _ => false,
    });
    if !has_code {
        return;
    }
    let raw = &script[from..to];
    let lead = raw.len() - raw.trim_start().len();
    let text = raw.trim();
    let start = from + lead;
    out.push(Statement { text: text.to_string(), start, end: start + text.len() });
}

fn is_line_start(b: &[u8], i: usize) -> bool {
    b[..i].iter().rev().take_while(|&&c| c != b'\n').all(|c| c.is_ascii_whitespace())
}

/// `E'...'` do PG (com `\` como escape): o `'` vem logo depois de um E solto.
fn e_prefix(b: &[u8], i: usize) -> bool {
    i > 0 && matches!(b[i - 1], b'E' | b'e') && (i < 2 || !is_word_byte(b[i - 2]))
}

/// Pula aspas até `close`; aspas dobradas ('it''s', `]]`) são escape, e `\` também
/// quando `backslash`. Devolve (fim, fechou).
fn skip_quoted(b: &[u8], start: usize, close: u8, backslash: bool) -> (usize, bool) {
    let mut i = start + 1;
    while i < b.len() {
        if backslash && b[i] == b'\\' {
            i += 2;
        } else if b[i] == close {
            if b.get(i + 1) == Some(&close) {
                i += 2;
            } else {
                return (i + 1, true);
            }
        } else {
            i += 1;
        }
    }
    (b.len(), false)
}

/// Comentário `/* */` (aninhado no PG e no SQL Server): (fim, fechou).
fn skip_block_comment(b: &[u8], start: usize, nested: bool) -> (usize, bool) {
    let mut depth = 0;
    let mut i = start;
    while i + 1 < b.len() {
        if b[i] == b'/' && b[i + 1] == b'*' && (nested || depth == 0) {
            depth += 1;
            i += 2;
        } else if b[i] == b'*' && b[i + 1] == b'/' {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return (i, true);
            }
        } else {
            i += 1;
        }
    }
    (b.len(), false)
}

/// Fim de um comentário de linha (no `\n`, que fica como código; com `cr`, também no `\r`).
fn line_end(b: &[u8], from: usize, cr: bool) -> usize {
    b[from..].iter().position(|&c| c == b'\n' || (cr && c == b'\r')).map_or(b.len(), |p| from + p)
}

/// Posição da próxima ocorrência de `pat` a partir de `from`.
fn find_from(b: &[u8], from: usize, pat: &[u8]) -> Option<usize> {
    if from > b.len() {
        return None;
    }
    b[from..].windows(pat.len()).position(|w| w == pat).map(|p| from + p)
}

/// `$$` ou `$tag$` no início de um corpo dollar-quoted.
fn dollar_tag(b: &[u8], i: usize) -> Option<&[u8]> {
    if i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_') {
        return None;
    }
    dollar_tag_at(b, i)
}

/// Como `dollar_tag`, sem olhar o byte anterior (o `scan` só chega aqui no começo de
/// um token). A etiqueta segue as regras de nome do PG, inclusive bytes não ASCII.
fn dollar_tag_at(b: &[u8], i: usize) -> Option<&[u8]> {
    let mut j = i + 1;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] >= 0x80) {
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
        split(s, None).into_iter().map(|s| s.text).collect()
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

    // (BT6a) E'' do PG com `\'`: o `:nao` está dentro da string
    #[test]
    fn params_skip_pg_e_strings() {
        assert!(params(r"SELECT E'it\'s :nao'").is_empty());
        assert!(params(r"select e'a\'b :x', 1").is_empty());
        assert_eq!(params(r"SELECT E'it\'s' AS a, :sim"), ["sim"]);
        assert_eq!(params(r"select E'\\' , :sim"), ["sim"]);
        // fora do E, `\` não escapa: 'C:\' fecha e :id é parâmetro
        assert_eq!(params(r"select 'C:\' as p where id = :id"), ["id"]);
        assert_eq!(params(r"select name'x\', :id"), ["id"]);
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
        assert!(is_query("-- c\nSELECT * from t", None));
        assert!(is_query("with x as (select 1) select * from x", None));
        assert!(!is_query("with x as (select 1) delete from t", None));
        assert!(!is_query("delete from t", None));
        assert!(!is_query("select * into nova from t", None));
        assert!(is_query("select 'delete' from t", None));
    }

    #[test]
    fn cursor_lookup() {
        let s = "select 1;\nselect 2;\n";
        assert_eq!(statement_at(s, 12, None).unwrap().text, "select 2");
        assert_eq!(statement_at(s, 0, None).unwrap().text, "select 1");
        assert_eq!(statement_at(s, s.len(), None).unwrap().text, "select 2");
    }

    #[test]
    fn smart_split_without_semicolons() {
        let s = "SELECT * FROM GXDB.LOTESPRE -- comentario\nSELECT * FROM GXDB.ENTR_INI_VD\nselect * from website.conc_prec;\n\n\nSELECT a\nFROM t\nWHERE x = 1\n\nselect 2";
        let t: Vec<_> = split_smart(s, None).into_iter().map(|x| x.text).collect();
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
        assert_eq!(statement_at(s, pos, None).unwrap().text, "SELECT * FROM GXDB.ENTR_INI_VD");
        // `;` continua funcionando como antes
        assert_eq!(split("select 1;\nselect 2", None).len(), 2);
    }

    #[test]
    fn smart_split_keeps_continuations() {
        let one = |s: &str| assert_eq!(split_smart(s, None).len(), 1, "{s}");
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

    use DriverKind::*;

    fn st(s: &str, d: Option<DriverKind>) -> Vec<String> {
        split(s, d).into_iter().map(|s| s.text).collect()
    }
    fn smart(s: &str, d: Option<DriverKind>) -> Vec<String> {
        split_smart(s, d).into_iter().map(|s| s.text).collect()
    }

    #[test]
    fn backslash_only_escapes_in_mysql_quotes() {
        // PG/SQLite/MSSQL/Db2/padrão: 'C:\' é literal completo
        for d in [None, Some(Postgres), Some(Sqlite), Some(MsSql), Some(Db2i)] {
            assert_eq!(st("select 'C:\\'; select 2", d), ["select 'C:\\'", "select 2"], "{d:?}");
        }
        // MySQL: \' escapa dentro de '...' e "..."
        assert_eq!(st("select 'it\\'s; ok'; select 2", Some(MySql)).len(), 2);
        assert_eq!(st("select \"a\\\"; b\"; select 2", Some(MariaDb)).len(), 2);
        // ... mas nunca dentro de crase
        assert_eq!(st("select 1 as `a\\`; delete from g", Some(MySql)), ["select 1 as `a\\`", "delete from g"]);
        // PG E'...' usa escape
        assert_eq!(st("select E'it\\'s; ok'; select 2", Some(Postgres)).len(), 2);
    }

    #[test]
    fn update_set_and_with_dml_stay_together() {
        for d in [None, Some(MySql), Some(Postgres), Some(MsSql), Some(Sqlite)] {
            assert_eq!(smart("update t\nset a = 1\nwhere b = 2;", d), ["update t\nset a = 1\nwhere b = 2"], "{d:?}");
            assert_eq!(smart("with a as (\n  select 1\n)\ninsert into t select * from a", d).len(), 1);
            assert_eq!(smart("with a as (select 1)\ndelete from t where x in (select * from a)", d).len(), 1);
        }
        // SET sozinho continua começando instrução
        assert_eq!(smart("select 1\nset @x = 1", Some(MsSql)).len(), 2);
        // T-SQL com DECLARE é um lote só (a variável vale no lote inteiro)
        assert_eq!(smart("declare @x int\nset @x = 1", Some(MsSql)).len(), 1);
        assert_eq!(smart("insert into t\nset a = 1", Some(MySql)).len(), 1);
        // WITH completo seguido de outra instrução
        assert_eq!(smart("with c as (select 1) select * from c\nupdate t set a = 1", None).len(), 2);
    }

    #[test]
    fn begin_end_bodies_are_one_statement() {
        let trig = "create trigger tr after insert on t\nbegin\n  update u set a = case when new.x > 0 then 1 else 0 end;\n  delete from v;\nend;\nselect 1;";
        assert_eq!(st(trig, Some(Sqlite)).len(), 2);
        let t = smart(trig, Some(Sqlite));
        assert_eq!(t.len(), 2);
        assert!(t[0].ends_with("end"), "{t:?}");
        let proc = "create procedure p()\nbegin\n  declare x int;\n  if x > 0 then\n    select 1;\n  end if;\n  while x < 3 do\n    set x = x + 1;\n  end while;\nend;\nselect 2";
        assert_eq!(smart(proc, Some(MySql)).len(), 2);
        let ms = "create procedure p as\nbegin\n  begin try\n    select 1;\n    update t set a = 1;\n  end try\n  begin catch\n    select 2;\n  end catch\nend;\nselect 3";
        assert_eq!(smart(ms, Some(MsSql)).len(), 2);
        let pg = "create function f() returns int language sql\nbegin atomic\n  insert into t values (1);\n  select 1;\nend;\nselect 2";
        assert_eq!(smart(pg, Some(Postgres)).len(), 2);
        // BEGIN de transação não abre bloco
        for d in [None, Some(Postgres), Some(MySql), Some(Sqlite)] {
            assert_eq!(st("begin;\ninsert into t values (1);\ncommit;", d).len(), 3, "{d:?}");
            assert_eq!(st("begin transaction;\ndelete from t;\nrollback", d).len(), 3, "{d:?}");
        }
        assert_eq!(st("begin tran; delete from t; commit", Some(MsSql)).len(), 3);
        // coluna chamada begin
        assert_eq!(st("select begin from t; select 2", Some(Postgres)).len(), 2);
    }

    #[test]
    fn mysql_delimiter() {
        let s = "DELIMITER //\nCREATE PROCEDURE p()\nBEGIN\n  SELECT 1;\n  SELECT 2;\nEND //\nDELIMITER ;\nselect 3;\nselect 4";
        let t = st(s, Some(MySql));
        assert_eq!(t.len(), 3, "{t:?}");
        assert!(t[0].starts_with("CREATE PROCEDURE") && t[0].ends_with("END"));
        assert_eq!(&t[1..], ["select 3", "select 4"]);
        assert_eq!(smart(s, Some(MySql)), t);
        let s2 = "delimiter $$\ncreate trigger x before insert on t for each row\nbegin set new.a = 1; end$$\ndelimiter ;";
        assert_eq!(st(s2, Some(MySql)).len(), 1);
    }

    #[test]
    fn mssql_go_batches() {
        let s = "create table t(a int)\nGO\nselect 1\n  go 2  \ninsert into t values (1)\ngo -- fim\n";
        let t = st(s, Some(MsSql));
        assert_eq!(t, ["create table t(a int)", "select 1", "insert into t values (1)"]);
        assert!(t.iter().all(|x| !x.to_lowercase().contains("go")));
        // GO dentro de string ou como parte de linha não separa
        assert_eq!(st("select 'a\nGO\nb'", Some(MsSql)).len(), 1);
        assert_eq!(st("select 1 as go", Some(MsSql)).len(), 1);
        // fora do SQL Server GO não é diretiva
        assert_eq!(st("select 1\nGO", Some(Postgres)).len(), 1);
    }

    #[test]
    fn nested_comments_by_dialect() {
        let s = "select 1 /* a /* b */ ; c */";
        assert_eq!(st(s, Some(Postgres)).len(), 1);
        assert_eq!(st(s, Some(MsSql)).len(), 1);
        assert_eq!(st(s, Some(MySql)).len(), 2);
        assert_eq!(st(s, Some(Sqlite)).len(), 2);
    }

    #[test]
    fn brackets_and_hash_comments() {
        assert_eq!(st("select [a;b] from t; select 2", Some(MsSql)).len(), 2);
        assert_eq!(st("select [it's] from t; select 2", Some(MsSql)), ["select [it's] from t", "select 2"]);
        assert_eq!(st("select [x]]y;] from t", Some(Sqlite)).len(), 1);
        // PG: [ é índice de array
        assert_eq!(st("select a[1], 'x;' from t; select 2", Some(Postgres)).len(), 2);
        // MySQL: # em qualquer lugar da linha
        assert_eq!(st("select 1 # c; d\n; select 2", Some(MySql)), ["select 1 # c; d", "select 2"]);
        assert!(st("# c", Some(MySql)).is_empty());
        assert!(smart("# só comentário\n# outro", Some(MySql)).is_empty());
        // MySQL: `--` sem espaço é conta, não comentário
        assert_eq!(st("select 2--1; select 3", Some(MySql)).len(), 2);
        assert_eq!(st("select 2 -- x; select 3", Some(MySql)).len(), 1);
    }

    #[test]
    fn dollar_quoting_still_handled() {
        let s = "do $x$ begin perform 1; end $x$; select $$a;b$$";
        assert_eq!(st(s, Some(Postgres)).len(), 2);
        assert_eq!(smart(s, Some(Postgres)).len(), 2);
        // MySQL não tem dollar-quoting
        assert_eq!(st("select 1 as $$; select 2", Some(MySql)).len(), 2);
    }

    #[test]
    fn smart_split_is_linear() {
        let mut s = String::from("select\n");
        for i in 0..40_000 {
            s.push_str(&format!("  coluna_{i} + 'x' as c{i},\n"));
        }
        s.push_str("  1\nfrom t");
        let t0 = std::time::Instant::now();
        let v = split_smart(&s, None);
        assert_eq!(v.len(), 1);
        assert!(t0.elapsed().as_secs() < 5, "{:?}", t0.elapsed());
    }

    // (BT6c) SQL Server: DECLARE/SET de variável e EXEC sp_help* são leitura; escrita segue recusada
    #[test]
    fn tsql_read_only_declare_and_safe_procs() {
        let ro = |s: &str| is_read_only(s, Some(MsSql), &[]);
        for s in [
            "DECLARE @p int = 5; SELECT * FROM t WHERE id = @p",
            "declare @p int = 5\nselect * from t where id = @p",
            "declare @a varchar(10) = N'x', @b int; set @b = 2; select @a, @b",
            "declare @n int = (select count(*) from t) select @n",
            "EXEC sp_helptext 'dbo.v'",
            "exec sp_helptext N'dbo.v';",
            "EXEC sp_columns @table_name = N'clientes', @table_owner = 'dbo'",
            "execute sys.sp_help [dbo.t]",
            "exec sp_who2 'active'",
            "exec sp_who; select 1",
            "exec sp_spaceused 'dbo.t'",
            "exec sp_helpindex @objname = @x",
            "exec sp_pkeys t\nGO\nexec sp_fkeys @pktable_name = t",
            "exec sp_tables /* lista */ @table_type = \"'TABLE'\"",
            "SET NOCOUNT ON; SELECT 1",
            "set nocount on select 1",
            "SET ANSI_WARNINGS OFF; SET ARITHABORT ON; SELECT 1",
            "SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED; SELECT * FROM t",
            "SET STATISTICS IO, TIME ON; SELECT 1",
            "SET DATEFORMAT dmy; SET LANGUAGE 'Español'; SELECT 1",
        ] {
            assert!(ro(s), "{s}");
        }
        for s in [
            "DECLARE @x int; DELETE FROM t",
            "SET NOCOUNT ON; DELETE FROM t",
            "set nocount on delete from t",
            "SET IDENTITY_INSERT t ON",
            "SET IMPLICIT_TRANSACTIONS ON",
            "SET ROWCOUNT 0",
            "SET CONTEXT_INFO 0x01",
            "SET TRANSACTION foo",
            "SET NOCOUNT ON; EXEC('delete from t')",
            "declare @x int delete from t",
            "declare @x int = 1 update t set a = @x",
            "DECLARE @s nvarchar(100) = 'drop table t'; EXEC(@s)",
            "declare @s nvarchar(100) = 'drop table t' exec (@s)",
            "EXEC('delete from t')",
            "exec ('sp_help')",
            "EXEC sp_executesql N'delete from t'",
            "exec sys.sp_executesql N'select 1'",
            "EXEC sp_helptext; DROP TABLE t",
            "EXEC sp_helptext 'x' DROP TABLE t",
            "exec sp_help 'x' exec sp_executesql N'delete from t'",
            "exec sp_help 'x' xp_cmdshell 'dir'",
            "exec sp_help 'x', 'y' select 1 into #t from t",
            "EXEC xp_cmdshell 'dir'",
            "exec master..xp_cmdshell 'dir'",
            "exec dbo.sp_help 'x'",
            "exec @rc = sp_help 'x'",
            "exec sp_configure 'show advanced options', 1",
            "exec sp_spaceused 'dbo.t', 'true'",
            "exec sp_spaceused @updateusage = 'true'",
            "exec sp_help 'x' with recompile",
            "exec sp_who\nGO\nsp_configure 'x', 1",
            "declare c cursor for select 1",
            "declare @c cursor",
            "declare @t table (id int); insert into @t values (1)",
            "SELECT id INTO #temp FROM t",
            "select * into #t from t",
            "set implicit_transactions on",
            "set @@x = 1",
            "declare @x int = next value for s",
            "select 1 exec sp_help",
        ] {
            assert!(!ro(s), "{s}");
        }
        // fora do SQL Server nada muda
        assert!(!is_read_only("declare @x int; select @x", Some(MySql), &[]));
        assert!(!is_read_only("exec sp_help", None, &[]));
    }

    #[test]
    fn write_detection_by_dialect() {
        let ro = |s: &str, d: DriverKind| is_read_only(s, Some(d), &[]);
        // T-SQL sem `;`
        assert!(!ro("select 1 delete from t", MsSql));
        assert!(!ro("SELECT 1 EXEC('DROP TABLE t')", MsSql));
        assert!(!ro("select 1 if 1=1 truncate table t", MsSql));
        assert!(!ro("select 1delete from t", MsSql));
        assert!(!ro("select 1\nGO\nsp_rename 'a', 'b'", MsSql));
        // \ que esconde o resto
        assert!(!ro("select 'C:\\'; delete from g", Sqlite));
        assert!(!ro("select 1 as `a\\`; delete from g", MySql));
        // MySQL com NO_BACKSLASH_ESCAPES também
        assert!(!ro("select 'a\\'; delete from g; -- '", MySql));
        assert!(!ro("select 2--1\n; delete from g", MySql));
        assert!(!ro("select 1 /*! ; delete from g */", MySql));
        assert!(!ro("select * from t into outfile '/tmp/x'", MySql));
        assert!(!ro("with x as (delete from t returning *) select * from x", Postgres));
        assert!(!ro("select setval('s', 1)", Postgres));
        assert!(!ro("set session characteristics as transaction read write", Postgres));
        assert!(!ro("select 'abc", Postgres), "string sem fechar");
        assert!(!ro("select * from t for update", Postgres));
        // leituras continuam liberadas
        assert!(ro("select replace(a, 'x', 'y'), truncate(1.5, 0), insert('abc', 1, 1, 'z') from t", MySql));
        assert!(ro("select cast(a as char character set utf8mb4) from t", MySql));
        assert!(ro("select 'delete; drop' from t -- update\n/* insert */", Postgres));
        assert!(ro("select [delete] from t", MsSql));
        assert!(ro("select \"update\" from t; with c as (select 1) select * from c", Postgres));
        assert!(ro("select comment from t", MySql));
        assert!(!ro("comment on table t is 'x'", Postgres));
        assert!(ro("", Postgres));
        assert!(!is_query("", None));
    }

    #[test]
    fn single_fragment_guard() {
        for d in [None, Some(MySql), Some(Postgres), Some(MsSql), Some(Sqlite), Some(Db2i)] {
            assert!(is_single_fragment("a = 1 and b like 'x;%'", d), "{d:?}");
            assert!(is_single_fragment("nome = 'it''s' /* ; */", d), "{d:?}");
            assert!(!is_single_fragment("1=1; drop table x", d), "{d:?}");
            assert!(!is_single_fragment("a = 'x", d), "{d:?}");
            assert!(!is_single_fragment("a = 1 /* x", d), "{d:?}");
            assert!(!is_single_fragment("1=1 and begin x; drop table t", d), "{d:?}");
        }
        assert!(!is_single_fragment("1=1; drop table gui.`weird ``name`` x`", Some(MySql)));
        // MySQL: 'a\' não fecha com escape, e sem escape (NO_BACKSLASH_ESCAPES) sobra `;`
        assert!(!is_single_fragment("a = 'x\\'; drop table t; -- '", Some(MySql)));
        assert!(is_single_fragment("a = 'C:\\' and b = E'x\\'s'", Some(Postgres)));
        assert!(!is_single_fragment("a = 'C:\\'", Some(MySql)));
        assert!(!is_single_fragment("1=1\nGO\ndrop table t", Some(MsSql)));
        assert!(is_single_fragment("[a;b] = 1", Some(MsSql)));
        assert!(!is_single_fragment("1=1 /*! ; drop table t */", Some(MySql)));
    }

    #[test]
    fn more_secrets_are_redacted() {
        assert_eq!(redact_secrets("ALTER LOGIN sa WITH PASSWORD='x'"), "ALTER LOGIN sa WITH PASSWORD='***'");
        assert_eq!(redact_secrets("ALTER LOGIN sa WITH PASSWORD=N'x', OLD_PASSWORD = 'y'"), "ALTER LOGIN sa WITH PASSWORD=N'***', OLD_PASSWORD = '***'");
        assert_eq!(
            redact_secrets("CREATE USER u IDENTIFIED WITH caching_sha2_password BY 'x'"),
            "CREATE USER u IDENTIFIED WITH caching_sha2_password BY '***'"
        );
        assert_eq!(redact_secrets("alter user u identified by 'n' replace 'o'"), "alter user u identified by '***' replace '***'");
        assert_eq!(redact_secrets("ALTER ROLE r PASSWORD $$x$$"), "ALTER ROLE r PASSWORD '***'");
        assert_eq!(redact_secrets("alter role r password $p$a'b$p$ valid until 'x'"), "alter role r password '***' valid until 'x'");
        assert_eq!(redact_secrets("create user a identified by segredo"), "create user a identified by '***'");
        assert_eq!(redact_secrets("set password = 'a\\'b'"), "set password = '***'");
        assert_eq!(redact_secrets("CREATE CREDENTIAL c WITH IDENTITY = 'u', SECRET = 'x'"), "CREATE CREDENTIAL c WITH IDENTITY = 'u', SECRET = '***'");
    }

    #[test]
    fn tsql_glued_literals_are_writes() {
        // K1/K2: literal numérico/money colado à palavra seguinte
        for s in [
            "select 1.e0delete from dbo.t where id=1", "select 1e0delete from dbo.t where id=1", "select 1.e0update dbo.t set id=40 where id=4",
            "select 1.e0drop table dbo.t", "select $1delete from dbo.t where id=2", "select 1.5delete from t", "select 0xdelete from t",
            "select 1E+0delete from t", "select 1.e0insert into t values (1)", "select $delete from t", "select \u{20ac}1delete from t",
            "select 1.e0exec('x')", "select 1.e0begin tran",
        ] {
            assert!(!is_read_only(s, Some(MsSql), &[]), "{s}");
            assert!(write_word(s, Some(MsSql), &[]).is_some(), "{s}");
        }
        assert_eq!(write_word("select 1.e0delete from t", Some(MsSql), &[]).as_deref(), Some("E0DELETE"));
        // leituras comuns com números e qualificações continuam liberadas
        for s in ["select 1.5e3, $10, 0x1F, t1.e0x from t1", "select a.[delete], 1.0 as x from a", "select 1.e0 as v"] {
            assert!(is_read_only(s, Some(MsSql), &[]), "{s}");
        }
    }

    #[test]
    fn minor_writes_are_detected() {
        let ro = |s: &str, d: DriverKind| is_read_only(s, Some(d), &[]);
        for s in ["select 1 commit", "select 1 rollback", "select 1 begin tran", "select 1 begin transaction", "select 1 save tran x",
            "select 1 use master", "select 1 setuser 'x'", "select next value for seq", "select 1 waitfor delay '00:00:05'"] {
            assert!(!ro(s, MsSql), "{s}");
        }
        assert!(!ro("select next value for seq from sysibm.sysdummy1", Db2i));
        for s in [
            "select \"setval\"('s', 500)", "select pg_catalog.setval('s', 1)", "select lo_from_bytea(0, 'x')", "select lo_create(0)",
            "select pg_advisory_lock(1)", "select pg_try_advisory_xact_lock(1)", "select pg_switch_wal()", "select pg_promote()",
            "select \"pg_advisory_lock\" (1)", "select pg_stat_reset()",
        ] {
            assert!(!ro(s, Postgres), "{s}");
        }
        assert!(!ro("select load_extension('x')", Sqlite));
        assert!(!ro("select `load_extension`('x')", Sqlite));
        assert!(!ro("select get_lock('a', 1)", MySql));
        // nomes de coluna iguais continuam liberados
        assert!(ro("select commit, rollback from t", Postgres));
        assert!(ro("select \"setval\" from t", Postgres));
        assert!(ro("select [commit], [use] from t", MsSql));
        assert!(ro("select next_value, value from t", MsSql));
    }

    #[test]
    fn begin_as_column_name() {
        // K9: coluna `begin` não abre bloco
        let s = "create table t (begin int, x int);\ninsert into t values (1, 2);\nselect * from t;";
        for d in [Some(Postgres), Some(MySql), Some(Sqlite), None] {
            assert_eq!(st(s, d).len(), 3, "{d:?}");
            assert_eq!(smart(s, d).len(), 3, "{d:?}");
            assert_eq!(st("insert into t (x, begin) values (1, 2); select 2", d).len(), 2, "{d:?}");
        }
        let pos = s.find("select *").unwrap();
        assert_eq!(statement_at(s, pos + 3, Some(Postgres)).unwrap().text, "select * from t");
    }

    #[test]
    fn continuations_without_semicolon() {
        // K10
        let one = |s: &str, d: DriverKind| assert_eq!(smart(s, Some(d)).len(), 1, "{s}");
        one("insert into t values (1) on conflict (id) do\nupdate set a = 1", Postgres);
        one("insert into t values (1) on duplicate key\nupdate a = 1", MySql);
        one("alter table t\nalter column a\nset default 7", Postgres);
        one("alter table t\ndrop constraint c", Postgres);
        one("alter table t\nadd b int", MySql);
        one("declare @x int\nset @x = 5\nselect @x", MsSql);
        one("if exists (select 1 from t)\nselect 2\nelse\nselect 3", MsSql);
        one("declare @x int = 1;\nselect @x;\nselect @x + 1", MsSql);
        one("declare @x int\n\nselect @x", MsSql);
        // instruções novas continuam separadas
        assert_eq!(smart("alter table a add x int\nalter table b add y int", Some(Postgres)).len(), 2);
        assert_eq!(smart("alter table a add x int\ndrop table b", Some(Postgres)).len(), 2);
        assert_eq!(smart("select 1\nselect 2", Some(MsSql)).len(), 2);
        assert_eq!(smart("select 1; select 2", Some(MsSql)).len(), 2);
        // o GO fecha o lote T-SQL
        assert_eq!(smart("declare @x int\nselect @x\nGO\nselect 1\nselect 2", Some(MsSql)).len(), 3);
    }

    #[test]
    fn splitter_minor_cases() {
        // BEGIN/END vazio aninhado
        let p = "delimiter //\ncreate procedure p()\nbegin\n  if 1 then begin end; end if;\n  select 1;\nend //\ndelimiter ;\nselect 2";
        assert_eq!(st(p, Some(MySql)).len(), 2);
        let p2 = "create procedure p()\nbegin\n  if 1 then begin end; end if;\n  select 1;\nend;\nselect 2";
        assert_eq!(st(p2, Some(MySql)).len(), 2);
        assert_eq!(smart(p2, Some(MySql)).len(), 2);
        // linha começando com coluna `delimiter` não é comando
        let s = "select a,\ndelimiter\nfrom t; select 2";
        assert_eq!(st(s, Some(MySql)), ["select a,\ndelimiter\nfrom t", "select 2"]);
        // GO com comentário de bloco
        assert_eq!(st("select 1\nGO /* x */\nselect 2", Some(MsSql)), ["select 1", "select 2"]);
        assert_eq!(st("select 1\n/* a */ GO -- b\nselect 2", Some(MsSql)), ["select 1", "select 2"]);
    }

    #[test]
    fn go_count_repeats_batch() {
        let s = "delete from t\nselect 2\nGO 3\nselect 9\ngo";
        let t: Vec<String> = split_script(s, Some(MsSql)).into_iter().map(|x| x.text).collect();
        assert_eq!(t, ["delete from t", "select 2", "delete from t", "select 2", "delete from t", "select 2", "select 9"]);
        // sem repetir no Ctrl+Enter / split comum
        assert_eq!(smart(s, Some(MsSql)).len(), 3);
        assert_eq!(split_script("select 1\nGO 2", Some(MsSql)).len(), 2);
        assert_eq!(split_script("select 1\nGO 0", Some(MsSql)).len(), 1, "GO 0 não é diretiva");
    }

    #[test]
    fn mysql_password_forms_are_redacted() {
        assert_eq!(redact_secrets("SET PASSWORD FOR u = 'x'"), "SET PASSWORD FOR u = '***'");
        assert_eq!(redact_secrets("set password for 'u'@'%' = 'x'"), "set password for 'u'@'%' = '***'");
        assert_eq!(redact_secrets("SET PASSWORD FOR `u`@`localhost` = PASSWORD('x')"), "SET PASSWORD FOR `u`@`localhost` = PASSWORD('***')");
        assert_eq!(
            redact_secrets("CHANGE REPLICATION SOURCE TO SOURCE_HOST='h', SOURCE_PASSWORD='x', SOURCE_USER='u'"),
            "CHANGE REPLICATION SOURCE TO SOURCE_HOST='h', SOURCE_PASSWORD='***', SOURCE_USER='u'"
        );
        assert_eq!(redact_secrets("change master to master_password = \"x\""), "change master to master_password = '***'");
        assert_eq!(redact_secrets("set password for u to random"), "set password for u to random");
    }

    #[test]
    fn big_script_is_fast() {
        // P7: 6000 INSERTs: divisão e classificação em uma fração de segundo (debug)
        let mut s = String::new();
        for i in 0..6000 {
            s.push_str(&format!("insert into t (id, nome, valor) values ({i}, 'nome {i}; x', {i}.5);\n"));
        }
        let t0 = std::time::Instant::now();
        let v = split_script(&s, Some(Sqlite));
        assert_eq!(v.len(), 6000);
        assert!(v.iter().all(|x| !is_read_only(&x.text, Some(Sqlite), &[])));
        assert!(t0.elapsed().as_millis() < 2000, "{:?}", t0.elapsed());
    }

    #[test]
    fn unicode_space_and_cr_separate() {
        // C1: espaço Unicode que o SQL Server trata como separador
        for sp in ['\u{a0}', '\u{2002}', '\u{2009}', '\u{3000}', '\u{200b}', '\u{85}', '\u{2028}'] {
            for d in [MsSql, Postgres, MySql, Sqlite] {
                let q = format!("select 1 as a{sp}delete from t where id=1");
                assert!(!is_read_only(&q, Some(d), &[]), "{d:?} {:?}", sp);
                assert!(!is_read_only(&format!("select 1{sp}delete from t"), Some(d), &[]), "{d:?} {:?}", sp);
                assert!(!is_read_only(&format!("select 1 as a{sp}exec('x')"), Some(MsSql), &[]));
            }
            // dentro de string continua leitura
            assert!(is_read_only(&format!("select 'a{sp}delete'"), Some(MsSql), &[]));
        }
        assert!(is_read_only("select 'ação' as \"coluna é\"", Some(Postgres), &[]));
        // C2: CR sozinho termina `--` no PG e no T-SQL
        assert!(!is_read_only("select 1 as a --x\rdelete from t where id=20", Some(MsSql), &[]));
        assert!(!is_read_only("select 1 --x\r; delete from t where id = 9", Some(Postgres), &[]));
        assert!(!is_read_only("select 1 --x\r; delete from t", None, &[]));
        assert!(is_read_only("select 1 -- x\r\nfrom t", Some(Postgres), &[]));
        assert_eq!(split("select 1 --x\r; select 2", Some(Postgres)).len(), 2);
        assert!(!is_single_fragment("a = 1 --x\r; delete from t", Some(MsSql)));
    }

    #[test]
    fn pg_unicode_identifiers_are_decoded() {
        // A1
        let pg = |s: &str| is_read_only(s, Some(Postgres), &[]);
        assert!(!pg(r#"select U&"setv\0061l"('s', 500)"#));
        assert!(!pg(r#"select U&"set\005fconfig"('application_name','x',false)"#));
        assert!(!pg(r#"select u&"set!005fconfig" UESCAPE '!' ('a','b',false)"#));
        assert!(!pg(r#"select U&"\+000073etval"('s', 1)"#));
        assert!(pg(r#"select U&"d\0061ta" from t"#));
        // C3: sessão somente leitura
        let v = |s: &str| pg_ro_violation(s);
        assert!(v(r#"set U&"transaction\005fread\005fonly" = off"#).is_some());
        assert!(v(r#"set local U&"transaction!005fread!005fonly" UESCAPE '!' to off"#).is_some());
        assert!(v("set transaction_read_only = off").is_some());
        assert!(v("SET default_transaction_read_only TO off").is_some());
        assert!(v("reset all").is_some());
        assert!(v("discard all").is_some());
        assert!(v("set session characteristics as transaction read write").is_some());
        assert!(v("set transaction read /**/ write").is_some());
        assert!(v("begin read write").is_some());
        assert!(v("select set_config('default_' || 'transaction_read_only', 'off', false)").is_some());
        assert!(v(r#"select "set_config"('a', 'b', false)"#).is_some());
        assert!(v("do $$ begin execute 'set transaction_read_only = off'; end $$").is_some());
        assert!(v("set role postgres").is_some());
        assert!(v("alter system set x = 1").is_some());
        // M1
        for f in ["dblink_exec('dbname=x', 'delete from t')", "dblink('c', 'delete from t returning 1')", "pg_terminate_backend(1)",
            "pg_cancel_backend(1)", "pg_logical_slot_get_changes('s', null, null)", "pg_stat_statements_reset()",
            "binary_upgrade_set_next_pg_type_oid(1)", "dblink_connect('c', 'x')"] {
            assert!(v(&format!("select {f}")).is_some(), "{f}");
            assert!(!pg(&format!("select {f}")), "{f}");
        }
        // permitido
        for ok in ["select 1", "set search_path = a, public", "set time zone 'UTC'", "SET statement_timeout = 0", "reset search_path",
            "set transaction isolation level serializable, read only", "begin", "commit", "show transaction_read_only",
            "select 'set_config(' from t", "set session timezone = 'UTC'", "begin isolation level repeatable read"] {
            assert_eq!(v(ok), None, "{ok}");
        }
    }

    #[test]
    fn server_mode_readings() {
        // M2: MySQL com ANSI_QUOTES (\ escapa em '...' mas não em "...")
        assert!(!is_read_only(r#"select 1 as "\", '\'' ; delete from t where id = 3 ; #"'\''"#, Some(MySql), &[]));
        assert!(!is_read_only(r#"select 1 as "\", '\'' ; delete from t where id = 3 ; #"'\''"#, Some(MariaDb), &[]));
        // PG com standard_conforming_strings=off
        assert!(!is_read_only(r"select 'x\'' ; delete from t where id = 8; -- '", Some(Postgres), &[]));
        assert!(is_read_only(r"select 'x\\' from t", Some(Postgres), &[]));
    }

    #[test]
    fn begin_names_and_pg_create_bodies() {
        // K9
        for s in ["alter table t add column begin int;\nselect 1;\nselect 2;", "alter table t rename column begin to x;\nselect 1;\nselect 2;",
            "alter table t alter column begin type text;\nselect 1;\nselect 2;", "select begin x from t;\nselect 1;\nselect 2;"] {
            for d in [None, Some(Postgres), Some(MySql), Some(Sqlite)] {
                assert_eq!(split(s, d).len(), 3, "{d:?} {s}");
            }
        }
        // K10
        let trig = "create trigger tr\nbefore update on t\nfor each row\nexecute function f()\n\nselect 1";
        assert_eq!(split_smart(trig, Some(Postgres)).len(), 2, "{:?}", split_smart(trig, Some(Postgres)));
        let trig2 = "create trigger tr\nbefore update on t\nfor each row\nexecute function f()";
        assert_eq!(split_smart(trig2, Some(Postgres)).len(), 1);
        let rule = "create rule r as on update to t do also (insert into a values (1); delete from b);\nselect 1;";
        assert_eq!(split(rule, Some(Postgres)).len(), 2);
        let rule2 = "create rule r as on insert to t do also\ninsert into a values (1);\nselect 1;";
        assert_eq!(split_smart(rule2, Some(Postgres)).len(), 2);
    }

    #[test]
    fn classifier_is_linear() {
        // M9: 40 mil SELECTs bem abaixo de 1 s (debug)
        let s = "select a, b from t where id = 1;\n".repeat(40_000);
        for d in [Sqlite, MsSql, Postgres, MySql] {
            let t0 = std::time::Instant::now();
            assert!(is_read_only(&s, Some(d), &[]));
            assert!(t0.elapsed().as_millis() < 1000, "{d:?} {:?}", t0.elapsed());
        }
    }

    #[test]
    fn connection_string_secrets() {
        assert_eq!(
            redact_secrets("select dblink_connect('c', 'host=x password=segredo dbname=y')"),
            "select dblink_connect('c', 'host=x password=*** dbname=y')"
        );
        assert_eq!(redact_secrets("select dblink('host=x PASSWORD = ''a b'' user=u', 'select 1')"), "select dblink('host=x PASSWORD = *** user=u', 'select 1')");
        assert_eq!(redact_secrets("exec x 'Server=s;Uid=u;Pwd=abc;'"), "exec x 'Server=s;Uid=u;Pwd=***;'");
        assert_eq!(redact_secrets("select 'password' from t"), "select 'password' from t");
        assert_eq!(redact_secrets("select 'nopassword=1'"), "select 'nopassword=1'");
    }

    const ALL: [Option<DriverKind>; 7] = [Some(Postgres), Some(MySql), Some(MariaDb), Some(MsSql), Some(Sqlite), Some(Db2i), None];

    #[test]
    fn quote_bytes_inside_strings_do_not_hide_code() {
        // B1: `[`, `"` ou crase dentro de '...' não abrem identificador
        for d in ALL {
            for (o, c) in [("[", "]"), ("\"", "\""), ("`", "`")] {
                let s = format!("select '{o}' as a delete from dbo.canary where id=21 select '{c}' as b");
                assert!(!is_read_only(&s, d, &[]), "{d:?} {s}");
                let s = format!("select '{o}' as a create table dbo.r4pwn (a int) select '{c}' as b");
                assert!(!is_read_only(&s, d, &[]), "{d:?} {s}");
                let s = format!("with q as (select '{o}' as z), x as (delete from r4.canary where id=9 returning 1) select '{c}' from q, x");
                assert!(!is_read_only(&s, d, &[]), "{d:?} {s}");
                let w = format!("nome = '{o}' or (select setval('r4.seq',8888)) > 0 or nome = '{c}'");
                assert!(!is_read_only(&format!("select * from t where {w}"), d, &[]), "{d:?} {w}");
                // dentro de string continua sendo texto
                let s = format!("select '{o}delete{c}' as a, 'x' from t");
                assert!(is_read_only(&s, d, &[]), "{d:?} {s}");
            }
            let s = "select '`' as a exec('delete from dbo.canary where id=1') select '`' as b";
            assert!(!is_read_only(s, d, &[]), "{d:?}");
            // falso positivo: `"` ímpar dentro de strings
            for s in ["select 'a\"b' as x, 'c' as y from t", "select 'x\"', 1 from t; select '\"\"\"' from u", "select '[' as a, ']' as b"] {
                assert!(is_read_only(s, d, &[]), "{d:?} {s}");
            }
        }
        // identificadores entre aspas reais continuam reconhecidos
        assert!(!is_read_only("select 1 as \"a\", \"setval\"('s', 1)", Some(Postgres), &[]));
        assert!(!is_read_only("select [setval]('s', 1)", Some(MsSql), &[]));
        assert!(!is_read_only("select 'x', `load_extension`('y')", Some(Sqlite), &[]));
        assert!(is_read_only("select [a] from t where b = '['", Some(MsSql), &[]));
        // PG somente leitura: aspas dentro de string não escondem o resto
        assert!(pg_ro_violation("select '\"' as a; set transaction_read_only = off; select '\"'").is_some());
        assert!(pg_ro_violation("select '\"', set_config('a', 'b', false), '\"'").is_some());
        assert_eq!(pg_ro_violation("select 'a\"b', \"c\" from t"), None);
    }

    #[test]
    fn pg_read_only_copy_and_notify() {
        // B3
        let v = |s: &str| pg_ro_violation(s);
        for s in [
            "copy (select 'r4') to program 'touch /tmp/x'", "COPY t TO '/tmp/x.csv'", "copy t to E'/tmp/x'", "copy t from program 'id'",
            "copy t (a, b) to $$/tmp/x$$ with (format csv)", "select 1; copy t to '/tmp/x'", "notify canal, 'x'", "NOTIFY canal",
            "select pg_notify('canal', 'x')", "select \"pg_notify\"('c', 'x')",
        ] {
            assert!(v(s).is_some(), "{s}");
        }
        for s in ["copy t to stdout", "copy (select * from t where a = 'to') to stdout with (format csv)", "COPY (SELECT 'program') TO STDOUT",
            "select 'notify' from t", "listen canal"] {
            assert_eq!(v(s), None, "{s}");
        }
    }

    #[test]
    fn pg_unclosed_paren_does_not_swallow_script() {
        // B15
        let s = "create table t (a int;\nselect 1;\nselect 2;";
        assert_eq!(st(s, Some(Postgres)), ["create table t (a int", "select 1", "select 2"]);
        assert_eq!(smart(s, Some(Postgres)).len(), 3);
        let s = "create index i on t (a;\n\ninsert into u values (1);";
        assert_eq!(st(s, Some(Postgres)).len(), 2);
        // RULE: ação entre parênteses com `;` continua inteira, também em várias linhas
        let rule = "create or replace rule r as on update to t do also (\n  insert into a values (1);\n  delete from b\n);\nselect 1;";
        assert_eq!(st(rule, Some(Postgres)).len(), 2, "{:?}", st(rule, Some(Postgres)));
        assert_eq!(smart(rule, Some(Postgres)).len(), 2);
        // RULE sem fechar: a linha em branco depois do `;` separa
        let bad = "create rule r as on update to t do also (insert into a values (1);\n\nselect 1;\nselect 2";
        assert_eq!(st(bad, Some(Postgres)).len(), 3, "{:?}", st(bad, Some(Postgres)));
    }

    #[test]
    fn missing_where_detection() {
        for d in ALL {
            let mw = |s: &str| missing_where(s, d);
            for s in ["update t set a=1", "delete from t", "DELETE FROM t -- where x", "select 1; update t set a = 'where'",
                "with x as (select 1) delete from t", "update t set a = (select b from u where u.id = t.id)",
                "delete from t where id = 1;\ndelete from u", "with x as (delete from t returning *) select * from x"] {
                assert!(mw(s), "{d:?} {s}");
            }
            for s in ["delete from t where id = 1", "UPDATE t SET a = 1 WHERE b = 2", "select * from t", "truncate table t",
                "select * from t for update", "insert into t values (1)", "select 'delete from t'", "", "-- update t set a=1",
                "with x as (select 1) delete from t where id in (select * from x)",
                "create trigger tr after delete on t for each row begin update u set n = n - 1; end",
                "alter table t add constraint f foreign key (a) references u (a) on delete cascade on update cascade",
                "grant select, update, delete on t to r"] {
                assert!(!mw(s), "{d:?} {s}");
            }
        }
        assert!(missing_where("delete from t order by id limit 10", Some(MySql)));
        assert!(!missing_where("insert into t values (1) on duplicate key update a = 1", Some(MySql)));
        assert!(!missing_where("insert into t values (1) on conflict (id) do update set a = 1", Some(Postgres)));
        assert!(!missing_where("UPDATE t SET a = u.b FROM t JOIN u ON u.id = t.id WHERE u.x = 1", Some(MsSql)));
        assert!(missing_where("select 1 delete from t", Some(MsSql)));
        assert!(missing_where("delete top (10) from t", Some(MsSql)));
        assert!(!missing_where("if update(a) select 1", Some(MsSql)));
        assert!(!missing_where("update statistics t", Some(MsSql)));
        assert!(!missing_where("merge into t using u on t.id = u.id when matched then update set a = 1 when not matched then delete", Some(MsSql)));
        assert!(missing_where("update t set a = 1\nselect * from u where b = 2", Some(MsSql)));
        assert!(!missing_where("select [where] from t; delete from t where 1=1", Some(MsSql)));
    }
}
