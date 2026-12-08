// SPDX-License-Identifier: GPL-3.0-only
//! Alaya's own secure connections (milestone 8b, step 5d): TLS 1.3 with
//! one way of meeting (X25519), one way of scrambling
//! (ChaCha20-Poly1305 with SHA-256) and RSA certificates checked against a
//! small fixed list of roots ([`ROOTS`]), plus a small HTTPS fetcher.
//! Written from the RFCs (8446 for TLS 1.3, 5280 for certificates) on
//! Alaya's own crypto; no outside code.
//!
//! It is `no_std` with `alloc`, works over any [`Transport`], and runs on
//! the build machine too: the build tools' test internet uses its server
//! side ([`tls13::accept`]) with a test certificate.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod http;
pub mod tls13;
pub mod x509;

/// The roots Alaya trusts (certificates, DER): Google Trust Services
/// (Google's servers, Anthropic's downloads) and Let's Encrypt (most of
/// the web). Few on purpose: each one is a door.
pub const ROOTS: [&[u8]; 2] = [
    include_bytes!("../roots/GTS_Root_R1.der"),
    include_bytes!("../roots/ISRG_Root_X1.der"),
];

/// Why a connection failed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The other side or the network went away.
    Closed,
    /// The network part below failed.
    Io,
    /// The other side sent something that is not TLS 1.3 as Alaya speaks
    /// it, or that does not check.
    Protocol,
    /// The other side said something went wrong (its alert number).
    Alert(u8),
    /// The server's certificates were refused.
    Certificate(x509::Refused),
    /// An answer Alaya does not handle (HTTP).
    Http,
}

/// The connection below: a TCP stream, or anything that moves bytes.
pub trait Transport {
    fn send(&mut self, data: &[u8]) -> Result<(), Error>;
    /// Some bytes into `out`: how many (0: the other side closed).
    fn recv(&mut self, out: &mut [u8]) -> Result<usize, Error>;
}
