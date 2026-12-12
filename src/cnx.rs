//! Import / export of connections as `.ncx` XML files (`<Connections Ver="1.5">`).

use crate::models::{ConnectionConfig, DbEngine, ServerKind, SshAuthMethod, SslMode};
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, BlockEncrypt, KeyInit};
use aes::Aes128;

const KEY: &[u8; 16] = b"libcckeylibcckey";
const IV: &[u8; 16] = b"libcciv libcciv ";

/// AES-128-CBC + PKCS#7, upper-case hex (format used by the password fields).
pub fn encrypt_password(plain: &str) -> String {
    if plain.is_empty() {
        return String::new();
    }
    let cipher = Aes128::new(GenericArray::from_slice(KEY));
    let mut data = plain.as_bytes().to_vec();
    let pad = 16 - data.len() % 16;
    data.extend(std::iter::repeat(pad as u8).take(pad));
    let mut prev = *IV;
    let mut out = String::with_capacity(data.len() * 2);
    for chunk in data.chunks(16) {
        let mut block = [0u8; 16];
        for i in 0..16 {
            block[i] = chunk[i] ^ prev[i];
        }
        let mut ga = GenericArray::from(block);
        cipher.encrypt_block(&mut ga);
        prev.copy_from_slice(&ga);
        for b in ga.iter() {
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

/// Returns None when the text is not a valid encrypted password.
pub fn decrypt_password(hex: &str) -> Option<String> {
    let hex = hex.trim();
    if hex.is_empty() {
        return Some(String::new());
    }
    if hex.len() % 32 != 0 {
        return None;
    }
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    let cipher = Aes128::new(GenericArray::from_slice(KEY));
    let mut prev = *IV;
    let mut out = Vec::with_capacity(bytes.len());
    for chunk in bytes.chunks(16) {
        let mut ga = GenericArray::clone_from_slice(chunk);
        cipher.decrypt_block(&mut ga);
        for i in 0..16 {
            out.push(ga[i] ^ prev[i]);
        }
        prev.copy_from_slice(chunk);
    }
    let pad = *out.last()? as usize;
    if pad == 0 || pad > 16 || pad > out.len() || !out[out.len() - pad..].iter().all(|&b| b as usize == pad) {
        return None;
    }
    out.truncate(out.len() - pad);
    String::from_utf8(out).ok()
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            '\n' => o.push_str("&#10;"),
            '\r' => o.push_str("&#13;"),
            '\t' => o.push_str("&#9;"),
            _ => o.push(c),
        }
    }
    o
}

fn unesc(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let Some(end) = rest.find(';') else { break };
        let ent = &rest[1..end];
        let rep = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match rep {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn b(v: bool) -> &'static str {
    if v {
        "true"
    } else {
        "false"
    }
}

/// Builds the XML text of a `.ncx` file.
/// Without `with_passwords` every password / passphrase field is left empty.
pub fn export(conns: &[ConnectionConfig], with_passwords: bool) -> String {
    let home = dirs::home_dir().unwrap_or_else(|| std::path::PathBuf::from("~"));
    let mut x = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Connections Ver=\"1.5\">\n");
    for c in conns {
        let conn_type = if c.is_postgres() {
            "POSTGRESQL"
        } else if c.server_kind == ServerKind::MariaDb {
            "MARIADB"
        } else {
            "MYSQL"
        };
        let save_pw = with_passwords && c.save_password && !c.password.is_empty();
        let pass = if save_pw { encrypt_password(&c.password) } else { String::new() };
        let settings_path = home
            .join(".config")
            .join("navicraft")
            .join("Settings")
            .join("0")
            .join("0")
            .join(conn_type)
            .join(c.display_name())
            .display()
            .to_string();
        let ssh = &c.ssh;
        let ssh_method = match ssh.auth_method {
            SshAuthMethod::Password => "PASSWORD",
            SshAuthMethod::PublicKey => "PUBLICKEY",
            SshAuthMethod::PasswordAndPublicKey => "PASSWORDANDPUBLICKEY",
        };
        let save_ssh = with_passwords && ssh.save_passphrase && !ssh.passphrase.is_empty();
        let ssh_secret = if save_ssh { encrypt_password(&ssh.passphrase) } else { String::new() };
        let (ssh_pw, ssh_phrase) = match ssh.auth_method {
            SshAuthMethod::Password => (ssh_secret.clone(), String::new()),
            _ => (String::new(), ssh_secret.clone()),
        };
        let charset = if c.charset.eq_ignore_ascii_case("utf8mb4") { String::new() } else { c.charset.clone() };
        let ssl_on = c.ssl_mode == SslMode::Required;
        let attrs: Vec<(&str, String)> = vec![
            ("ConnectionName", c.display_name().to_string()),
            ("ProjectUUID", String::new()),
            ("ConnType", conn_type.into()),
            ("OraConnType", String::new()),
            ("ServiceProvider", "Default".into()),
            ("Host", c.host.clone()),
            ("Port", c.port.to_string()),
            ("Database", c.initial_db.clone()),
            ("OraServiceNameType", String::new()),
            ("TNS", String::new()),
            ("MSSQLAuthenMode", String::new()),
            ("MSSQLAuthenWindowsDomain", String::new()),
            ("DatabaseFileName", String::new()),
            ("UserName", c.username.clone()),
            ("Password", pass),
            ("SavePassword", b(save_pw).into()),
            ("SettingsSavePath", settings_path),
            ("SessionLimit", "0".into()),
            ("ClientCharacterSet", charset),
            ("ClientEncoding", "65001".into()),
            ("Keepalive", "false".into()),
            ("KeepaliveInterval", "240".into()),
            ("Encoding", "65001".into()),
            ("MySQLCharacterSet", "true".into()),
            ("Compression", "false".into()),
            ("AutoConnect", "false".into()),
            ("NamedPipe", "false".into()),
            ("NamedPipeSocket", String::new()),
            ("OraRole", String::new()),
            ("OraOSAuthen", "false".into()),
            ("SQLiteEncrypt", "false".into()),
            ("SQLiteEncryptPassword", String::new()),
            ("SQLiteSaveEncryptPassword", "false".into()),
            ("UseAdvanced", "false".into()),
            ("SSL", b(ssl_on).into()),
            ("SSL_Authen", "false".into()),
            ("SSL_PGSSLMode", "REQUIRE".into()),
            ("SSL_ClientKey", String::new()),
            ("SSL_ClientCert", String::new()),
            ("SSL_CACert", c.ssl_ca_path.clone()),
            ("SSL_Clpher", String::new()),
            ("SSL_PGSSLCRL", String::new()),
            ("SSL_WeakCertValidation", "false".into()),
            ("SSL_AllowInvalidHostName", "false".into()),
            ("SSL_PEMClientKeyPassword", String::new()),
            ("SSH", b(ssh.enabled).into()),
            ("SSH_Host", ssh.host.clone()),
            ("SSH_Port", ssh.port.to_string()),
            ("SSH_UserName", ssh.username.clone()),
            ("SSH_AuthenMethod", ssh_method.into()),
            ("SSH_Password", ssh_pw),
            ("SSH_SavePassword", b(save_ssh && ssh.auth_method == SshAuthMethod::Password).into()),
            ("SSH_PrivateKey", ssh.private_key_path.clone()),
            ("SSH_Passphrase", ssh_phrase),
            ("SSH_SavePassphrase", b(save_ssh && ssh.auth_method != SshAuthMethod::Password).into()),
            ("SSH_Compress", b(ssh.use_compression).into()),
            ("HTTP", "false".into()),
            ("HTTP_URL", String::new()),
            ("HTTP_PA", String::new()),
            ("HTTP_PA_UserName", String::new()),
            ("HTTP_PA_Password", String::new()),
            ("HTTP_PA_SavePassword", String::new()),
            ("HTTP_EQ", String::new()),
            ("HTTP_CA", String::new()),
            ("HTTP_CA_ClientKey", String::new()),
            ("HTTP_CA_ClientCert", String::new()),
            ("HTTP_CA_CACert", String::new()),
            ("HTTP_CA_Passphrase", String::new()),
            ("HTTP_Proxy", String::new()),
            ("HTTP_Proxy_Host", String::new()),
            ("HTTP_Proxy_Port", String::new()),
            ("HTTP_Proxy_UserName", String::new()),
            ("HTTP_Proxy_Password", String::new()),
            ("HTTP_Proxy_SavePassword", String::new()),
        ];
        x.push_str("\t<Connection");
        for (k, v) in attrs {
            x.push_str(&format!(" {k}=\"{}\"", esc(&v)));
        }
        x.push_str("/>\n");
    }
    x.push_str("</Connections>\n");
    x
}

/// Attributes of every `<Connection .../>` element.
fn parse_elements(xml: &str) -> Vec<Vec<(String, String)>> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(p) = rest.find("<Connection") {
        rest = &rest[p + "<Connection".len()..];
        // Skip "<Connections".
        if !rest.starts_with(|c: char| c.is_whitespace() || c == '/' || c == '>') {
            continue;
        }
        let mut attrs = Vec::new();
        let mut s = rest;
        loop {
            s = s.trim_start();
            if s.is_empty() || s.starts_with('>') || s.starts_with("/>") {
                break;
            }
            let Some(eq) = s.find('=') else { break };
            let key = s[..eq].trim().to_string();
            s = s[eq + 1..].trim_start();
            let Some(q) = s.chars().next().filter(|c| *c == '"' || *c == '\'') else { break };
            s = &s[1..];
            let Some(end) = s.find(q) else { break };
            attrs.push((key, unesc(&s[..end])));
            s = &s[end + 1..];
        }
        rest = s;
        out.push(attrs);
    }
    out
}

pub struct ImportResult {
    pub conns: Vec<ConnectionConfig>,
    pub skipped: usize,
    pub bad_passwords: usize,
}

pub fn import(xml: &str) -> Result<ImportResult, String> {
    if !xml.contains("<Connections") {
        return Err("El archivo no es un archivo de conexiones .ncx válido.".into());
    }
    let mut res = ImportResult { conns: Vec::new(), skipped: 0, bad_passwords: 0 };
    for attrs in parse_elements(xml) {
        let get = |k: &str| {
            attrs
                .iter()
                .find(|(a, _)| a.eq_ignore_ascii_case(k))
                .map(|(_, v)| v.clone())
                .unwrap_or_default()
        };
        let flag = |k: &str| get(k).eq_ignore_ascii_case("true");
        let conn_type = get("ConnType").to_ascii_uppercase();
        let (engine, kind, def_port) = match conn_type.as_str() {
            "MYSQL" => (DbEngine::MySql, ServerKind::MySql, 3306),
            "MARIADB" => (DbEngine::MySql, ServerKind::MariaDb, 3306),
            "POSTGRESQL" | "POSTGRES" | "PGSQL" => (DbEngine::Postgres, ServerKind::Postgres, 5432),
            _ => {
                res.skipped += 1;
                continue;
            }
        };
        let mut c = ConnectionConfig::default();
        c.name = get("ConnectionName");
        c.engine = engine;
        c.server_kind = kind;
        c.host = get("Host");
        c.port = get("Port").trim().parse().unwrap_or(def_port);
        c.username = get("UserName");
        c.initial_db = get("Database");
        c.save_password = flag("SavePassword");
        match decrypt_password(&get("Password")) {
            Some(p) => c.password = p,
            None => {
                res.bad_passwords += 1;
                c.password.clear();
            }
        }
        let cs = get("ClientCharacterSet");
        if !cs.trim().is_empty() {
            c.charset = cs;
        }
        if flag("SSL") {
            c.ssl_mode = SslMode::Required;
            c.ssl_ca_path = get("SSL_CACert");
        }
        let ssh = &mut c.ssh;
        ssh.enabled = flag("SSH");
        ssh.host = get("SSH_Host");
        ssh.port = get("SSH_Port").trim().parse().unwrap_or(22);
        ssh.username = get("SSH_UserName");
        let method = get("SSH_AuthenMethod").to_ascii_uppercase();
        ssh.auth_method = if method == "PASSWORD" {
            SshAuthMethod::Password
        } else if method.contains("PASSWORD") {
            SshAuthMethod::PasswordAndPublicKey
        } else {
            SshAuthMethod::PublicKey
        };
        ssh.private_key_path = get("SSH_PrivateKey");
        ssh.use_compression = flag("SSH_Compress");
        let (secret_key, save_key) = if ssh.auth_method == SshAuthMethod::Password {
            ("SSH_Password", "SSH_SavePassword")
        } else {
            ("SSH_Passphrase", "SSH_SavePassphrase")
        };
        ssh.save_passphrase = flag(save_key);
        ssh.passphrase = decrypt_password(&get(secret_key)).unwrap_or_default();
        res.conns.push(c);
    }
    Ok(res)
}
