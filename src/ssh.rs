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
    let output = Command::new("ssh")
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

    let query_target = if port == 22 {
        resolved_host.clone()
    } else {
        format!("[{resolved_host}]:{port}")
    };

    let output = Command::new("ssh-keygen")
        .arg("-F")
        .arg(&query_target)
        .arg("-f")
        .arg(&kh)
        .output();

    match output {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if out.status.success() && !stdout.trim().is_empty() {
                let first = stdout
                    .lines()
                    .find(|l| !l.starts_with('#') && !l.trim().is_empty())
                    .unwrap_or("Host verificado en ~/.ssh/known_hosts");
                let summary = first.split_whitespace().nth(1).unwrap_or("clave");
                KnownHostStatus::Trusted(format!("Confiado ({summary})"))
            } else {
                KnownHostStatus::NotTrusted
            }
        }
        Err(e) => KnownHostStatus::Error(format!("No se pudo ejecutar ssh-keygen: {e}")),
    }
}

pub fn trust_host_key(host: &str, port: u16) -> Result<String, String> {
    let (_, host_only) = split_user_host(host);
    if host_only.is_empty() {
        return Err("Debes indicar un Host SSH primero.".to_string());
    }
    let resolved_host = resolve_ssh_host(host_only)
        .map(|r| r.hostname)
        .unwrap_or_else(|| host_only.to_string());

    let dir = ssh_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("No se pudo crear ~/.ssh: {e}"))?;

    let output = Command::new("ssh-keyscan")
        .arg("-T")
        .arg("5")
        .arg("-p")
        .arg(port.to_string())
        .arg(&resolved_host)
        .output()
        .map_err(|e| format!("No se pudo ejecutar ssh-keyscan: {e}"))?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Error escaneando clave del host: {}", err.trim()));
    }
    let scanned = String::from_utf8_lossy(&output.stdout);
    let key_lines: Vec<&str> = scanned
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .collect();
    if key_lines.is_empty() {
        return Err("El servidor SSH no devolvió ninguna clave pública.".to_string());
    }

    let kh = known_hosts_path();
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&kh)
        .map_err(|e| format!("No se pudo escribir ~/.ssh/known_hosts: {e}"))?;
    for line in &key_lines {
        writeln!(file, "{line}")
            .map_err(|e| format!("Error guardando ~/.ssh/known_hosts: {e}"))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&kh, fs::Permissions::from_mode(0o644));
    }
    Ok(format!(
        "Se agregaron {} clave(s) de {resolved_host} a ~/.ssh/known_hosts.",
        key_lines.len()
    ))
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
            .map_err(|e| format!("No se pudo asignar puerto local para túnel SSH: {e}"))?;
        let local_port = listener
            .local_addr()
            .map_err(|e| format!("Error leyendo puerto local: {e}"))?
            .port();
        drop(listener);

        let (inline_user, ssh_host) = split_user_host(&ssh_cfg.host);
        if ssh_host.is_empty() {
            return Err("El Host SSH está vacío.".to_string());
        }

        let mut cmd = Command::new("ssh");
        cmd.arg("-N")
            .arg("-L")
            .arg(format!("127.0.0.1:{local_port}:{target_db_host}:{target_db_port}"))
            .arg("-o")
            .arg("ExitOnForwardFailure=yes")
            .arg("-o")
            .arg("ServerAliveInterval=30")
            .arg("-o")
            .arg(format!("ConnectTimeout={}", timeout_secs.max(3)));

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
                    .arg(format!("UserKnownHostsFile={}", kh.display()));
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
                }
            }
            SshAuthMethod::PasswordAndPublicKey => {
                cmd.arg("-o").arg("PubkeyAuthentication=yes");
                cmd.arg("-o").arg("PasswordAuthentication=yes");
                let key_path = normalize_private_key_path(&ssh_cfg.private_key_path);
                if !key_path.is_empty() {
                    cmd.arg("-i").arg(&key_path);
                }
            }
        }

        let mut askpass_script: Option<PathBuf> = None;
        let secret = ssh_cfg.passphrase.trim_end_matches('\n');
        let has_system_askpass = std::env::var_os("SSH_ASKPASS")
            .map(|v| !v.is_empty())
            .unwrap_or(false);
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

        cmd.arg(ssh_host)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("No se pudo iniciar /usr/bin/ssh: {e}"))?;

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
                    format!("El túnel SSH finalizó con código {status}")
                } else {
                    format!("Error en túnel SSH: {detail}")
                });
            }

            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(script) = askpass_script.take() {
                    let _ = fs::remove_file(script);
                }
                return Err("Tiempo de espera agotado al abrir el túnel SSH.".to_string());
            }

            std::thread::sleep(Duration::from_millis(80));
        }
    }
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
    let body = format!("#!/bin/sh\nprintf '%s\\n' '{escaped}'\n");
    // Create the file with owner-only permissions from the start (no window where it is world-readable).
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&path)
        .map_err(|e| format!("No se pudo crear script askpass: {e}"))?;
    f.write_all(body.as_bytes())
        .map_err(|e| format!("No se pudo escribir script askpass: {e}"))?;
    drop(f);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
        .map_err(|e| format!("No se pudo asignar permisos a askpass: {e}"))?;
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
    let body = format!("@echo off\r\necho {escaped}\r\n");
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("No se pudo crear script askpass: {e}"))?;
    f.write_all(body.as_bytes())
        .map_err(|e| format!("No se pudo escribir script askpass: {e}"))?;
    Ok(path)
}
