// SPDX-License-Identifier: GPL-3.0-only
//! A small HTTP/1.1 GET over a secure connection: the answer's body is
//! handed over a piece at a time, so a file of hundreds of MB never needs
//! to be held whole.

use alloc::string::String;
use alloc::vec::Vec;

use crate::tls13::Conn;
use crate::{Error, Transport};

/// What the server answered (the body went to the caller's sink).
#[derive(Debug, Default)]
pub struct Answer {
    pub status: u16,
    /// Where a redirect leads.
    pub location: Option<String>,
    /// Body bytes handed over.
    pub bytes: u64,
}

/// Read until the head of the answer ends; what came after it stays.
fn head<T: Transport>(c: &mut Conn<T>, rest: &mut Vec<u8>) -> Result<Vec<u8>, Error> {
    let mut buf = alloc::vec![0u8; 4096];
    loop {
        if let Some(end) = rest.windows(4).position(|w| w == b"\r\n\r\n") {
            let h: Vec<u8> = rest.drain(..end + 4).collect();
            return Ok(h);
        }
        if rest.len() > 64 * 1024 {
            return Err(Error::Http);
        }
        let n = c.read(&mut buf)?;
        if n == 0 {
            return Err(Error::Closed);
        }
        rest.extend_from_slice(&buf[..n]);
    }
}

/// More body bytes into `rest`; false at the end of the connection.
fn more<T: Transport>(c: &mut Conn<T>, rest: &mut Vec<u8>) -> Result<bool, Error> {
    let mut buf = alloc::vec![0u8; 16384];
    let n = c.read(&mut buf)?;
    rest.extend_from_slice(&buf[..n]);
    Ok(n > 0)
}

/// GET `path` from `host` over `c`; the body goes to `sink` in pieces.
/// The connection is closed after (one request per connection).
pub fn get<T: Transport>(
    c: &mut Conn<T>,
    host: &str,
    path: &str,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), Error>,
) -> Result<Answer, Error> {
    let req = alloc::format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Alaya\r\nAccept: */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n"
    );
    c.write(req.as_bytes())?;
    let mut rest = Vec::new();
    let h = head(c, &mut rest)?;
    let text = core::str::from_utf8(&h).map_err(|_| Error::Http)?;
    let mut lines = text.split("\r\n");
    let status_line = lines.next().ok_or(Error::Http)?;
    let mut parts = status_line.split(' ');
    if !parts.next().is_some_and(|v| v.starts_with("HTTP/1.")) {
        return Err(Error::Http);
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(Error::Http)?;
    let mut answer = Answer {
        status,
        ..Answer::default()
    };
    // A redirect's body is not the file: it is read and dropped.
    let mut drop_it = |_: &[u8]| Ok(());
    let sink: &mut dyn FnMut(&[u8]) -> Result<(), Error> = if (300..400).contains(&status) {
        &mut drop_it
    } else {
        sink
    };
    let mut length: Option<u64> = None;
    let mut chunked = false;
    for l in lines {
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        let v = v.trim();
        if k.eq_ignore_ascii_case("content-length") {
            length = Some(v.parse().map_err(|_| Error::Http)?);
        } else if k.eq_ignore_ascii_case("transfer-encoding") {
            chunked = v.eq_ignore_ascii_case("chunked");
        } else if k.eq_ignore_ascii_case("location") {
            answer.location = Some(String::from(v));
        }
    }
    if chunked {
        loop {
            // The size line.
            let line_end = loop {
                if let Some(p) = rest.windows(2).position(|w| w == b"\r\n") {
                    break p;
                }
                if !more(c, &mut rest)? {
                    return Err(Error::Closed);
                }
            };
            let size_text = core::str::from_utf8(&rest[..line_end]).map_err(|_| Error::Http)?;
            let size_text = size_text.split(';').next().unwrap_or("").trim();
            let size = u64::from_str_radix(size_text, 16).map_err(|_| Error::Http)? as usize;
            rest.drain(..line_end + 2);
            if size == 0 {
                break;
            }
            while rest.len() < size + 2 {
                if !more(c, &mut rest)? {
                    return Err(Error::Closed);
                }
            }
            sink(&rest[..size])?;
            answer.bytes += size as u64;
            rest.drain(..size + 2);
        }
    } else {
        loop {
            if let Some(len) = length {
                let left = (len - answer.bytes) as usize;
                let n = rest.len().min(left);
                if n > 0 {
                    sink(&rest[..n])?;
                    answer.bytes += n as u64;
                }
                rest.clear();
                if answer.bytes == len {
                    break;
                }
            } else if !rest.is_empty() {
                sink(&rest)?;
                answer.bytes += rest.len() as u64;
                rest.clear();
            }
            if !more(c, &mut rest)? {
                if length.is_some_and(|l| answer.bytes < l) {
                    return Err(Error::Closed);
                }
                break;
            }
        }
    }
    c.close();
    Ok(answer)
}

/// Split an `https://` address into host and path.
pub fn split_url(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("https://")?;
    Some(match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    })
}
