// SPDX-License-Identifier: GPL-3.0-only
//! "What this app sends" (milestone 8b, step 4e; decisions 173 and 184):
//! a trial run with a fake internet, and a look at the program's file.
//!
//! In a trial, a Linux program's sockets never reach Alaya's network.
//! They reach this fake internet instead, inside the Linux world: every
//! name it looks up gets a made-up address (198.18.0.0/15, a range kept
//! for tests), every connection "succeeds" at once, everything sent is
//! counted and nothing is answered (a connection ends as soon as the
//! program waits for a reply). The first bytes of a connection are read
//! for the name a secure connection (TLS) asks for, so the summary can say
//! "a secure connection to api.example.com" even for a program that was
//! given an address. Nothing leaves the machine.
//!
//! The look at the file finds web addresses written in it (`https://...`),
//! which the summary lists as guesses when the trial did not see them.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use alaya_programs::net as n;

/// Fake sockets carry this bit, so calls on them never reach the network.
pub const FAKE: u64 = 1 << 40;
/// The fake names server.
pub const NAMES: (u32, u16) = (0xc613_ff35, 53);
/// The address the program has in a trial.
const ME: u32 = 0x0a00_020f;
/// Made-up addresses: 198.18.0.1 on.
const MADE_UP: u32 = 0xc612_0001;

/// One place a program sent to.
struct Place {
    ip: u32,
    port: u16,
    stream: bool,
    sent: u64,
    /// The name a secure connection asked for.
    tls: Option<String>,
}

#[derive(Default)]
pub struct Report {
    places: Vec<Place>,
    looked_up: Vec<String>,
    /// Web addresses written in the program's file.
    guesses: Vec<String>,
}

struct Sock {
    job: usize,
    stream: bool,
    peer: (u32, u16),
    sent: u64,
    /// Names answers waiting: (answer, from).
    inbox: Vec<Vec<u8>>,
}

#[derive(Default)]
pub struct Fake {
    socks: BTreeMap<u64, Sock>,
    next: u64,
    /// Made-up addresses, by name, and their names.
    names: Vec<String>,
    reports: BTreeMap<usize, Report>,
}

fn xfer() -> &'static mut [u8] {
    // SAFETY: the same transfer pages the real network uses; the world
    // handles one request at a time.
    unsafe { core::slice::from_raw_parts_mut(n::CLIENT_XFER as *mut u8, n::XFER_BYTES) }
}

impl Fake {
    /// A trial of job `j` starts, for the program file `image`.
    pub fn begin(&mut self, j: usize, image: &[u8]) {
        self.reports.insert(
            j,
            Report {
                guesses: web_addresses(image),
                ..Report::default()
            },
        );
    }

    /// The network call `label` with words `w`, in job `job`'s trial (for
    /// a new socket) or on a fake socket.
    pub fn ask(&mut self, job: Option<usize>, label: u64, w: &[u64]) -> (u64, [u64; 6]) {
        let word = |i: usize| w.get(i).copied().unwrap_or(0);
        match label {
            // As the network answers: the state is the label.
            n::INFO => (
                n::UP,
                [
                    u64::from(ME),
                    24,
                    u64::from(ME & !0xff | 2),
                    u64::from(NAMES.0) | u64::from(NAMES.1) << 32,
                    0,
                    0,
                ],
            ),
            n::OPEN => {
                let Some(job) = job else {
                    return (n::BAD, [0; 6]);
                };
                let stream = match word(0) {
                    n::TCP => true,
                    n::UDP => false,
                    _ => return (n::BAD, [0; 6]),
                };
                self.next += 1;
                let id = FAKE | self.next;
                let peer = (word(1) as u32, word(2) as u16);
                self.socks.insert(
                    id,
                    Sock {
                        job,
                        stream,
                        peer,
                        sent: 0,
                        inbox: Vec::new(),
                    },
                );
                if stream {
                    self.place(job, peer, true);
                }
                (n::OK, [id, 0, 0, 0, 0, 0])
            }
            n::STATUS => {
                let Some(s) = self.socks.get(&word(0)) else {
                    return (n::NO_SOCKET, [0; 6]);
                };
                let port = 40000 + (word(0) & 0xfff);
                if s.stream {
                    // Connected, and the other side has nothing to say.
                    let ports = port | u64::from(s.peer.1) << 16;
                    (n::OK, [n::PEER_DONE, 0, 1 << 16, 0, ports, 0])
                } else {
                    let waiting = s.inbox.first().map_or(0, |a| a.len() as u64);
                    (n::OK, [n::OPEN_STATE, waiting, 1 << 16, 0, port, 0])
                }
            }
            n::SEND => {
                let (id, len) = (word(0), (word(1) as usize).min(n::XFER_BYTES));
                let Some(s) = self.socks.get_mut(&id) else {
                    return (n::NO_SOCKET, [0; 6]);
                };
                let data = &xfer()[..len];
                let (job, stream) = (s.job, s.stream);
                let first = s.sent == 0;
                s.sent += len as u64;
                if stream {
                    let peer = s.peer;
                    let tls = if first { server_name(data) } else { None };
                    let pl = self.place(job, peer, true);
                    pl.sent += len as u64;
                    if pl.tls.is_none() {
                        pl.tls = tls;
                    }
                    return (n::OK, [len as u64, 0, 0, 0, 0, 0]);
                }
                let to = if word(2) != 0 {
                    (word(2) as u32, word(3) as u16)
                } else {
                    s.peer
                };
                if to == NAMES {
                    if let Some((name, answer)) = self.answer(data) {
                        let r = self.reports.entry(job).or_default();
                        if !r.looked_up.contains(&name) {
                            r.looked_up.push(name);
                        }
                        self.socks.get_mut(&id).unwrap().inbox.push(answer);
                    }
                } else {
                    self.place(job, to, false).sent += len as u64;
                }
                (n::OK, [len as u64, 0, 0, 0, 0, 0])
            }
            n::RECV => {
                let Some(s) = self.socks.get_mut(&word(0)) else {
                    return (n::NO_SOCKET, [0; 6]);
                };
                if s.stream || s.inbox.is_empty() {
                    return (n::OK, [0; 6]);
                }
                let a = s.inbox.remove(0);
                let k = a.len().min(word(1) as usize);
                xfer()[..k].copy_from_slice(&a[..k]);
                (
                    n::OK,
                    [k as u64, u64::from(NAMES.0), u64::from(NAMES.1), 0, 0, 0],
                )
            }
            n::COUNTS => match self.socks.get(&word(0)) {
                Some(s) => (n::OK, [s.sent, 0, 0, 0, 0, 0]),
                None => (n::NO_SOCKET, [0; 6]),
            },
            n::CLOSE => {
                self.socks.remove(&word(0));
                (n::OK, [0; 6])
            }
            n::SHUTDOWN => (n::OK, [0; 6]),
            _ => (n::NOT_UP, [0; 6]),
        }
    }

    fn place(&mut self, job: usize, (ip, port): (u32, u16), stream: bool) -> &mut Place {
        let r = self.reports.entry(job).or_default();
        let i = match r
            .places
            .iter()
            .position(|p| (p.ip, p.port, p.stream) == (ip, port, stream))
        {
            Some(i) => i,
            None => {
                r.places.push(Place {
                    ip,
                    port,
                    stream,
                    sent: 0,
                    tls: None,
                });
                r.places.len() - 1
            }
        };
        &mut r.places[i]
    }

    /// Answer a names question: (the name, the answer).
    fn answer(&mut self, q: &[u8]) -> Option<(String, Vec<u8>)> {
        if q.len() < 12 {
            return None;
        }
        let mut at = 12;
        let mut name = String::new();
        loop {
            let l = *q.get(at)? as usize;
            at += 1;
            if l == 0 {
                break;
            }
            if l > 63 {
                return None;
            }
            if !name.is_empty() {
                name.push('.');
            }
            name.push_str(core::str::from_utf8(q.get(at..at + l)?).ok()?);
            at += l;
        }
        let qtype = u16::from_be_bytes([*q.get(at)?, *q.get(at + 1)?]);
        let end = at + 4;
        if end > q.len() {
            return None;
        }
        let name = name.to_ascii_lowercase();
        let i = match self.names.iter().position(|x| *x == name) {
            Some(i) => i,
            None => {
                self.names.push(name.clone());
                self.names.len() - 1
            }
        };
        let mut a = Vec::from(&q[..end]);
        a[2] = 0x81;
        a[3] = 0x80;
        let one = qtype == 1;
        a[4..12].copy_from_slice(&[0, 1, 0, u8::from(one), 0, 0, 0, 0]);
        if one {
            a.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
            a.extend_from_slice(&made_up(i).to_be_bytes());
        }
        Some((name, a))
    }

    /// Job `j`'s trial ended: its summary in plain words (one line each),
    /// how many places it sent to, and how many guesses were left over.
    pub fn end(&mut self, j: usize) -> (String, u64, u64) {
        self.socks.retain(|_, s| s.job != j);
        let r = self.reports.remove(&j).unwrap_or_default();
        let mut t = String::new();
        let shown = |ip: u32| match self.name_of(ip) {
            Some(name) => String::from(name),
            None => {
                let b = ip.to_be_bytes();
                format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
            }
        };
        let mut seen = Vec::new();
        for p in &r.places {
            let to = shown(p.ip);
            seen.push(to.clone());
            if p.stream {
                let secure = match &p.tls {
                    Some(s) => {
                        seen.push(s.clone());
                        format!("; a secure connection to {s}")
                    }
                    None => String::new(),
                };
                t.push_str(&format!(
                    "connects to {to} port {} (TCP{secure}): sends {} bytes\n",
                    p.port, p.sent
                ));
            } else {
                t.push_str(&format!(
                    "sends to {to} port {} (UDP): {} bytes\n",
                    p.port, p.sent
                ));
            }
        }
        for name in &r.looked_up {
            t.push_str(&format!("looks up {name}\n"));
        }
        let mut left = 0;
        for g in &r.guesses {
            if !seen.contains(g) && !r.looked_up.contains(g) {
                t.push_str(&format!(
                    "its file mentions {g} (a guess: not seen in the trial)\n"
                ));
                left += 1;
            }
        }
        if t.is_empty() {
            t.push_str("sends nothing\n");
        }
        (t, r.places.len() as u64, left)
    }

    fn name_of(&self, ip: u32) -> Option<&str> {
        let i = ip.checked_sub(MADE_UP)? as usize;
        self.names.get(i).map(String::as_str)
    }
}

fn made_up(i: usize) -> u32 {
    MADE_UP + i as u32
}

/// The name a TLS ClientHello asks for (its server_name extension).
fn server_name(b: &[u8]) -> Option<String> {
    let at = |i: usize| b.get(i).copied();
    let be16 = |i: usize| Some(usize::from(at(i)?) << 8 | usize::from(at(i + 1)?));
    if at(0)? != 0x16 || at(5)? != 1 {
        return None;
    }
    // Record header 5, handshake header 4, version 2, random 32.
    let mut i = 5 + 4 + 2 + 32;
    i += 1 + usize::from(at(i)?);
    i += 2 + be16(i)?;
    i += 1 + usize::from(at(i)?);
    let end = (i + 2 + be16(i)?).min(b.len());
    i += 2;
    while i + 4 <= end {
        let (kind, len) = (be16(i)?, be16(i + 2)?);
        if kind == 0 {
            // The list's length, the name's kind (0: a host name), its length.
            let l = be16(i + 7)?;
            let name = b.get(i + 9..i + 9 + l)?;
            return core::str::from_utf8(name)
                .ok()
                .map(|s| s.to_ascii_lowercase());
        }
        i += 4 + len;
    }
    None
}

/// Web addresses written in a program's file: the host part of each
/// `http://`, `https://`, `ws://` and `wss://` (at most 32, in order).
pub fn web_addresses(image: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i + 8 < image.len() && out.len() < 32 {
        let rest = &image[i..];
        let skip = [&b"https://"[..], b"http://", b"wss://", b"ws://"]
            .iter()
            .find(|p| rest.starts_with(p))
            .map(|p| p.len());
        let Some(k) = skip else {
            i += 1;
            continue;
        };
        let host: Vec<u8> = rest[k..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == b'.' || **c == b'-')
            .map(u8::to_ascii_lowercase)
            .collect();
        i += k + host.len();
        // A name with a dot and a top part of letters.
        let ok = host.contains(&b'.')
            && host
                .rsplit(|c| *c == b'.')
                .next()
                .is_some_and(|t| t.len() >= 2 && t.iter().all(u8::is_ascii_alphabetic));
        if !ok {
            continue;
        }
        let h = String::from_utf8(host).unwrap_or_default();
        if !out.contains(&h) {
            out.push(h);
        }
    }
    out
}
