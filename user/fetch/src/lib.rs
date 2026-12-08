// SPDX-License-Identifier: GPL-3.0-only
//! Alaya's own secure downloader (milestone 8b, step 5d): HTTPS over
//! Alaya's network program, with Alaya's own TLS 1.3 (`alaya-tls`), and
//! the installer of a program published the way Claude Code is: a
//! "stable" file naming the newest version, a manifest with each
//! platform's fingerprint (SHA-256) and size, and the program itself,
//! which is checked against both as it arrives.
//!
//! The body of an answer goes to the caller a piece at a time, so a
//! program of hundreds of MB is never held whole.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

use alaya_crypto::Sha256;
use alaya_tls::{Error, Transport, http, tls13};

/// The network as the downloader needs it: sockets of Alaya's network
/// program, however the caller reaches them.
pub trait Sockets {
    /// A TCP connection to `addr`:`port`, once connected (None: refused,
    /// or no answer).
    fn tcp(&mut self, addr: u64, port: u64) -> Option<u64>;
    /// A UDP socket that sends to `addr`:`port`.
    fn udp(&mut self, addr: u64, port: u64) -> Option<u64>;
    /// Send: how many bytes the network took (0: its buffer is full).
    fn send(&mut self, sock: u64, data: &[u8]) -> Option<usize>;
    /// Receive: how many bytes (0: nothing yet).
    fn recv(&mut self, sock: u64, out: &mut [u8]) -> Option<usize>;
    /// The other side finished, and nothing is left to read.
    fn ended(&mut self, sock: u64) -> bool;
    fn close(&mut self, sock: u64);
    /// Nothing yet: wait a little (about 10 ms).
    fn wait(&mut self);
    /// The names server (address, port).
    fn names_server(&mut self) -> Option<(u64, u64)>;
    /// Fresh random bytes.
    fn random(&mut self, out: &mut [u8]);
    /// Seconds since 1970 now (certificates are checked against it).
    fn now(&mut self) -> u64;
    /// A line about how the download goes, for the log.
    fn note(&mut self, _what: core::fmt::Arguments) {}
}

/// Waits of about 10 ms before a quiet connection is given up (60 s).
const PATIENCE: u32 = 6000;

/// One TCP connection.
struct Tcp<'n> {
    net: &'n mut dyn Sockets,
    sock: u64,
}

impl Transport for Tcp<'_> {
    fn send(&mut self, mut data: &[u8]) -> Result<(), Error> {
        let mut quiet = 0;
        while !data.is_empty() {
            let took = self.net.send(self.sock, data).ok_or(Error::Io)?;
            if took == 0 {
                quiet += 1;
                if quiet > PATIENCE {
                    return Err(Error::Io);
                }
                self.net.wait();
            } else {
                quiet = 0;
            }
            data = &data[took..];
        }
        Ok(())
    }

    fn recv(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        let mut quiet = 0;
        loop {
            let k = self.net.recv(self.sock, out).ok_or(Error::Io)?;
            if k > 0 {
                return Ok(k);
            }
            if self.net.ended(self.sock) {
                return Ok(0);
            }
            quiet += 1;
            if quiet > PATIENCE {
                return Err(Error::Io);
            }
            self.net.wait();
        }
    }
}

impl Drop for Tcp<'_> {
    fn drop(&mut self) {
        self.net.close(self.sock);
    }
}

/// An address written as four numbers.
fn dotted(s: &str) -> Option<u64> {
    let mut a = 0u64;
    let mut parts = 0;
    for p in s.split('.') {
        a = (a << 8) | u64::from(p.parse::<u8>().ok()?);
        parts += 1;
    }
    (parts == 4).then_some(a)
}

/// The address of `name` (asked of the names server, type A).
pub fn resolve(net: &mut dyn Sockets, name: &str) -> Option<u64> {
    if let Some(a) = dotted(name) {
        return Some(a);
    }
    let (server, port) = net.names_server()?;
    let s = net.udp(server, port)?;
    let mut id = [0u8; 2];
    net.random(&mut id);
    let mut q = Vec::new();
    q.extend_from_slice(&[id[0], id[1], 1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for part in name.split('.') {
        if part.is_empty() || part.len() > 63 {
            net.close(s);
            return None;
        }
        q.push(part.len() as u8);
        q.extend_from_slice(part.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]);
    let mut answer = None;
    let mut buf = [0u8; 512];
    'tries: for _ in 0..3 {
        if net.send(s, &q).is_none() {
            break;
        }
        for _ in 0..200 {
            match net.recv(s, &mut buf) {
                Some(k) if k > 0 => {
                    answer = parse_answer(&buf[..k], &q);
                    break 'tries;
                }
                Some(_) => net.wait(),
                None => break 'tries,
            }
        }
    }
    net.close(s);
    answer
}

/// The first address in a names answer to question `q`.
fn parse_answer(a: &[u8], q: &[u8]) -> Option<u64> {
    if a.len() < q.len() || a[..2] != q[..2] || a[2] & 0x80 == 0 || a[3] & 15 != 0 {
        return None;
    }
    let count = usize::from(u16::from_be_bytes([a[6], a[7]]));
    let mut at = q.len();
    for _ in 0..count {
        // The name: a pointer, or labels.
        loop {
            let l = *a.get(at)?;
            if l & 0xc0 == 0xc0 {
                at += 2;
                break;
            }
            at += 1 + usize::from(l);
            if l == 0 {
                break;
            }
        }
        let kind = u16::from_be_bytes([*a.get(at)?, *a.get(at + 1)?]);
        let len = usize::from(u16::from_be_bytes([*a.get(at + 8)?, *a.get(at + 9)?]));
        let data = a.get(at + 10..at + 10 + len)?;
        if kind == 1 && len == 4 {
            return Some(u64::from(u32::from_be_bytes(data.try_into().ok()?)));
        }
        at += 10 + len;
    }
    None
}

/// Host, port and path of an `https://` address.
fn parts(url: &str) -> Option<(&str, u64, &str)> {
    let (hostport, path) = http::split_url(url)?;
    Some(match hostport.split_once(':') {
        Some((h, p)) => (h, p.parse().ok()?, path),
        None => (hostport, 443, path),
    })
}

/// Why a download did not happen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Failed {
    /// The name has no address.
    NoAddress,
    /// The server could not be reached.
    NoConnection,
    /// The secure connection or the answer failed.
    Tls(Error),
    /// The server answered with this status.
    Status(u16),
    /// The manifest does not name the platform, or is not readable.
    Manifest,
    /// What arrived is not what the manifest promised.
    WrongSize,
    WrongFingerprint,
}

impl From<Error> for Failed {
    fn from(e: Error) -> Failed {
        Failed::Tls(e)
    }
}

/// GET `url` securely; the body goes to `sink`. Redirects to other
/// `https://` addresses are followed (five at most).
pub fn get(
    net: &mut dyn Sockets,
    url: &str,
    roots: &[&[u8]],
    sink: &mut dyn FnMut(&[u8]) -> Result<(), Error>,
) -> Result<http::Answer, Failed> {
    let mut url = String::from(url);
    for _ in 0..6 {
        let (host, port, path) = parts(&url).ok_or(Failed::NoAddress)?;
        let addr = resolve(net, host).ok_or(Failed::NoAddress)?;
        let sock = net.tcp(addr, port).ok_or(Failed::NoConnection)?;
        let now = net.now();
        net.note(format_args!(
            "connected to {host} port {port}, asking for {path}"
        ));
        let host = String::from(host);
        let path = String::from(path);
        let mut rnd = [0u8; 256];
        net.random(&mut rnd);
        let mut at = 0;
        let mut random = |b: &mut [u8]| {
            for x in b.iter_mut() {
                *x = rnd[at % rnd.len()];
                at += 1;
            }
        };
        let tcp = Tcp { net, sock };
        let mut c = tls13::connect(tcp, &host, roots, now, &mut random)?;
        let a = http::get(&mut c, &host, &path, sink)?;
        drop(c);
        net.note(format_args!(
            "{host} answered {} ({} bytes)",
            a.status, a.bytes
        ));
        if matches!(a.status, 301 | 302 | 303 | 307 | 308)
            && let Some(to) = a.location.clone()
            && to.starts_with("https://")
        {
            url = to;
            continue;
        }
        if a.status != 200 {
            return Err(Failed::Status(a.status));
        }
        return Ok(a);
    }
    Err(Failed::Status(310))
}

/// A release, as its manifest describes it.
#[derive(Clone, Debug, Default)]
pub struct Release {
    pub version: String,
    pub fingerprint: [u8; 32],
    pub size: u64,
}

/// The value after `"key":` in `json` from `from` on: a string's text or
/// a number's digits, and where it ends.
fn value(json: &str, from: usize, key: &str) -> Option<(String, usize)> {
    let k = alloc::format!("\"{key}\"");
    let at = from + json[from..].find(&k)? + k.len();
    let rest = json[at..].trim_start().strip_prefix(':')?.trim_start();
    let start = json.len() - rest.len();
    if let Some(s) = rest.strip_prefix('"') {
        let end = s.find('"')?;
        Some((String::from(&s[..end]), start + end + 2))
    } else {
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        Some((String::from(&rest[..end]), start + end))
    }
}

/// What a manifest says about `platform`.
pub fn read_manifest(json: &str, platform: &str) -> Option<Release> {
    let (version, _) = value(json, 0, "version")?;
    let plat = alloc::format!("\"{platform}\"");
    let at = json.find(&plat)?;
    let block_end = at + json[at..].find('}')?;
    let (sum, _) = value(json, at, "checksum")?;
    let (size, end) = value(json, at, "size")?;
    if end > block_end || sum.len() != 64 {
        return None;
    }
    let mut fingerprint = [0u8; 32];
    for (i, f) in fingerprint.iter_mut().enumerate() {
        *f = u8::from_str_radix(sum.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(Release {
        version,
        fingerprint,
        size: size.parse().ok()?,
    })
}

/// A small answer, whole (at most 64 KiB).
fn small(net: &mut dyn Sockets, url: &str, roots: &[&[u8]]) -> Result<Vec<u8>, Failed> {
    let mut v = Vec::new();
    get(net, url, roots, &mut |d| {
        if v.len() + d.len() > 64 * 1024 {
            return Err(Error::Http);
        }
        v.extend_from_slice(d);
        Ok(())
    })?;
    Ok(v)
}

/// Fetch the newest release of the program published at `base` for
/// `platform` (`<base>/stable`, `<base>/<version>/manifest.json`,
/// `<base>/<version>/<platform>/<name>`): its bytes go to `sink` as they
/// arrive, and they are checked against the manifest's size and
/// fingerprint. Only a release that checks comes back; on a mismatch the
/// caller must throw away what `sink` was given.
pub fn release(
    net: &mut dyn Sockets,
    base: &str,
    platform: &str,
    name: &str,
    roots: &[&[u8]],
    sink: &mut dyn FnMut(&[u8]) -> Result<(), Error>,
) -> Result<Release, Failed> {
    let stable = small(net, &alloc::format!("{base}/stable"), roots)?;
    let version = core::str::from_utf8(&stable)
        .map_err(|_| Failed::Manifest)?
        .trim();
    if version.is_empty() || version.len() > 40 || version.contains('/') {
        return Err(Failed::Manifest);
    }
    let version = String::from(version);
    let manifest = small(
        net,
        &alloc::format!("{base}/{version}/manifest.json"),
        roots,
    )?;
    let text = core::str::from_utf8(&manifest).map_err(|_| Failed::Manifest)?;
    let release = read_manifest(text, platform).ok_or(Failed::Manifest)?;
    if release.version != version {
        return Err(Failed::Manifest);
    }
    let mut hash = Sha256::new();
    let mut got = 0u64;
    get(
        net,
        &alloc::format!("{base}/{version}/{platform}/{name}"),
        roots,
        &mut |d| {
            got += d.len() as u64;
            if got > release.size {
                return Err(Error::Http);
            }
            hash.update(d);
            sink(d)
        },
    )?;
    if got != release.size {
        return Err(Failed::WrongSize);
    }
    if !alaya_crypto::same(&hash.finish(), &release.fingerprint) {
        return Err(Failed::WrongFingerprint);
    }
    Ok(release)
}
