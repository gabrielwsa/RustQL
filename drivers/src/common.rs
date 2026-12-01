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

/// Quantas linhas buscar: uma a mais que o limite, para saber se há mais.
pub fn wants_more(len: usize, fetch: Option<usize>) -> bool {
    fetch.is_some_and(|f| len > f)
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_rfc4648() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(super::base64(i.as_bytes()), o);
        }
    }
}
