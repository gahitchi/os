// SPDX-License-Identifier: GPL-3.0-only
//! TLS 1.3 (RFC 8446): the record layer, the key schedule and both sides
//! of the handshake. Alaya's side is [`connect`]; [`accept`] is the
//! server the build tools' test internet runs.
//!
//! One cipher suite (TLS_CHACHA20_POLY1305_SHA256), one group (X25519),
//! RSA certificates; the server proves itself with RSA-PSS-SHA256.

use alloc::vec::Vec;

use alaya_crypto::chacha;
use alaya_crypto::ed25519::{X25519_BASE, x25519};
use alaya_crypto::{Hmac, Sha256, hkdf_expand, hkdf_extract, rsa};

use crate::{Error, Transport, x509};

const SUITE: u16 = 0x1303;
const X25519: u16 = 0x001d;
const RSA_PSS_SHA256: u16 = 0x0804;

const CHANGE_CIPHER_SPEC: u8 = 20;
const ALERT: u8 = 21;
const HANDSHAKE: u8 = 22;
const APP_DATA: u8 = 23;

const CLIENT_HELLO: u8 = 1;
const SERVER_HELLO: u8 = 2;
const NEW_SESSION_TICKET: u8 = 4;
const ENCRYPTED_EXTENSIONS: u8 = 8;
const CERTIFICATE: u8 = 11;
const CERTIFICATE_VERIFY: u8 = 15;
const FINISHED: u8 = 20;
const KEY_UPDATE: u8 = 24;

/// The random value of a ServerHello that is really a HelloRetryRequest.
const RETRY: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91,
    0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

/// Largest record body: 2^14 bytes of text, plus room for scrambling.
const MAX_RECORD: usize = 16384 + 256;

fn expand_label(secret: &[u8; 32], label: &[u8], ctx: &[u8], out: &mut [u8]) {
    let mut info = Vec::with_capacity(10 + label.len() + ctx.len());
    info.extend_from_slice(&(out.len() as u16).to_be_bytes());
    info.push(6 + label.len() as u8);
    info.extend_from_slice(b"tls13 ");
    info.extend_from_slice(label);
    info.push(ctx.len() as u8);
    info.extend_from_slice(ctx);
    hkdf_expand(secret, &info, out);
}

fn derive(secret: &[u8; 32], label: &[u8], hash: &[u8; 32]) -> [u8; 32] {
    let mut out = [0u8; 32];
    expand_label(secret, label, hash, &mut out);
    out
}

/// One direction's keys.
struct Keys {
    secret: [u8; 32],
    key: [u8; 32],
    iv: [u8; 12],
    seq: u64,
}

impl Keys {
    fn new(secret: [u8; 32]) -> Keys {
        let mut key = [0u8; 32];
        let mut iv = [0u8; 12];
        expand_label(&secret, b"key", &[], &mut key);
        expand_label(&secret, b"iv", &[], &mut iv);
        Keys {
            secret,
            key,
            iv,
            seq: 0,
        }
    }

    fn nonce(&mut self) -> [u8; 12] {
        let mut n = self.iv;
        for (x, s) in n[4..].iter_mut().zip(self.seq.to_be_bytes()) {
            *x ^= s;
        }
        self.seq += 1;
        n
    }

    /// The next keys (KeyUpdate).
    fn update(&self) -> Keys {
        let mut s = [0u8; 32];
        expand_label(&self.secret, b"traffic upd", &[], &mut s);
        Keys::new(s)
    }
}

fn finished(base: &[u8; 32], hash: &[u8; 32]) -> [u8; 32] {
    let mut k = [0u8; 32];
    expand_label(base, b"finished", &[], &mut k);
    Hmac::new(&k).mac(&[hash])
}

/// A connection, either side: records in and out, scrambled once keys
/// are known.
pub struct Conn<T: Transport> {
    t: T,
    tx: Option<Keys>,
    rx: Option<Keys>,
    /// Raw bytes received, not yet a whole record.
    raw: Vec<u8>,
    /// Handshake bytes received, not yet a whole message.
    hs: Vec<u8>,
    /// Application data received, not yet read.
    data: Vec<u8>,
    data_at: usize,
    closed: bool,
}

impl<T: Transport> Conn<T> {
    fn new(t: T) -> Conn<T> {
        Conn {
            t,
            tx: None,
            rx: None,
            raw: Vec::new(),
            hs: Vec::new(),
            data: Vec::new(),
            data_at: 0,
            closed: false,
        }
    }

    fn send_record(&mut self, kind: u8, body: &[u8]) -> Result<(), Error> {
        for chunk in body.chunks(16384) {
            let mut rec = Vec::with_capacity(chunk.len() + 22);
            match self.tx.as_mut() {
                None => {
                    rec.extend_from_slice(&[kind, 3, 3]);
                    rec.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
                    rec.extend_from_slice(chunk);
                }
                Some(k) => {
                    let len = chunk.len() + 1 + 16;
                    rec.extend_from_slice(&[APP_DATA, 3, 3]);
                    rec.extend_from_slice(&(len as u16).to_be_bytes());
                    let aad: [u8; 5] = rec[..5].try_into().unwrap();
                    let mut inner = Vec::with_capacity(len);
                    inner.extend_from_slice(chunk);
                    inner.push(kind);
                    let n = k.nonce();
                    let tag = chacha::seal(&k.key, &n, &aad, &mut inner);
                    rec.extend_from_slice(&inner);
                    rec.extend_from_slice(&tag);
                }
            }
            self.t.send(&rec)?;
        }
        Ok(())
    }

    /// Tell the other side something went wrong, then give up.
    fn fail(&mut self, alert: u8) -> Error {
        let _ = self.send_record(ALERT, &[2, alert]);
        self.closed = true;
        Error::Protocol
    }

    /// The next record: its kind and plain body.
    fn recv_record(&mut self) -> Result<(u8, Vec<u8>), Error> {
        loop {
            if self.raw.len() >= 5 {
                let len = u16::from_be_bytes([self.raw[3], self.raw[4]]) as usize;
                if len > MAX_RECORD {
                    return Err(self.fail(22));
                }
                if self.raw.len() >= 5 + len {
                    let head: [u8; 5] = self.raw[..5].try_into().unwrap();
                    let mut body: Vec<u8> = self.raw[5..5 + len].to_vec();
                    self.raw.drain(..5 + len);
                    let kind = head[0];
                    if kind == CHANGE_CIPHER_SPEC {
                        // Sent for old middleboxes only (compatibility).
                        continue;
                    }
                    let Some(k) = self.rx.as_mut() else {
                        return Ok((kind, body));
                    };
                    if kind != APP_DATA || body.len() < 17 {
                        return Err(self.fail(10));
                    }
                    let tag: [u8; 16] = body[body.len() - 16..].try_into().unwrap();
                    body.truncate(body.len() - 16);
                    let n = k.nonce();
                    if !chacha::open(&k.key, &n, &head, &mut body, &tag) {
                        return Err(self.fail(20));
                    }
                    // The real kind is the last byte that is not zero.
                    while body.last() == Some(&0) {
                        body.pop();
                    }
                    let Some(kind) = body.pop() else {
                        return Err(self.fail(10));
                    };
                    return Ok((kind, body));
                }
            }
            let mut buf = alloc::vec![0u8; 8192];
            let n = self.t.recv(&mut buf)?;
            if n == 0 {
                return Err(Error::Closed);
            }
            self.raw.extend_from_slice(&buf[..n]);
        }
    }

    /// The next handshake message, whole (with its 4-byte head).
    fn recv_handshake(&mut self) -> Result<Vec<u8>, Error> {
        loop {
            if self.hs.len() >= 4 {
                let len = (usize::from(self.hs[1]) << 16)
                    | (usize::from(self.hs[2]) << 8)
                    | usize::from(self.hs[3]);
                if self.hs.len() >= 4 + len {
                    let m: Vec<u8> = self.hs.drain(..4 + len).collect();
                    return Ok(m);
                }
            }
            let (kind, body) = self.recv_record()?;
            match kind {
                HANDSHAKE => self.hs.extend_from_slice(&body),
                ALERT => {
                    self.closed = true;
                    return Err(Error::Alert(body.get(1).copied().unwrap_or(0)));
                }
                _ => return Err(self.fail(10)),
            }
        }
    }

    /// Send application data.
    pub fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        if self.closed {
            return Err(Error::Closed);
        }
        self.send_record(APP_DATA, data)
    }

    /// Read application data into `out`: how many bytes (0: the other
    /// side closed the connection properly).
    pub fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
        while self.data_at >= self.data.len() {
            if self.closed {
                return Ok(0);
            }
            self.data.clear();
            self.data_at = 0;
            let (kind, body) = match self.recv_record() {
                Ok(r) => r,
                Err(Error::Closed) => {
                    self.closed = true;
                    return Ok(0);
                }
                Err(e) => return Err(e),
            };
            match kind {
                APP_DATA => self.data = body,
                ALERT => {
                    self.closed = true;
                    // close_notify is the proper end.
                    if body.get(1) == Some(&0) {
                        return Ok(0);
                    }
                    return Err(Error::Alert(body.get(1).copied().unwrap_or(0)));
                }
                HANDSHAKE => {
                    self.hs.extend_from_slice(&body);
                    self.after_handshake()?;
                }
                _ => return Err(self.fail(10)),
            }
        }
        let n = out.len().min(self.data.len() - self.data_at);
        out[..n].copy_from_slice(&self.data[self.data_at..self.data_at + n]);
        self.data_at += n;
        Ok(n)
    }

    /// Messages after the handshake: tickets (not used) and new keys.
    fn after_handshake(&mut self) -> Result<(), Error> {
        while self.hs.len() >= 4 {
            let len = (usize::from(self.hs[1]) << 16)
                | (usize::from(self.hs[2]) << 8)
                | usize::from(self.hs[3]);
            if self.hs.len() < 4 + len {
                break;
            }
            let m: Vec<u8> = self.hs.drain(..4 + len).collect();
            match m[0] {
                NEW_SESSION_TICKET => {}
                KEY_UPDATE => {
                    let rx = self.rx.as_ref().ok_or(Error::Protocol)?.update();
                    self.rx = Some(rx);
                    if m.get(4) == Some(&1) {
                        self.send_record(HANDSHAKE, &[KEY_UPDATE, 0, 0, 1, 0])?;
                        let tx = self.tx.as_ref().ok_or(Error::Protocol)?.update();
                        self.tx = Some(tx);
                    }
                }
                _ => return Err(self.fail(10)),
            }
        }
        Ok(())
    }

    /// Say goodbye properly.
    pub fn close(&mut self) {
        if !self.closed {
            let _ = self.send_record(ALERT, &[1, 0]);
            self.closed = true;
        }
    }

    /// The connection below.
    pub fn transport(&mut self) -> &mut T {
        &mut self.t
    }
}

/// A reader of the parts of a handshake message.
struct Parse<'a>(&'a [u8]);

impl<'a> Parse<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if self.0.len() < n {
            return Err(Error::Protocol);
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Ok(a)
    }
    fn u8(&mut self) -> Result<usize, Error> {
        Ok(usize::from(self.take(1)?[0]))
    }
    fn u16(&mut self) -> Result<usize, Error> {
        let b = self.take(2)?;
        Ok(usize::from(u16::from_be_bytes([b[0], b[1]])))
    }
    fn u24(&mut self) -> Result<usize, Error> {
        let b = self.take(3)?;
        Ok((usize::from(b[0]) << 16) | (usize::from(b[1]) << 8) | usize::from(b[2]))
    }
    fn vec8(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u8()?;
        self.take(n)
    }
    fn vec16(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u16()?;
        self.take(n)
    }
    fn vec24(&mut self) -> Result<&'a [u8], Error> {
        let n = self.u24()?;
        self.take(n)
    }
}

fn put16(v: &mut Vec<u8>, x: usize) {
    v.extend_from_slice(&(x as u16).to_be_bytes());
}

fn handshake_msg(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(4 + body.len());
    m.push(kind);
    m.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    m.extend_from_slice(body);
    m
}

fn extension(v: &mut Vec<u8>, kind: u16, body: &[u8]) {
    put16(v, usize::from(kind));
    put16(v, body.len());
    v.extend_from_slice(body);
}

/// The text a CertificateVerify signs.
fn verify_content(hash: &[u8; 32]) -> Vec<u8> {
    let mut c = alloc::vec![0x20u8; 64];
    c.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
    c.extend_from_slice(hash);
    c
}

/// Handshake secrets from the shared secret and the transcript so far.
struct Schedule {
    hs: [u8; 32],
}

impl Schedule {
    fn new(shared: &[u8; 32]) -> Schedule {
        let early = hkdf_extract(&[0u8; 32], &[0u8; 32]);
        let empty = alaya_crypto::sha256(&[]);
        let derived = derive(&early, b"derived", &empty);
        Schedule {
            hs: hkdf_extract(&derived, shared),
        }
    }

    fn master(&self) -> [u8; 32] {
        let empty = alaya_crypto::sha256(&[]);
        let derived = derive(&self.hs, b"derived", &empty);
        hkdf_extract(&derived, &[0u8; 32])
    }
}

/// Connect securely to `host` over `t`: the handshake, with the server's
/// certificates checked against `roots` at time `now` (seconds since
/// 1970). `random` gives fresh random bytes.
pub fn connect<T: Transport>(
    t: T,
    host: &str,
    roots: &[&[u8]],
    now: u64,
    random: &mut dyn FnMut(&mut [u8]),
) -> Result<Conn<T>, Error> {
    let mut c = Conn::new(t);
    let mut secret = [0u8; 32];
    random(&mut secret);
    let public = x25519(&secret, &X25519_BASE);
    let mut hello = Vec::new();
    hello.extend_from_slice(&[3, 3]);
    let mut r = [0u8; 64];
    random(&mut r);
    hello.extend_from_slice(&r[..32]);
    hello.push(32);
    hello.extend_from_slice(&r[32..]);
    put16(&mut hello, 2);
    put16(&mut hello, usize::from(SUITE));
    hello.extend_from_slice(&[1, 0]);
    let mut ext = Vec::new();
    {
        let mut sni = Vec::new();
        put16(&mut sni, host.len() + 3);
        sni.push(0);
        put16(&mut sni, host.len());
        sni.extend_from_slice(host.as_bytes());
        extension(&mut ext, 0x0000, &sni);
        extension(&mut ext, 0x000a, &[0, 2, 0, 0x1d]);
        // What signatures Alaya checks: PSS for the handshake, PKCS #1
        // for certificates (so servers pick RSA certificates).
        extension(
            &mut ext,
            0x000d,
            &[0, 8, 0x08, 0x04, 0x04, 0x01, 0x05, 0x01, 0x06, 0x01],
        );
        extension(&mut ext, 0x002b, &[2, 3, 4]);
        let mut ks = Vec::new();
        put16(&mut ks, 36);
        put16(&mut ks, usize::from(X25519));
        put16(&mut ks, 32);
        ks.extend_from_slice(&public);
        extension(&mut ext, 0x0033, &ks);
    }
    put16(&mut hello, ext.len());
    hello.extend_from_slice(&ext);
    let ch = handshake_msg(CLIENT_HELLO, &hello);
    let mut transcript = Sha256::new();
    transcript.update(&ch);
    c.send_record(HANDSHAKE, &ch)?;

    // ServerHello.
    let sh = c.recv_handshake()?;
    if sh[0] != SERVER_HELLO {
        return Err(c.fail(10));
    }
    transcript.update(&sh);
    let mut p = Parse(&sh[4..]);
    p.take(2)?;
    if p.take(32)? == RETRY {
        // Asked to try again with another group: not done by Alaya.
        return Err(c.fail(40));
    }
    p.vec8()?;
    if p.u16()? != usize::from(SUITE) || p.u8()? != 0 {
        return Err(c.fail(47));
    }
    let mut exts = Parse(p.vec16()?);
    let mut theirs = None;
    let mut v13 = false;
    while !exts.0.is_empty() {
        let kind = exts.u16()?;
        let mut body = Parse(exts.vec16()?);
        match kind {
            0x002b => v13 = body.u16()? == 0x0304,
            0x0033 => {
                if body.u16()? != usize::from(X25519) {
                    return Err(c.fail(47));
                }
                let k: [u8; 32] = body.vec16()?.try_into().map_err(|_| Error::Protocol)?;
                theirs = Some(k);
            }
            _ => {}
        }
    }
    let (Some(theirs), true) = (theirs, v13) else {
        return Err(c.fail(70));
    };
    let shared = x25519(&secret, &theirs);
    if shared == [0; 32] {
        return Err(c.fail(47));
    }
    let sched = Schedule::new(&shared);
    let h = transcript.clone().finish();
    let c_hs = derive(&sched.hs, b"c hs traffic", &h);
    let s_hs = derive(&sched.hs, b"s hs traffic", &h);
    c.rx = Some(Keys::new(s_hs));

    // EncryptedExtensions.
    let ee = c.recv_handshake()?;
    if ee[0] != ENCRYPTED_EXTENSIONS {
        return Err(c.fail(10));
    }
    transcript.update(&ee);

    // Certificate.
    let cm = c.recv_handshake()?;
    if cm[0] != CERTIFICATE {
        return Err(c.fail(10));
    }
    transcript.update(&cm);
    let mut p = Parse(&cm[4..]);
    p.vec8()?;
    let mut list = Parse(p.vec24()?);
    let mut certs: Vec<&[u8]> = Vec::new();
    while !list.0.is_empty() {
        certs.push(list.vec24()?);
        list.vec16()?;
    }
    let key = match x509::check_chain(&certs, roots, host, now) {
        Ok(k) => k,
        Err(e) => {
            let _ = c.fail(42);
            return Err(Error::Certificate(e));
        }
    };

    // CertificateVerify.
    let cv = c.recv_handshake()?;
    if cv[0] != CERTIFICATE_VERIFY {
        return Err(c.fail(10));
    }
    let h = transcript.clone().finish();
    let mut p = Parse(&cv[4..]);
    let scheme = p.u16()?;
    let sig = p.vec16()?;
    let content = alaya_crypto::sha256(&verify_content(&h));
    if scheme != usize::from(RSA_PSS_SHA256) || !rsa::verify_pss_sha256(key.n, key.e, &content, sig)
    {
        return Err(c.fail(51));
    }
    transcript.update(&cv);

    // Finished, from the server.
    let fin = c.recv_handshake()?;
    if fin[0] != FINISHED {
        return Err(c.fail(10));
    }
    let h = transcript.clone().finish();
    if !alaya_crypto::same(&fin[4..], &finished(&s_hs, &h)) {
        return Err(c.fail(51));
    }
    transcript.update(&fin);
    let h = transcript.clone().finish();
    let master = sched.master();
    let c_ap = derive(&master, b"c ap traffic", &h);
    let s_ap = derive(&master, b"s ap traffic", &h);

    // Ours.
    c.tx = Some(Keys::new(c_hs));
    let mine = handshake_msg(FINISHED, &finished(&c_hs, &h));
    c.send_record(HANDSHAKE, &mine)?;
    c.tx = Some(Keys::new(c_ap));
    c.rx = Some(Keys::new(s_ap));
    Ok(c)
}

/// The server's side (for test servers): answer a client over `t` with
/// the certificate chain `chain` (DER, the server's own first) and its
/// RSA key (`n`, `d`).
pub fn accept<T: Transport>(
    t: T,
    chain: &[&[u8]],
    n: &[u8],
    d: &[u8],
    random: &mut dyn FnMut(&mut [u8]),
) -> Result<Conn<T>, Error> {
    let mut c = Conn::new(t);
    let ch = c.recv_handshake()?;
    if ch[0] != CLIENT_HELLO {
        return Err(c.fail(10));
    }
    let mut transcript = Sha256::new();
    transcript.update(&ch);
    let mut p = Parse(&ch[4..]);
    p.take(2 + 32)?;
    let session = p.vec8()?.to_vec();
    let suites = p.vec16()?;
    if !suites
        .chunks(2)
        .any(|s| s == SUITE.to_be_bytes().as_slice())
    {
        return Err(c.fail(40));
    }
    p.vec8()?;
    let mut exts = Parse(p.vec16()?);
    let mut theirs = None;
    while !exts.0.is_empty() {
        let kind = exts.u16()?;
        let mut body = Parse(exts.vec16()?);
        if kind == 0x0033 {
            let mut shares = Parse(body.vec16()?);
            while !shares.0.is_empty() {
                let g = shares.u16()?;
                let k = shares.vec16()?;
                if g == usize::from(X25519) && k.len() == 32 {
                    theirs = Some(<[u8; 32]>::try_from(k).unwrap());
                }
            }
        }
    }
    let Some(theirs) = theirs else {
        return Err(c.fail(40));
    };
    let mut secret = [0u8; 32];
    random(&mut secret);
    let public = x25519(&secret, &X25519_BASE);
    let shared = x25519(&secret, &theirs);

    let mut sh = Vec::new();
    sh.extend_from_slice(&[3, 3]);
    let mut r = [0u8; 32];
    random(&mut r);
    sh.extend_from_slice(&r);
    sh.push(session.len() as u8);
    sh.extend_from_slice(&session);
    put16(&mut sh, usize::from(SUITE));
    sh.push(0);
    let mut ext = Vec::new();
    extension(&mut ext, 0x002b, &[3, 4]);
    let mut ks = Vec::new();
    put16(&mut ks, usize::from(X25519));
    put16(&mut ks, 32);
    ks.extend_from_slice(&public);
    extension(&mut ext, 0x0033, &ks);
    put16(&mut sh, ext.len());
    sh.extend_from_slice(&ext);
    let sh = handshake_msg(SERVER_HELLO, &sh);
    transcript.update(&sh);
    c.send_record(HANDSHAKE, &sh)?;

    let sched = Schedule::new(&shared);
    let h = transcript.clone().finish();
    let c_hs = derive(&sched.hs, b"c hs traffic", &h);
    let s_hs = derive(&sched.hs, b"s hs traffic", &h);
    c.tx = Some(Keys::new(s_hs));
    c.rx = Some(Keys::new(c_hs));

    let mut flight = Vec::new();
    let ee = handshake_msg(ENCRYPTED_EXTENSIONS, &[0, 0]);
    transcript.update(&ee);
    flight.extend_from_slice(&ee);
    let mut body = alloc::vec![0u8];
    let mut list = Vec::new();
    for cert in chain {
        list.extend_from_slice(&(cert.len() as u32).to_be_bytes()[1..]);
        list.extend_from_slice(cert);
        list.extend_from_slice(&[0, 0]);
    }
    body.extend_from_slice(&(list.len() as u32).to_be_bytes()[1..]);
    body.extend_from_slice(&list);
    let cm = handshake_msg(CERTIFICATE, &body);
    transcript.update(&cm);
    flight.extend_from_slice(&cm);
    let h = transcript.clone().finish();
    let content = alaya_crypto::sha256(&verify_content(&h));
    let k = n.iter().skip_while(|&&x| x == 0).count();
    let mut m = alloc::vec![0u8; k];
    let mut salt = [0u8; 32];
    random(&mut salt);
    rsa::pss_sha256_message(n, &content, &salt, &mut m);
    let mut sig = alloc::vec![0u8; k];
    if !rsa::private(n, d, &m, &mut sig) {
        return Err(c.fail(80));
    }
    let mut cv = Vec::new();
    put16(&mut cv, usize::from(RSA_PSS_SHA256));
    put16(&mut cv, sig.len());
    cv.extend_from_slice(&sig);
    let cv = handshake_msg(CERTIFICATE_VERIFY, &cv);
    transcript.update(&cv);
    flight.extend_from_slice(&cv);
    let h = transcript.clone().finish();
    let fin = handshake_msg(FINISHED, &finished(&s_hs, &h));
    transcript.update(&fin);
    flight.extend_from_slice(&fin);
    c.send_record(HANDSHAKE, &flight)?;
    let h = transcript.clone().finish();
    let master = sched.master();
    let c_ap = derive(&master, b"c ap traffic", &h);
    let s_ap = derive(&master, b"s ap traffic", &h);
    c.tx = Some(Keys::new(s_ap));

    let theirs = c.recv_handshake()?;
    if theirs[0] != FINISHED || !alaya_crypto::same(&theirs[4..], &finished(&c_hs, &h)) {
        return Err(c.fail(51));
    }
    c.rx = Some(Keys::new(c_ap));
    Ok(c)
}
