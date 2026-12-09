//! Túnel SSH (russh): abre a sessão SSH, escuta em 127.0.0.1:<porta livre> e
//! repassa cada conexão aceita para (host, porta) do banco via direct-tcpip.
//! O driver conecta no 127.0.0.1 local; vive enquanto a sessão do banco viver.
//!
//! Chave do servidor conferida no known_hosts; servidor desconhecido vira o erro
//! `SSH_HOSTKEY|host:porta|fingerprint`, e o frontend repete com `trust` = fingerprint.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use dbviwear_core::model::{ConnectionConfig, DriverKind, SshAuth, SshTunnel};
use dbviwear_core::{Error, Result};
use russh::client;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use uuid::Uuid;

/// O frontend reconhece e pede a senha SSH (ou a passphrase da chave).
pub const SSH_PASSWORD_REQUIRED: &str = "SSH_PASSWORD_REQUIRED";
/// Porta do Db2 for i com túnel: o port mapper (449) não passa pelo túnel.
pub const DB2I_TUNNEL_PORT: u16 = 8471;

/// O que o usuário respondeu agora (senha digitada, fingerprint aceito).
#[derive(Default, Clone)]
pub struct SshInput {
    pub password: Option<String>,
    pub trust: Option<String>,
}

// ---------- cofre: chave = id + ":ssh" ----------

fn entry(id: Uuid) -> Result<keyring::Entry> {
    keyring::Entry::new("dbviwear", &format!("{id}:ssh")).map_err(|e| Error::Vault(e.to_string()))
}

pub fn stored_secret(id: Uuid) -> Result<Option<String>> {
    match entry(id)?.get_password() {
        Ok(p) => Ok(Some(p)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(Error::Vault(e.to_string())),
    }
}

pub fn save_secret(id: Uuid, secret: &str) -> Result<()> {
    entry(id)?.set_password(secret).map_err(|e| Error::Vault(e.to_string()))
}

pub fn delete_secret(id: Uuid) -> Result<()> {
    match entry(id)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(Error::Vault(e.to_string())),
    }
}

pub fn default_known_hosts() -> Result<PathBuf> {
    dirs::home_dir()
        .map(|h| h.join(".ssh").join("known_hosts"))
        .ok_or_else(|| Error::Database("SSH: pasta pessoal não encontrada".into()))
}

// ---------- ~/.ssh/config ----------

/// Destino SSH já resolvido (alias do ~/.ssh/config aplicado).
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub identity: Option<String>,
}

fn glob(pat: &str, s: &str) -> bool {
    fn m(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, None) => true,
            (Some(b'*'), _) => m(&p[1..], s) || (!s.is_empty() && m(p, &s[1..])),
            (Some(b'?'), Some(_)) => m(&p[1..], &s[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => m(&p[1..], &s[1..]),
            _ => false,
        }
    }
    m(pat.as_bytes(), s.as_bytes())
}

/// Aplica o ~/.ssh/config como o OpenSSH: o primeiro valor encontrado vale.
/// O que vem do formulário tem prioridade (porta só se diferente de 22).
pub fn resolve(ssh: &SshTunnel, config_text: &str) -> Target {
    let (mut hostname, mut port, mut user, mut ident) = (None, None, None, None);
    let mut active = true;
    for line in config_text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once(|c: char| c.is_whitespace() || c == '=') else { continue };
        let v = v.trim_start_matches(['=', ' ', '\t']).trim().trim_matches('"');
        match k.to_lowercase().as_str() {
            "host" => {
                let pats: Vec<&str> = v.split_whitespace().collect();
                let neg = pats.iter().any(|p| p.strip_prefix('!').is_some_and(|p| glob(p, &ssh.host)));
                active = !neg && pats.iter().any(|p| !p.starts_with('!') && glob(p, &ssh.host));
            }
            "match" => active = false,
            "hostname" if active => { hostname.get_or_insert(v.to_string()); }
            "port" if active => { port.get_or_insert(v.parse::<u16>().unwrap_or(22)); }
            "user" if active => { user.get_or_insert(v.to_string()); }
            "identityfile" if active => { ident.get_or_insert(v.to_string()); }
            _ => {}
        }
    }
    Target {
        host: hostname.map(|h| h.replace("%h", &ssh.host)).unwrap_or_else(|| ssh.host.clone()),
        port: if ssh.port != 22 { ssh.port } else { port.unwrap_or(22) },
        user: if ssh.user.trim().is_empty() { user.unwrap_or_default() } else { ssh.user.trim().to_string() },
        identity: ssh.key_path.clone().filter(|k| !k.trim().is_empty()).or(ident),
    }
}

fn expand_home(p: &str) -> PathBuf {
    match (p.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(h)) => h.join(rest),
        _ => PathBuf::from(p),
    }
}

// ---------- conferência da chave do servidor ----------

#[derive(Debug)]
enum HsErr {
    Ssh(russh::Error),
    /// servidor desconhecido: fingerprint
    Unknown(String),
    /// chave mudou: linha do known_hosts
    Changed(usize),
    Other(String),
}

impl From<russh::Error> for HsErr {
    fn from(e: russh::Error) -> Self {
        HsErr::Ssh(e)
    }
}

struct Client {
    host: String,
    port: u16,
    known_hosts: PathBuf,
    trust: Option<String>,
}

impl client::Handler for Client {
    type Error = HsErr;

    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> std::result::Result<bool, HsErr> {
        use russh::keys::known_hosts::{check_known_hosts_path, learn_known_hosts_path};
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Err(HsErr::Other("certificado de host não suportado".into()));
        };
        match check_known_hosts_path(&self.host, self.port, key, &self.known_hosts) {
            Ok(true) => Ok(true),
            Ok(false) => {
                let fp = key.fingerprint(HashAlg::Sha256).to_string();
                if self.trust.as_deref() == Some(fp.as_str()) {
                    learn_known_hosts_path(&self.host, self.port, key, &self.known_hosts)
                        .map_err(|e| HsErr::Other(format!("known_hosts: {e}")))?;
                    // N15: o russh começa a linha nova com \n, e no arquivo novo ela fica
                    // depois de uma linha em branco
                    trim_leading_blank(&self.known_hosts);
                    Ok(true)
                } else {
                    Err(HsErr::Unknown(fp))
                }
            }
            Err(russh::keys::Error::KeyChanged { line }) => Err(HsErr::Changed(line)),
            Err(e) => Err(HsErr::Other(format!("known_hosts: {e}"))),
        }
    }
}

/// Tira as linhas em branco do começo do known_hosts (o resto fica como está).
fn trim_leading_blank(path: &std::path::Path) {
    if let Ok(s) = std::fs::read_to_string(path) {
        let t = s.trim_start_matches(['\n', '\r']);
        if t.len() != s.len() {
            let _ = std::fs::write(path, t);
        }
    }
}

// ---------- túnel ----------

pub struct Tunnel {
    pub local_port: u16,
    accept: JoinHandle<()>,
    handle: Arc<client::Handle<Client>>,
    /// último erro ao abrir um canal (banco inalcançável a partir do servidor SSH)
    last_error: Arc<StdMutex<Option<String>>>,
    /// "host:porta" do banco, visto do servidor SSH
    pub remote: String,
}

impl Tunnel {
    pub fn forward_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|e| e.clone())
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.accept.abort();
        let h = self.handle.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                h.disconnect(russh::Disconnect::ByApplication, "", "pt").await.ok();
            });
        }
    }
}

/// Porta do banco que o túnel encaminha.
pub fn remote_port(cfg: &ConnectionConfig) -> Result<u16> {
    cfg.port
        .or(cfg.driver.default_port())
        .or((cfg.driver == DriverKind::Db2i).then_some(DB2I_TUNNEL_PORT))
        .ok_or_else(|| Error::Database("informe a porta do banco para usar o túnel SSH".into()))
}

/// Cópia da configuração apontando para o túnel local.
pub fn local_cfg(cfg: &ConnectionConfig, t: &Tunnel) -> ConnectionConfig {
    let mut c = cfg.clone();
    c.host = "127.0.0.1".into();
    c.port = Some(t.local_port);
    c
}

/// Abre a sessão SSH e o encaminhador local. `secret`: senha SSH ou passphrase
/// da chave; `from_vault` = veio do cofre (senha recusada pede de novo).
pub async fn open(
    ssh: &SshTunnel,
    remote_host: &str,
    remote_port: u16,
    secret: Option<&str>,
    from_vault: bool,
    trust: Option<&str>,
    known_hosts: &Path,
) -> Result<Tunnel> {
    let ssh_cfg = dirs::home_dir()
        .and_then(|h| std::fs::read_to_string(h.join(".ssh").join("config")).ok())
        .unwrap_or_default();
    let t = resolve(ssh, &ssh_cfg);
    if t.host.trim().is_empty() {
        return Err(Error::Database("SSH: informe o servidor".into()));
    }
    if t.user.is_empty() {
        return Err(Error::Database("SSH: informe o usuário".into()));
    }
    let target = format!("{}:{}", t.host, t.port);
    let unreachable = |detail: String| Error::Unreachable { target: target.clone(), detail };

    // credencial antes da rede: sem senha, pede já
    let key = match ssh.auth {
        SshAuth::Password if secret.is_none() => return Err(Error::Database(SSH_PASSWORD_REQUIRED.into())),
        SshAuth::Key => Some(load_key(t.identity.as_deref(), secret, from_vault)?),
        _ => None,
    };

    let sock = match tokio::time::timeout(Duration::from_secs(15), TcpStream::connect((t.host.as_str(), t.port))).await {
        Err(_) => return Err(unreachable("sem resposta em 15 s".into())),
        Ok(Err(e)) => return Err(unreachable(e.to_string())),
        Ok(Ok(s)) => s,
    };
    sock.set_nodelay(true).ok();
    let config = Arc::new(client::Config {
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        ..Default::default()
    });
    let handler = Client { host: t.host.clone(), port: t.port, known_hosts: known_hosts.to_path_buf(), trust: trust.map(str::to_string) };
    let handshake = tokio::time::timeout(Duration::from_secs(20), client::connect_stream(config, sock, handler)).await;
    let mut handle = match handshake {
        Err(_) => return Err(unreachable("o servidor SSH não respondeu em 20 s".into())),
        Ok(Ok(h)) => h,
        Ok(Err(HsErr::Unknown(fp))) => return Err(Error::Database(format!("SSH_HOSTKEY|{target}|{fp}"))),
        Ok(Err(HsErr::Changed(line))) => {
            return Err(Error::Database(format!(
                "SSH: a chave do servidor {target} mudou (linha {line} do {}). Pode ser um ataque; confira antes de remover a linha antiga.",
                known_hosts.display()
            )))
        }
        Ok(Err(HsErr::Other(e))) => return Err(Error::Database(format!("SSH: {e}"))),
        Ok(Err(HsErr::Ssh(russh::Error::IO(e)))) => return Err(unreachable(e.to_string())),
        Ok(Err(HsErr::Ssh(e))) => return Err(Error::Database(format!("SSH {target}: {e}"))),
    };

    let ok = authenticate(&mut handle, &t.user, ssh.auth, secret, key).await?;
    if !ok {
        // senha salva que não serve mais: pede de novo
        if from_vault && ssh.auth == SshAuth::Password {
            return Err(Error::Database(SSH_PASSWORD_REQUIRED.into()));
        }
        return Err(Error::Database(format!("SSH: autenticação recusada para {}@{}", t.user, t.host)));
    }

    let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
    let local_port = listener.local_addr()?.port();
    let handle = Arc::new(handle);
    let last_error = Arc::new(StdMutex::new(None));
    let accept = tokio::spawn(forward(listener, handle.clone(), remote_host.to_string(), remote_port, last_error.clone()));
    Ok(Tunnel { local_port, accept, handle, last_error, remote: format!("{remote_host}:{remote_port}") })
}

fn load_key(identity: Option<&str>, secret: Option<&str>, from_vault: bool) -> Result<russh::keys::PrivateKey> {
    // sem caminho: as chaves padrão do OpenSSH
    let path = match identity {
        Some(p) => expand_home(p),
        None => ["id_ed25519", "id_ecdsa", "id_rsa"]
            .iter()
            .filter_map(|n| dirs::home_dir().map(|h| h.join(".ssh").join(n)))
            .find(|p| p.exists())
            .ok_or_else(|| Error::Database("SSH: nenhuma chave em ~/.ssh (id_ed25519, id_ecdsa, id_rsa); informe o arquivo".into()))?,
    };
    match russh::keys::load_secret_key(&path, secret) {
        Ok(k) => Ok(k),
        Err(russh::keys::Error::KeyIsEncrypted) if secret.is_none() => Err(Error::Database(SSH_PASSWORD_REQUIRED.into())),
        Err(_) if secret.is_some() && from_vault => Err(Error::Database(SSH_PASSWORD_REQUIRED.into())),
        Err(e) if secret.is_some() => Err(Error::Database(format!("SSH: não foi possível abrir a chave {} (senha da chave?): {e}", path.display()))),
        Err(e) => Err(Error::Database(format!("SSH: não foi possível ler a chave {}: {e}", path.display()))),
    }
}

async fn authenticate(
    h: &mut client::Handle<Client>,
    user: &str,
    auth: SshAuth,
    secret: Option<&str>,
    key: Option<russh::keys::PrivateKey>,
) -> Result<bool> {
    let ssh_err = |e: russh::Error| Error::Database(format!("SSH: {e}"));
    match auth {
        SshAuth::Password => {
            let r = h.authenticate_password(user, secret.unwrap_or_default()).await.map_err(ssh_err)?;
            Ok(r.success())
        }
        SshAuth::Key => {
            let key = Arc::new(key.expect("chave carregada antes"));
            let hash = h.best_supported_rsa_hash().await.ok().flatten().flatten();
            let r = h.authenticate_publickey(user, PrivateKeyWithHashAlg::new(key, hash)).await.map_err(ssh_err)?;
            Ok(r.success())
        }
        SshAuth::Agent => agent_auth(h, user).await,
    }
}

#[cfg(unix)]
async fn agent_auth(h: &mut client::Handle<Client>, user: &str) -> Result<bool> {
    use russh::keys::agent::client::AgentClient;
    let mut agent = AgentClient::connect_env()
        .await
        .map_err(|e| Error::Database(format!("SSH: ssh-agent indisponível ({e})")))?;
    let ids = agent
        .request_identities()
        .await
        .map_err(|e| Error::Database(format!("SSH: ssh-agent: {e}")))?;
    if ids.is_empty() {
        return Err(Error::Database("SSH: o ssh-agent não tem chaves (ssh-add)".into()));
    }
    let hash = h.best_supported_rsa_hash().await.ok().flatten().flatten();
    for id in ids {
        let key = id.public_key().into_owned();
        if let Ok(r) = h.authenticate_publickey_with(user, key, hash, &mut agent).await
            && r.success()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[cfg(not(unix))]
async fn agent_auth(_: &mut client::Handle<Client>, _: &str) -> Result<bool> {
    Err(Error::Database("SSH: ssh-agent não suportado neste sistema; use chave ou senha".into()))
}

async fn forward(
    listener: TcpListener,
    handle: Arc<client::Handle<Client>>,
    host: String,
    port: u16,
    last_error: Arc<StdMutex<Option<String>>>,
) {
    while let Ok((mut sock, peer)) = listener.accept().await {
        let (handle, host, last_error) = (handle.clone(), host.clone(), last_error.clone());
        tokio::spawn(async move {
            sock.set_nodelay(true).ok();
            match handle.channel_open_direct_tcpip(host.as_str(), port as u32, "127.0.0.1", peer.port() as u32).await {
                Ok(ch) => {
                    if let Ok(mut e) = last_error.lock() {
                        *e = None;
                    }
                    let mut stream = ch.into_stream();
                    tokio::io::copy_bidirectional(&mut sock, &mut stream).await.ok();
                }
                Err(e) => {
                    if let Ok(mut le) = last_error.lock() {
                        *le = Some(e.to_string());
                    }
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tun(host: &str, port: u16, user: &str) -> SshTunnel {
        SshTunnel { host: host.into(), port, user: user.into(), auth: SshAuth::Password, key_path: None }
    }

    #[test]
    fn known_hosts_sem_linha_em_branco() {
        let dir = std::env::temp_dir().join(format!("rq_kh_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("known_hosts");
        // o mesmo que o russh faz num arquivo novo
        let key = russh::keys::PublicKey::from_openssh("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl").unwrap();
        russh::keys::known_hosts::learn_known_hosts_path("h", 2222, &key, &f).unwrap();
        super::trim_leading_blank(&f);
        let s = std::fs::read_to_string(&f).unwrap();
        assert!(s.starts_with("[h]:2222 "), "{s:?}");
        assert!(russh::keys::known_hosts::check_known_hosts_path("h", 2222, &key, &f).unwrap());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn resolve_applies_ssh_config_first_value_wins() {
        let conf = "Host bast\n  HostName 10.1.2.3\n  Port 2200\n  User ops\n  IdentityFile ~/.ssh/k\n\nHost *\n  User other\n  Port 2201\n";
        let t = resolve(&tun("bast", 22, ""), conf);
        assert_eq!(t, Target { host: "10.1.2.3".into(), port: 2200, user: "ops".into(), identity: Some("~/.ssh/k".into()) });
        // o formulário ganha
        let t = resolve(&tun("bast", 2022, "me"), conf);
        assert_eq!((t.port, t.user.as_str()), (2022, "me"));
        // sem alias: só o Host *
        let t = resolve(&tun("x.example", 22, ""), conf);
        assert_eq!((t.host.as_str(), t.port, t.user.as_str()), ("x.example", 2201, "other"));
    }

    #[test]
    fn glob_patterns() {
        assert!(glob("*.corp", "db.corp"));
        assert!(glob("h?st", "HOST"));
        assert!(!glob("*.corp", "db.corp.x"));
    }

    #[test]
    fn db2i_uses_fixed_port_through_tunnel() {
        let cfg = ConnectionConfig::new("x", DriverKind::Db2i);
        assert_eq!(remote_port(&cfg).unwrap(), DB2I_TUNNEL_PORT);
        let cfg = ConnectionConfig::new("x", DriverKind::Postgres);
        assert_eq!(remote_port(&cfg).unwrap(), 5432);
    }

    /// Ponta a ponta com um sshd e um PG em containers (ver docs do teste no relatório):
    /// DBVIWEAR_TEST_SSH=user:senha@127.0.0.1:52222 DBVIWEAR_TEST_SSH_PG=host_pg_na_rede:5432
    #[tokio::test]
    async fn live_query_through_tunnel() {
        let (Ok(ssh), Ok(pg)) = (std::env::var("DBVIWEAR_TEST_SSH"), std::env::var("DBVIWEAR_TEST_SSH_PG")) else {
            eprintln!("DBVIWEAR_TEST_SSH/DBVIWEAR_TEST_SSH_PG não definidos; pulando");
            return;
        };
        let (cred, addr) = ssh.split_once('@').unwrap();
        let (user, pass) = cred.split_once(':').unwrap();
        let (host, port) = addr.rsplit_once(':').unwrap();
        let (pg_host, pg_port) = pg.rsplit_once(':').unwrap();
        let tunnel_cfg = tun(host, port.parse().unwrap(), user);
        // known_hosts temporário: nunca o do usuário
        let kh = std::env::temp_dir().join(format!("dbviwear-kh-{}", Uuid::new_v4()));

        // servidor desconhecido: erro com o fingerprint
        let e = open(&tunnel_cfg, pg_host, pg_port.parse().unwrap(), Some(pass), false, None, &kh).await.err().unwrap().to_string();
        assert!(e.starts_with("SSH_HOSTKEY|"), "{e}");
        let fp = e.rsplit('|').next().unwrap().to_string();
        // sem senha: pede
        let e = open(&tunnel_cfg, pg_host, 5432, None, false, None, &kh).await.err().unwrap().to_string();
        assert_eq!(e, SSH_PASSWORD_REQUIRED);
        // senha errada
        let e = open(&tunnel_cfg, pg_host, 5432, Some("errada"), false, Some(&fp), &kh).await.err().unwrap().to_string();
        assert!(e.contains("autenticação recusada"), "{e}");
        assert!(std::fs::read_to_string(&kh).unwrap().contains(host));
        // aceito: agora é conhecido, sem trust
        let t = open(&tunnel_cfg, pg_host, pg_port.parse().unwrap(), Some(pass), false, None, &kh).await.unwrap();

        let mut cfg = ConnectionConfig::new("t", DriverKind::Postgres);
        cfg.host = pg_host.into();
        cfg.port = Some(pg_port.parse().unwrap());
        cfg.user = "postgres".into();
        cfg.database = "postgres".into();
        let mut reg = dbviwear_core::driver::DriverRegistry::default();
        dbviwear_drivers::register_all(&mut reg);
        let local = local_cfg(&cfg, &t);
        let mut s = reg.get(cfg.driver).unwrap().connect(&local, Some("test")).await.unwrap();
        let r = s.execute("SELECT 40 + 2 AS x, inet_server_addr()::text AS ip", None).await.unwrap();
        eprintln!("via túnel: {:?}", r.rows);
        assert!(matches!(r.rows[0][0], dbviwear_core::model::Value::Int(42)));
        // segunda conexão simultânea (como o cancel do db2i)
        let mut s2 = reg.get(cfg.driver).unwrap().connect(&local, Some("test")).await.unwrap();
        s2.execute("SELECT 1", None).await.unwrap();
        s2.close().await.ok();
        s.close().await.ok();

        // banco inalcançável a partir do servidor SSH
        let t2 = open(&tunnel_cfg, "127.0.0.1", 1, Some(pass), false, None, &kh).await.unwrap();
        let mut bad = cfg.clone();
        bad.host = "127.0.0.1".into();
        bad.port = Some(1);
        assert!(reg.get(cfg.driver).unwrap().connect(&local_cfg(&bad, &t2), Some("test")).await.is_err());
        assert!(t2.forward_error().is_some());

        // chave mudou: troca a chave gravada por outra
        drop((t, t2));
        let fake = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
        let lines: String = std::fs::read_to_string(&kh).unwrap().lines()
            .map(|l| { let h = l.split(' ').next().unwrap(); format!("{h} {fake}\n") }).collect();
        std::fs::write(&kh, lines).unwrap();
        let e = open(&tunnel_cfg, pg_host, 5432, Some(pass), false, Some(&fp), &kh).await.err().unwrap().to_string();
        assert!(e.contains("mudou"), "{e}");
        std::fs::remove_file(&kh).ok();

        // chave cifrada (opcional): DBVIWEAR_TEST_SSH_KEY=caminho:passphrase
        if let Ok(k) = std::env::var("DBVIWEAR_TEST_SSH_KEY") {
            let (path, phrase) = k.rsplit_once(':').unwrap();
            let kt = SshTunnel { auth: SshAuth::Key, key_path: Some(path.into()), ..tunnel_cfg.clone() };
            let e = open(&kt, pg_host, 5432, None, false, Some(&fp), &kh).await.err().unwrap().to_string();
            assert_eq!(e, SSH_PASSWORD_REQUIRED);
            let e = open(&kt, pg_host, 5432, Some("errada"), false, Some(&fp), &kh).await.err().unwrap().to_string();
            assert!(e.contains("não foi possível abrir a chave"), "{e}");
            let e = open(&kt, pg_host, 5432, Some("errada"), true, Some(&fp), &kh).await.err().unwrap().to_string();
            assert_eq!(e, SSH_PASSWORD_REQUIRED);
            let t3 = open(&kt, pg_host, pg_port.parse().unwrap(), Some(phrase), false, Some(&fp), &kh).await.unwrap();
            let mut s3 = reg.get(cfg.driver).unwrap().connect(&local_cfg(&cfg, &t3), Some("test")).await.unwrap();
            s3.execute("SELECT 1", None).await.unwrap();
            s3.close().await.ok();
        }
        // ssh-agent (opcional): DBVIWEAR_TEST_SSH_AGENT=1 com SSH_AUTH_SOCK que tenha a chave
        if std::env::var("DBVIWEAR_TEST_SSH_AGENT").is_ok() {
            let at = SshTunnel { auth: SshAuth::Agent, ..tunnel_cfg.clone() };
            let t4 = open(&at, pg_host, pg_port.parse().unwrap(), None, false, Some(&fp), &kh).await.unwrap();
            let mut s4 = reg.get(cfg.driver).unwrap().connect(&local_cfg(&cfg, &t4), Some("test")).await.unwrap();
            s4.execute("SELECT 1", None).await.unwrap();
            s4.close().await.ok();
        }
        std::fs::remove_file(&kh).ok();

        // SSH fora do ar: Unreachable com o host SSH
        let off = tun("127.0.0.1", 1, user);
        let e = open(&off, pg_host, 5432, Some(pass), false, None, &kh).await.err().unwrap();
        assert!(matches!(&e, Error::Unreachable { target, .. } if target == "127.0.0.1:1"), "{e}");
    }
}
