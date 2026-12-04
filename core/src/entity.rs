//! Editor de entidade (DBeaver: "Properties" de tabela/view): estrutura
//! completa de um objeto, lida do catálogo de cada banco. Só leitura.

use serde::{Deserialize, Serialize};

use crate::model::{DbObject, ObjectKind};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EntityColumn {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub comment: Option<String>,
    /// posição 1..n
    pub position: u32,
    pub pk: bool,
    /// gerada sempre pelo banco (IDENTITY ALWAYS, coluna calculada, row change
    /// timestamp): não entra no INSERT nem no UPDATE do grid
    #[serde(default)]
    pub generated: bool,
    /// MySQL: coluna `extra` (auto_increment, on update ..., VIRTUAL GENERATED,
    /// INVISIBLE), para o ALTER manter
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<String>,
    /// MySQL: charset e collation da coluna (`latin1`/`latin1_bin`), para o ALTER
    /// não trocar pelo padrão da tabela
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collation: Option<String>,
    /// expressão de coluna gerada (MySQL `generation_expression`), para o ALTER manter
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generation_expr: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EntityIndex {
    pub name: String,
    pub unique: bool,
    pub columns: Vec<String>,
    /// btree, hash, PRIMARY, RADIX…
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConstraintKind {
    Pk,
    Unique,
    Check,
    Fk,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityConstraint {
    pub name: String,
    pub kind: ConstraintKind,
    pub columns: Vec<String>,
    pub definition: Option<String>,
}

/// FK saindo da tabela (`foreign_keys`) ou chegando nela (`references`);
/// em `references`, `schema`/`table` dizem de onde ela vem.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EntityForeignKey {
    pub name: String,
    /// tabela dona da FK (útil em `references`)
    pub schema: Option<String>,
    pub table: String,
    pub columns: Vec<String>,
    pub ref_schema: Option<String>,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    pub on_update: Option<String>,
    pub on_delete: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EntityTrigger {
    pub name: String,
    pub timing: String,
    pub event: String,
    pub definition: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entity {
    pub kind: ObjectKind,
    pub schema: Option<String>,
    pub name: String,
    /// pares (chave, valor); as chaves são fixas e o frontend traduz
    pub properties: Vec<(String, String)>,
    pub columns: Vec<EntityColumn>,
    pub indexes: Vec<EntityIndex>,
    pub constraints: Vec<EntityConstraint>,
    pub foreign_keys: Vec<EntityForeignKey>,
    pub references: Vec<EntityForeignKey>,
    pub triggers: Vec<EntityTrigger>,
}

impl Entity {
    pub fn new(kind: ObjectKind, schema: Option<String>, name: impl Into<String>) -> Self {
        Self {
            kind,
            schema,
            name: name.into(),
            properties: Vec::new(),
            columns: Vec::new(),
            indexes: Vec::new(),
            constraints: Vec::new(),
            foreign_keys: Vec::new(),
            references: Vec::new(),
            triggers: Vec::new(),
        }
    }

    /// Adiciona a propriedade se houver valor não vazio.
    pub fn prop(&mut self, key: &str, value: Option<String>) {
        if let Some(v) = value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty()) {
            self.properties.push((key.to_string(), v));
        }
    }
}

/// Chaves fixas de `Entity::properties`.
pub mod prop {
    pub const TYPE: &str = "type";
    pub const OWNER: &str = "owner";
    pub const ROWS: &str = "rows";
    pub const SIZE: &str = "size";
    pub const COMMENT: &str = "comment";
    pub const CREATED: &str = "created";
    pub const ALTERED: &str = "altered";
    pub const ENGINE: &str = "engine";
    pub const COLLATION: &str = "collation";
    pub const SYSTEM_NAME: &str = "system_name";
    pub const TABLESPACE: &str = "tablespace";
}

/// Filtro de schemas/bibliotecas visíveis: lista separada por vírgula com `*`
/// como curinga, ex. `APP*,WEBSITE`. Sem diferença de maiúsculas; vazio = tudo.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SchemaFilter(Vec<String>);

impl SchemaFilter {
    pub const PROPERTY: &'static str = "schema_filter";

    pub fn parse(s: &str) -> Self {
        Self(s.split(',').map(|p| p.trim().to_uppercase()).filter(|p| !p.is_empty()).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn patterns(&self) -> &[String] {
        &self.0
    }

    pub fn matches(&self, name: &str) -> bool {
        self.is_empty() || self.0.iter().any(|p| glob(p.as_bytes(), name.to_uppercase().as_bytes()))
    }

    /// Mantém só schemas/bancos que casam; pastas e outros nós passam.
    pub fn apply(&self, items: Vec<DbObject>) -> Vec<DbObject> {
        items
            .into_iter()
            .filter(|o| !matches!(o.kind, ObjectKind::Schema | ObjectKind::Database) || self.matches(&o.name))
            .collect()
    }

    /// Condição SQL `(UPPER(col) LIKE 'A%' ESCAPE '\' OR ...)`; `None` sem filtro.
    pub fn sql_condition(&self, column: &str) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let parts: Vec<String> = self
            .0
            .iter()
            .map(|p| {
                let mut like = String::new();
                for c in p.chars() {
                    match c {
                        '*' => like.push('%'),
                        '%' | '_' | '\\' => {
                            like.push('\\');
                            like.push(c);
                        }
                        '\'' => like.push_str("''"),
                        c => like.push(c),
                    }
                }
                format!("UPPER({column}) LIKE '{like}' ESCAPE '\\'")
            })
            .collect();
        Some(format!("({})", parts.join(" OR ")))
    }
}

/// `*` casa qualquer sequência (inclusive vazia).
fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
    while si < s.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if pi < p.len() && p[pi] == s[si] {
            pi += 1;
            si += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_glob() {
        let f = SchemaFilter::parse(" app*, WEBSITE ,,");
        assert_eq!(f.patterns(), ["APP*", "WEBSITE"]);
        assert!(f.matches("APPVEN") && f.matches("app") && f.matches("website"));
        assert!(!f.matches("WEBSITE2") && !f.matches("QSYS") && !f.matches("XAPP"));
        assert!(SchemaFilter::parse("*VEN*").matches("APPVENDAS"));
        assert!(SchemaFilter::parse("A*B*C").matches("AXXBYYC"));
        assert!(!SchemaFilter::parse("A*B*C").matches("AXXBYY"));
        assert!(SchemaFilter::parse("").matches("X"));
    }

    #[test]
    fn filter_sql_escapes() {
        assert_eq!(SchemaFilter::parse("").sql_condition("S"), None);
        assert_eq!(
            SchemaFilter::parse("APP*,MY_LIB,O'K").sql_condition("SCHEMA_NAME").unwrap(),
            "(UPPER(SCHEMA_NAME) LIKE 'APP%' ESCAPE '\\' OR UPPER(SCHEMA_NAME) LIKE 'MY\\_LIB' ESCAPE '\\' \
             OR UPPER(SCHEMA_NAME) LIKE 'O''K' ESCAPE '\\')"
        );
    }

    #[test]
    fn filter_apply_keeps_folders() {
        let items = vec![
            DbObject { name: "tables".into(), kind: ObjectKind::Folder, has_children: true, detail: None },
            DbObject { name: "QSYS".into(), kind: ObjectKind::Schema, has_children: true, detail: None },
            DbObject { name: "APPX".into(), kind: ObjectKind::Schema, has_children: true, detail: None },
        ];
        let out = SchemaFilter::parse("APP*").apply(items);
        assert_eq!(out.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["tables", "APPX"]);
    }
}
