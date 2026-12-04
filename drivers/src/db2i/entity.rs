//! Editor de entidade e filtro de bibliotecas no Db2 for i, pelo catálogo
//! QSYS2 (SYSTABLES, SYSTABLESTAT, SYSCOLUMNS, SYSINDEXES/SYSKEYS, SYSCST,
//! SYSKEYCST, SYSREFCST, SYSCHKCST, SYSTRIGGERS). Nas visões de chave,
//! ORDINAL_POSITION é a posição na chave e COLUMN_POSITION a posição na linha.
//!
//! O SQL é montado com literais (o driver ainda não usa marcadores); os
//! construtores são funções puras para poder testar sem servidor.

use dbviwear_core::entity::{ConstraintKind, Entity, EntityColumn, EntityConstraint, EntityForeignKey, EntityIndex, EntityTrigger, SchemaFilter, prop};
use dbviwear_core::model::{DbObject, ObjectKind};
use dbviwear_core::{Error, Result};

use super::{Db2iSession, lit, text};

type Rows = Vec<Vec<Option<String>>>;

fn wh(s: &str, t: &str, sc: &str, tc: &str) -> String {
    format!("{sc} = {} AND {tc} = {}", lit(s), lit(t))
}

pub(super) fn root_sql(f: &SchemaFilter) -> String {
    let cond = f.sql_condition("SCHEMA_NAME").map(|c| format!(" WHERE {c}")).unwrap_or_default();
    format!("SELECT SCHEMA_NAME, SCHEMA_TEXT FROM QSYS2.SYSSCHEMAS{cond} ORDER BY SCHEMA_NAME")
}

pub(super) fn head_sql(s: &str, t: &str) -> String {
    format!(
        "SELECT TABLE_TYPE, TABLE_OWNER, SYSTEM_TABLE_SCHEMA, SYSTEM_TABLE_NAME, TABLE_TEXT, LONG_COMMENT, \
         LAST_ALTERED_TIMESTAMP, FILE_TYPE, COLUMN_COUNT, ROW_LENGTH FROM QSYS2.SYSTABLES WHERE {}",
        wh(s, t, "TABLE_SCHEMA", "TABLE_NAME")
    )
}

pub(super) fn stat_sql(s: &str, t: &str) -> String {
    format!(
        "SELECT NUMBER_ROWS, DATA_SIZE, NUMBER_DELETED_ROWS, NUMBER_PARTITIONS, LAST_CHANGE_TIMESTAMP, LAST_USED_TIMESTAMP \
         FROM QSYS2.SYSTABLESTAT WHERE {}",
        wh(s, t, "TABLE_SCHEMA", "TABLE_NAME")
    )
}

pub(super) fn cols_sql(s: &str, t: &str) -> String {
    format!(
        "SELECT COLUMN_NAME, DATA_TYPE CONCAT \
         CASE WHEN DATA_TYPE IN ('CHAR', 'VARCHAR', 'GRAPHIC', 'VARGRAPHIC', 'BINARY', 'VARBINARY', 'CLOB', 'BLOB', 'DBCLOB') \
              THEN '(' CONCAT TRIM(CHAR(LENGTH)) CONCAT ')' \
              WHEN DATA_TYPE IN ('DECIMAL', 'NUMERIC') \
              THEN '(' CONCAT TRIM(CHAR(NUMERIC_PRECISION)) CONCAT ',' CONCAT TRIM(CHAR(NUMERIC_SCALE)) CONCAT ')' \
              ELSE '' END CONCAT \
         CASE WHEN CCSID IS NOT NULL AND DATA_TYPE IN ('CHAR', 'VARCHAR', 'CLOB', 'GRAPHIC', 'VARGRAPHIC', 'DBCLOB') \
              THEN ' CCSID ' CONCAT TRIM(CHAR(CCSID)) ELSE '' END, \
         IS_NULLABLE, COLUMN_DEFAULT, COLUMN_TEXT, LONG_COMMENT, COLUMN_HEADING, ORDINAL_POSITION, SYSTEM_COLUMN_NAME, \
         CASE WHEN IDENTITY_GENERATION = 'ALWAYS' OR HAS_DEFAULT = 'E' THEN 'Y' ELSE 'N' END \
         FROM QSYS2.SYSCOLUMNS WHERE {} ORDER BY ORDINAL_POSITION",
        wh(s, t, "TABLE_SCHEMA", "TABLE_NAME")
    )
}

pub(super) fn idx_sql(s: &str, t: &str) -> String {
    format!(
        "SELECT I.INDEX_SCHEMA, I.INDEX_NAME, I.IS_UNIQUE, K.COLUMN_NAME, K.ORDERING, I.SYSTEM_INDEX_NAME \
         FROM QSYS2.SYSINDEXES I LEFT JOIN QSYS2.SYSKEYS K ON K.INDEX_SCHEMA = I.INDEX_SCHEMA AND K.INDEX_NAME = I.INDEX_NAME \
         WHERE {} ORDER BY I.INDEX_SCHEMA, I.INDEX_NAME, K.ORDINAL_POSITION",
        wh(s, t, "I.TABLE_SCHEMA", "I.TABLE_NAME")
    )
}

pub(super) fn cons_sql(s: &str, t: &str) -> String {
    format!(
        "SELECT C.CONSTRAINT_NAME, C.CONSTRAINT_TYPE, K.COLUMN_NAME, H.CHECK_CLAUSE \
         FROM QSYS2.SYSCST C \
         LEFT JOIN QSYS2.SYSKEYCST K ON K.CONSTRAINT_SCHEMA = C.CONSTRAINT_SCHEMA AND K.CONSTRAINT_NAME = C.CONSTRAINT_NAME \
         LEFT JOIN QSYS2.SYSCHKCST H ON H.CONSTRAINT_SCHEMA = C.CONSTRAINT_SCHEMA AND H.CONSTRAINT_NAME = C.CONSTRAINT_NAME \
         WHERE {} ORDER BY C.CONSTRAINT_TYPE DESC, C.CONSTRAINT_NAME, K.ORDINAL_POSITION",
        wh(s, t, "C.TABLE_SCHEMA", "C.TABLE_NAME")
    )
}

/// FKs da tabela (`incoming = false`) ou que apontam para ela (`true`).
/// As colunas de origem e destino são pareadas pela posição na chave.
pub(super) fn fk_sql(s: &str, t: &str, incoming: bool) -> String {
    let side = if incoming { wh(s, t, "U.TABLE_SCHEMA", "U.TABLE_NAME") } else { wh(s, t, "C.TABLE_SCHEMA", "C.TABLE_NAME") };
    format!(
        "SELECT R.CONSTRAINT_NAME, C.TABLE_SCHEMA, C.TABLE_NAME, K.COLUMN_NAME, U.TABLE_SCHEMA, U.TABLE_NAME, UK.COLUMN_NAME, \
         R.UPDATE_RULE, R.DELETE_RULE, R.CONSTRAINT_SCHEMA \
         FROM QSYS2.SYSREFCST R \
         JOIN QSYS2.SYSCST C ON C.CONSTRAINT_SCHEMA = R.CONSTRAINT_SCHEMA AND C.CONSTRAINT_NAME = R.CONSTRAINT_NAME \
         JOIN QSYS2.SYSKEYCST K ON K.CONSTRAINT_SCHEMA = R.CONSTRAINT_SCHEMA AND K.CONSTRAINT_NAME = R.CONSTRAINT_NAME \
         LEFT JOIN QSYS2.SYSCST U ON U.CONSTRAINT_SCHEMA = R.UNIQUE_CONSTRAINT_SCHEMA AND U.CONSTRAINT_NAME = R.UNIQUE_CONSTRAINT_NAME \
         LEFT JOIN QSYS2.SYSKEYCST UK ON UK.CONSTRAINT_SCHEMA = R.UNIQUE_CONSTRAINT_SCHEMA \
              AND UK.CONSTRAINT_NAME = R.UNIQUE_CONSTRAINT_NAME AND UK.ORDINAL_POSITION = K.ORDINAL_POSITION \
         WHERE {side} ORDER BY R.CONSTRAINT_SCHEMA, R.CONSTRAINT_NAME, K.ORDINAL_POSITION"
    )
}

pub(super) fn trg_sql(s: &str, t: &str) -> String {
    format!(
        "SELECT TRIGGER_NAME, ACTION_TIMING, ACTION_ORIENTATION, EVENT_MANIPULATION, ACTION_STATEMENT, \
         TRIGGER_PROGRAM_LIBRARY, TRIGGER_PROGRAM_NAME, TRIGGER_SCHEMA \
         FROM QSYS2.SYSTRIGGERS WHERE {} ORDER BY TRIGGER_NAME",
        wh(s, t, "EVENT_OBJECT_SCHEMA", "EVENT_OBJECT_TABLE")
    )
}

fn g(r: &[Option<String>], i: usize) -> Option<String> {
    r.get(i).cloned().flatten().map(|s| s.trim_end().to_string()).filter(|s| !s.is_empty())
}

fn gs(r: &[Option<String>], i: usize) -> String {
    g(r, i).unwrap_or_default()
}

fn table_type(t: &str) -> &'static str {
    match t {
        "T" => "TABLE",
        "P" => "PHYSICAL FILE",
        "L" => "LOGICAL FILE",
        "V" => "VIEW",
        "M" => "MATERIALIZED QUERY TABLE",
        "A" => "ALIAS",
        _ => "?",
    }
}

pub(super) fn columns(rows: &Rows, pk: &[String]) -> Vec<EntityColumn> {
    rows.iter()
        .map(|r| {
            let name = gs(r, 0);
            // texto do campo (TEXT), senão comentário longo, senão cabeçalho
            let mut comment = g(r, 4).or_else(|| g(r, 5)).or_else(|| g(r, 6).map(|h| h.split_whitespace().collect::<Vec<_>>().join(" ")));
            if let Some(sys) = g(r, 8).filter(|s| *s != name) {
                comment = Some(match comment {
                    Some(c) => format!("{c} [{sys}]"),
                    None => format!("[{sys}]"),
                });
            }
            EntityColumn {
                pk: pk.contains(&name),
                name,
                data_type: gs(r, 1),
                nullable: gs(r, 2) != "N",
                default: g(r, 3),
                comment,
                position: gs(r, 7).parse().unwrap_or(0),
                // IDENTITY GENERATED ALWAYS (I) ou ROW CHANGE TIMESTAMP (HAS_DEFAULT E)
                generated: gs(r, 9) == "Y",
                extra: None,
                charset: None,
                collation: None,
                generation_expr: None,
            }
        })
        .collect()
}

pub(super) fn indexes(rows: &Rows, table_schema: &str) -> Vec<EntityIndex> {
    let mut out: Vec<(String, EntityIndex)> = Vec::new();
    for r in rows {
        let key = format!("{}.{}", gs(r, 0), gs(r, 1));
        if out.last().is_none_or(|(k, _)| *k != key) {
            let schema = gs(r, 0);
            let u = gs(r, 2);
            let name = if schema == table_schema { gs(r, 1) } else { key.clone() };
            let kind = match u.as_str() {
                "E" => "EVI",
                "V" => "RADIX (unique where not null)",
                _ => "RADIX",
            };
            let sys = g(r, 5).filter(|s| *s != gs(r, 1)).map(|s| format!(" [{s}]")).unwrap_or_default();
            out.push((key, EntityIndex { name, unique: u == "U" || u == "V", columns: Vec::new(), kind: Some(format!("{kind}{sys}")) }));
        }
        if let Some(c) = g(r, 3) {
            let desc = if gs(r, 4) == "D" { " DESC" } else { "" };
            out.last_mut().unwrap().1.columns.push(format!("{c}{desc}"));
        }
    }
    out.into_iter().map(|x| x.1).collect()
}

pub(super) fn constraints(rows: &Rows) -> Vec<EntityConstraint> {
    let mut out: Vec<EntityConstraint> = Vec::new();
    for r in rows {
        let name = gs(r, 0);
        if out.last().is_none_or(|c| c.name != name) {
            let kind = match gs(r, 1).as_str() {
                "PRIMARY KEY" => ConstraintKind::Pk,
                "UNIQUE" => ConstraintKind::Unique,
                "FOREIGN KEY" => ConstraintKind::Fk,
                _ => ConstraintKind::Check,
            };
            out.push(EntityConstraint { name, kind, columns: Vec::new(), definition: g(r, 3) });
        }
        if let Some(c) = g(r, 2) {
            out.last_mut().unwrap().columns.push(c);
        }
    }
    // PK primeiro, depois UNIQUE, FK e CHECK
    out.sort_by_key(|c| match c.kind {
        ConstraintKind::Pk => 0,
        ConstraintKind::Unique => 1,
        ConstraintKind::Fk => 2,
        ConstraintKind::Check => 3,
    });
    out
}

pub(super) fn foreign_keys(rows: &Rows) -> Vec<EntityForeignKey> {
    let mut out: Vec<(String, EntityForeignKey)> = Vec::new();
    for r in rows {
        let key = format!("{}.{}", gs(r, 9), gs(r, 0));
        if out.last().is_none_or(|(k, _)| *k != key) {
            out.push((key, EntityForeignKey {
                name: gs(r, 0),
                schema: g(r, 1),
                table: gs(r, 2),
                ref_schema: g(r, 4),
                // pai ausente (tabela restaurada sem a tabela pai)
                ref_table: g(r, 5).unwrap_or_else(|| "?".into()),
                on_update: g(r, 7),
                on_delete: g(r, 8),
                ..Default::default()
            }));
        }
        let fk = &mut out.last_mut().unwrap().1;
        fk.columns.push(gs(r, 3));
        fk.ref_columns.push(g(r, 6).unwrap_or_else(|| "?".into()));
    }
    out.into_iter().map(|x| x.1).collect()
}

pub(super) fn triggers(rows: &Rows) -> Vec<EntityTrigger> {
    rows.iter()
        .map(|r| {
            let timing = match gs(r, 1).as_str() {
                "INSTEAD" => "INSTEAD OF".to_string(),
                t => t.to_string(),
            };
            let timing = match g(r, 2) {
                Some(o) => format!("{timing} {o}"),
                None => timing,
            };
            // trigger externo (ADDPFTRG): sem texto SQL, só o programa
            let definition = g(r, 4).or_else(|| g(r, 6).map(|p| format!("PGM {}/{p}", gs(r, 5))));
            EntityTrigger { name: gs(r, 0), timing, event: gs(r, 3), definition }
        })
        .collect()
}

impl Db2iSession {
    async fn texts(&mut self, sql: &str) -> Result<Rows> {
        let rows = self.c()?.rows(sql).await?;
        Ok(rows.into_iter().map(|r| r.iter().map(|v| text(Some(v))).collect()).collect())
    }

    pub(super) async fn root_filtered(&mut self, f: &SchemaFilter) -> Result<Vec<DbObject>> {
        let rows = self.texts(&root_sql(f)).await?;
        Ok(rows.iter().map(|r| DbObject { name: gs(r, 0), kind: ObjectKind::Schema, has_children: true, detail: g(r, 1) }).collect())
    }

    pub(super) async fn load_entity(&mut self, s: &str, t: &str) -> Result<Entity> {
        let head = self.texts(&head_sql(s, t)).await?.pop().ok_or_else(|| Error::Database(format!("objeto não encontrado: {s}.{t}")))?;
        let ty = gs(&head, 0);
        let kind = if matches!(ty.as_str(), "V" | "L") { ObjectKind::View } else { ObjectKind::Table };
        let mut e = Entity::new(kind, Some(s.to_string()), t);
        e.prop(prop::TYPE, Some(table_type(&ty).into()));
        e.prop(prop::SYSTEM_NAME, Some(format!("{}/{}", gs(&head, 2), gs(&head, 3))));
        e.prop(prop::COMMENT, g(&head, 4));
        e.prop("long_comment", g(&head, 5));
        e.prop(prop::OWNER, g(&head, 1));
        e.prop("file_type", g(&head, 7).map(|f| if f == "S" { "SOURCE".into() } else { "DATA".into() }));
        e.prop("column_count", g(&head, 8));
        e.prop("row_length", g(&head, 9));
        e.prop(prop::ALTERED, g(&head, 6));
        if matches!(ty.as_str(), "T" | "P" | "M") {
            match self.texts(&stat_sql(s, t)).await {
                Ok(mut v) => {
                    if let Some(st) = v.pop() {
                        e.prop(prop::ROWS, g(&st, 0));
                        e.prop(prop::SIZE, g(&st, 1));
                        e.prop("deleted_rows", g(&st, 2));
                        e.prop("members", g(&st, 3));
                        e.prop("last_change", g(&st, 4));
                        e.prop("last_used", g(&st, 5));
                    }
                }
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                // sem SYSTABLESTAT (release antigo / sem autoridade): segue sem estatísticas
                Err(_) => {}
            }
        }
        e.constraints = constraints(&self.texts(&cons_sql(s, t)).await?);
        let pk: Vec<String> = e.constraints.iter().filter(|c| c.kind == ConstraintKind::Pk).flat_map(|c| c.columns.clone()).collect();
        e.columns = columns(&self.texts(&cols_sql(s, t)).await?, &pk);
        e.indexes = indexes(&self.texts(&idx_sql(s, t)).await?, s);
        e.foreign_keys = foreign_keys(&self.texts(&fk_sql(s, t, false)).await?);
        e.references = foreign_keys(&self.texts(&fk_sql(s, t, true)).await?);
        e.triggers = triggers(&self.texts(&trg_sql(s, t)).await?);
        Ok(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(v: &[Option<&str>]) -> Vec<Option<String>> {
        v.iter().map(|x| x.map(str::to_string)).collect()
    }

    #[test]
    fn sql_builders_quote_literals() {
        assert_eq!(root_sql(&SchemaFilter::default()), "SELECT SCHEMA_NAME, SCHEMA_TEXT FROM QSYS2.SYSSCHEMAS ORDER BY SCHEMA_NAME");
        assert_eq!(
            root_sql(&SchemaFilter::parse("APP*,WEB_SITE")),
            "SELECT SCHEMA_NAME, SCHEMA_TEXT FROM QSYS2.SYSSCHEMAS WHERE (UPPER(SCHEMA_NAME) LIKE 'APP%' ESCAPE '\\' \
             OR UPPER(SCHEMA_NAME) LIKE 'WEB\\_SITE' ESCAPE '\\') ORDER BY SCHEMA_NAME"
        );
        assert!(head_sql("LIB", "O'X").ends_with("WHERE TABLE_SCHEMA = 'LIB' AND TABLE_NAME = 'O''X'"));
        assert!(stat_sql("L", "T").contains("FROM QSYS2.SYSTABLESTAT WHERE TABLE_SCHEMA = 'L' AND TABLE_NAME = 'T'"));
        assert!(cols_sql("L", "T").contains("WHERE TABLE_SCHEMA = 'L' AND TABLE_NAME = 'T' ORDER BY ORDINAL_POSITION"));
        assert!(idx_sql("L", "T").contains("WHERE I.TABLE_SCHEMA = 'L' AND I.TABLE_NAME = 'T' ORDER BY I.INDEX_SCHEMA, I.INDEX_NAME, K.ORDINAL_POSITION"));
        assert!(cons_sql("L", "T").contains("WHERE C.TABLE_SCHEMA = 'L' AND C.TABLE_NAME = 'T'"));
        assert!(fk_sql("L", "T", false).contains("WHERE C.TABLE_SCHEMA = 'L' AND C.TABLE_NAME = 'T'"));
        assert!(fk_sql("L", "T", true).contains("WHERE U.TABLE_SCHEMA = 'L' AND U.TABLE_NAME = 'T'"));
        assert!(fk_sql("L", "T", true).contains("UK.ORDINAL_POSITION = K.ORDINAL_POSITION"));
        assert!(trg_sql("L", "T").contains("WHERE EVENT_OBJECT_SCHEMA = 'L' AND EVENT_OBJECT_TABLE = 'T'"));
    }

    #[test]
    fn groups_catalog_rows() {
        let cols = columns(
            &vec![
                row(&[Some("ID"), Some("DECIMAL(9,0)"), Some("N"), None, Some("Código"), None, None, Some("1"), Some("ID")]),
                row(&[Some("NOMBRE_CLIENTE"), Some("CHAR(30) CCSID 284"), Some("Y"), Some("' '"), None, None, Some("Nombre    cliente"), Some("2"), Some("NOMCLI")]),
            ],
            &["ID".to_string()],
        );
        assert!(cols[0].pk && !cols[0].nullable && cols[0].comment.as_deref() == Some("Código"));
        assert!(!cols[1].pk && cols[1].nullable && cols[1].position == 2);
        assert_eq!(cols[1].comment.as_deref(), Some("Nombre cliente [NOMCLI]"));

        let idx = indexes(
            &vec![
                row(&[Some("LIB"), Some("IX1"), Some("U"), Some("A"), Some("A"), Some("IX1")]),
                row(&[Some("LIB"), Some("IX1"), Some("U"), Some("B"), Some("D"), Some("IX1")]),
                row(&[Some("OTRA"), Some("EVI_LARGO"), Some("E"), Some("C"), Some("A"), Some("EVI_L00001")]),
            ],
            "LIB",
        );
        assert_eq!(idx.len(), 2);
        assert_eq!((idx[0].name.as_str(), idx[0].unique, idx[0].columns.clone()), ("IX1", true, vec!["A".to_string(), "B DESC".to_string()]));
        assert_eq!((idx[1].name.as_str(), idx[1].unique, idx[1].kind.as_deref()), ("OTRA.EVI_LARGO", false, Some("EVI [EVI_L00001]")));

        let cons = constraints(&vec![
            row(&[Some("CK1"), Some("CHECK"), None, Some("ID > 0")]),
            row(&[Some("PK1"), Some("PRIMARY KEY"), Some("ID"), None]),
            row(&[Some("PK1"), Some("PRIMARY KEY"), Some("SUB"), None]),
        ]);
        assert_eq!(cons[0].kind, ConstraintKind::Pk);
        assert_eq!(cons[0].columns, ["ID", "SUB"]);
        assert_eq!((cons[1].kind, cons[1].definition.as_deref()), (ConstraintKind::Check, Some("ID > 0")));

        let fks = foreign_keys(&vec![
            row(&[Some("FK1"), Some("LIB"), Some("DET"), Some("CAB_ID"), Some("LIB"), Some("CAB"), Some("ID"), Some("RESTRICT"), Some("CASCADE"), Some("LIB")]),
            row(&[Some("FK1"), Some("LIB"), Some("DET"), Some("CAB_SUB"), Some("LIB"), Some("CAB"), Some("SUB"), Some("RESTRICT"), Some("CASCADE"), Some("LIB")]),
            row(&[Some("FK2"), Some("LIB"), Some("DET"), Some("X"), None, None, None, Some("NO ACTION"), Some("NO ACTION"), Some("LIB")]),
        ]);
        assert_eq!(fks.len(), 2);
        assert_eq!((fks[0].columns.clone(), fks[0].ref_columns.clone()), (vec!["CAB_ID".to_string(), "CAB_SUB".to_string()], vec!["ID".to_string(), "SUB".to_string()]));
        assert_eq!((fks[0].on_delete.as_deref(), fks[1].ref_table.as_str()), (Some("CASCADE"), "?"));

        let trg = triggers(&vec![
            row(&[Some("T1"), Some("INSTEAD"), Some("ROW"), Some("INSERT"), Some("BEGIN END"), None, None, Some("LIB")]),
            row(&[Some("T2"), Some("AFTER"), Some("ROW"), Some("UPDATE"), None, Some("PGMLIB"), Some("TRGPGM"), Some("LIB")]),
        ]);
        assert_eq!((trg[0].timing.as_str(), trg[0].definition.as_deref()), ("INSTEAD OF ROW", Some("BEGIN END")));
        assert_eq!(trg[1].definition.as_deref(), Some("PGM PGMLIB/TRGPGM"));
    }
}
