//! Tunnels to the database server: the built-in one (proxy and/or SSH, all
//! inside navicraft) or the system's OpenSSH (`ssh -L`, see `ssh.rs`).
//!
//! The built-in tunnel listens on `127.0.0.1:<free port>` and forwards every
//! connection accepted there through a chain of layers: first an optional
//! HTTP `CONNECT` or SOCKS5 proxy, then an optional SSH server (a
//! `direct-tcpip` channel), and last the database server. It needs no
//! external program, so it behaves the same on Linux, macOS and Windows, and
//! the passphrase or password never touches the disk.
//!
//! Unlike a fresh SSH login for every database connection, one SSH session
//! is opened (and checked) when the tunnel starts, and each database
//! connection is one more channel of it. The server's key is checked against
//! `~/.ssh/known_hosts` (hashed entries included) when the connection asks so.

use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::models::{ConnectionConfig, ProxyConfig, ProxyKind, SshAuthMethod, SshClient, SshConfig};
use crate::ssh::{self, SshTunnel, AUTH_REQUIRED_PREFIX};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// A running tunnel; dropping it closes it.
pub enum Tunnel {
    OpenSsh(SshTunnel),
    Builtin(BuiltinTunnel),
}

impl Tunnel {
    pub fn local_port(&self) -> u16 {
        match self {
            Tunnel::OpenSsh(t) => t.local_port,
            Tunnel::Builtin(t) => t.local_port,
        }
    }
}

/// Where the tunnel failed: true when the SSH server (or the proxy) was the
/// problem, so the database was never reached.
pub struct TunnelError {
    pub msg: String,
}

/// Opens the tunnel the connection needs, if any: SSH (built-in or OpenSSH)
/// and/or a proxy. Returns the tunnel and the address the driver must dial.
pub fn open_for(cfg: &ConnectionConfig) -> Result<(Option<Tunnel>, String, u16), TunnelError> {
    let target_host = if cfg.host.trim().is_empty() { "127.0.0.1" } else { cfg.host.trim() };
    let proxy = cfg.proxy.enabled().then_some(&cfg.proxy);
    if !cfg.ssh.enabled && proxy.is_none() {
        return Ok((None, cfg.host.trim().to_string(), cfg.port));
    }
    let timeout = cfg.timeout_secs.max(5);
    let tunnel = if cfg.ssh.enabled && cfg.ssh.client == SshClient::OpenSsh {
        if proxy.is_some() {
            return Err(TunnelError {
                msg: tr("El proxy necesita el cliente SSH integrado: elígelo en la pestaña SSH (o desactiva el proxy).")
                    .to_string(),
            });
        }
        Tunnel::OpenSsh(SshTunnel::open(&cfg.ssh, target_host, cfg.port, timeout).map_err(|msg| TunnelError { msg })?)
    } else {
        let ssh = cfg.ssh.enabled.then_some(&cfg.ssh);
        Tunnel::Builtin(BuiltinTunnel::open(proxy, ssh, target_host, cfg.port, timeout).map_err(|msg| TunnelError { msg })?)
    };
    let port = tunnel.local_port();
    Ok((Some(tunnel), "127.0.0.1".to_string(), port))
}

/// The built-in tunnel: a small tokio runtime on its own thread that accepts
/// on the local port and forwards through the layers.
pub struct BuiltinTunnel {
    pub local_port: u16,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for BuiltinTunnel {
    fn drop(&mut self) {
        if let Some(tx) = self.stop.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// SSH server after resolving `~/.ssh/config` (HostName, User, Port, IdentityFile).
#[derive(Clone)]
struct SshTarget {
    host: String,
    port: u16,
    user: String,
    auth: SshAuthMethod,
    key_path: String,
    secret: String,
    verify: bool,
    accept_new: bool,
}

fn resolve_ssh(cfg: &SshConfig) -> Result<SshTarget, String> {
    let raw = cfg.host.trim();
    let (inline_user, host) = match raw.split_once('@') {
        Some((u, h)) if !u.trim().is_empty() && !h.trim().is_empty() => (Some(u.trim()), h.trim()),
        _ => (None, raw),
    };
    if host.is_empty() {
        return Err(tr("El Host SSH está vacío.").to_string());
    }
    let alias = if cfg.use_linux_ssh_config { ssh::resolve_ssh_host(host) } else { None };
    let real_host = alias.as_ref().map(|a| a.hostname.clone()).filter(|h| !h.is_empty()).unwrap_or_else(|| host.to_string());
    let port = if cfg.port > 0 && cfg.port != 22 {
        cfg.port
    } else {
        alias.as_ref().map(|a| a.port).filter(|p| *p > 0).unwrap_or(22)
    };
    let user = if !cfg.username.trim().is_empty() {
        cfg.username.trim().to_string()
    } else if let Some(u) = inline_user {
        u.to_string()
    } else if let Some(u) = alias.as_ref().map(|a| a.user.clone()).filter(|u| !u.is_empty()) {
        u
    } else {
        std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default()
    };
    if user.is_empty() {
        return Err(tr("Indica el usuario SSH.").to_string());
    }
    let mut key_path = ssh::expand_tilde(cfg.private_key_path.trim());
    if let Some(stripped) = key_path.strip_suffix(".pub") {
        if Path::new(stripped).is_file() {
            key_path = stripped.to_string();
        }
    }
    if key_path.is_empty() {
        if let Some(a) = alias.as_ref().filter(|a| !a.identity_file.is_empty()) {
            key_path = a.identity_file.clone();
        }
    }
    Ok(SshTarget {
        host: real_host,
        port,
        user,
        auth: cfg.auth_method,
        key_path,
        secret: cfg.passphrase.trim_end_matches('\n').to_string(),
        verify: cfg.verify_known_hosts,
        accept_new: cfg.auto_accept_new_host,
    })
}

/// The usual private keys of `~/.ssh`, for a key login without a key chosen.
fn default_keys() -> Vec<PathBuf> {
    let dir = ssh::ssh_dir();
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .iter()
        .map(|n| dir.join(n))
        .filter(|p| p.is_file())
        .collect()
}

trait ByteStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> ByteStream for T {}
type Stream = Box<dyn ByteStream>;

/// Host key check of the built-in client. What went wrong is kept in
/// `problem`, since russh only hears "rejected".
struct Client {
    host: String,
    port: u16,
    verify: bool,
    accept_new: bool,
    problem: Arc<Mutex<Option<String>>>,
}

impl russh::client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, key: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        if !self.verify {
            return Ok(true);
        }
        let russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            // Host certificates: OpenSSH's @cert-authority lines are not read here.
            *self.problem.lock().unwrap() = Some(tr("El servidor presenta un certificado de host; usa el cliente OpenSSH del sistema para verificarlo, o desactiva la verificación.").to_string());
            return Ok(false);
        };
        let kh = ssh::known_hosts_path();
        match russh::keys::check_known_hosts_path(&self.host, self.port, key, &kh) {
            Ok(true) => Ok(true),
            Ok(false) if self.accept_new => {
                if let Err(e) = russh::keys::known_hosts::learn_known_hosts_path(&self.host, self.port, key, &kh) {
                    *self.problem.lock().unwrap() = Some(tf!("No se pudo guardar la clave del host en {}: {}", kh.display(), e));
                    return Ok(false);
                }
                Ok(true)
            }
            Ok(false) => {
                *self.problem.lock().unwrap() = Some(tf!("El host {} no está en ~/.ssh/known_hosts. Pulsa «Confiar host» en la pestaña SSH o activa «Aceptar automáticamente nuevos hosts».", self.host));
                Ok(false)
            }
            Err(russh::keys::Error::KeyChanged { line }) => {
                *self.problem.lock().unwrap() = Some(tf!("¡ATENCIÓN! La clave del host {} cambió (línea {} de ~/.ssh/known_hosts). Puede ser un ataque de intermediario; si el cambio es legítimo, borra esa línea.", self.host, line));
                Ok(false)
            }
            Err(e) => {
                *self.problem.lock().unwrap() = Some(tf!("No se pudo leer ~/.ssh/known_hosts: {}", e));
                Ok(false)
            }
        }
    }
}

/// Opens the stream to the first hop: the proxy (asked to reach `next`) or `next` itself.
async fn dial(proxy: Option<&ProxyConfig>, next: (&str, u16)) -> Result<Stream, String> {
    match proxy {
        None => {
            let tcp = TcpStream::connect(next)
                .await
                .map_err(|e| tf!("No se pudo conectar con {}:{}: {}", next.0, next.1, e))?;
            let _ = tcp.set_nodelay(true);
            Ok(Box::new(tcp))
        }
        Some(p) => {
            let host = p.host.trim();
            let tcp = TcpStream::connect((host, p.port))
                .await
                .map_err(|e| tf!("No se pudo conectar con el proxy {}:{}: {}", host, p.port, e))?;
            let _ = tcp.set_nodelay(true);
            let s: Stream = Box::new(tcp);
            match p.kind {
                ProxyKind::Http => http_connect(s, p, next).await,
                ProxyKind::Socks5 => socks5_connect(s, p, next).await,
                ProxyKind::None => Ok(s),
            }
        }
    }
}

/// HTTP proxy: `CONNECT host:port` (Basic authentication when a user is set).
async fn http_connect(mut s: Stream, p: &ProxyConfig, target: (&str, u16)) -> Result<Stream, String> {
    let authority = if target.0.contains(':') {
        format!("[{}]:{}", target.0, target.1)
    } else {
        format!("{}:{}", target.0, target.1)
    };
    let mut req = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n");
    if !p.username.is_empty() {
        let cred = base64_encode(format!("{}:{}", p.username, p.password).as_bytes());
        req.push_str(&format!("Proxy-Authorization: Basic {cred}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes())
        .await
        .map_err(|e| tf!("Proxy HTTP: no se pudo enviar la petición: {}", e))?;
    // The head ends at CRLFCRLF; read byte by byte so nothing of the tunnelled
    // stream that may follow is lost.
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let n = s.read(&mut b).await.map_err(|e| tf!("Proxy HTTP: no se pudo leer la respuesta: {}", e))?;
        if n == 0 {
            return Err(tr("Proxy HTTP: el proxy cerró la conexión.").to_string());
        }
        head.push(b[0]);
        if head.len() > 16 * 1024 {
            return Err(tr("Proxy HTTP: respuesta demasiado larga.").to_string());
        }
    }
    let text = String::from_utf8_lossy(&head);
    let status = text.lines().next().unwrap_or_default().trim().to_string();
    let code = status.split_whitespace().nth(1).unwrap_or("");
    match code {
        c if c.starts_with('2') => Ok(s),
        "407" => Err(tf!("Proxy HTTP: requiere usuario y contraseña válidos ({}).", status)),
        _ => Err(tf!("Proxy HTTP: el proxy rechazó la conexión: {}", status)),
    }
}

/// SOCKS5 proxy: no authentication or user/password (RFC 1929), CONNECT by name.
async fn socks5_connect(mut s: Stream, p: &ProxyConfig, target: (&str, u16)) -> Result<Stream, String> {
    let e = |what: &str, err: std::io::Error| tf!("SOCKS5: {}: {}", what, err);
    let auth = !p.username.is_empty();
    let greeting: &[u8] = if auth { &[5, 2, 0, 2] } else { &[5, 1, 0] };
    s.write_all(greeting).await.map_err(|x| e(tr("no se pudo saludar al proxy"), x))?;
    let mut m = [0u8; 2];
    s.read_exact(&mut m).await.map_err(|x| e(tr("el proxy no respondió"), x))?;
    if m[0] != 5 {
        return Err(tr("SOCKS5: el servidor no es un proxy SOCKS5.").to_string());
    }
    match m[1] {
        0 => {}
        2 => {
            let (u, pw) = (p.username.as_bytes(), p.password.as_bytes());
            if u.len() > 255 || pw.len() > 255 {
                return Err(tr("SOCKS5: usuario o contraseña demasiado largos.").to_string());
            }
            let mut a = vec![1, u.len() as u8];
            a.extend_from_slice(u);
            a.push(pw.len() as u8);
            a.extend_from_slice(pw);
            s.write_all(&a).await.map_err(|x| e(tr("no se pudieron enviar las credenciales"), x))?;
            let mut r = [0u8; 2];
            s.read_exact(&mut r).await.map_err(|x| e(tr("sin respuesta a las credenciales"), x))?;
            if r[1] != 0 {
                return Err(tr("SOCKS5: usuario o contraseña incorrectos.").to_string());
            }
        }
        0xFF => return Err(tr("SOCKS5: el proxy no acepta ningún método de autenticación ofrecido (¿falta usuario?).").to_string()),
        other => return Err(tf!("SOCKS5: método de autenticación no soportado ({})", other)),
    }
    let host = target.0.as_bytes();
    if host.len() > 255 {
        return Err(tr("SOCKS5: nombre de host demasiado largo.").to_string());
    }
    let mut req = vec![5, 1, 0, 3, host.len() as u8];
    req.extend_from_slice(host);
    req.extend_from_slice(&target.1.to_be_bytes());
    s.write_all(&req).await.map_err(|x| e(tr("no se pudo pedir la conexión"), x))?;
    let mut h = [0u8; 4];
    s.read_exact(&mut h).await.map_err(|x| e(tr("sin respuesta a la conexión"), x))?;
    if h[1] != 0 {
        let why = match h[1] {
            2 => tr("no permitido por las reglas del proxy"),
            3 => tr("red inalcanzable"),
            4 => tr("host inalcanzable"),
            5 => tr("conexión rechazada"),
            6 => tr("TTL expirado"),
            _ => tr("error del proxy"),
        };
        return Err(tf!("SOCKS5: {}:{} — {}", target.0, target.1, why));
    }
    let skip = match h[3] {
        1 => 4 + 2,
        4 => 16 + 2,
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l).await.map_err(|x| e(tr("respuesta incompleta"), x))?;
            l[0] as usize + 2
        }
        _ => return Err(tr("SOCKS5: respuesta no válida.").to_string()),
    };
    let mut rest = vec![0u8; skip];
    s.read_exact(&mut rest).await.map_err(|x| e(tr("respuesta incompleta"), x))?;
    Ok(s)
}

fn base64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

type Session = russh::client::Handle<Client>;

/// Logs in to the SSH server over `stream`, with the method the connection asks for.
async fn ssh_login(stream: Stream, t: &SshTarget) -> Result<Session, String> {
    let config = Arc::new(russh::client::Config {
        // Same keep-alive as `ssh -o ServerAliveInterval=30`.
        keepalive_interval: Some(Duration::from_secs(30)),
        keepalive_max: 3,
        ..Default::default()
    });
    let problem = Arc::new(Mutex::new(None));
    let handler = Client {
        host: t.host.clone(),
        port: t.port,
        verify: t.verify,
        accept_new: t.accept_new,
        problem: problem.clone(),
    };
    let mut session = match russh::client::connect_stream(config, stream, handler).await {
        Ok(s) => s,
        Err(e) => {
            if let Some(p) = problem.lock().unwrap().take() {
                return Err(p);
            }
            return Err(tf!("Error en túnel SSH: {}", e));
        }
    };

    let want_key = matches!(t.auth, SshAuthMethod::PublicKey | SshAuthMethod::PasswordAndPublicKey);
    let want_pass = matches!(t.auth, SshAuthMethod::Password | SshAuthMethod::PasswordAndPublicKey);
    let mut last_err = String::new();
    let mut need_secret = false;

    if want_key {
        // 1) The agent (ssh-agent / gpg-agent / Pageant / Windows' OpenSSH agent).
        if t.key_path.is_empty() || !Path::new(&t.key_path).is_file() {
            if try_agent(&mut session, &t.user).await {
                return Ok(session);
            }
        }
        // 2) The key file chosen (or the usual ones of ~/.ssh).
        let keys: Vec<PathBuf> = if t.key_path.is_empty() {
            default_keys()
        } else {
            let p = PathBuf::from(&t.key_path);
            if !p.is_file() {
                return Err(tf!("No se encontró la clave privada: {}", t.key_path));
            }
            vec![p]
        };
        for path in keys {
            let pass = (!t.secret.is_empty()).then_some(t.secret.as_str());
            let key = match russh::keys::load_secret_key(&path, pass) {
                Ok(k) => k,
                Err(russh::keys::Error::KeyIsEncrypted) => {
                    need_secret = true;
                    last_err = tf!("La clave privada está protegida con passphrase y no se indicó ninguna. Escríbela en la pestaña SSH ({}).", path.display());
                    continue;
                }
                Err(e) => {
                    if !t.secret.is_empty() {
                        last_err = tf!("No se pudo abrir la clave {} (¿passphrase incorrecta?): {}", path.display(), e);
                    } else {
                        last_err = tf!("No se pudo leer la clave {}: {}", path.display(), e);
                    }
                    continue;
                }
            };
            let hash = session.best_supported_rsa_hash().await.ok().flatten().flatten();
            match session
                .authenticate_publickey(&t.user, russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await
            {
                Ok(r) if r.success() => return Ok(session),
                Ok(_) => last_err = tf!("El servidor rechazó la clave {}.", path.display()),
                Err(e) => last_err = tf!("Error en túnel SSH: {}", e),
            }
        }
        if t.key_path.is_empty() && default_keys().is_empty() && try_agent(&mut session, &t.user).await {
            return Ok(session);
        }
    }

    if want_pass {
        if t.secret.is_empty() {
            need_secret = true;
            last_err = tr("El servidor SSH pide contraseña.").to_string();
        } else {
            match session.authenticate_password(&t.user, &t.secret).await {
                Ok(r) if r.success() => return Ok(session),
                Ok(_) => {
                    // Some servers only offer keyboard-interactive for passwords.
                    if keyboard_interactive(&mut session, &t.user, &t.secret).await {
                        return Ok(session);
                    }
                    last_err = tr("Permission denied: usuario o contraseña SSH incorrectos.").to_string();
                }
                Err(e) => last_err = tf!("Error en túnel SSH: {}", e),
            }
        }
    }

    if last_err.is_empty() {
        last_err = tr("Permission denied: el servidor SSH rechazó la autenticación.").to_string();
    }
    // The app asks for the passphrase / password and tries again.
    if need_secret && t.secret.is_empty() {
        return Err(format!("{AUTH_REQUIRED_PREFIX}{last_err}"));
    }
    Err(last_err)
}

async fn keyboard_interactive(session: &mut Session, user: &str, secret: &str) -> bool {
    use russh::client::KeyboardInteractiveAuthResponse as R;
    let Ok(mut r) = session.authenticate_keyboard_interactive_start(user, None::<String>).await else {
        return false;
    };
    for _ in 0..4 {
        match r {
            R::Success => return true,
            R::Failure { .. } => return false,
            R::InfoRequest { prompts, .. } => {
                let answers = prompts.iter().map(|_| secret.to_string()).collect();
                match session.authenticate_keyboard_interactive_respond(answers).await {
                    Ok(next) => r = next,
                    Err(_) => return false,
                }
            }
        }
    }
    false
}

/// Tries every identity of the running SSH agent.
async fn try_agent(session: &mut Session, user: &str) -> bool {
    #[cfg(unix)]
    {
        let Ok(mut agent) = russh::keys::agent::client::AgentClient::connect_env().await else {
            return false;
        };
        agent_login(session, user, &mut agent).await
    }
    #[cfg(windows)]
    {
        if let Ok(mut agent) =
            russh::keys::agent::client::AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await
        {
            if agent_login(session, user, &mut agent).await {
                return true;
            }
        }
        match russh::keys::agent::client::AgentClient::connect_pageant().await {
            Ok(mut agent) => agent_login(session, user, &mut agent).await,
            Err(_) => false,
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (session, user);
        false
    }
}

async fn agent_login<S>(session: &mut Session, user: &str, agent: &mut russh::keys::agent::client::AgentClient<S>) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Ok(ids) = agent.request_identities().await else { return false };
    let hash = session.best_supported_rsa_hash().await.ok().flatten().flatten();
    for id in ids {
        let key = id.public_key().into_owned();
        if let Ok(r) = session.authenticate_publickey_with(user, key, hash, agent).await {
            if r.success() {
                return true;
            }
        }
    }
    false
}

impl BuiltinTunnel {
    /// Starts the tunnel to `target_host:target_port` and checks it end to
    /// end before returning: proxy, SSH login and the first hop to the server.
    pub fn open(
        proxy: Option<&ProxyConfig>,
        ssh: Option<&SshConfig>,
        target_host: &str,
        target_port: u16,
        timeout_secs: u32,
    ) -> Result<Self, String> {
        let proxy = proxy.cloned();
        let target = ssh.map(resolve_ssh).transpose()?;
        let target_host = target_host.to_string();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u16, String>>();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
        let timeout = Duration::from_secs(timeout_secs.max(5) as u64);

        let thread = std::thread::Builder::new()
            .name("navicraft-tunnel".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = ready_tx.send(Err(tf!("No se pudo iniciar el túnel: {}", e)));
                        return;
                    }
                };
                rt.block_on(async move {
                    let listener = match TcpListener::bind(("127.0.0.1", 0)).await {
                        Ok(l) => l,
                        Err(e) => {
                            let _ = ready_tx.send(Err(tf!("No se pudo asignar puerto local para túnel SSH: {}", e)));
                            return;
                        }
                    };
                    let port = match listener.local_addr() {
                        Ok(a) => a.port(),
                        Err(e) => {
                            let _ = ready_tx.send(Err(tf!("Error leyendo puerto local: {}", e)));
                            return;
                        }
                    };
                    // SSH: one session, checked now; each connection is a channel of it.
                    let session: Option<Arc<Session>> = match &target {
                        Some(t) => {
                            let login = async {
                                let s = dial(proxy.as_ref(), (&t.host, t.port)).await?;
                                ssh_login(s, t).await
                            };
                            match tokio::time::timeout(timeout, login).await {
                                Ok(Ok(s)) => Some(Arc::new(s)),
                                Ok(Err(e)) => {
                                    let _ = ready_tx.send(Err(e));
                                    return;
                                }
                                Err(_) => {
                                    let _ = ready_tx.send(Err(tr("Tiempo de espera agotado al abrir el túnel SSH.").to_string()));
                                    return;
                                }
                            }
                        }
                        None => None,
                    };
                    // First hop to the database, so a wrong host or port shows now.
                    let probe = async {
                        match &session {
                            Some(s) => s
                                .channel_open_direct_tcpip(target_host.clone(), target_port as u32, "127.0.0.1", 0)
                                .await
                                .map(|_| ())
                                .map_err(|e| tf!("El servidor SSH no pudo conectar con {}:{}: {}", target_host, target_port, e)),
                            None => dial(proxy.as_ref(), (&target_host, target_port)).await.map(|_| ()),
                        }
                    };
                    match tokio::time::timeout(timeout, probe).await {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                        Err(_) => {
                            let _ = ready_tx.send(Err(tf!("Tiempo de espera agotado conectando con {}:{}.", target_host, target_port)));
                            return;
                        }
                    }
                    let _ = ready_tx.send(Ok(port));

                    let accept = async {
                        loop {
                            let Ok((mut client, _)) = listener.accept().await else { break };
                            let _ = client.set_nodelay(true);
                            let session = session.clone();
                            let proxy = proxy.clone();
                            let host = target_host.clone();
                            tokio::spawn(async move {
                                match session {
                                    Some(s) => {
                                        if let Ok(ch) =
                                            s.channel_open_direct_tcpip(host, target_port as u32, "127.0.0.1", 0).await
                                        {
                                            let mut remote = ch.into_stream();
                                            let _ = tokio::io::copy_bidirectional(&mut client, &mut remote).await;
                                        }
                                    }
                                    None => {
                                        if let Ok(mut remote) = dial(proxy.as_ref(), (&host, target_port)).await {
                                            let _ = tokio::io::copy_bidirectional(&mut client, &mut remote).await;
                                        }
                                    }
                                }
                            });
                        }
                    };
                    tokio::select! {
                        _ = accept => {}
                        _ = stop_rx => {}
                    }
                    if let Some(s) = session {
                        let _ = s.disconnect(russh::Disconnect::ByApplication, "", "").await;
                    }
                });
            })
            .map_err(|e| tf!("No se pudo iniciar el túnel: {}", e))?;

        match ready_rx.recv_timeout(timeout * 2 + Duration::from_secs(2)) {
            Ok(Ok(local_port)) => Ok(Self { local_port, stop: Some(stop_tx), thread: Some(thread) }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = stop_tx.send(());
                Err(tr("Tiempo de espera agotado al abrir el túnel SSH.").to_string())
            }
        }
    }
}

/// Reads the SSH server's key with the built-in client and adds it to
/// `~/.ssh/known_hosts` (used by "Confiar en este host" when `ssh-keyscan`
/// is missing or fails, as on many Windows machines).
pub fn learn_host_key(host: &str, port: u16) -> Result<(), String> {
    struct Grab(Arc<Mutex<Option<russh::keys::PublicKey>>>);
    impl russh::client::Handler for Grab {
        type Error = russh::Error;
        async fn check_server_key(&mut self, key: &russh::keys::PublicKeyOrCertificate) -> Result<bool, Self::Error> {
            if let russh::keys::PublicKeyOrCertificate::PublicKey { key, .. } = key {
                *self.0.lock().unwrap() = Some(key.clone());
            }
            Ok(false)
        }
    }
    let got = Arc::new(Mutex::new(None));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let g = got.clone();
    let host_s = host.to_string();
    rt.block_on(async move {
        let tcp = tokio::time::timeout(Duration::from_secs(8), TcpStream::connect((host_s.as_str(), port)))
            .await
            .map_err(|_| tr("Tiempo de espera agotado.").to_string())?
            .map_err(|e| tf!("No se pudo conectar con {}:{}: {}", host_s, port, e))?;
        let _ = russh::client::connect_stream(Arc::new(russh::client::Config::default()), tcp, Grab(g)).await;
        Ok::<(), String>(())
    })?;
    let key = got.lock().unwrap().take().ok_or_else(|| tr("El servidor SSH no presentó una clave de host.").to_string())?;
    russh::keys::known_hosts::learn_known_hosts_path(host, port, &key, ssh::known_hosts_path())
        .map_err(|e| tf!("No se pudo guardar la clave del host: {}", e))
}

/// Whether `~/.ssh/known_hosts` has a key for `host:port` (hashed entries
/// included): the key type, read without `ssh-keygen`.
pub fn known_host_key_kind(host: &str, port: u16) -> Option<String> {
    russh::keys::known_hosts::known_host_keys_path(host, port, ssh::known_hosts_path())
        .ok()?
        .into_iter()
        .next()
        .map(|(_, k)| k.algorithm().to_string())
}

#[cfg(test)]
mod tests {
    use super::base64_encode;

    #[test]
    fn base64_matches_rfc4648() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
    }
}

/// Manual checks against local servers: `cargo test tunnel_live -- --ignored --nocapture`
/// (NAVICRAFT_TEST_SSH=user@host, NAVICRAFT_TEST_PROXY=http://host:port or socks5://host:port).
#[cfg(test)]
mod live {
    use super::*;
    use std::io::Read;

    fn greeting(port: u16) -> String {
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut b = [0u8; 64];
        let n = s.read(&mut b).unwrap();
        String::from_utf8_lossy(&b[..n]).into_owned()
    }

    fn proxy_from_env() -> Option<ProxyConfig> {
        let v = std::env::var("NAVICRAFT_TEST_PROXY").ok()?;
        let (kind, rest) = if let Some(r) = v.strip_prefix("socks5://") {
            (ProxyKind::Socks5, r)
        } else {
            (ProxyKind::Http, v.trim_start_matches("http://"))
        };
        let (h, p) = rest.rsplit_once(':')?;
        Some(ProxyConfig { kind, host: h.into(), port: p.parse().ok()?, ..Default::default() })
    }

    #[test]
    #[ignore]
    fn tunnel_live() {
        let proxy = proxy_from_env();
        let ssh = std::env::var("NAVICRAFT_TEST_SSH").ok().map(|h| SshConfig {
            enabled: true,
            host: h,
            auth_method: SshAuthMethod::PublicKey,
            verify_known_hosts: std::env::var("NAVICRAFT_TEST_NOVERIFY").is_err(),
            client: SshClient::Builtin,
            ..Default::default()
        });
        let t = BuiltinTunnel::open(proxy.as_ref(), ssh.as_ref(), "127.0.0.1", 3306, 10);
        match t {
            Ok(t) => {
                let g = greeting(t.local_port);
                println!("OK port {} greeting {:?}", t.local_port, g);
                let g2 = greeting(t.local_port);
                assert!(!g2.is_empty());
            }
            Err(e) => panic!("tunnel failed: {e}"),
        }
    }
}
