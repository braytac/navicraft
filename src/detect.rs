//! "Automático": which database server listens on a port, found out before
//! logging in (no credentials needed), from the way each protocol starts:
//!
//! - MySQL / MariaDB speak first: a greeting with the server version.
//! - PostgreSQL answers an SSLRequest (8 bytes) with a single `S` or `N`.
//! - SQL Server answers a PRELOGIN packet with a PRELOGIN response.
//!
//! Each probe uses its own TCP connection and is closed at once.

use crate::i18n::tr;
use crate::models::ServerKind;
use crate::tf;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Ports tried, in order, when the connection has no port.
pub const STANDARD_PORTS: [u16; 3] = [3306, 5432, 1433];

#[derive(Debug)]
pub enum ProbeError {
    /// Nothing listens there (refused, timeout, unknown host...).
    Unreachable(String),
    /// Something answered, but none of the known servers.
    Unknown,
}

impl ProbeError {
    pub fn message(&self, host: &str, port: u16) -> String {
        match self {
            Self::Unreachable(e) => tf!("No se pudo conectar a {}:{}: {}", host, port, e),
            Self::Unknown => tf!("El servicio en {}:{} no respondió como MySQL, MariaDB, PostgreSQL ni SQL Server. Elige el tipo de servidor manualmente.", host, port),
        }
    }
}

fn addr(host: &str, port: u16, timeout: Duration) -> Result<SocketAddr, ProbeError> {
    first_reachable(host, port, timeout).map_err(ProbeError::Unreachable)
}

/// First address of `host` that accepts a TCP connection. A name can resolve
/// to several addresses (`localhost` → `::1` and `127.0.0.1`) while the server
/// listens on only one of them; some drivers try just the first.
pub fn first_reachable(host: &str, port: u16, timeout: Duration) -> Result<SocketAddr, String> {
    let host = if host.trim().is_empty() { "localhost" } else { host.trim() };
    let addrs: Vec<SocketAddr> = (host, port).to_socket_addrs().map_err(|e| e.to_string())?.collect();
    let mut last = tr("no se pudo resolver el nombre").to_string();
    for a in &addrs {
        match TcpStream::connect_timeout(a, timeout) {
            Ok(_) => return Ok(*a),
            Err(e) => last = e.to_string(),
        }
    }
    Err(last)
}

/// `host` resolves to more than one address (only those need [`first_reachable`]).
pub fn is_multi_address(host: &str, port: u16) -> bool {
    host.parse::<std::net::IpAddr>().is_err()
        && (host, port).to_socket_addrs().map(|it| it.count() > 1).unwrap_or(false)
}

fn open(a: &SocketAddr, timeout: Duration) -> Result<TcpStream, ProbeError> {
    let s = TcpStream::connect_timeout(a, timeout).map_err(|e| ProbeError::Unreachable(e.to_string()))?;
    let _ = s.set_nodelay(true);
    let _ = s.set_read_timeout(Some(timeout));
    let _ = s.set_write_timeout(Some(timeout));
    Ok(s)
}

/// Reads what arrives first; empty when the peer closed or stayed silent.
fn read_some(s: &mut TcpStream, buf: &mut [u8]) -> usize {
    match s.read(buf) {
        Ok(n) => n,
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => 0,
        Err(_) => 0,
    }
}

/// MySQL protocol packet: 3-byte length, sequence 0, then the greeting
/// (protocol 10) or an error packet (0xFF, e.g. "host is not allowed").
fn mysql_kind(b: &[u8]) -> Option<ServerKind> {
    if b.len() < 5 || b[3] != 0 {
        return None;
    }
    let len = u32::from_le_bytes([b[0], b[1], b[2], 0]) as usize;
    if len == 0 || len > 16 * 1024 {
        return None;
    }
    match b[4] {
        0x0a => {
            let end = b[5..].iter().position(|&c| c == 0).map_or(b.len(), |p| p + 5);
            let version = String::from_utf8_lossy(&b[5..end]).to_ascii_lowercase();
            Some(if version.contains("mariadb") { ServerKind::MariaDb } else { ServerKind::MySql })
        }
        0xff => Some(ServerKind::MySql),
        _ => None,
    }
}

/// SSLRequest: length 8, code 80877103.
const PG_SSL_REQUEST: [u8; 8] = [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f];

/// TDS PRELOGIN with the VERSION and ENCRYPTION options.
fn tds_prelogin() -> Vec<u8> {
    // Option tokens (5 + 5 bytes) and terminator: data starts at offset 11.
    let payload: [u8; 18] = [
        0x00, 0x00, 0x0b, 0x00, 0x06, // VERSION at 11, 6 bytes
        0x01, 0x00, 0x11, 0x00, 0x01, // ENCRYPTION at 17, 1 byte
        0xff, // terminator
        0, 0, 0, 0, 0, 0, // version (client: 0)
        0x02, // ENCRYPT_NOT_SUP
    ];
    let len = (8 + payload.len()) as u16;
    let mut p = vec![0x12, 0x01, (len >> 8) as u8, len as u8, 0, 0, 1, 0];
    p.extend_from_slice(&payload);
    p
}

/// Which server listens at host:port.
pub fn probe(host: &str, port: u16, timeout: Duration) -> Result<ServerKind, ProbeError> {
    let a = addr(host, port, timeout)?;
    let mut buf = [0u8; 512];
    // 1) Connect and ask "SSL?" at once: MySQL / MariaDB greet anyway (their
    //    greeting comes first), PostgreSQL answers with one letter.
    let mut s = open(&a, timeout)?;
    let _ = s.write_all(&PG_SSL_REQUEST);
    let n = read_some(&mut s, &mut buf);
    if let Some(k) = mysql_kind(&buf[..n]) {
        return Ok(k);
    }
    if n == 1 && matches!(buf[0], b'S' | b'N') {
        return Ok(ServerKind::Postgres);
    }
    // Very old PostgreSQL may answer the request with an error message ('E').
    if n > 5 && buf[0] == b'E' && String::from_utf8_lossy(&buf[..n]).contains("SFATAL") {
        return Ok(ServerKind::Postgres);
    }
    drop(s);
    // 2) SQL Server: PRELOGIN on a new connection; the answer is a packet of type 4.
    let mut s = open(&a, timeout)?;
    if s.write_all(&tds_prelogin()).is_ok() {
        let n = read_some(&mut s, &mut buf);
        if n >= 8 && buf[0] == 0x04 && buf[1] & 0x01 == 0x01 {
            return Ok(ServerKind::SqlServer);
        }
    }
    Err(ProbeError::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mysql_greetings() {
        let mut g = vec![0x4a, 0, 0, 0, 0x0a];
        g.extend_from_slice(b"10.11.6-MariaDB-0+deb12u1\0rest");
        assert_eq!(mysql_kind(&g), Some(ServerKind::MariaDb));
        let mut g = vec![0x4a, 0, 0, 0, 0x0a];
        g.extend_from_slice(b"8.0.36\0rest");
        assert_eq!(mysql_kind(&g), Some(ServerKind::MySql));
        assert_eq!(mysql_kind(&[0x20, 0, 0, 0, 0xff, 0x6a, 0x04]), Some(ServerKind::MySql));
        assert_eq!(mysql_kind(b"N"), None);
        assert_eq!(mysql_kind(&[0x04, 0x01, 0x00, 0x25, 0, 0, 1, 0]), None);
    }

    #[test]
    fn prelogin_layout() {
        let p = tds_prelogin();
        assert_eq!(p.len(), 26);
        assert_eq!(u16::from_be_bytes([p[2], p[3]]) as usize, p.len());
        assert_eq!(p[8 + 11 + 6], 0x02);
    }

    /// `NAVICRAFT_TEST_PROBE=host:port[,host:port...] cargo test probe_live -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn probe_live() {
        let Ok(list) = std::env::var("NAVICRAFT_TEST_PROBE") else { return };
        for hp in list.split(',') {
            let (h, p) = hp.rsplit_once(':').unwrap();
            let t = std::time::Instant::now();
            println!("{hp}: {:?} ({} ms)", probe(h, p.parse().unwrap(), Duration::from_secs(3)), t.elapsed().as_millis());
        }
    }
}

#[cfg(test)]
mod live_auto {
    use crate::db;
    use crate::models::{ConnectionConfig, DbEngine};

    /// "Automático" end to end: `NAVICRAFT_TEST_AUTO=1 cargo test auto_live -- --ignored --nocapture`
    /// (needs the test containers: PostgreSQL on 54330, SQL Server on 14330).
    #[test]
    #[ignore]
    fn auto_live() {
        if std::env::var("NAVICRAFT_TEST_AUTO").is_err() {
            return;
        }
        let cases: [(&str, u16, &str, &str, &str); 5] = [
            ("PostgreSQL", 54330, "postgres", "Navi_Test_2026", ""),
            ("SQL Server", 14330, "sa", "Navi_Test_2026!", ""),
            ("sin puerto (3306 local)", 0, "root", "", ""),
            ("SSH en 22", 22, "x", "", ""),
            ("puerto cerrado", 5432, "x", "", ""),
        ];
        for (name, port, user, pass, initial) in cases {
            let cfg = ConnectionConfig {
                engine: DbEngine::Auto,
                host: "127.0.0.1".into(),
                port,
                username: user.into(),
                password: pass.into(),
                initial_db: initial.into(),
                ..ConnectionConfig::default()
            };
            match db::test_connection(&cfg) {
                Ok(ok) => println!("{name}: OK detected={:?} · {}", ok.detected, ok.msg),
                Err(f) => println!("{name}: ERR · {}", f.msg),
            }
            if port == 54330 || port == 14330 {
                match db::connect_and_list_databases(&cfg) {
                    Ok((c, dbs)) => println!("   open: detected={:?} dialect={:?} dbs={dbs:?}", c.detected, c.pool.dialect()),
                    Err(e) => println!("   open ERR: {e}"),
                }
            }
        }
    }
}
