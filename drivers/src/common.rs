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
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$' || b[i] >= 0x80) {
                    i += 1;
                }
                if depth == 0 {
                    words.push(sql[code_start..i].to_ascii_uppercase());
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
    let first = words.first()?;
    if !(first == "SELECT" || first == "WITH") || words.iter().any(|w| NO_PAGE_WORDS.contains(&w.as_str())) {
        return None;
    }
    Some(&sql[..end])
}

/// Consultas paginadas por LIMIT/OFFSET (MySQL, SQLite): a biblioteca não deixa o
/// resultado aberto entre chamadas, então "buscar mais" refaz a consulta a partir
/// da próxima linha. Sem estado no servidor: outras instruções no meio não estragam.
/// Várias abas dividem a sessão: guarda as últimas `PAGERS_MAX`.
#[derive(Default)]
#[allow(dead_code)] // usado só pelos drivers com LIMIT/OFFSET
pub struct Pagers {
    last: u64,
    open: std::collections::VecDeque<(u64, String, usize)>,
}

const PAGERS_MAX: usize = 16;

#[allow(dead_code)]
impl Pagers {
    /// Guarda a consulta (já testada por `pageable_sql`) e a próxima linha; devolve o id.
    pub fn add(&mut self, sql: &str, offset: usize) -> u64 {
        if self.open.len() >= PAGERS_MAX {
            self.open.pop_front();
        }
        self.last += 1;
        self.open.push_back((self.last, sql.to_string(), offset));
        self.last
    }

    /// Tira o paginador `id` (o próximo pedaço ganha id novo: um pedido repetido
    /// com o id velho não devolve as mesmas linhas de novo).
    pub fn take(&mut self, id: u64) -> Option<(String, usize)> {
        let i = self.open.iter().position(|p| p.0 == id)?;
        self.open.remove(i).map(|(_, s, o)| (s, o))
    }
}

/// `<sql> LIMIT n+1 OFFSET k`: uma linha a mais para saber se ainda há mais.
#[allow(dead_code)]
pub fn page_sql(sql: &str, n: usize, offset: usize) -> String {
    format!("{sql}\nLIMIT {} OFFSET {offset}", n.saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::{PageDialect as D, Pagers, pageable_sql};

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
            no("(select 1) union (select 2)");
            no("select 'sem fim");
            no("select (1");
            no("select 1)");
            no("");
            no("-- só comentário");
            no("call p()");
            no("select a from t where x = 1 limit");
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
    fn pagers_cap_and_take() {
        let mut p = Pagers::default();
        let first = p.add("select 1", 10);
        for _ in 0..16 {
            p.add("select 2", 10);
        }
        assert_eq!(p.take(first), None, "o mais velho sai");
        let id = p.add("select 3", 30);
        assert_eq!(p.take(id), Some(("select 3".into(), 30)));
        assert_eq!(p.take(id), None);
    }
}
