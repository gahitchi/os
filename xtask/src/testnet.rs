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
//!
//! Keep the ports in sync with `user/init/src/m8n.rs`.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, UdpSocket};
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

pub const LINES_PORT: u16 = 47_001;
pub const NAMES_PORT: u16 = 47_053;
pub const TIME_PORT: u16 = 47_123;

/// Start the services; false when they could not start (another test
/// run holds the ports), so Alaya's checks will skip the conversation.
pub fn start() -> bool {
    let lines = TcpListener::bind(("127.0.0.1", LINES_PORT));
    let names = UdpSocket::bind(("127.0.0.1", NAMES_PORT));
    let time = UdpSocket::bind(("127.0.0.1", TIME_PORT));
    let (Ok(lines), Ok(names), Ok(time)) = (lines, names, time) else {
        eprintln!(
            "xtask: the test internet could not start (ports {LINES_PORT}, {NAMES_PORT}, {TIME_PORT} busy)"
        );
        return false;
    };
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
            if let Some(answer) = answer(&b[..len]) {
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
fn answer(q: &[u8]) -> Option<Vec<u8>> {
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
    if name == "alaya.test" {
        if qtype == 1 {
            a[7] = 1;
            a.extend_from_slice(&[0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 0, 2, 2]);
        }
    } else {
        a[3] |= 3; // no such name
    }
    Some(a)
}
