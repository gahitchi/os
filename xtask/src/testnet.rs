// SPDX-License-Identifier: GPL-3.0-only
//! The test internet (milestone 8b, step 4): two small services on this
//! machine's own loopback that Alaya's network checks talk to. QEMU's
//! user network shows this machine's loopback to Alaya as 10.0.2.2, so
//! nothing leaves the test machine.
//!
//! - Lines (TCP 47001): answers every line with `alaya-host: ` and the
//!   line, until the other side finishes.
//! - Names (UDP 47053): a names server (DNS) that knows `alaya.test`
//!   (10.0.2.2) and says no to every other name.
//! - Time (UDP 47123): a time server (SNTP) with this machine's clock.
//! - Releases (HTTPS 47443, milestone 8b step 5d): a publisher laid out
//!   like Claude Code's (`stable`, `<version>/manifest.json`,
//!   `<version>/<platform>/claude`) under `/releases`, serving this
//!   architecture's Linux test program `hello`; the same with a wrong
//!   fingerprint under `/broken`. The program itself is sent through a
//!   redirect, as real download servers often do. Alaya's own TLS 1.3
//!   (`alaya-tls`) with the test certificate of `tls/testdata`.
//!
//! Keep the ports in sync with `user/init/src/m8n.rs`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

pub const LINES_PORT: u16 = 47_001;
pub const NAMES_PORT: u16 = 47_053;
pub const TIME_PORT: u16 = 47_123;
pub const RELEASES_PORT: u16 = 47_443;
/// The version the test publisher calls stable.
const VERSION: &str = "1.0.0";

/// Start the services; false when they could not start (another test
/// run holds the ports), so Alaya's checks will skip the conversation.
/// `program` is what the releases service publishes. With `real_names`,
/// the names server answers names other than `alaya.test` with this
/// machine's own lookup (for the run with Claude Code).
pub fn start(program: Vec<u8>, real_names: bool) -> bool {
    let lines = TcpListener::bind(("127.0.0.1", LINES_PORT));
    let names = UdpSocket::bind(("127.0.0.1", NAMES_PORT));
    let time = UdpSocket::bind(("127.0.0.1", TIME_PORT));
    let releases = TcpListener::bind(("127.0.0.1", RELEASES_PORT));
    let (Ok(lines), Ok(names), Ok(time), Ok(releases)) = (lines, names, time, releases) else {
        eprintln!(
            "xtask: the test internet could not start (ports {LINES_PORT}, {NAMES_PORT}, {TIME_PORT}, {RELEASES_PORT} busy)"
        );
        return false;
    };
    // With Claude Code: the stand-in for Anthropic's service its
    // scripted session talks to (step 5h).
    if real_names {
        crate::model::start();
    }
    let program = std::sync::Arc::new(program);
    thread::spawn(move || {
        for conn in releases.incoming().map_while(Result::ok) {
            let program = program.clone();
            thread::spawn(move || {
                if let Err(e) = serve_release(conn, &program) {
                    eprintln!("xtask: test releases: {e:?}");
                }
            });
        }
    });
    thread::spawn(move || {
        for conn in lines.incoming().map_while(Result::ok) {
            thread::spawn(move || {
                let mut out = match conn.try_clone() {
                    Ok(c) => c,
                    Err(_) => return,
                };
                for line in BufReader::new(conn).lines().map_while(Result::ok) {
                    if writeln!(out, "alaya-host: {line}").is_err() {
                        break;
                    }
                }
            });
        }
    });
    thread::spawn(move || {
        let mut b = [0u8; 512];
        while let Ok((len, from)) = names.recv_from(&mut b) {
            if let Some(answer) = answer(&b[..len], real_names) {
                let _ = names.send_to(&answer, from);
            }
        }
    });
    thread::spawn(move || {
        let mut b = [0u8; 128];
        while let Ok((len, from)) = time.recv_from(&mut b) {
            if len >= 48 {
                let _ = time.send_to(&time_answer(), from);
            }
        }
    });
    true
}

/// A time server's answer: version 4, a server, stratum 2, this
/// machine's clock in the transmit time.
fn time_answer() -> [u8; 48] {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() + 2_208_988_800;
    let frac = (u64::from(now.subsec_nanos()) << 32) / 1_000_000_000;
    let mut a = [0u8; 48];
    a[0] = 0x24;
    a[1] = 2;
    for at in [32, 40] {
        a[at..at + 4].copy_from_slice(&(secs as u32).to_be_bytes());
        a[at + 4..at + 8].copy_from_slice(&(frac as u32).to_be_bytes());
    }
    a
}

/// The answer to one names question.
fn answer(q: &[u8], real_names: bool) -> Option<Vec<u8>> {
    if q.len() < 17 || q[2] & 0x80 != 0 {
        return None;
    }
    // The name, as dotted text, and where the question ends.
    let mut at = 12;
    let mut name = String::new();
    while *q.get(at)? != 0 {
        let len = usize::from(q[at]);
        let part = q.get(at + 1..at + 1 + len)?;
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&String::from_utf8_lossy(part).to_ascii_lowercase());
        at += 1 + len;
    }
    let end = at + 5;
    let qtype = u16::from_be_bytes([*q.get(at + 1)?, *q.get(at + 2)?]);
    let mut a = Vec::from(q.get(..end)?);
    a[2] = 0x84 | (q[2] & 1); // an answer, with authority; recursion as asked
    a[3] = 0x80;
    a[6..12].fill(0);
    let real = || {
        use std::net::ToSocketAddrs;
        (name.as_str(), 443)
            .to_socket_addrs()
            .ok()?
            .find_map(|s| match s.ip() {
                std::net::IpAddr::V4(v4) => Some(v4.octets()),
                _ => None,
            })
    };
    if name == "alaya.test" {
        if qtype == 1 {
            a[7] = 1;
            a.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 0, 2, 2]);
        }
    } else if let Some(ip) = real_names.then(real).flatten() {
        if qtype == 1 {
            a[7] = 1;
            a.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
            a.extend_from_slice(&ip);
        }
    } else {
        a[3] |= 3; // no such name
    }
    Some(a)
}

/// TCP for `alaya-tls`.
struct Tcp(TcpStream);

impl alaya_tls::Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), alaya_tls::Error> {
        self.0.write_all(data).map_err(|_| alaya_tls::Error::Io)
    }
    fn recv(&mut self, out: &mut [u8]) -> Result<usize, alaya_tls::Error> {
        self.0.read(out).map_err(|_| alaya_tls::Error::Io)
    }
}

fn hex(s: &str) -> Vec<u8> {
    let s: Vec<u8> = s.bytes().filter(u8::is_ascii_hexdigit).collect();
    s.chunks(2)
        .map(|p| u8::from_str_radix(std::str::from_utf8(p).unwrap(), 16).unwrap())
        .collect()
}

/// One HTTPS connection to the test publisher: requests until the other
/// side closes.
fn serve_release(conn: TcpStream, program: &[u8]) -> Result<(), alaya_tls::Error> {
    const LEAF: &[u8] = include_bytes!("../../tls/testdata/test-leaf.der");
    let n = hex(include_str!("../../tls/testdata/test-leaf-n.hex"));
    let d = hex(include_str!("../../tls/testdata/test-leaf-d.hex"));
    let _ = conn.set_read_timeout(Some(std::time::Duration::from_secs(120)));
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
        | 1;
    let mut random = move |b: &mut [u8]| {
        for v in b.iter_mut() {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            *v = seed as u8;
        }
    };
    let mut c = alaya_tls::tls13::accept(Tcp(conn), &[LEAF], &n, &d, &mut random)
        .inspect_err(|e| eprintln!("xtask: test releases: handshake failed: {e:?}"))?;
    let fingerprint: String = alaya_crypto::sha256(program)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mut wrong = fingerprint.clone().into_bytes();
    wrong[0] = if wrong[0] == b'0' { b'1' } else { b'0' };
    let wrong = String::from_utf8(wrong).unwrap();
    let mut req = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        let Some(end) = req.windows(4).position(|w| w == b"\r\n\r\n") else {
            let k = c.read(&mut buf)?;
            if k == 0 {
                return Ok(());
            }
            req.extend_from_slice(&buf[..k]);
            continue;
        };
        let head = String::from_utf8_lossy(&req[..end]).into_owned();
        req.drain(..end + 4);
        let path = head
            .strip_prefix("GET ")
            .and_then(|r| r.split(' ').next())
            .unwrap_or("")
            .to_string();
        let manifest = |sum: &str| {
            format!(
                "{{\n  \"version\": \"{VERSION}\",\n  \"platforms\": {{\n    \"linux-x64-musl\": {{ \"checksum\": \"{sum}\", \"size\": {len} }},\n    \"linux-arm64-musl\": {{ \"checksum\": \"{sum}\", \"size\": {len} }}\n  }}\n}}\n",
                len = program.len()
            )
        };
        let mut answer = |status: &str, extra: &str, body: &[u8]| {
            c.write(
                format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra}\r\n",
                    body.len()
                )
                .as_bytes(),
            )?;
            for piece in body.chunks(16_000) {
                c.write(piece)?;
            }
            Ok::<(), alaya_tls::Error>(())
        };
        eprintln!("xtask: test releases: GET {path}");
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match parts.as_slice() {
            [_, "stable"] => answer("200 OK", "", format!("{VERSION}\n").as_bytes())?,
            ["releases", v, "manifest.json"] if *v == VERSION => {
                answer("200 OK", "", manifest(&fingerprint).as_bytes())?
            }
            ["broken", v, "manifest.json"] if *v == VERSION => {
                answer("200 OK", "", manifest(&wrong).as_bytes())?
            }
            [_, v, _, "claude"] if *v == VERSION => answer(
                "302 Found",
                "Location: https://alaya.test:47443/files/program\r\n",
                b"moved",
            )?,
            ["files", "program"] => answer("200 OK", "", program)?,
            _ => answer("404 Not Found", "", b"not here\n")?,
        }
    }
}
