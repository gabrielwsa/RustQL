use dbviwear_core::model::{DbObject, ObjectKind};

/// Nomes fixos das pastas do navegador; o frontend traduz.
pub mod folder {
    pub const TABLES: &str = "tables";
    pub const VIEWS: &str = "views";
    pub const FUNCTIONS: &str = "functions";
    pub const PROCEDURES: &str = "procedures";
    pub const SEQUENCES: &str = "sequences";
    pub const COLUMNS: &str = "columns";
    pub const INDEXES: &str = "indexes";
}

pub fn folders(names: &[&str]) -> Vec<DbObject> {
    names
        .iter()
        .map(|n| DbObject { name: n.to_string(), kind: ObjectKind::Folder, has_children: true, detail: None })
        .collect()
}

pub fn obj(name: impl Into<String>, kind: ObjectKind, has_children: bool, detail: Option<String>) -> DbObject {
    DbObject { name: name.into(), kind, has_children, detail }
}

/// Base64 padrão, para colunas binárias (evita mais uma dependência).
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for ch in data.chunks(3) {
        let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= ch.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Tamanho de página efetivo: pedir 0 linhas vale 1. Página vazia com cursor faria a
/// tela pedir a próxima sem sair do lugar (laço); igual em todos os drivers.
#[allow(dead_code)] // nem todo driver está em toda build
pub fn page_size(n: usize) -> usize {
    n.max(1)
}

/// Quantas linhas buscar: uma a mais que o limite, para saber se há mais.
pub fn wants_more(len: usize, fetch: Option<usize>) -> bool {
    fetch.is_some_and(|f| len > f)
}

/// Dialeto do teste de paginação por LIMIT/OFFSET.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)] // cada dialeto só existe com a feature do banco
pub enum PageDialect {
    MySql,
    Sqlite,
}

/// Palavras que, no nível de cima, tornam o `LIMIT` no fim errado ou inseguro:
/// limite próprio, `SELECT ... INTO`, `FOR UPDATE`, `LOCK IN SHARE MODE`,
/// `PROCEDURE ANALYSE` e o DML depois de um `WITH`.
const NO_PAGE_WORDS: &[&str] = &["LIMIT", "OFFSET", "FETCH", "INTO", "FOR", "LOCK", "PROCEDURE", "UPDATE", "DELETE", "INSERT", "REPLACE"];

/// Texto da consulta pronto para receber `LIMIT n OFFSET k` no fim (sem `;` e
/// comentários finais), ou `None` se não der para ter certeza: só uma instrução,
/// começando por SELECT/WITH (VALUES solto não aceita LIMIT no SQLite), sem as palavras de
/// `NO_PAGE_WORDS` fora de strings, identificadores entre aspas, comentários e
/// parênteses. Na dúvida não pagina: a tela refaz a consulta com limite maior.
pub fn pageable_sql(sql: &str, d: PageDialect) -> Option<&str> {
    let my = d == PageDialect::MySql;
    let b = sql.as_bytes();
    let (mut i, mut depth, mut end) = (0usize, 0i32, 0usize);
    let mut words: Vec<String> = Vec::new();
    // (BT6) MySQL `(SELECT ...) UNION (SELECT ...)`: palavras de dentro dos parênteses
    let (mut inner, mut paren_first) = (Vec::<String>::new(), None::<bool>);
    // `;` no nível de cima: depois dele só pode haver espaço e comentário
    let mut ended = false;
    while i < b.len() {
        let c = b[i];
        let code_start = i;
        match c {
            b'\'' | b'"' | b'`' | b'[' => {
                if c == b'[' && my {
                    return None; // não é sintaxe do MySQL
                }
                let close = if c == b'[' { b']' } else { c };
                let escapes = my && c != b'`';
                i += 1;
                loop {
                    let x = *b.get(i)?; // sem fechar: na dúvida, não
                    if escapes && x == b'\\' {
                        i += 2;
                        continue;
                    }
                    if x == close {
                        if close != b']' && b.get(i + 1) == Some(&close) {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
                i += 1;
            }
            b'#' if my => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'-' if b.get(i + 1) == Some(&b'-') && (!my || b.get(i + 2).is_none_or(|x| x.is_ascii_whitespace() || x.is_ascii_control())) => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                if my && b.get(i + 2) == Some(&b'!') {
                    return None; // comentário executável: é código escondido
                }
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                if i >= b.len() && my {
                    return None;
                }
                i = (i + 2).min(b.len());
                continue;
            }
            b'(' => {
                paren_first.get_or_insert(true);
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
                i += 1;
            }
            b';' if depth == 0 => {
                ended = true;
                i += 1;
                continue;
            }
            _ if c.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            _ if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80 => {
                paren_first.get_or_insert(false);
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$' || b[i] >= 0x80) {
                    i += 1;
                }
                if depth == 0 {
                    words.push(sql[code_start..i].to_ascii_uppercase());
                } else {
                    inner.push(sql[code_start..i].to_ascii_uppercase());
                }
            }
            _ => i += 1,
        }
        if ended {
            return None; // segunda instrução
        }
        end = i;
    }
    if depth != 0 {
        return None;
    }
    if words.iter().any(|w| NO_PAGE_WORDS.contains(&w.as_str())) {
        return None;
    }
    if my && paren_first == Some(true) {
        // (BT6) começa por `(`: o LIMIT do fim vale para a união inteira. Mais estrito que o
        // SELECT comum: INTO/FOR/LOCK/DML em qualquer profundidade = não pagina
        let sel = inner.first().is_some_and(|w| w == "SELECT" || w == "WITH");
        let bad = |w: &String| matches!(w.as_str(), "INTO" | "FOR" | "LOCK" | "PROCEDURE" | "UPDATE" | "DELETE" | "INSERT" | "REPLACE");
        return (sel && !inner.iter().any(bad)).then_some(&sql[..end]);
    }
    let first = words.first()?;
    if !(first == "SELECT" || first == "WITH") {
        return None;
    }
    Some(&sql[..end])
}

/// (BT3) A consulta (já aceita por [`pageable_sql`]) termina num `ORDER BY` do nível de cima?
#[allow(dead_code)]
pub fn top_order_by(sql: &str, d: PageDialect) -> bool {
    let Some(t) = top_tokens(sql, d) else { return false };
    let w = |k: usize, s: &str| t[k].0 == Tok::Word && sql[t[k].1..t[k].2].eq_ignore_ascii_case(s);
    // depois do último ORDER BY só itens de ordenação (LIMIT/FOR/INTO já foram recusados)
    (0..t.len().saturating_sub(2)).rev().find(|&k| w(k, "ORDER") && w(k + 1, "BY")).is_some_and(|k| !(k + 2..t.len()).any(|j| w(j, "UNION") || w(j, "EXCEPT") || w(j, "INTERSECT") || w(j, "WINDOW")))
}

/// (BT3) Desempate total por posição: `ORDER BY x` vira `ORDER BY x, 1, 2, ..., n`. Sem chave
/// conhecida (view, JOIN, união), um ORDER BY com valores repetidos deixa o servidor
/// devolver os empates em outra ordem a cada LIMIT/OFFSET (o MySQL 8.4 troca de plano
/// conforme o LIMIT): páginas repetiam e perdiam linhas. Linhas idênticas continuam
/// empatadas, mas são indistinguíveis.
#[allow(dead_code)]
pub fn tie_break(sql: &str, ncols: usize) -> String {
    let pos: Vec<String> = (1..=ncols).map(|i| i.to_string()).collect();
    format!("{sql}, {}", pos.join(", "))
}

/// (BT6) `TABLE t [ORDER BY ...]` do MySQL 8.0.19+ como `SELECT * FROM t [ORDER BY ...]`
/// (mesmo resultado), para paginar como os outros SELECTs (keyset pela chave).
#[allow(dead_code)]
pub fn table_as_select(sql: &str) -> Option<String> {
    let t = top_tokens(sql, PageDialect::MySql)?;
    let w = |k: usize, s: &str| t.get(k).is_some_and(|x| x.0 == Tok::Word && sql[x.1..x.2].eq_ignore_ascii_case(s));
    let ident = |k: usize| t.get(k).is_some_and(|x| matches!(x.0, Tok::Word | Tok::Quoted) && !sql[x.1..x.2].starts_with('"'));
    if !w(0, "TABLE") || !ident(1) {
        return None;
    }
    let mut k = 2;
    if t.get(k).is_some_and(|x| x.0 == Tok::Sym(b'.')) && ident(k + 1) {
        k += 2;
    }
    // depois do nome: o fim, `;` ou ORDER BY (LIMIT etc. caem no pageable_sql)
    if !(k == t.len() || t[k].0 == Tok::Sym(b';') || (w(k, "ORDER") && w(k + 1, "BY"))) {
        return None;
    }
    Some(format!("SELECT * FROM {}", &sql[t[1].1..]))
}

/// Consultas paginadas por LIMIT/OFFSET (MySQL, SQLite): a biblioteca não deixa o
/// resultado aberto entre chamadas, então "buscar mais" refaz a consulta a partir
/// da próxima linha (ou da última chave lida, ver [`KeyPage`]). Sem estado no
/// servidor: outras instruções no meio não estragam.
/// Várias abas dividem a sessão: guarda as últimas `PAGERS_MAX`.
#[derive(Default)]
#[allow(dead_code)] // usado só pelos drivers com LIMIT/OFFSET
pub struct Pagers {
    last: u64,
    open: std::collections::VecDeque<(u64, Page)>,
}

/// Onde a próxima página começa.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct Page {
    /// consulta para `LIMIT n OFFSET k` (já com o desempate pela chave, se houver)
    pub sql: String,
    /// linhas já lidas
    pub offset: usize,
    /// keyset pela chave primária (M6/M7/M8): `None` = OFFSET
    pub key: Option<KeyPage>,
}

const PAGERS_MAX: usize = 16;

#[allow(dead_code)]
impl Pagers {
    /// Guarda a página seguinte; devolve o id.
    pub fn add(&mut self, page: Page) -> u64 {
        if self.open.len() >= PAGERS_MAX {
            self.open.pop_front();
        }
        self.last += 1;
        self.open.push_back((self.last, page));
        self.last
    }

    /// Tira o paginador `id` (o próximo pedaço ganha id novo: um pedido repetido
    /// com o id velho não devolve as mesmas linhas de novo).
    pub fn take(&mut self, id: u64) -> Option<Page> {
        let i = self.open.iter().position(|p| p.0 == id)?;
        self.open.remove(i).map(|(_, p)| p)
    }
}

/// `<sql> LIMIT n+1 OFFSET k`: uma linha a mais para saber se ainda há mais.
#[allow(dead_code)]
pub fn page_sql(sql: &str, n: usize, offset: usize) -> String {
    format!("{sql}\nLIMIT {} OFFSET {offset}", n.saturating_add(1))
}

/// Keyset pela chave primária (uma ou mais colunas): `cabeça WHERE (filtro) AND chave > última
/// ORDER BY chave LIMIT n+1`; chave composta compara a linha inteira, `(a, b) > (x, y)`.
/// Linhas apagadas antes da posição não fazem a página pular linhas (M7, B10) e o custo
/// não cresce com a posição (M8, OFFSET de 1 M relê 1 M).
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct KeyPage {
    /// `SELECT lista FROM tabela [alias]`
    pub head: String,
    pub filter: Option<String>,
    /// colunas da chave, na ordem da chave
    pub keys: Vec<KeyCol>,
    /// todas na mesma direção (direções misturadas não viram keyset)
    pub desc: bool,
    /// literais da última chave lida, um por coluna (`None` = 1ª página)
    pub after: Option<Vec<String>>,
}

/// Uma coluna da chave do keyset.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct KeyCol {
    /// chave qualificada (`t`.`id`) para WHERE/ORDER BY
    pub keyq: String,
    /// nome da coluna no resultado
    pub col: String,
    /// numérica (inteiro que chega como texto vai sem aspas)
    pub numeric: bool,
}

#[allow(dead_code)]
impl KeyPage {
    fn order_by(&self) -> String {
        let dir = if self.desc { " DESC" } else { "" };
        self.keys.iter().map(|k| format!("{}{dir}", k.keyq)).collect::<Vec<_>>().join(", ")
    }

    /// SQL da página (n+1 linhas).
    pub fn sql(&self, n: usize) -> String {
        let mut conds: Vec<String> = Vec::new();
        if let Some(f) = &self.filter {
            conds.push(format!("({f}\n)"));
        }
        if let Some(a) = &self.after {
            let op = if self.desc { "<" } else { ">" };
            if let ([k], [v]) = (self.keys.as_slice(), a.as_slice()) {
                conds.push(format!("{} {op} {v}", k.keyq));
            } else {
                let ks: Vec<&str> = self.keys.iter().map(|k| k.keyq.as_str()).collect();
                conds.push(format!("({}) {op} ({})", ks.join(", "), a.join(", ")));
            }
        }
        let w = if conds.is_empty() { String::new() } else { format!(" WHERE {}", conds.join(" AND ")) };
        format!("{}{w} ORDER BY {}\nLIMIT {}", self.head, self.order_by(), n.saturating_add(1))
    }

    /// Mesma ordem, por OFFSET (quando a chave não dá para ler no resultado).
    pub fn offset_sql(&self) -> String {
        let w = self.filter.as_ref().map(|f| format!(" WHERE ({f}\n)")).unwrap_or_default();
        format!("{}{w} ORDER BY {}", self.head, self.order_by())
    }
}

/// Literal da chave na linha `r` (coluna `i`), se dá para escrever com segurança.
fn key_literal(d: dbviwear_core::model::DriverKind, k: &KeyCol, v: Option<&dbviwear_core::model::Value>) -> Option<String> {
    use dbviwear_core::model::Value;
    match v {
        Some(Value::Int(i)) if k.numeric => Some(i.to_string()),
        Some(Value::Text(s)) if k.numeric && !s.is_empty() && s.strip_prefix('-').unwrap_or(s).bytes().all(|b| b.is_ascii_digit()) => Some(s.clone()),
        Some(Value::Text(s)) if !k.numeric && !s.contains('\\') => Some(dbviwear_core::edit::literal(d, &Value::Text(s.clone()))),
        _ => None,
    }
}

/// A chave nova anda na direção da página em relação à anterior? Numérica: estritamente
/// maior (menor no DESC), comparando a tupla; texto: pelo menos diferente (a ordem é a
/// da collation, que daqui não dá para reproduzir). Sem isso uma coluna errada no lugar
/// da chave (B5) devolve as mesmas linhas sem fim.
fn key_advances(k: &KeyPage, new: &[String]) -> bool {
    let Some(old) = &k.after else { return true };
    if old.as_slice() == new {
        return false;
    }
    if k.keys.iter().all(|c| c.numeric) {
        let num = |v: &[String]| v.iter().map(|x| x.parse::<i128>().ok()).collect::<Option<Vec<i128>>>();
        return match (num(old), num(new)) {
            (Some(o), Some(n)) => if k.desc { n < o } else { n > o },
            _ => false,
        };
    }
    true
}

/// Próxima página depois de ler `rows` linhas (`page` era a atual). Keyset: guarda a
/// última chave; se ela não está no resultado (nome repetido, NULL, texto com `\` no
/// MySQL) ou não andou (B5: alias com o nome da chave que escapou do teste), segue por
/// OFFSET na mesma ordem: termina sempre.
#[allow(dead_code)]
pub fn next_page(d: dbviwear_core::model::DriverKind, page: Page, out: &dbviwear_core::model::QueryResult) -> Page {
    let offset = page.offset + out.rows.len();
    let Some(mut k) = page.key else { return Page { offset, ..page } };
    let lits: Option<Vec<String>> = k
        .keys
        .iter()
        .map(|kc| {
            let idx: Vec<usize> = out.columns.iter().enumerate().filter(|(_, c)| c.name.eq_ignore_ascii_case(&kc.col)).map(|(i, _)| i).collect();
            match (idx.as_slice(), out.rows.last()) {
                ([i], Some(r)) => key_literal(d, kc, r.get(*i)),
                _ => None,
            }
        })
        .collect();
    match lits {
        Some(l) if key_advances(&k, &l) => {
            k.after = Some(l);
            Page { sql: page.sql, offset, key: Some(k) }
        }
        _ => Page { sql: k.offset_sql(), offset, key: None },
    }
}

/// SQL da página `page` com `n` linhas (+1).
#[allow(dead_code)]
pub fn page_text(page: &Page, n: usize) -> String {
    match &page.key {
        Some(k) => k.sql(n),
        None => page_sql(&page.sql, n, page.offset),
    }
}

/// Peça do nível de cima da consulta (fora de parênteses), para [`simple_select`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tok {
    Word,
    Quoted,
    Group,
    Sym(u8),
}

/// Peças do nível de cima com posição; `None` se não der para ler com certeza.
fn top_tokens(sql: &str, d: PageDialect) -> Option<Vec<(Tok, usize, usize)>> {
    let my = d == PageDialect::MySql;
    let b = sql.as_bytes();
    let (mut i, mut depth, mut gstart) = (0usize, 0i32, 0usize);
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        let start = i;
        match c {
            b'\'' | b'"' | b'`' | b'[' => {
                if c == b'[' && my {
                    return None;
                }
                let close = if c == b'[' { b']' } else { c };
                let escapes = my && c != b'`';
                i += 1;
                loop {
                    let x = *b.get(i)?;
                    if escapes && x == b'\\' {
                        i += 2;
                        continue;
                    }
                    if x == close {
                        if close != b']' && b.get(i + 1) == Some(&close) {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
                i += 1;
                if depth == 0 {
                    out.push((if c == b'\'' { Tok::Sym(b'\'') } else { Tok::Quoted }, start, i));
                }
            }
            b'#' if my => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'-' if b.get(i + 1) == Some(&b'-') && (!my || b.get(i + 2).is_none_or(|x| x.is_ascii_whitespace() || x.is_ascii_control())) => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                if my && b.get(i + 2) == Some(&b'!') {
                    return None;
                }
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                if i >= b.len() {
                    return None;
                }
                i += 2;
            }
            b'(' => {
                if depth == 0 {
                    gstart = i;
                }
                depth += 1;
                i += 1;
            }
            b')' => {
                depth -= 1;
                i += 1;
                if depth < 0 {
                    return None;
                }
                if depth == 0 {
                    out.push((Tok::Group, gstart, i));
                }
            }
            _ if c.is_ascii_whitespace() => i += 1,
            _ if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80 => {
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$' || b[i] >= 0x80) {
                    i += 1;
                }
                if depth == 0 {
                    out.push((Tok::Word, start, i));
                }
            }
            _ => {
                i += 1;
                if depth == 0 {
                    out.push((Tok::Sym(c), start, i));
                }
            }
        }
    }
    (depth == 0).then_some(out)
}

/// `SELECT lista FROM tabela [[AS] alias] [WHERE ...] [ORDER BY ...]` de uma tabela só.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct SimpleSelect {
    /// `SELECT lista FROM tabela [alias]` (texto original)
    pub head: String,
    /// alias ou a tabela como escrita: qualifica a chave
    pub qual: String,
    pub schema: Option<String>,
    pub table: String,
    pub filter: Option<String>,
    /// texto antes do ORDER BY (ou tudo)
    pub body: String,
    /// itens do ORDER BY: (texto, coluna simples, DESC)
    pub order: Vec<(String, Option<String>, bool)>,
    /// a lista tem uma função de janela (`OVER`): o WHERE do keyset mudaria os números
    pub window: bool,
    /// nomes usados como alias na lista (`x AS id`, `x id`)
    pub aliases: Vec<String>,
}

fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    match b.first() {
        Some(&q @ (b'"' | b'`' | b'\'')) if s.len() >= 2 => s[1..s.len() - 1].replace(&format!("{}{}", q as char, q as char), &(q as char).to_string()),
        Some(b'[') if s.len() >= 2 => s[1..s.len() - 1].to_string(),
        _ => s.to_string(),
    }
}

/// Palavras do nível de cima que tiram a consulta do formato simples (junções, índices
/// e partições já param no teste do que vem depois da tabela).
const NOT_SIMPLE: &[&str] = &["DISTINCT", "DISTINCTROW", "SQL_CALC_FOUND_ROWS", "SQL_SMALL_RESULT", "SQL_BIG_RESULT", "UNION", "INTERSECT", "EXCEPT", "GROUP", "HAVING", "WINDOW"];

/// Consulta de uma tabela só, sem agrupamento/junção, no formato acima; `None` se não.
/// Só depois de [`pageable_sql`] (texto sem `;`, sem LIMIT).
#[allow(dead_code)]
pub fn simple_select(sql: &str, d: PageDialect) -> Option<SimpleSelect> {
    let t = top_tokens(sql, d)?;
    let txt = |k: usize| &sql[t[k].1..t[k].2];
    let up = |k: usize| txt(k).to_ascii_uppercase();
    let is_word = |k: usize, w: &str| t.get(k).is_some_and(|x| x.0 == Tok::Word) && up(k) == w;
    if !is_word(0, "SELECT") {
        return None;
    }
    if (0..t.len()).any(|k| t[k].0 == Tok::Word && NOT_SIMPLE.contains(&up(k).as_str())) {
        return None;
    }
    let from = (1..t.len()).find(|&k| is_word(k, "FROM"))?;
    let window = (1..from).any(|k| is_word(k, "OVER"));
    // alias na lista: depois de AS, ou nome logo depois de outra coisa que não `,`/`.`/SELECT
    let mut aliases = Vec::new();
    for k in 1..from {
        let name = matches!(t[k].0, Tok::Word | Tok::Quoted);
        let prev = t[k - 1].0;
        let next_dot = t.get(k + 1).is_some_and(|x| x.0 == Tok::Sym(b'.'));
        // '...' e "..." contam sempre (B5): `g 'id'` é alias, e `select 'id' from t` dá uma
        // coluna constante chamada id; a mais só tira o keyset, nunca erra a chave
        let lit = matches!(t[k].0, Tok::Sym(b'\'')) || (t[k].0 == Tok::Quoted && txt(k).starts_with('"'));
        if lit && !next_dot {
            aliases.push(unquote(txt(k)));
        } else if name && !next_dot && !matches!(prev, Tok::Sym(b',') | Tok::Sym(b'.')) && !(prev == Tok::Word && k - 1 == 0) {
            aliases.push(unquote(txt(k)));
        }
    }
    let ident = |k: usize| t.get(k).is_some_and(|x| matches!(x.0, Tok::Word | Tok::Quoted));
    let mut k = from + 1;
    if !ident(k) {
        return None;
    }
    let (mut schema, mut table) = (None, unquote(txt(k)));
    let tstart = t[k].1;
    k += 1;
    if t.get(k).is_some_and(|x| x.0 == Tok::Sym(b'.')) && ident(k + 1) {
        schema = Some(table);
        table = unquote(txt(k + 1));
        k += 2;
    }
    let mut qual = sql[tstart..t[k - 1].2].to_string();
    let kw = |k: usize| is_word(k, "WHERE") || is_word(k, "ORDER");
    if is_word(k, "AS") && ident(k + 1) {
        qual = txt(k + 1).to_string();
        k += 2;
    } else if ident(k) && !kw(k) {
        qual = txt(k).to_string();
        k += 1;
    }
    // depois da tabela/alias: só WHERE, ORDER BY ou o fim (junção, `,`, FORCE INDEX,
    // PARTITION... não)
    if k < t.len() && !kw(k) {
        return None;
    }
    let head_end = t[k - 1].2;
    let mut filter = None;
    if is_word(k, "WHERE") {
        let s = k + 1;
        let e = (s..t.len()).find(|&j| is_word(j, "ORDER")).unwrap_or(t.len());
        if e == s {
            return None;
        }
        filter = Some(sql[t[s].1..t[e - 1].2].to_string());
        k = e;
    }
    let body = sql[..t[k - 1].2].to_string();
    let mut order = Vec::new();
    if k < t.len() {
        if !(is_word(k, "ORDER") && is_word(k + 1, "BY")) || k + 2 >= t.len() {
            return None;
        }
        let mut items: Vec<Vec<usize>> = vec![vec![]];
        for (j, tok) in t.iter().enumerate().skip(k + 2) {
            if tok.0 == Tok::Sym(b',') {
                items.push(vec![]);
            } else {
                items.last_mut()?.push(j);
            }
        }
        for it in items {
            let (&first, &last) = (it.first()?, it.last()?);
            let mut e = it.len();
            let desc = is_word(last, "DESC");
            if desc || is_word(last, "ASC") {
                e -= 1;
            }
            let core = &it[..e];
            let col = match core {
                [c] if ident(*c) => Some(unquote(txt(*c))),
                [_, dot, c] if t[*dot].0 == Tok::Sym(b'.') && ident(*c) => Some(unquote(txt(*c))),
                _ => None,
            };
            order.push((sql[t[first].1..t[last].2].to_string(), col, desc));
        }
    }
    Some(SimpleSelect { head: sql[..head_end].to_string(), qual, schema, table, filter, body, order, window, aliases })
}

/// Tipo da coluna da chave para o keyset: inteiro, texto (comparado pela collation da
/// coluna, como o ORDER BY) ou outro (ENUM/SET comparam diferente do ORDER BY, M5;
/// data/decimal/binário: OFFSET com desempate).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum KeyType {
    Int,
    Text,
    Other,
}

/// Como paginar a consulta simples, sabendo a chave primária da tabela (nome e tipo,
/// na ordem). Keyset quando não há ORDER BY ou ele é um prefixo da chave na mesma
/// direção (chave composta compara a linha, B10); senão OFFSET com a chave como
/// desempate no fim do ORDER BY (M6: `ORDER BY g` com valores repetidos devolvia
/// linhas repetidas e pulava outras). `None` = deixa a consulta como está.
#[allow(dead_code)]
pub fn plan_page(s: &SimpleSelect, pk: &[(String, KeyType)], quote: impl Fn(&str) -> String) -> Option<Page> {
    if pk.is_empty() {
        return None;
    }
    let keyq = |n: &str| format!("{}.{}", s.qual, quote(n));
    let aliased = |n: &str| s.aliases.iter().any(|a| a.eq_ignore_ascii_case(n));
    if !s.window && pk.iter().all(|(n, kt)| *kt != KeyType::Other && !aliased(n)) {
        let by_key = if s.order.is_empty() {
            Some(false)
        } else if s.order.len() <= pk.len()
            && s.order.iter().zip(pk).all(|((_, c, _), (n, _))| c.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(n)))
            && s.order.iter().all(|o| o.2 == s.order[0].2)
        {
            Some(s.order[0].2)
        } else {
            None
        };
        if let Some(desc) = by_key {
            let keys = pk.iter().map(|(n, kt)| KeyCol { keyq: keyq(n), col: n.clone(), numeric: *kt == KeyType::Int }).collect();
            let key = KeyPage { head: s.head.clone(), filter: s.filter.clone(), keys, desc, after: None };
            return Some(Page { sql: key.offset_sql(), offset: 0, key: Some(key) });
        }
    }
    // desempate: a chave inteira no fim (a não ser que o ORDER BY já a contenha)
    let missing: Vec<String> = pk
        .iter()
        .filter(|(n, _)| !s.order.iter().any(|(_, c, _)| c.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(n)) && !aliased(n)))
        .map(|(n, _)| keyq(n))
        .collect();
    if missing.is_empty() {
        return None;
    }
    let order: Vec<&str> = s.order.iter().map(|(t, _, _)| t.as_str()).collect();
    let mut list = order.join(", ");
    if !list.is_empty() {
        list.push_str(", ");
    }
    list.push_str(&missing.join(", "));
    Some(Page { sql: format!("{} ORDER BY {list}", s.body), offset: 0, key: None })
}

#[cfg(test)]
mod tests {
    use super::{KeyType as K, Page, PageDialect as D, Pagers, pageable_sql, plan_page, simple_select};

    #[test]
    fn base64_matches_rfc4648() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(super::base64(i.as_bytes()), o);
        }
    }

    #[test]
    fn pageable_accepts() {
        for d in [D::MySql, D::Sqlite] {
            let ok = |s: &'static str| pageable_sql(s, d);
            assert_eq!(ok("select * from t"), Some("select * from t"));
            assert_eq!(ok("  SELECT a FROM t ORDER BY a ;  \n"), Some("  SELECT a FROM t ORDER BY a"));
            assert_eq!(ok("select a from t -- fim\n"), Some("select a from t"));
            assert_eq!(ok("select a from t /* limit 3 */;\n/* x */"), Some("select a from t"));
            assert_eq!(ok("select a from (select a from t limit 5) x"), Some("select a from (select a from t limit 5) x"));
            assert_eq!(ok("select 'limit 5', \"for update\" from t where b in (select c from u for update)"),
                Some("select 'limit 5', \"for update\" from t where b in (select c from u for update)"));
            assert_eq!(ok("select a from t union all select b from u order by 1"), Some("select a from t union all select b from u order by 1"));
            assert_eq!(ok("with c as (select 1 a limit 1) select * from c"), Some("with c as (select 1 a limit 1) select * from c"));
            assert_eq!(ok("select `limit` from t"), Some("select `limit` from t"));
            assert_eq!(ok("select a -- limit\n from t"), Some("select a -- limit\n from t"));
            assert!(ok("select replace(a, 'x', 'y') from t").is_none(), "REPLACE no topo: na dúvida não pagina");
            assert_eq!(ok("select 'it''s' from t"), Some("select 'it''s' from t"));
            assert_eq!(ok("select ação from tabela"), Some("select ação from tabela"));
        }
        // dialeto
        assert_eq!(pageable_sql("select 'a\\' limit 1' from t", D::MySql), Some("select 'a\\' limit 1' from t"));
        assert_eq!(pageable_sql("select a from t # limit 1", D::MySql), Some("select a from t"));
        assert_eq!(pageable_sql("select /*+ MAX_EXECUTION_TIME(1000) */ a from t", D::MySql), Some("select /*+ MAX_EXECUTION_TIME(1000) */ a from t"));
        assert_eq!(pageable_sql("select [limit] from t", D::Sqlite), Some("select [limit] from t"));
        // no MySQL `1--1` é conta; no SQLite é comentário
        assert_eq!(pageable_sql("select 1--1", D::MySql), Some("select 1--1"));
        assert_eq!(pageable_sql("select 1--1 limit", D::Sqlite), Some("select 1"));
    }

    #[test]
    fn pageable_rejects() {
        for d in [D::MySql, D::Sqlite] {
            let no = |s: &str| assert_eq!(pageable_sql(s, d), None, "{s} ({d:?})");
            no("select * from t limit 10");
            no("select * from t LIMIT 10 OFFSET 5");
            no("select * from t order by a offset 5 rows fetch next 5 rows only");
            no("select * from t for update");
            no("select * from t lock in share mode");
            no("select a into @x from t");
            no("select * from t into outfile '/tmp/x'");
            no("select * from t procedure analyse()");
            no("with c as (select 1) delete from t where a in (select * from c)");
            no("with c as (select 1) update t set a = 1");
            no("with c as (select 1) insert into t select * from c");
            no("select 1; select 2");
            no("select 1; drop table t");
            no("update t set a = 1");
            no("insert into t values (1)");
            no("show tables");
            no("explain select * from t");
            no("select 'sem fim");
            no("select (1");
            no("select 1)");
            no("");
            no("-- só comentário");
            no("call p()");
            no("select a from t where x = 1 limit");
        }
        // (BT6) `(SELECT) UNION (SELECT)`: só no MySQL, e sem trava/INTO em nenhum nível
        assert_eq!(pageable_sql("(select 1) union (select 2)", D::Sqlite), None);
        assert_eq!(pageable_sql("(select 1) union (select 2) order by 1;", D::MySql), Some("(select 1) union (select 2) order by 1"));
        assert!(pageable_sql("((select a from t)) union all (with c as (select 1) select * from c)", D::MySql).is_some());
        for no in [
            "(select a from t for update) union (select 2)",
            "(select a into @x from t)",
            "(select a from t lock in share mode) union (select 1)",
            "(select 1) union (select 2) limit 5",
            "(select 1) union (select 2) for update",
            "(update t set a = 1)",
            "(1)",
        ] {
            assert_eq!(pageable_sql(no, D::MySql), None, "{no}");
        }
        // `values (1) LIMIT 1` é erro de sintaxe no SQLite
        assert_eq!(pageable_sql("values (1)", D::MySql), None);
        assert_eq!(pageable_sql("values (1), (2)", D::Sqlite), None);
        assert_eq!(pageable_sql("/*!40001 select */ 1", D::MySql), None);
        assert_eq!(pageable_sql("select a from t /*!50000 limit 1 */", D::MySql), None);
        assert_eq!(pageable_sql("select [a] from t", D::MySql), None);
        // backslash não escapa no SQLite: a string termina antes
        assert_eq!(pageable_sql("select 'a\\' limit 1 --'", D::Sqlite), None);
    }

    #[test]
    fn bt3_desempate_por_posicao() {
        use super::{tie_break, top_order_by};
        for (sql, yes) in [
            ("select * from v order by estado", true),
            ("select r.id, c.nome from r join c on c.id = r.c order by c.nome desc", true),
            ("select a from t union all select b from u order by 1", true),
            ("(select a from t) union (select b from u) order by a", true),
            ("select a from t", false),
            ("select row_number() over (order by a) from t", false),
            ("select a from (select a from t order by a) x", false),
            ("(select a from t order by a) union (select b from u)", false),
        ] {
            assert_eq!(top_order_by(sql, D::MySql), yes, "{sql}");
        }
        assert_eq!(tie_break("select * from v order by estado", 3), "select * from v order by estado, 1, 2, 3");
    }

    #[test]
    fn bt6_table_vira_select() {
        use super::table_as_select as t;
        assert_eq!(t("TABLE t").as_deref(), Some("SELECT * FROM t"));
        assert_eq!(t("table db.`x y` order by a;").as_deref(), Some("SELECT * FROM db.`x y` order by a;"));
        for no in ["table t limit 1", "table t union table u", "select * from t", "table", "table 'x'", "table t x"] {
            assert_eq!(t(no), None, "{no}");
        }
    }

    #[test]
    fn pagers_cap_and_take() {
        let pg = |s: &str, o| Page { sql: s.into(), offset: o, key: None };
        let mut p = Pagers::default();
        let first = p.add(pg("select 1", 10));
        for _ in 0..16 {
            p.add(pg("select 2", 10));
        }
        assert_eq!(p.take(first), None, "o mais velho sai");
        let id = p.add(pg("select 3", 30));
        assert_eq!(p.take(id), Some(pg("select 3", 30)));
        assert_eq!(p.take(id), None);
    }

    #[test]
    fn simple_select_shapes() {
        let q = |s: &str| format!("`{s}`");
        for d in [D::MySql, D::Sqlite] {
            let s = simple_select("select * from db.t x where a = 1 order by g desc, id", d).unwrap();
            assert_eq!((s.head.as_str(), s.qual.as_str(), s.schema.as_deref(), s.table.as_str()), ("select * from db.t x", "x", Some("db"), "t"));
            assert_eq!(s.filter.as_deref(), Some("a = 1"));
            assert_eq!(s.body, "select * from db.t x where a = 1");
            assert_eq!(s.order, vec![("g desc".into(), Some("g".into()), true), ("id".into(), Some("id".into()), false)]);
            for no in [
                "select a from t join u on 1=1",
                "select a from t, u",
                "select distinct a from t",
                "select count(*) from t group by a",
                "select a from t union select b from u",
                "with c as (select 1) select * from c",
                "select a from t force index (i)",
                "select a from (select 1 a) x",
                "select a from t x left join u on 1=1",
                "select a from t partition (p0)",
            ] {
                assert!(simple_select(no, d).is_none(), "{no}");
            }
            // sem ORDER BY / ORDER BY pela chave: keyset
            assert!(simple_select("select a from t where not a is not null and left(b, 1) = 'x'", d).is_some());
            let s = simple_select("select id, nome from t where (a > 1)", d).unwrap();
            let p = plan_page(&s, &[("id".into(), K::Int)], q).unwrap();
            let k = p.key.clone().unwrap();
            assert_eq!(k.sql(200), "select id, nome from t WHERE ((a > 1)\n) ORDER BY t.`id`\nLIMIT 201");
            let mut k2 = k.clone();
            k2.after = Some(vec!["50".into()]);
            assert_eq!(k2.sql(5), "select id, nome from t WHERE ((a > 1)\n) AND t.`id` > 50 ORDER BY t.`id`\nLIMIT 6");
            let s = simple_select("select * from t order by id desc", d).unwrap();
            let k = plan_page(&s, &[("id".into(), K::Int)], q).unwrap().key.unwrap();
            assert!(k.desc && k.sql(1).contains("ORDER BY t.`id` DESC"));
            // ORDER BY outra coluna: desempate pela chave, OFFSET
            let s = simple_select("select * from t where a = 1 order by g", d).unwrap();
            let p = plan_page(&s, &[("id".into(), K::Int)], q).unwrap();
            assert_eq!((p.sql.as_str(), p.key.is_none()), ("select * from t where a = 1 ORDER BY g, t.`id`", true));
            // chave composta sem ORDER BY (ou com prefixo dela): keyset pela linha (B10)
            let ab = [("a".into(), K::Int), ("b".into(), K::Text)];
            let s = simple_select("select * from t", d).unwrap();
            let mut k = plan_page(&s, &ab, q).unwrap().key.unwrap();
            assert_eq!(k.offset_sql(), "select * from t ORDER BY t.`a`, t.`b`");
            k.after = Some(vec!["3".into(), "'x'".into()]);
            assert_eq!(k.sql(5), "select * from t WHERE (t.`a`, t.`b`) > (3, 'x') ORDER BY t.`a`, t.`b`\nLIMIT 6");
            let s = simple_select("select * from t order by a desc", d).unwrap();
            let k = plan_page(&s, &ab, q).unwrap().key.unwrap();
            assert!(k.desc && k.offset_sql().ends_with("ORDER BY t.`a` DESC, t.`b` DESC"));
            // direções misturadas ou ordem fora da chave: OFFSET com desempate
            let s = simple_select("select * from t order by a, b desc", d).unwrap();
            assert!(plan_page(&s, &ab, q).is_none());
            let s = simple_select("select * from t order by b", d).unwrap();
            assert_eq!(plan_page(&s, &ab, q).unwrap().sql, "select * from t ORDER BY b, t.`a`");
            // parte da chave sem keyset: OFFSET
            let s = simple_select("select * from t", d).unwrap();
            assert!(plan_page(&s, &[("a".into(), K::Int), ("e".into(), K::Other)], q).unwrap().key.is_none());
            // B5: alias entre aspas simples/duplas com o nome da chave
            for sql in ["select g 'id', id as real_id from t", "select g as 'id', id x from t", "select g \"id\", id x from t", "select 'id' from t"] {
                let s = simple_select(sql, d).unwrap();
                assert!(s.aliases.iter().any(|a| a == "id"), "{sql}: {:?}", s.aliases);
                assert!(plan_page(&s, &[("id".into(), K::Int)], q).unwrap().key.is_none(), "{sql}");
            }
            // identificador entre crases como coluna continua keyset
            let s = simple_select("select `id`, nome from t", d).unwrap();
            assert!(plan_page(&s, &[("id".into(), K::Int)], q).unwrap().key.is_some());
            // já desempatado: nada muda; sem chave: nada muda
            let s = simple_select("select * from t order by g, id", d).unwrap();
            assert!(plan_page(&s, &[("id".into(), K::Int)], q).is_none());
            assert!(plan_page(&s, &[], q).is_none());
            // alias com o nome da chave: o ORDER BY id é do alias, não da chave
            let s = simple_select("select nome as id from t order by id", d).unwrap();
            let p = plan_page(&s, &[("id".into(), K::Int)], q).unwrap();
            assert!(p.key.is_none() && p.sql.ends_with("ORDER BY id, t.`id`"), "{p:?}");
            // função de janela: WHERE do keyset mudaria a numeração
            let s = simple_select("select row_number() over (order by id) n, id from t", d).unwrap();
            assert!(plan_page(&s, &[("id".into(), K::Int)], q).unwrap().key.is_none());
            // tipo sem keyset (ENUM, M5)
            let s = simple_select("select * from t", d).unwrap();
            assert!(plan_page(&s, &[("e".into(), K::Other)], q).unwrap().key.is_none());
        }
    }

    #[test]
    fn next_page_keyset_and_fallback() {
        use dbviwear_core::model::{Column, DriverKind, QueryResult, Value};
        let s = simple_select("select * from t", D::MySql).unwrap();
        let p = plan_page(&s, &[("id".into(), K::Int)], |n| format!("`{n}`")).unwrap();
        let col = |n: &str| Column { name: n.into(), type_name: String::new() };
        let out = QueryResult { columns: vec![col("ID"), col("v")], rows: vec![vec![Value::Int(1), Value::Null], vec![Value::Int(7), Value::Null]], ..Default::default() };
        let n = super::next_page(DriverKind::MySql, p.clone(), &out);
        assert_eq!((n.offset, n.key.as_ref().unwrap().after.clone()), (2, Some(vec!["7".to_string()])));
        assert!(super::page_text(&n, 10).contains("t.`id` > 7"));
        // chave fora do resultado: OFFSET na mesma ordem
        let out = QueryResult { columns: vec![col("v")], rows: vec![vec![Value::Null]], ..Default::default() };
        let n = super::next_page(DriverKind::MySql, p.clone(), &out);
        assert!(n.key.is_none());
        assert_eq!(super::page_text(&n, 10), "select * from t ORDER BY t.`id`\nLIMIT 11 OFFSET 1");
        // B5: a chave não andou (mesma última chave, ou voltou): OFFSET, sem laço
        let out = |v: i64| QueryResult { columns: vec![col("id")], rows: vec![vec![Value::Int(v)]], ..Default::default() };
        let n1 = super::next_page(DriverKind::MySql, p.clone(), &out(7));
        assert!(n1.key.is_some());
        let same = super::next_page(DriverKind::MySql, n1.clone(), &out(7));
        assert!(same.key.is_none() && same.offset == 2, "{same:?}");
        let back = super::next_page(DriverKind::MySql, n1.clone(), &out(3));
        assert!(back.key.is_none());
        assert!(super::next_page(DriverKind::MySql, n1, &out(8)).key.is_some());
        // chave composta: última linha vira a tupla
        let s = simple_select("select * from t", D::MySql).unwrap();
        let p = plan_page(&s, &[("a".into(), K::Int), ("b".into(), K::Text)], |n| format!("`{n}`")).unwrap();
        let out = QueryResult { columns: vec![col("a"), col("b")], rows: vec![vec![Value::Int(2), Value::Text("o'k".into())]], ..Default::default() };
        let n = super::next_page(DriverKind::MySql, p, &out);
        assert_eq!(n.key.as_ref().unwrap().after, Some(vec!["2".to_string(), "'o''k'".to_string()]));
    }
}
