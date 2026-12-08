// SPDX-License-Identifier: GPL-3.0-only
//! Both sides of a TLS 1.3 connection over a pipe in memory, with the
//! test certificates: the handshake, data both ways, an HTTP answer in
//! pieces, and refusals (wrong name, unknown root, out of date).

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use alaya_tls::{Error, Transport, http, tls13, x509};

const ROOT: &[u8] = include_bytes!("../testdata/test-root.der");
const LEAF: &[u8] = include_bytes!("../testdata/test-leaf.der");
/// 2027-06-01.
const NOW: u64 = 1_811_808_000;

fn hex(s: &str) -> Vec<u8> {
    let s = s.trim();
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

struct Pipe {
    tx: Sender<Vec<u8>>,
    rx: Receiver<Vec<u8>>,
    left: Vec<u8>,
}

impl Transport for Pipe {
    fn send(&mut self, data: &[u8]) -> Result<(), Error> {
        self.tx.send(data.to_vec()).map_err(|_| Error::Closed)
    }
    fn recv(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        if self.left.is_empty() {
            match self.rx.recv() {
                Ok(v) => self.left = v,
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.left.len());
        out[..n].copy_from_slice(&self.left[..n]);
        self.left.drain(..n);
        Ok(n)
    }
}

fn pipes() -> (Pipe, Pipe) {
    let (a_tx, b_rx) = channel();
    let (b_tx, a_rx) = channel();
    (
        Pipe {
            tx: a_tx,
            rx: a_rx,
            left: Vec::new(),
        },
        Pipe {
            tx: b_tx,
            rx: b_rx,
            left: Vec::new(),
        },
    )
}

fn random() -> impl FnMut(&mut [u8]) {
    let mut x: u64 = 0x1234_5678_9abc_def1;
    move |b: &mut [u8]| {
        for v in b.iter_mut() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *v = x as u8;
        }
    }
}

/// A test server that answers one request with `body` (chunked if
/// `chunked`), or with nothing after a failed handshake.
fn server(p: Pipe, body: Vec<u8>, chunked: bool) -> thread::JoinHandle<bool> {
    thread::spawn(move || {
        let n = hex(include_str!("../testdata/test-leaf-n.hex"));
        let d = hex(include_str!("../testdata/test-leaf-d.hex"));
        let mut r = random();
        let Ok(mut c) = tls13::accept(p, &[LEAF], &n, &d, &mut r) else {
            return false;
        };
        let mut req = Vec::new();
        let mut buf = [0u8; 1024];
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            let k = c.read(&mut buf).unwrap();
            assert!(k > 0);
            req.extend_from_slice(&buf[..k]);
        }
        assert!(req.starts_with(b"GET /file HTTP/1.1\r\nHost: "));
        if chunked {
            c.write(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                .unwrap();
            for part in body.chunks(7000) {
                c.write(format!("{:x}\r\n", part.len()).as_bytes()).unwrap();
                c.write(part).unwrap();
                c.write(b"\r\n").unwrap();
            }
            c.write(b"0\r\n\r\n").unwrap();
        } else {
            c.write(
                format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes(),
            )
            .unwrap();
            c.write(&body).unwrap();
        }
        c.close();
        true
    })
}

fn fetch(host: &str, roots: &[&[u8]], now: u64, chunked: bool) -> Result<Vec<u8>, Error> {
    let (a, b) = pipes();
    let body: Vec<u8> = (0..100_000u32).map(|i| (i * 31 % 251) as u8).collect();
    let s = server(b, body.clone(), chunked);
    let mut r = random();
    let res = (|| {
        let mut c = tls13::connect(a, host, roots, now, &mut r)?;
        let mut got = Vec::new();
        let ans = http::get(&mut c, host, "/file", &mut |d| {
            got.extend_from_slice(d);
            Ok(())
        })?;
        assert_eq!(ans.status, 200);
        assert_eq!(ans.bytes, body.len() as u64);
        Ok(got)
    })();
    let served = s.join().unwrap();
    if let Ok(got) = &res {
        assert!(served);
        assert_eq!(got, &body);
    }
    res
}

#[test]
fn handshake_and_a_file_in_pieces() {
    fetch("alaya.test", &[ROOT], NOW, false).unwrap();
    fetch("alaya.test", &[ROOT], NOW, true).unwrap();
    fetch("files.alaya.test", &[ROOT], NOW, true).unwrap();
}

#[test]
fn refusals() {
    assert_eq!(
        fetch("example.org", &[ROOT], NOW, false).unwrap_err(),
        Error::Certificate(x509::Refused::WrongName)
    );
    assert_eq!(
        fetch("alaya.test", &alaya_tls::ROOTS, NOW, false).unwrap_err(),
        Error::Certificate(x509::Refused::UnknownRoot)
    );
    assert_eq!(
        fetch("alaya.test", &[ROOT], 4_000_000_000, false).unwrap_err(),
        Error::Certificate(x509::Refused::Expired)
    );
}
