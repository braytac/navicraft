use crate::i18n::tr;
#[allow(unused_imports)]
use crate::tf;
use crate::models::{SshAuthMethod, SshConfig};
use std::fs;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct SshHostEntry {
    pub alias: String,
    pub hostname: String,
    pub user: String,
    pub port: u16,
    pub identity_file: String,
    pub compression: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnownHostStatus {
    Trusted(String),
    NotTrusted,
    MissingKnownHosts,
    Error(String),
}

pub const AUTH_REQUIRED_PREFIX: &str = "SSH_AUTH_REQUIRED:";

pub fn strip_auth_required_prefix(msg: &str) -> Option<&str> {
    msg.strip_prefix(AUTH_REQUIRED_PREFIX)
}

fn split_user_host(raw: &str) -> (Option<&str>, &str) {
    let trimmed = raw.trim();
    if let Some((u, h)) = trimmed.split_once('@') {
        let u = u.trim();
        let h = h.trim();
        if !u.is_empty() && !h.is_empty() {
            return (Some(u), h);
        }
    }
    (None, trimmed)
}

fn normalize_private_key_path(raw: &str) -> String {
    let expanded = expand_tilde(raw);
    if expanded.ends_with(".pub") {
        let without_pub = expanded.trim_end_matches(".pub");
        if Path::new(without_pub).is_file() {
            return without_pub.to_string();
        }
    }
    expanded
}

/// An OpenSSH tool (`ssh`, `ssh-keygen`, `ssh-keyscan`) run in the background:
/// on Windows without flashing a console window over the app.
fn command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Path of the system's OpenSSH client (`ssh`, `ssh.exe` on Windows), looked
/// up in PATH and, on Windows, in the folder where the optional "Cliente
/// OpenSSH" feature installs it. None when the system has no SSH client.
pub fn system_ssh_path() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "ssh.exe" } else { "ssh" };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if cfg!(windows) {
        if let Some(root) = std::env::var_os("SystemRoot") {
            dirs.push(PathBuf::from(root).join("System32").join("OpenSSH"));
        }
    } else {
        dirs.extend(["/usr/bin", "/bin", "/usr/local/bin", "/opt/homebrew/bin"].map(PathBuf::from));
    }
    dirs.into_iter().map(|d| d.join(exe)).find(|p| p.is_file())
}

/// How to install the SSH client on this system (for the "not found" alert).
pub fn install_ssh_hint() -> &'static str {
    if cfg!(windows) {
        tr("Windows: Configuración → Sistema → Características opcionales → Agregar una característica → «Cliente OpenSSH»; luego reinicia navicraft.")
    } else if cfg!(target_os = "macos") {
        tr("macOS: el cliente ssh viene con el sistema; si falta, reinstala las herramientas de línea de comandos (xcode-select --install).")
    } else {
        tr("Linux: instala el paquete del cliente OpenSSH (openssh-client en Debian/Ubuntu, openssh en Arch/Fedora/openSUSE).")
    }
}

/// Message for a tool that could not be started, with a hint when it is missing.
fn spawn_error(program: &str, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        if cfg!(windows) {
            format!(
                "No se encontró «{program}». Instala el Cliente OpenSSH de Windows \
                 (Configuración → Sistema → Características opcionales → Cliente OpenSSH) \
                 y reinicia navicraft."
            )
        } else {
            tf!("No se encontró «{}». Instala el cliente OpenSSH (openssh-client).", program)
        }
    } else {
        tf!("No se pudo ejecutar {}: {}", program, e)
    }
}

/// A path as the value of an `ssh -o Option=value`: ssh splits that value
/// like a config line, where `\` is an escape and spaces separate words, so
/// Windows paths (`C:\Users\Ana María\...`) go with `/` and in quotes.
fn ssh_opt_path(p: &Path) -> String {
    let s = p.display().to_string().replace('\\', "/");
    if s.contains(char::is_whitespace) {
        format!("\"{s}\"")
    } else {
        s
    }
}

/// Creates `~/.ssh` when missing (a fresh Windows or macOS account has none).
fn ensure_ssh_dir() -> Result<PathBuf, String> {
    let dir = ssh_dir();
    if !dir.is_dir() {
        fs::create_dir_all(&dir).map_err(|e| tf!("No se pudo crear {}: {}", dir.display(), e))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
        }
    }
    Ok(dir)
}

pub fn ssh_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ssh")
}

pub fn known_hosts_path() -> PathBuf {
    ssh_dir().join("known_hosts")
}

pub fn expand_tilde(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed == "~" {
        return dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .display()
            .to_string();
    }
    // `~\` too, as typed on Windows.
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest).display().to_string();
        }
    }
    trimmed.to_string()
}

pub fn list_ssh_private_keys() -> Vec<PathBuf> {
    let dir = ssh_dir();
    let mut keys = Vec::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return keys;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.ends_with(".pub")
            || name == "config"
            || name.starts_with("known_hosts")
            || name.starts_with("authorized_keys")
            || name == "environment"
            || name == "rc"
        {
            continue;
        }
        if let Ok(content) = fs::read_to_string(&path) {
            if content.contains("PRIVATE KEY") {
                keys.push(path);
            }
        }
    }
    keys.sort();
    keys
}

pub fn parse_ssh_config() -> Vec<SshHostEntry> {
    let path = ssh_dir().join("config");
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };

    let mut entries: Vec<SshHostEntry> = Vec::new();
    let mut current: Option<SshHostEntry> = None;

    for raw_line in content.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, |c: char| c.is_whitespace() || c == '=');
        let key = parts.next().unwrap_or("").trim().to_ascii_lowercase();
        let val = parts.next().unwrap_or("").trim().trim_matches('"').to_string();
        if key == "host" {
            if let Some(prev) = current.take() {
                if !prev.alias.contains('*') && !prev.alias.contains('?') {
                    entries.push(prev);
                }
            }
            let first_alias = val.split_whitespace().next().unwrap_or("").to_string();
            if !first_alias.is_empty() {
                current = Some(SshHostEntry {
                    alias: first_alias.clone(),
                    hostname: first_alias,
                    user: String::new(),
                    port: 22,
                    identity_file: String::new(),
                    compression: false,
                });
            }
        } else if let Some(entry) = current.as_mut() {
            match key.as_str() {
                "hostname" => entry.hostname = val,
                "user" => entry.user = val,
                "port" => {
                    if let Ok(p) = val.parse::<u16>() {
                        entry.port = p;
                    }
                }
                "identityfile" => {
                    if entry.identity_file.is_empty() {
                        entry.identity_file = expand_tilde(&val);
                    }
                }
                "compression" => {
                    entry.compression = val.eq_ignore_ascii_case("yes");
                }
                _ => {}
            }
        }
    }

    if let Some(last) = current.take() {
        if !last.alias.contains('*') && !last.alias.contains('?') {
            entries.push(last);
        }
    }

    entries
}

/// Uses OpenSSH (`ssh -G`) so `Include`, `Match`, patterns and defaults match Linux `~/.ssh/config`.
pub fn resolve_ssh_host(host: &str) -> Option<SshHostEntry> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return None;
    }
    let output = command("ssh")
        .arg("-G")
        .arg(trimmed)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut resolved = SshHostEntry {
        alias: trimmed.to_string(),
        hostname: trimmed.to_string(),
        user: String::new(),
        port: 22,
        identity_file: String::new(),
        compression: false,
    };

    for line in text.lines() {
        let mut parts = line.splitn(2, ' ');
        let k = parts.next().unwrap_or("");
        let v = parts.next().unwrap_or("").trim();
        match k {
            "hostname" => resolved.hostname = v.to_string(),
            "user" => resolved.user = v.to_string(),
            "port" => {
                if let Ok(p) = v.parse::<u16>() {
                    resolved.port = p;
                }
            }
            "identityfile" => {
                if resolved.identity_file.is_empty() {
                    let expanded = expand_tilde(v);
                    if Path::new(&expanded).exists() {
                        resolved.identity_file = expanded;
                    }
                }
            }
            "compression" => resolved.compression = v.eq_ignore_ascii_case("yes"),
            _ => {}
        }
    }
    Some(resolved)
}

pub fn check_known_host(host: &str, port: u16) -> KnownHostStatus {
    let (_, host_only) = split_user_host(host);
    if host_only.is_empty() {
        return KnownHostStatus::NotTrusted;
    }
    let kh = known_hosts_path();
    if !kh.exists() {
        return KnownHostStatus::MissingKnownHosts;
    }

    let resolved_host = resolve_ssh_host(host_only)
        .map(|r| r.hostname)
        .unwrap_or_else(|| host_only.to_string());

    // Read the file ourselves first (hashed entries too): no `ssh-keygen` needed.
    if let Some(kind) = crate::tunnel::known_host_key_kind(&resolved_host, port) {
        return KnownHostStatus::Trusted(tf!("Confiado ({})", kind));
    }

    let query_target = if port == 22 {
        resolved_host.clone()
    } else {
        format!("[{resolved_host}]:{port}")
    };

    let output = command("ssh-keygen")
        .arg("-F")
        .arg(&query_target)
        .arg("-f")
        .arg(&kh)
        .stdin(Stdio::null())
        .output();

    match output {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if out.status.success() && !stdout.trim().is_empty() {
                let first = stdout
                    .lines()
                    .find(|l| !l.starts_with('#') && !l.trim().is_empty())
                    .unwrap_or(tr("Host verificado en ~/.ssh/known_hosts"));
                let summary = first.split_whitespace().nth(1).unwrap_or("clave");
                KnownHostStatus::Trusted(tf!("Confiado ({})", summary))
            } else {
                KnownHostStatus::NotTrusted
            }
        }
        // No ssh-keygen (e.g. Windows without the OpenSSH client): read the
        // file ourselves. Hashed entries can't be matched this way.
        Err(e) => match plain_known_host_key(&kh, &query_target) {
            Some(kind) => KnownHostStatus::Trusted(tf!("Confiado ({})", kind)),
            None if e.kind() == std::io::ErrorKind::NotFound => KnownHostStatus::NotTrusted,
            None => KnownHostStatus::Error(spawn_error("ssh-keygen", &e)),
        },
    }
}

/// Key type of a non-hashed `known_hosts` line for `target` (`host` or `[host]:port`).
fn plain_known_host_key(kh: &Path, target: &str) -> Option<String> {
    let text = fs::read_to_string(kh).ok()?;
    text.lines().find_map(|line| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('@') {
            return None;
        }
        let mut parts = line.split_whitespace();
        let hosts = parts.next()?;
        let kind = parts.next()?;
        hosts
            .split(',')
            .any(|h| h.eq_ignore_ascii_case(target))
            .then(|| kind.to_string())
    })
}

pub fn trust_host_key(host: &str, port: u16) -> Result<String, String> {
    let (_, host_only) = split_user_host(host);
    if host_only.is_empty() {
        return Err(tr("Debes indicar un Host SSH primero.").to_string());
    }
    let resolved_host = resolve_ssh_host(host_only)
        .map(|r| r.hostname)
        .unwrap_or_else(|| host_only.to_string());

    ensure_ssh_dir()?;
    let kh = known_hosts_path();

    // 1) The built-in SSH client reads the key itself: no external tool.
    let builtin_err = match crate::tunnel::learn_host_key(&resolved_host, port) {
        Ok(()) => return Ok(tf!("Se agregó la clave de {} a ~/.ssh/known_hosts.", resolved_host)),
        Err(e) => e,
    };

    // 2) ssh-keyscan, as on Linux.
    let scan_err = match scan_host_keys(&resolved_host, port) {
        Ok(key_lines) => {
            append_known_hosts(&kh, &key_lines)?;
            return Ok(tf!("Se agregaron {} clave(s) de {} a ~/.ssh/known_hosts.", key_lines.len(), resolved_host));
        }
        Err(e) => format!("{builtin_err}\n{e}"),
    };

    // 3) Some ssh-keyscan builds (Windows' in particular) fail or return
    //    nothing. ssh itself can record the key: with StrictHostKeyChecking=
    //    accept-new it saves it before authenticating, and the login attempt
    //    is then refused at once (BatchMode, no keys, no prompts).
    match accept_new_with_ssh(&resolved_host, port, &kh) {
        Ok(()) => Ok(tf!("Se agregó la clave de {} a ~/.ssh/known_hosts.", resolved_host)),
        Err(ssh_err) => Err(format!("{scan_err}\n{ssh_err}")),
    }
}

/// Public keys of the server, as `known_hosts` lines.
fn scan_host_keys(host: &str, port: u16) -> Result<Vec<String>, String> {
    let output = command("ssh-keyscan")
        .arg("-T")
        .arg("5")
        .arg("-p")
        .arg(port.to_string())
        .arg(host)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| spawn_error("ssh-keyscan", &e))?;
    let scanned = String::from_utf8_lossy(&output.stdout);
    let key_lines: Vec<String> = scanned
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect();
    if key_lines.is_empty() {
        let err = String::from_utf8_lossy(&output.stderr);
        let err = err.trim();
        return Err(if err.is_empty() {
            tr("El servidor SSH no devolvió ninguna clave pública (ssh-keyscan).").to_string()
        } else {
            tf!("Error escaneando clave del host: {}", err)
        });
    }
    Ok(key_lines)
}

/// Appends lines to `known_hosts`, creating it if needed. A file whose last
/// line has no newline (common when edited on Windows) gets one first, so the
/// new key does not end up glued to the previous entry.
fn append_known_hosts(kh: &Path, lines: &[String]) -> Result<(), String> {
    let needs_newline = fs::read(kh)
        .map(|b| b.last().is_some_and(|c| *c != b'\n'))
        .unwrap_or(false);
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(kh)
        .map_err(|e| tf!("No se pudo escribir {}: {}", kh.display(), e))?;
    let mut text = String::new();
    if needs_newline {
        text.push('\n');
    }
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    file.write_all(text.as_bytes())
        .map_err(|e| tf!("Error guardando {}: {}", kh.display(), e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(kh, fs::Permissions::from_mode(0o644));
    }
    Ok(())
}

fn accept_new_with_ssh(host: &str, port: u16, kh: &Path) -> Result<(), String> {
    let output = command("ssh")
        .arg("-o")
        .arg("BatchMode=yes")
        .arg("-o")
        .arg("StrictHostKeyChecking=accept-new")
        .arg("-o")
        .arg(format!("UserKnownHostsFile={}", ssh_opt_path(kh)))
        .args(if cfg!(windows) { &[][..] } else { &["-o", "ConnectTimeout=8"][..] }) // see SshTunnel::open
        .arg("-o")
        .arg("PubkeyAuthentication=no")
        .arg("-o")
        .arg("PreferredAuthentications=password")
        .arg("-p")
        .arg(port.to_string())
        .arg(host)
        .arg("exit")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| spawn_error("ssh", &e))?;
    // The login is expected to fail; what matters is whether the key was saved.
    if matches!(check_known_host(host, port), KnownHostStatus::Trusted(_)) {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&output.stderr);
    let err = err.trim();
    Err(if err.is_empty() {
        tr("ssh tampoco pudo registrar la clave del host.").to_string()
    } else {
        format!("ssh: {}", err)
    })
}

pub struct SshTunnel {
    pub local_port: u16,
    child: Child,
    askpass_script: Option<PathBuf>,
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(script) = self.askpass_script.take() {
            let _ = fs::remove_file(script);
        }
    }
}

impl SshTunnel {
    pub fn open(
        ssh_cfg: &SshConfig,
        target_db_host: &str,
        target_db_port: u16,
        timeout_secs: u32,
    ) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| tf!("No se pudo asignar puerto local para túnel SSH: {}", e))?;
        let local_port = listener
            .local_addr()
            .map_err(|e| tf!("Error leyendo puerto local: {}", e))?
            .port();
        drop(listener);

        let (inline_user, ssh_host) = split_user_host(&ssh_cfg.host);
        if ssh_host.is_empty() {
            return Err(tr("El Host SSH está vacío.").to_string());
        }

        let mut cmd = command("ssh");
        cmd.arg("-N")
            .arg("-L")
            .arg(format!("127.0.0.1:{local_port}:{target_db_host}:{target_db_port}"))
            .arg("-o")
            .arg("ExitOnForwardFailure=yes")
            .arg("-o")
            .arg("ServerAliveInterval=30");
        // The OpenSSH that ships with Windows 10 (8.1) waits the *whole*
        // ConnectTimeout before it finishes connecting, even to a host that
        // answers at once, so with the same value as our own deadline below
        // the tunnel always "timed out". There our deadline (which kills ssh)
        // is the timeout.
        if !cfg!(windows) {
            cmd.arg("-o").arg(format!("ConnectTimeout={}", timeout_secs.max(3)));
        }

        if !ssh_cfg.use_linux_ssh_config {
            cmd.arg("-F").arg("/dev/null");
        }

        if ssh_cfg.port > 0 && ssh_cfg.port != 22 {
            cmd.arg("-p").arg(ssh_cfg.port.to_string());
        }

        let effective_user = if !ssh_cfg.username.trim().is_empty() {
            Some(ssh_cfg.username.trim())
        } else {
            inline_user
        };
        if let Some(u) = effective_user {
            cmd.arg("-l").arg(u);
        }

        if ssh_cfg.use_compression {
            cmd.arg("-C");
        }

        if ssh_cfg.verify_known_hosts {
            if !ssh_cfg.use_linux_ssh_config {
                let kh = known_hosts_path();
                cmd.arg("-o")
                    .arg(format!("UserKnownHostsFile={}", ssh_opt_path(&kh)));
            }
            if ssh_cfg.auto_accept_new_host {
                cmd.arg("-o").arg("StrictHostKeyChecking=accept-new");
            } else {
                cmd.arg("-o").arg("StrictHostKeyChecking=yes");
            }
        } else {
            cmd.arg("-o")
                .arg("UserKnownHostsFile=/dev/null")
                .arg("-o")
                .arg("StrictHostKeyChecking=no");
        }

        let mut key_in_use: Option<String> = None;
        match ssh_cfg.auth_method {
            SshAuthMethod::Password => {
                cmd.arg("-o").arg("PubkeyAuthentication=no");
                cmd.arg("-o").arg("PasswordAuthentication=yes");
                cmd.arg("-o").arg("PreferredAuthentications=password,keyboard-interactive");
            }
            SshAuthMethod::PublicKey => {
                cmd.arg("-o").arg("PubkeyAuthentication=yes");
                cmd.arg("-o").arg("PasswordAuthentication=no");
                let key_path = normalize_private_key_path(&ssh_cfg.private_key_path);
                if !key_path.is_empty() {
                    cmd.arg("-i").arg(&key_path);
                    cmd.arg("-o").arg("IdentitiesOnly=yes");
                    key_in_use = Some(key_path);
                }
            }
            SshAuthMethod::PasswordAndPublicKey => {
                cmd.arg("-o").arg("PubkeyAuthentication=yes");
                cmd.arg("-o").arg("PasswordAuthentication=yes");
                let key_path = normalize_private_key_path(&ssh_cfg.private_key_path);
                if !key_path.is_empty() {
                    cmd.arg("-i").arg(&key_path);
                    key_in_use = Some(key_path);
                }
            }
        }

        let mut askpass_script: Option<PathBuf> = None;
        let secret = ssh_cfg.passphrase.trim_end_matches('\n');
        let has_system_askpass = std::env::var_os("SSH_ASKPASS")
            .map(|v| !v.is_empty())
            .unwrap_or(false);

        // Check the private key before starting ssh: a missing file or a key
        // protected by a passphrase that was not given would otherwise end in
        // a silent wait or a generic ssh error.
        if let Some(key) = &key_in_use {
            if !Path::new(key).is_file() {
                return Err(tf!("No se encontró la clave privada: {}", key));
            }
            if secret.is_empty() && !has_system_askpass && private_key_is_encrypted(Path::new(key)) {
                return Err(tf!("La clave privada está protegida con passphrase y no se indicó ninguna. Escríbela en la pestaña SSH ({}).", key));
            }
        }
        if !secret.is_empty() {
            let script_path = create_askpass_script(secret)?;
            cmd.env("SSH_ASKPASS", &script_path);
            cmd.env("SSH_ASKPASS_REQUIRE", "force");
            if std::env::var_os("DISPLAY").is_none() {
                cmd.env("DISPLAY", ":0");
            }
            askpass_script = Some(script_path);
        } else if has_system_askpass {
            cmd.env("SSH_ASKPASS_REQUIRE", "prefer");
            if std::env::var_os("DISPLAY").is_none() {
                cmd.env("DISPLAY", ":0");
            }
        } else {
            // Avoid blocking on hidden TTY when no passphrase or system askpass is configured
            cmd.arg("-o").arg("BatchMode=yes");
        }

        // On Windows, OpenSSH's `isatty()` is true for the NUL device, so with
        // `Stdio::null()` ssh believes it has a terminal, skips SSH_ASKPASS and
        // waits for the passphrase on a hidden console: the tunnel never opens
        // ("Tiempo de espera agotado"). A pipe that is closed right after the
        // start is not a terminal, and ssh then asks the askpass helper.
        #[cfg(windows)]
        let stdin_cfg = Stdio::piped();
        #[cfg(not(windows))]
        let stdin_cfg = Stdio::null();

        cmd.arg(ssh_host)
            .stdin(stdin_cfg)
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| spawn_error("ssh", &e))?;
        #[cfg(windows)]
        drop(child.stdin.take());

        let deadline = Instant::now() + Duration::from_secs(timeout_secs.max(5) as u64);
        loop {
            if TcpStream::connect_timeout(
                &format!("127.0.0.1:{local_port}").parse().unwrap(),
                Duration::from_millis(120),
            )
            .is_ok()
            {
                return Ok(Self {
                    local_port,
                    child,
                    askpass_script,
                });
            }

            if let Ok(Some(status)) = child.try_wait() {
                let mut err_text = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    use std::io::Read;
                    let _ = stderr.read_to_string(&mut err_text);
                }
                if let Some(script) = askpass_script.take() {
                    let _ = fs::remove_file(script);
                }
                let detail = err_text.trim();
                let lower = detail.to_ascii_lowercase();
                let is_auth_failure = secret.is_empty()
                    && (lower.contains("permission denied")
                        || lower.contains("passphrase")
                        || lower.contains("authentication failed"));
                return Err(if is_auth_failure {
                    format!("{AUTH_REQUIRED_PREFIX}{detail}")
                } else if detail.is_empty() {
                    tf!("El túnel SSH finalizó con código {}", status)
                } else {
                    tf!("Error en túnel SSH: {}", detail)
                });
            }

            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(script) = askpass_script.take() {
                    let _ = fs::remove_file(script);
                }
                // What ssh said before it was stopped, to see where it was stuck.
                let mut err_text = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    use std::io::Read;
                    let _ = stderr.read_to_string(&mut err_text);
                }
                let detail = err_text.trim();
                let base = tr("Tiempo de espera agotado al abrir el túnel SSH.");
                return Err(if detail.is_empty() { base.to_string() } else { format!("{base}\n{detail}") });
            }

            std::thread::sleep(Duration::from_millis(80));
        }
    }
}

/// Minimal base64 decoder (standard alphabet, ignores whitespace and padding).
fn base64_decode(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

/// True when the private key file is protected by a passphrase: PEM with
/// `ENCRYPTED` (old RSA/DSA/EC format and PKCS#8) or the new OpenSSH format
/// with a cipher other than "none". Unreadable or unknown files count as not
/// encrypted, so ssh itself decides.
fn private_key_is_encrypted(path: &Path) -> bool {
    let Ok(bytes) = fs::read(path) else { return false };
    if bytes.len() > 256 * 1024 {
        return false;
    }
    let text = String::from_utf8_lossy(&bytes);
    if text.contains("BEGIN ENCRYPTED PRIVATE KEY") {
        return true;
    }
    if text.contains("BEGIN OPENSSH PRIVATE KEY") {
        let body: String = text
            .lines()
            .filter(|l| !l.starts_with("-----"))
            .collect::<Vec<_>>()
            .join("");
        let blob = base64_decode(&body);
        let magic = b"openssh-key-v1\0";
        if blob.len() > magic.len() + 4 && blob.starts_with(magic) {
            let p = magic.len();
            let n = u32::from_be_bytes([blob[p], blob[p + 1], blob[p + 2], blob[p + 3]]) as usize;
            if let Some(cipher) = blob.get(p + 4..p + 4 + n) {
                return cipher != b"none";
            }
        }
        return false;
    }
    // Old PEM: "Proc-Type: 4,ENCRYPTED" in the headers before the base64 body.
    text.lines()
        .take(5)
        .any(|l| l.trim_start().to_ascii_lowercase().starts_with("proc-type:") && l.contains("ENCRYPTED"))
}

#[cfg(unix)]
fn create_askpass_script(secret: &str) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "navicraft_askpass_{}_{}.sh",
        std::process::id(),
        nanos
    ));

    let escaped = secret.replace('\'', "'\"'\"'");
    let body = format!("#!/bin/sh\nprintf '%s\\n' '{}'\n", escaped);
    // Create the file with owner-only permissions from the start (no window where it is world-readable).
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&path)
        .map_err(|e| tf!("No se pudo crear script askpass: {}", e))?;
    f.write_all(body.as_bytes())
        .map_err(|e| tf!("No se pudo escribir script askpass: {}", e))?;
    drop(f);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
        .map_err(|e| tf!("No se pudo asignar permisos a askpass: {}", e))?;
    Ok(path)
}

/// Windows: same helper as a .cmd file in the user's temp folder.
#[cfg(not(unix))]
fn create_askpass_script(secret: &str) -> Result<PathBuf, String> {
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = std::env::temp_dir().join(format!(
        "navicraft_askpass_{}_{}.cmd",
        std::process::id(),
        nanos
    ));
    let escaped: String = secret
        .chars()
        .flat_map(|c| match c {
            '^' | '&' | '|' | '<' | '>' | '(' | ')' => vec!['^', c],
            '%' => vec!['%', '%'],
            _ => vec![c],
        })
        .collect();
    let body = format!("@echo off\r\necho {}\r\n", escaped);
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| tf!("No se pudo crear script askpass: {}", e))?;
    f.write_all(body.as_bytes())
        .map_err(|e| tf!("No se pudo escribir script askpass: {}", e))?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opt_path_is_safe_for_ssh_option_parsing() {
        assert_eq!(
            ssh_opt_path(Path::new(r"C:\Users\Ana María\.ssh\known_hosts")),
            "\"C:/Users/Ana María/.ssh/known_hosts\""
        );
        assert_eq!(ssh_opt_path(Path::new("/home/a/.ssh/known_hosts")), "/home/a/.ssh/known_hosts");
    }

    fn encode_b64(data: &[u8]) -> String {
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for ch in data.chunks(3) {
            let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                if i <= ch.len() {
                    s.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    }

    #[test]
    fn detects_encrypted_private_keys() {
        let dir = std::env::temp_dir().join(format!("navicraft_key_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, text: &str| {
            let p = dir.join(name);
            fs::write(&p, text).unwrap();
            p
        };
        // Old PEM, encrypted and not.
        let enc = write(
            "pem_enc",
            "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,00\n\nAAAA\n-----END RSA PRIVATE KEY-----\n",
        );
        let plain = write("pem_plain", "-----BEGIN RSA PRIVATE KEY-----\nMIIEow\n-----END RSA PRIVATE KEY-----\n");
        let pk8 = write("pk8", "-----BEGIN ENCRYPTED PRIVATE KEY-----\nMIIF\n-----END ENCRYPTED PRIVATE KEY-----\n");
        assert!(private_key_is_encrypted(&enc));
        assert!(!private_key_is_encrypted(&plain));
        assert!(private_key_is_encrypted(&pk8));
        // New OpenSSH format: the cipher name decides.
        for (cipher, expected) in [("aes256-ctr", true), ("none", false)] {
            let mut blob = b"openssh-key-v1\0".to_vec();
            blob.extend((cipher.len() as u32).to_be_bytes());
            blob.extend(cipher.as_bytes());
            blob.extend([0u8; 16]);
            let text = format!("-----BEGIN OPENSSH PRIVATE KEY-----\n{}\n-----END OPENSSH PRIVATE KEY-----\n", encode_b64(&blob));
            let p = write(&format!("osh_{cipher}"), &text);
            assert_eq!(private_key_is_encrypted(&p), expected, "{cipher}");
        }
        assert!(!private_key_is_encrypted(&dir.join("missing")));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_adds_missing_newline_and_plain_lookup_finds_it() {
        let dir = std::env::temp_dir().join(format!("navicraft_kh_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let kh = dir.join("known_hosts");
        fs::write(&kh, "old.example ssh-ed25519 AAAA").unwrap(); // no trailing newline
        append_known_hosts(&kh, &["[db.example]:2222 ssh-rsa BBBB".to_string()]).unwrap();
        let text = fs::read_to_string(&kh).unwrap();
        assert_eq!(text, "old.example ssh-ed25519 AAAA\n[db.example]:2222 ssh-rsa BBBB\n");
        assert_eq!(plain_known_host_key(&kh, "[db.example]:2222").as_deref(), Some("ssh-rsa"));
        assert_eq!(plain_known_host_key(&kh, "OLD.example").as_deref(), Some("ssh-ed25519"));
        assert_eq!(plain_known_host_key(&kh, "db.example"), None);
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod detect_tests {
    #[test]
    fn finds_system_ssh_when_installed() {
        // On the build machines ssh is installed; the path must point at a file.
        if let Some(p) = super::system_ssh_path() {
            assert!(p.is_file());
        }
    }
}
