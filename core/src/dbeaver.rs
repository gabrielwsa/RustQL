//! Importa conexões do DBeaver (`data-sources.json`). Só a configuração:
//! usuários e senhas ficam cifrados no `credentials-config.json` do DBeaver
//! e não são lidos.

use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value as J;

use crate::model::{ConnectionConfig, ConnectionType, DriverKind};
use crate::profile::Profile;
use crate::Result;

#[derive(Debug, Default, Serialize)]
pub struct ImportReport {
    pub added: Vec<String>,
    /// (nome, motivo)
    pub skipped: Vec<(String, String)>,
}

/// Todos os `data-sources*.json` dos projetos do workspace padrão do DBeaver.
pub fn default_files() -> Vec<PathBuf> {
    let Some(base) = dirs::data_dir().map(|d| d.join("DBeaverData").join("workspace6")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for project in std::fs::read_dir(&base).into_iter().flatten().flatten() {
        let dir = project.path().join(".dbeaver");
        for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = f.file_name().to_string_lossy().into_owned();
            if name.starts_with("data-sources") && name.ends_with(".json") {
                out.push(f.path());
            }
        }
    }
    out.sort();
    out
}

fn driver_of(provider: &str, driver: &str) -> Option<DriverKind> {
    let d = driver.to_ascii_lowercase();
    Some(match provider.to_ascii_lowercase().as_str() {
        "postgresql" | "greenplum" => DriverKind::Postgres,
        "mysql" if d.contains("maria") => DriverKind::MariaDb,
        "mysql" => DriverKind::MySql,
        "mariadb" => DriverKind::MariaDb,
        "sqlite" => DriverKind::Sqlite,
        "db2_i" => DriverKind::Db2i,
        "db2" => DriverKind::Db2,
        "sqlserver" | "mssql" => DriverKind::MsSql,
        "oracle" => DriverKind::Oracle,
        "clickhouse" => DriverKind::ClickHouse,
        "duckdb" => DriverKind::DuckDb,
        // "generic" etc.: decide pelo nome do driver
        _ if d.contains("sqlite") => DriverKind::Sqlite,
        _ if d.contains("postgres") => DriverKind::Postgres,
        _ if d.contains("iseries") || d.contains("as400") => DriverKind::Db2i,
        _ => return None,
    })
}

fn s(v: &J, k: &str) -> String {
    match v.get(k) {
        Some(J::String(x)) => x.trim().to_string(),
        Some(J::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Perfil do usuário com nome equivalente ao tipo do DBeaver (senão nenhum).
fn profile_for(ty: ConnectionType, profiles: &[Profile]) -> Option<uuid::Uuid> {
    let names: &[&str] = match ty {
        ConnectionType::Prod => &["prod", "production", "produção", "producao", "producción", "produccion"],
        ConnectionType::Test => &["test", "teste", "testing", "prueba", "pruebas", "homolog", "homologação", "homologacao", "qa"],
        ConnectionType::Dev => &["dev", "development", "desenvolvimento", "desarrollo"],
    };
    profiles.iter().find(|p| names.contains(&p.name.trim().to_lowercase().as_str())).map(|p| p.id)
}

/// Converte o conteúdo de um `data-sources.json`. Conexões iguais às de
/// `existing` (mesmo banco, host, porta, base e nome) são puladas.
/// O tipo do DBeaver vira o perfil de mesmo nome, se existir.
pub fn import(json: &str, existing: &[ConnectionConfig], profiles: &[Profile]) -> Result<(Vec<ConnectionConfig>, ImportReport)> {
    let root: J = serde_json::from_str(json)?;
    let mut out: Vec<ConnectionConfig> = Vec::new();
    let mut rep = ImportReport::default();
    let Some(conns) = root.get("connections").and_then(J::as_object) else {
        return Ok((out, rep));
    };
    for c in conns.values() {
        let name = s(c, "name");
        let cfg = c.get("configuration").cloned().unwrap_or(J::Null);
        let Some(kind) = driver_of(&s(c, "provider"), &s(c, "driver")) else {
            rep.skipped.push((name, format!("driver não suportado: {}/{}", s(c, "provider"), s(c, "driver"))));
            continue;
        };

        // a URL JDBC traz o que os campos soltos às vezes não têm
        let url = s(&cfg, "url");
        let mut x = ConnectionConfig::from_url(&url)
            .ok()
            .filter(|(u, _)| u.driver == kind || (kind == DriverKind::MariaDb && u.driver == DriverKind::MySql))
            .map(|(u, _)| u)
            .unwrap_or_else(|| ConnectionConfig::new("", kind));
        x.driver = kind;
        x.name = if name.is_empty() { x.name } else { name.clone() };
        let host = s(&cfg, "host");
        if !host.is_empty() {
            x.host = host;
        }
        if let Ok(p) = s(&cfg, "port").parse::<u16>() {
            x.port = Some(p);
        }
        let db = s(&cfg, "database");
        if !db.is_empty() {
            if kind == DriverKind::Db2i {
                x.properties.insert("libraries".into(), db.to_uppercase());
            } else {
                x.database = db;
            }
        }
        if kind.is_file_based() && x.database.is_empty() {
            x.database = s(&cfg, "url").trim_start_matches("jdbc:sqlite:").to_string();
        }
        // N10: conexão sem nome no DBeaver: arquivo, host/banco ou o id dela
        if x.name.trim().is_empty() {
            x.name = default_name(&x);
        }
        let folder = s(c, "folder");
        x.folder = Some(if folder.is_empty() { "DBeaver".into() } else { folder });
        let mut ty = match s(&cfg, "type").as_str() {
            "prod" => ConnectionType::Prod,
            "test" => ConnectionType::Test,
            _ => ConnectionType::Dev,
        };
        // no DBeaver muita conexão de produção fica como "dev"; o nome denuncia
        let lname = x.name.to_lowercase();
        if lname.contains("prod") {
            ty = ConnectionType::Prod;
        } else if ty == ConnectionType::Dev && (lname.contains("test") || lname.contains("homolog")) {
            ty = ConnectionType::Test;
        }
        x.conn_type = None;
        x.profile_id = profile_for(ty, profiles);
        x.read_only = c.get("read-only").and_then(J::as_bool).unwrap_or(false);
        // a senha não vem; o app pede na primeira conexão e oferece salvar
        x.save_password = false;

        // arquivo (SQLite): o mesmo arquivo é a mesma conexão, com qualquer nome e com o
        // caminho em host ou em database (N10)
        let same = |o: &ConnectionConfig| {
            if x.driver.is_file_based() {
                return o.driver == x.driver && same_file(&file_of(o), &file_of(&x));
            }
            o.driver == x.driver && o.host == x.host && o.port == x.port && o.database == x.database && o.name == x.name
        };
        if existing.iter().chain(out.iter()).any(same) {
            rep.skipped.push((x.name.clone(), "já existe".into()));
            continue;
        }
        rep.added.push(x.name.clone());
        out.push(x);
    }
    rep.added.sort();
    Ok((out, rep))
}

/// Nome para a conexão que veio sem nome: o arquivo (SQLite), `host/banco` ou o host.
fn default_name(x: &ConnectionConfig) -> String {
    if x.driver.is_file_based() {
        let f = file_of(x);
        return Path::new(&f).file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()).unwrap_or(f);
    }
    let n = match (x.host.trim(), x.database.trim()) {
        ("", "") => String::new(),
        (h, "") => h.to_string(),
        ("", d) => d.to_string(),
        (h, d) => format!("{h}/{d}"),
    };
    if n.is_empty() { format!("{:?} sem nome", x.driver) } else { n }
}

/// Caminho do arquivo da conexão (database; a tela antiga gravava em host).
fn file_of(x: &ConnectionConfig) -> String {
    let d = x.database.trim();
    let p = if d.is_empty() { x.host.trim() } else { d };
    p.trim_start_matches("jdbc:sqlite:").trim_start_matches("file:").to_string()
}

fn same_file(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() {
        return a == b;
    }
    let canon = |p: &str| std::fs::canonicalize(p).map(|c| c.to_string_lossy().into_owned()).unwrap_or_else(|_| p.to_string());
    a == b || canon(a) == canon(b)
}

pub fn import_file(path: &Path, existing: &[ConnectionConfig], profiles: &[Profile]) -> Result<(Vec<ConnectionConfig>, ImportReport)> {
    import(&std::fs::read_to_string(path)?, existing, profiles)
}

#[cfg(test)]
mod tests {
    use super::*;

    // mesmo formato do arquivo real (endereços de documentação)
    const SAMPLE: &str = r#"{
      "folders": {},
      "connections": {
        "db2_iseries-1": {"provider": "db2_i", "driver": "db2_iseries", "name": "P10 (Producction)", "save-password": true,
          "configuration": {"host": "192.0.2.1", "url": "jdbc:as400://192.0.2.1;", "type": "dev", "auth-model": "native"}},
        "db2_iseries-2": {"provider": "db2_i", "driver": "db2_iseries", "name": "P7 (Testing)",
          "configuration": {"host": "192.0.2.49", "url": "jdbc:as400://192.0.2.49/APP;naming=system;", "type": "dev"}},
        "mysql8-1": {"provider": "mysql", "driver": "mysql8", "name": "osticket", "folder": "Suporte",
          "configuration": {"host": "localhost", "port": "3307", "url": "jdbc:mysql://localhost:3307/", "type": "test"}},
        "pg-1": {"provider": "postgresql", "driver": "postgres-jdbc", "name": "pg", "read-only": true,
          "configuration": {"host": "db", "port": "5433", "database": "vendas", "url": "jdbc:postgresql://db:5433/vendas", "type": "prod"}},
        "x-1": {"provider": "mongodb", "driver": "mongo", "name": "mongo", "configuration": {}}
      }
    }"#;

    #[test]
    fn maps_dbeaver_connections() {
        use crate::profile::EditPolicy;
        let prof = |n: &str| Profile { id: uuid::Uuid::new_v4(), name: n.into(), color: "#d05050".into(), policy: EditPolicy::Confirm };
        let (prod, teste) = (prof("Produção"), prof("Teste"));
        let (v, rep) = import(SAMPLE, &[], &[prof("Outro"), prod.clone(), teste.clone()]).unwrap();
        assert_eq!(rep.added.len(), 4, "{rep:?}");
        assert_eq!(rep.skipped.len(), 1);
        let by = |n: &str| v.iter().find(|c| c.name == n).unwrap();

        let p10 = by("P10 (Producction)");
        assert_eq!((p10.driver, p10.host.as_str(), p10.port), (DriverKind::Db2i, "192.0.2.1", None));
        assert_eq!(p10.profile_id, Some(prod.id));

        let p7 = by("P7 (Testing)");
        assert_eq!(p7.profile_id, Some(teste.id));
        assert_eq!(p7.properties.get("libraries").map(String::as_str), Some("APP"));
        assert_eq!(p7.properties.get("naming").map(String::as_str), Some("system"));

        let my = by("osticket");
        assert_eq!((my.driver, my.port, my.folder.as_deref()), (DriverKind::MySql, Some(3307), Some("Suporte")));
        assert_eq!(my.profile_id, Some(teste.id));

        let pg = by("pg");
        assert_eq!((pg.database.as_str(), pg.port, pg.read_only, pg.profile_id), ("vendas", Some(5433), true, Some(prod.id)));
        assert!(v.iter().all(|c| c.conn_type.is_none()));
        // sem perfis com esses nomes: nenhum
        let (v0, _) = import(SAMPLE, &[], &[prof("Outro")]).unwrap();
        assert!(v0.iter().all(|c| c.profile_id.is_none()));
        assert!(v.iter().all(|c| c.user.is_empty() && !c.save_password));

        // reimportar não duplica
        let (v2, rep2) = import(SAMPLE, &v, &[]).unwrap();
        assert!(v2.is_empty());
        assert_eq!(rep2.skipped.len(), 5);
    }

    #[test]
    fn nameless_and_same_sqlite_file() {
        // N10: sem nome vira host/banco (ou o arquivo); o mesmo arquivo SQLite não duplica
        let j = r#"{"connections": {
            "a": {"provider": "postgresql", "driver": "postgres-jdbc", "name": "",
              "configuration": {"host": "db", "database": "vendas", "url": "jdbc:postgresql://db/vendas"}},
            "b": {"provider": "sqlite", "driver": "sqlite_jdbc",
              "configuration": {"database": "/dados/app.db", "url": "jdbc:sqlite:/dados/app.db"}},
            "c": {"provider": "sqlite", "driver": "sqlite_jdbc", "name": "outra",
              "configuration": {"url": "jdbc:sqlite:/dados/x.db"}}
        }}"#;
        let (v, rep) = import(j, &[], &[]).unwrap();
        let names: Vec<&str> = v.iter().map(|c| c.name.as_str()).collect();
        // sem nome: o da URL JDBC (banco@host) ou o arquivo; nunca vazio
        assert!(names.contains(&"vendas@db") && names.contains(&"app.db"), "{names:?} {rep:?}");
        assert!(v.iter().all(|c| !c.name.trim().is_empty()), "{names:?}");
        // já cadastrada com o caminho no host (tela antiga) e outro nome
        let mut old = ConnectionConfig::new("minha", DriverKind::Sqlite);
        old.host = "/dados/x.db".into();
        let (v, rep) = import(j, &[old], &[]).unwrap();
        assert!(!v.iter().any(|c| c.name == "outra"), "{rep:?}");
        assert!(rep.skipped.iter().any(|(n, m)| n == "outra" && m == "já existe"), "{rep:?}");
    }

    /// Lê o DBeaver real da máquina, sem gravar nada: `cargo test -p dbviwear-core -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn reads_local_dbeaver() {
        for f in default_files() {
            let (v, rep) = import_file(&f, &[], &[]).unwrap();
            println!("{}: {:?}", f.display(), rep);
            for c in v {
                println!("  {:?} {} {}:{:?} {:?} {:?}", c.driver, c.name, c.host, c.port, c.profile_id, c.properties);
            }
        }
    }
}
