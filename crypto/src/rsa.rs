// SPDX-License-Identifier: GPL-3.0-only
//! RSA signatures (RFC 8017): checking the certificates a secure web
//! server shows and its handshake signature (TLS 1.3, milestone 8b, step
//! 5d). PKCS #1 v1.5 (certificates) and PSS (TLS 1.3 handshakes), with
//! SHA-256, keys up to 4096 bits.
//!
//! Only public keys are used in Alaya. [`private`] exists for the test
//! server of the build tools; it is not written to hide its timing.

use crate::Sha256;

/// Limbs of the biggest number: 4096 bits.
const MAX: usize = 64;

#[derive(Clone, Copy)]
struct Big {
    l: [u64; MAX],
    n: usize,
}

impl Big {
    fn from_be(b: &[u8], n: usize) -> Option<Big> {
        let b = strip(b);
        if b.len() > n * 8 {
            return None;
        }
        let mut l = [0u64; MAX];
        for (i, &x) in b.iter().rev().enumerate() {
            l[i / 8] |= u64::from(x) << (8 * (i % 8));
        }
        Some(Big { l, n })
    }

    fn to_be(self, out: &mut [u8]) {
        let len = out.len();
        for (i, o) in out.iter_mut().rev().enumerate() {
            *o = if i / 8 < self.n {
                (self.l[i / 8] >> (8 * (i % 8))) as u8
            } else {
                0
            };
        }
        let _ = len;
    }

    fn ge(&self, o: &Big) -> bool {
        for i in (0..self.n).rev() {
            if self.l[i] != o.l[i] {
                return self.l[i] > o.l[i];
            }
        }
        true
    }

    fn sub_assign(&mut self, o: &Big) {
        let mut borrow = 0u64;
        for i in 0..self.n {
            let (a, b1) = self.l[i].overflowing_sub(o.l[i]);
            let (a, b2) = a.overflowing_sub(borrow);
            self.l[i] = a;
            borrow = u64::from(b1 || b2);
        }
    }
}

fn strip(b: &[u8]) -> &[u8] {
    let z = b.iter().take_while(|&&x| x == 0).count();
    &b[z..]
}

/// Montgomery arithmetic modulo an odd `m`.
struct Mont {
    m: Big,
    /// -m^-1 mod 2^64.
    inv: u64,
    /// R^2 mod m.
    rr: Big,
}

impl Mont {
    fn new(m: Big) -> Option<Mont> {
        if m.l[0] & 1 == 0 {
            return None;
        }
        // Newton's iteration for m^-1 mod 2^64.
        let mut x: u64 = 1;
        for _ in 0..6 {
            x = x.wrapping_mul(2u64.wrapping_sub(m.l[0].wrapping_mul(x)));
        }
        let inv = x.wrapping_neg();
        // R^2 mod m by doubling 1 (2 * 64 * n times).
        let mut r = Big {
            l: [0; MAX],
            n: m.n,
        };
        r.l[0] = 1;
        for _ in 0..128 * m.n {
            let top = r.l[m.n - 1] >> 63;
            for i in (1..m.n).rev() {
                r.l[i] = (r.l[i] << 1) | (r.l[i - 1] >> 63);
            }
            r.l[0] <<= 1;
            if top == 1 || r.ge(&m) {
                r.sub_assign(&m);
            }
        }
        Some(Mont { m, inv, rr: r })
    }

    /// a * b / R mod m.
    #[allow(clippy::needless_range_loop)]
    fn mul(&self, a: &Big, b: &Big) -> Big {
        let n = self.m.n;
        let mut t = [0u64; MAX + 2];
        for i in 0..n {
            let mut c: u128 = 0;
            for j in 0..n {
                let v = u128::from(t[j]) + u128::from(a.l[j]) * u128::from(b.l[i]) + c;
                t[j] = v as u64;
                c = v >> 64;
            }
            let v = u128::from(t[n]) + c;
            t[n] = v as u64;
            t[n + 1] = (v >> 64) as u64;
            let q = t[0].wrapping_mul(self.inv);
            let v = u128::from(t[0]) + u128::from(q) * u128::from(self.m.l[0]);
            let mut c = v >> 64;
            for j in 1..n {
                let v = u128::from(t[j]) + u128::from(q) * u128::from(self.m.l[j]) + c;
                t[j - 1] = v as u64;
                c = v >> 64;
            }
            let v = u128::from(t[n]) + c;
            t[n - 1] = v as u64;
            t[n] = t[n + 1] + (v >> 64) as u64;
        }
        let mut r = Big { l: [0; MAX], n };
        r.l[..n].copy_from_slice(&t[..n]);
        if t[n] != 0 || r.ge(&self.m) {
            r.sub_assign(&self.m);
        }
        r
    }

    /// base^exp mod m.
    fn pow(&self, base: &Big, exp: &[u8]) -> Big {
        let n = self.m.n;
        let b = self.mul(base, &self.rr);
        let mut one = Big { l: [0; MAX], n };
        one.l[0] = 1;
        let mut x = self.mul(&one, &self.rr);
        for &byte in strip(exp) {
            for k in (0..8).rev() {
                x = self.mul(&x, &x);
                if (byte >> k) & 1 == 1 {
                    x = self.mul(&x, &b);
                }
            }
        }
        self.mul(&x, &one)
    }
}

/// `sig`^`e` mod `n`, as many bytes as `n` has, into `out`; false if the
/// numbers are not fit for it.
fn public(n: &[u8], e: &[u8], sig: &[u8], out: &mut [u8]) -> bool {
    let n = strip(n);
    let k = n.len();
    if !(64..=MAX * 8).contains(&k) || sig.len() != k || out.len() != k || strip(e).is_empty() {
        return false;
    }
    let limbs = k.div_ceil(8);
    let (Some(m), Some(s)) = (Big::from_be(n, limbs), Big::from_be(sig, limbs)) else {
        return false;
    };
    if s.ge(&m) {
        return false;
    }
    let Some(mont) = Mont::new(m) else {
        return false;
    };
    mont.pow(&s, e).to_be(out);
    true
}

/// `m`^`d` mod `n` (signing, for test tools), into `out` (as long as `n`).
pub fn private(n: &[u8], d: &[u8], m: &[u8], out: &mut [u8]) -> bool {
    public(n, d, m, out)
}

/// The DER prefix of a SHA-256 DigestInfo.
const SHA256_INFO: [u8; 19] = [
    0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01, 0x05,
    0x00, 0x04, 0x20,
];

/// The DER prefixes of SHA-384 and SHA-512 DigestInfos.
const SHA384_INFO: [u8; 19] = [
    0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02, 0x05,
    0x00, 0x04, 0x30,
];
const SHA512_INFO: [u8; 19] = [
    0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03, 0x05,
    0x00, 0x04, 0x40,
];

/// Check a PKCS #1 v1.5 signature over a SHA-256 hash.
pub fn verify_pkcs1_sha256(n: &[u8], e: &[u8], hash: &[u8; 32], sig: &[u8]) -> bool {
    verify_pkcs1(n, e, hash, sig)
}

/// Check a PKCS #1 v1.5 signature over a SHA-256, SHA-384 or SHA-512
/// hash (told apart by its length).
pub fn verify_pkcs1(n: &[u8], e: &[u8], hash: &[u8], sig: &[u8]) -> bool {
    let info: &[u8] = match hash.len() {
        32 => &SHA256_INFO,
        48 => &SHA384_INFO,
        64 => &SHA512_INFO,
        _ => return false,
    };
    let mut em = [0u8; MAX * 8];
    let k = sig.len().min(MAX * 8);
    let em = &mut em[..k];
    let t = info.len() + hash.len();
    if !public(n, e, sig, em) || k < 11 + t {
        return false;
    }
    let ps = k - 3 - t;
    em[0] == 0
        && em[1] == 1
        && em[2..2 + ps].iter().all(|&x| x == 0xff)
        && em[2 + ps] == 0
        && em[3 + ps..3 + ps + info.len()] == *info
        && crate::same(&em[k - hash.len()..], hash)
}

/// Make a PKCS #1 v1.5 message for a SHA-256 hash (`out` as long as the
/// key), for test tools to sign with [`private`].
pub fn pkcs1_sha256_message(hash: &[u8; 32], out: &mut [u8]) {
    let k = out.len();
    out.fill(0xff);
    out[0] = 0;
    out[1] = 1;
    let ps = k - 3 - 19 - 32;
    out[2 + ps] = 0;
    out[3 + ps..3 + ps + 19].copy_from_slice(&SHA256_INFO);
    out[k - 32..].copy_from_slice(hash);
}

/// MGF1 with SHA-256: XOR `out` with the mask from `seed`.
fn mgf1_xor(seed: &[u8], out: &mut [u8]) {
    for (i, chunk) in out.chunks_mut(32).enumerate() {
        let mut h = Sha256::new();
        h.update(seed);
        h.update(&(i as u32).to_be_bytes());
        for (o, x) in chunk.iter_mut().zip(h.finish()) {
            *o ^= x;
        }
    }
}

/// Bits in `n` (the key's modulus).
fn bits(n: &[u8]) -> usize {
    let n = strip(n);
    if n.is_empty() {
        return 0;
    }
    n.len() * 8 - n[0].leading_zeros() as usize
}

/// Check an RSASSA-PSS signature over a SHA-256 hash (MGF1 with SHA-256,
/// any salt length), as TLS 1.3 handshakes use it.
pub fn verify_pss_sha256(n: &[u8], e: &[u8], hash: &[u8; 32], sig: &[u8]) -> bool {
    let mut buf = [0u8; MAX * 8];
    let k = sig.len().min(MAX * 8);
    if !public(n, e, sig, &mut buf[..k]) {
        return false;
    }
    let embits = bits(n) - 1;
    let emlen = embits.div_ceil(8);
    // The message is the last emlen bytes; any before are zero.
    if buf[..k - emlen].iter().any(|&x| x != 0) || emlen < 32 + 2 {
        return false;
    }
    let em = &mut buf[k - emlen..k];
    if em[emlen - 1] != 0xbc {
        return false;
    }
    let (db, rest) = em.split_at_mut(emlen - 32 - 1);
    let h: [u8; 32] = rest[..32].try_into().unwrap();
    let top = 8 * emlen - embits;
    if top > 0 && db[0] >> (8 - top) != 0 {
        return false;
    }
    mgf1_xor(&h, db);
    if top > 0 {
        db[0] &= 0xff >> top;
    }
    let Some(one) = db.iter().position(|&x| x != 0) else {
        return false;
    };
    if db[one] != 1 {
        return false;
    }
    let salt = &db[one + 1..];
    let mut m = Sha256::new();
    m.update(&[0u8; 8]);
    m.update(hash);
    m.update(salt);
    crate::same(&m.finish(), &h)
}

/// Make an RSASSA-PSS message (MGF1 with SHA-256, salt `salt`) for a
/// SHA-256 hash, for test tools to sign with [`private`]: `out` as long as
/// the key, `n` the key's modulus.
pub fn pss_sha256_message(n: &[u8], hash: &[u8; 32], salt: &[u8], out: &mut [u8]) {
    let k = out.len();
    let embits = bits(n) - 1;
    let emlen = embits.div_ceil(8);
    out.fill(0);
    let em = &mut out[k - emlen..];
    let mut m = Sha256::new();
    m.update(&[0u8; 8]);
    m.update(hash);
    m.update(salt);
    let h = m.finish();
    let dblen = emlen - 33;
    let db = &mut em[..dblen];
    db[dblen - salt.len() - 1] = 1;
    db[dblen - salt.len()..].copy_from_slice(salt);
    mgf1_xor(&h, db);
    let top = 8 * emlen - embits;
    if top > 0 {
        db[0] &= 0xff >> top;
    }
    em[dblen..dblen + 32].copy_from_slice(&h);
    em[emlen - 1] = 0xbc;
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn hex(parts: &[&str]) -> Vec<u8> {
        let s: std::string::String = parts.concat();
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    /// A 2048-bit key made with OpenSSL for these tests only, and its
    /// signatures over SHA-256("Alaya checks this").
    fn n() -> Vec<u8> {
        hex(&[
            "c47ccb4b3bfc4ec30184d78b0df6283a4985d2685fd4293ce1d131441e707a8dc7e1109c60491ede8114bfc604a6675d",
            "55e9548afc0a4f1e98cae7d25104b7d2d49fcc80bb7e0a7ae62d946eafb7f2fd93de3bf8a26682b41f86704d22d9580c",
            "4550d30b5f821fa7cb1465fd849ddcb47ef5611fb65521aa8846046b6048d0c4a830e647ed5d6d94f1e70a5b33a95463",
            "04089bd9864a25820c4c7a7e5265db6be47510207783ca340bc84e59b7c8cce013335a9005ac78d5f0d9e7c2922b4374",
            "e28bdd9c9a2e6d4213f634f12bb4f6e56fece42807330c167daf092087de4cdeb5e9c64cf5e1c298f82c66e8f0258b9c",
            "949b17417bcaccb83fc523cadba82537",
        ])
    }
    fn d() -> Vec<u8> {
        hex(&[
            "0d9b400f62045ddbe92e04286ffb678669c85242c212bf6c4f8d9ca61a9edab86e155580ceb6218f724c37df843b95c0",
            "2e8e82e3ebace1bfbd004814c0b6dd4299fb703e4b3d8b8793e0522811690bf2fd70baa1c41fe9d5d95d0647d682f5dd",
            "9bab362cd27200b3d8e9fd0a14f5ed9908e055d7cc0391da42523eef6f47d0ea68f35340e448b76596c3f96f9a3ed15e",
            "ef29a8791409a04ba4f8bab96125125c1df057ab4c01767fcda75e3b37a592251d30e5eee3f92239aac3f9d767e19cd4",
            "4cdd8b6e3a19dbc3ffb26ea90c92c5186bb09e41a0d7356c329a6116d4efc6d85793698e2b42a05952679e5ef71af75a",
            "9db79a6cd40637c0cc3330a82fa01999",
        ])
    }
    const E: [u8; 3] = [1, 0, 1];

    #[test]
    fn openssl_signatures_check() {
        let h = crate::sha256(b"Alaya checks this");
        let pk1 = hex(&[
            "4830132616d046554cc1205018f496c84cf1bc0e5c45af182179e6d6bd4bc637c87242d9e57e6ef64f5dc03d5f571963",
            "69757b518f20541d2dc7b61e5642530cb32a5083ad349e75136bc6861c98a415105a594ed7a9dc1bc0593cba1119c618",
            "bf8a59fa33553b78e038141f7d2d70952485856d2bd2392cf7dc536a79183facc9dfe83e02e67b5aa7b82060ac784a7e",
            "23f96f25d74a46e8a0fd98a7ca55eaa5afda04c65c1a89511bb00c4b3979a790d20c16e66f4e28533c639b1827428fd6",
            "78c6f8e8cefc873d052ff48a6e5e2e227188471b3aadeefd8362ce0be5cec170ba925c7a9e4b80ebcde9961fa4b9a482",
            "e9e1bfc331fad8de9738f2d9644d0726",
        ]);
        let pss = hex(&[
            "0be5ec48c5de23671c6202910914fe7f7ddae012c4d8e1ffd30819a7e4d9e06d92b608019956234277b090b2d4918780",
            "9463b05f47d6da3f3b555d952eb1384c6c9038a898050acd4ef91a23126740a258165db196dfa65cb502618a10c0d52e",
            "2a60df06df2074932fc14b1b64767abfe28ad57bfb2d86354c86e25e973d478b4356b8239ce04c292fd6c63103205b32",
            "d70952cd1c4fc8a1a515914d863eee185d31c1ee1c0803ec95a5f6584b54cc6243409202bcc1f5cfffe176f257ead08c",
            "0ac9de5642b9e939041735d8a1905b892466e5fe43ac256c0564be37bd95f2cf8f1c728112adae74f1187cb0e06a6214",
            "b1a1590c465fd877ad01dfe5a24eed8a",
        ]);
        assert!(verify_pkcs1_sha256(&n(), &E, &h, &pk1));
        assert!(verify_pss_sha256(&n(), &E, &h, &pss));
        assert!(!verify_pkcs1_sha256(&n(), &E, &h, &pss));
        assert!(!verify_pss_sha256(&n(), &E, &h, &pk1));
        let other = crate::sha256(b"Alaya checks that");
        assert!(!verify_pkcs1_sha256(&n(), &E, &other, &pk1));
        assert!(!verify_pss_sha256(&n(), &E, &other, &pss));
        let mut bad = pk1.clone();
        bad[100] ^= 4;
        assert!(!verify_pkcs1_sha256(&n(), &E, &h, &bad));
    }

    #[test]
    fn own_signatures_check() {
        let h = crate::sha256(b"made here");
        let mut m = [0u8; 256];
        let mut sig = [0u8; 256];
        pkcs1_sha256_message(&h, &mut m);
        assert!(private(&n(), &d(), &m, &mut sig));
        assert!(verify_pkcs1_sha256(&n(), &E, &h, &sig));
        pss_sha256_message(&n(), &h, &[7u8; 32], &mut m);
        assert!(private(&n(), &d(), &m, &mut sig));
        assert!(verify_pss_sha256(&n(), &E, &h, &sig));
    }
}
