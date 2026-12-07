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
//!
//! Keep the ports in sync with `user/init/src/m8n.rs`.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, UdpSocket};
use std::thread;

pub const LINES_PORT: u16 = 47_001;
pub const NAMES_PORT: u16 = 47_053;

/// Start the services; false when they could not start (another test
/// run holds the ports), so Alaya's checks will skip the conversation.
pub fn start() -> bool {
    let lines = TcpListener::bind(("127.0.0.1", LINES_PORT));
    let names = UdpSocket::bind(("127.0.0.1", NAMES_PORT));
    let (Ok(lines), Ok(names)) = (lines, names) else {
        eprintln!(
            "xtask: the test internet could not start (ports {LINES_PORT}, {NAMES_PORT} busy)"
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
    true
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
