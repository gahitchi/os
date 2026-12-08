// SPDX-License-Identifier: GPL-3.0-only
//! Reading certificates (X.509 in DER) and checking a server's chain of
//! them up to one of a few fixed roots.

use alloc::vec::Vec;

use alaya_crypto::rsa;

/// One DER element: its tag, its contents, and what follows it.
fn element(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *b.first()?;
    let first = *b.get(1)?;
    let (len, head) = if first < 0x80 {
        (first as usize, 2)
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..n {
            len = (len << 8) | *b.get(2 + i)? as usize;
        }
        (len, 2 + n)
    };
    let end = head.checked_add(len)?;
    Some((tag, b.get(head..end)?, b.get(end..)?))
}

/// Elements in a row.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn next(&mut self) -> Option<(u8, &'a [u8])> {
        let (t, c, rest) = element(self.0)?;
        self.0 = rest;
        Some((t, c))
    }

    /// The next element, whole (tag and length too), and its contents.
    fn next_raw(&mut self) -> Option<(u8, &'a [u8], &'a [u8])> {
        let before = self.0;
        let (t, c, rest) = element(before)?;
        self.0 = rest;
        Some((t, c, &before[..before.len() - rest.len()]))
    }

    fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        match self.next()? {
            (t, c) if t == tag => Some(c),
            _ => None,
        }
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

const SEQ: u8 = 0x30;

/// What a certificate is signed with.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SigAlg {
    RsaSha256,
    RsaSha384,
    RsaSha512,
    /// Anything else (ECDSA, ...): not checked by Alaya yet.
    Other,
}

/// An RSA public key.
#[derive(Clone, Copy, Debug)]
pub struct RsaKey<'a> {
    pub n: &'a [u8],
    pub e: &'a [u8],
}

/// A certificate, read.
pub struct Cert<'a> {
    /// What is signed.
    pub tbs: &'a [u8],
    pub sig_alg: SigAlg,
    pub sig: &'a [u8],
    /// Names, as DER (compared whole).
    pub issuer: &'a [u8],
    pub subject: &'a [u8],
    /// Valid from and until (seconds since 1970).
    pub not_before: u64,
    pub not_after: u64,
    /// Its RSA key (None: another kind of key).
    pub key: Option<RsaKey<'a>>,
    /// May sign other certificates.
    pub ca: bool,
    /// The host names it is for (subjectAltName dNSName).
    pub names: Vec<&'a str>,
}

const OID_RSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const OID_RSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
const OID_RSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_BASIC: &[u8] = &[0x55, 0x1d, 0x13];
const OID_ALT_NAMES: &[u8] = &[0x55, 0x1d, 0x11];

fn read_sig_alg(alg: &[u8]) -> Option<SigAlg> {
    let oid = Reader(alg).expect(0x06)?;
    Some(match oid {
        OID_RSA_SHA256 => SigAlg::RsaSha256,
        OID_RSA_SHA384 => SigAlg::RsaSha384,
        OID_RSA_SHA512 => SigAlg::RsaSha512,
        _ => SigAlg::Other,
    })
}

/// Days since 1970-01-01 of a date (proleptic Gregorian).
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// UTCTime (0x17) or GeneralizedTime (0x18), as seconds since 1970.
fn time(tag: u8, c: &[u8]) -> Option<u64> {
    let digits = |s: &[u8]| -> Option<i64> {
        let mut v = 0i64;
        for &x in s {
            if !x.is_ascii_digit() {
                return None;
            }
            v = v * 10 + i64::from(x - b'0');
        }
        Some(v)
    };
    let (y, rest) = match tag {
        0x17 if c.len() == 13 => {
            let y = digits(&c[..2])?;
            (if y < 50 { 2000 + y } else { 1900 + y }, &c[2..])
        }
        0x18 if c.len() == 15 => (digits(&c[..4])?, &c[4..]),
        _ => return None,
    };
    if rest[10] != b'Z' {
        return None;
    }
    let (mo, d, h, mi, s) = (
        digits(&rest[0..2])?,
        digits(&rest[2..4])?,
        digits(&rest[4..6])?,
        digits(&rest[6..8])?,
        digits(&rest[8..10])?,
    );
    let t = days(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s;
    u64::try_from(t).ok()
}

/// Read a certificate.
pub fn parse(der: &[u8]) -> Option<Cert<'_>> {
    let mut top = Reader(Reader(der).expect(SEQ)?);
    let (t, tbs_c, tbs) = top.next_raw()?;
    if t != SEQ {
        return None;
    }
    let sig_alg = read_sig_alg(top.expect(SEQ)?)?;
    let sig = top.expect(0x03)?;
    let sig = sig.strip_prefix(&[0])?;
    let mut r = Reader(tbs_c);
    // Version [0], optional.
    if r.0.first() == Some(&0xa0) {
        r.next()?;
    }
    r.next()?; // serial
    let inner_alg = read_sig_alg(r.expect(SEQ)?)?;
    if inner_alg != sig_alg {
        return None;
    }
    let (_, _, issuer) = r.next_raw()?;
    let mut valid = Reader(r.expect(SEQ)?);
    let (t1, c1) = valid.next()?;
    let (t2, c2) = valid.next()?;
    let (not_before, not_after) = (time(t1, c1)?, time(t2, c2)?);
    let (_, _, subject) = r.next_raw()?;
    let mut spki = Reader(r.expect(SEQ)?);
    let key_alg = Reader(spki.expect(SEQ)?).expect(0x06)?;
    let bits = spki.expect(0x03)?;
    let key = if key_alg == OID_RSA {
        let mut k = Reader(Reader(bits.strip_prefix(&[0])?).expect(SEQ)?);
        Some(RsaKey {
            n: k.expect(0x02)?,
            e: k.expect(0x02)?,
        })
    } else {
        None
    };
    let mut ca = false;
    let mut names = Vec::new();
    while !r.is_empty() {
        let (t, c) = r.next()?;
        if t != 0xa3 {
            continue;
        }
        let mut exts = Reader(Reader(c).expect(SEQ)?);
        while !exts.is_empty() {
            let mut ext = Reader(exts.expect(SEQ)?);
            let oid = ext.expect(0x06)?;
            let (mut t, mut v) = ext.next()?;
            if t == 0x01 {
                // critical flag
                (t, v) = ext.next()?;
            }
            if t != 0x04 {
                return None;
            }
            if oid == OID_BASIC {
                let mut b = Reader(Reader(v).expect(SEQ)?);
                if let Some((0x01, c)) = b.next() {
                    ca = c == [0xff];
                }
            } else if oid == OID_ALT_NAMES {
                let mut alt = Reader(Reader(v).expect(SEQ)?);
                while let Some((t, c)) = alt.next() {
                    if t == 0x82
                        && let Ok(s) = core::str::from_utf8(c)
                    {
                        names.push(s);
                    }
                }
            }
        }
    }
    Some(Cert {
        tbs,
        sig_alg,
        sig,
        issuer,
        subject,
        not_before,
        not_after,
        key,
        ca,
        names,
    })
}

/// Did `key` sign `c`?
fn signed_by(c: &Cert, key: &RsaKey) -> bool {
    match c.sig_alg {
        SigAlg::RsaSha256 => rsa::verify_pkcs1(key.n, key.e, &alaya_crypto::sha256(c.tbs), c.sig),
        SigAlg::RsaSha384 => {
            rsa::verify_pkcs1(key.n, key.e, &alaya_crypto::ed25519::sha384(c.tbs), c.sig)
        }
        SigAlg::RsaSha512 => {
            rsa::verify_pkcs1(key.n, key.e, &alaya_crypto::ed25519::sha512(c.tbs), c.sig)
        }
        SigAlg::Other => false,
    }
}

/// Is a certificate for `name` good for `host` (one `*.` on the left
/// stands for one label)?
fn name_fits(name: &str, host: &str) -> bool {
    if name.eq_ignore_ascii_case(host) {
        return true;
    }
    match (name.strip_prefix("*."), host.split_once('.')) {
        (Some(rest), Some((label, host_rest))) => {
            !label.is_empty() && rest.contains('.') && rest.eq_ignore_ascii_case(host_rest)
        }
        _ => false,
    }
}

/// Why a server's certificates were refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Refused {
    /// Not readable.
    Broken,
    /// Not for the host asked for.
    WrongName,
    /// Out of date (or not yet valid).
    Expired,
    /// A signature that does not check, or a signer that may not sign.
    BadSignature,
    /// Leads to no root Alaya trusts.
    UnknownRoot,
    /// A key or signature kind Alaya does not check yet.
    Unsupported,
}

/// Check a server's chain (`certs[0]` is the server's own) for `host`
/// at time `now`, up to one of `roots` (root certificates, DER). The
/// server's key comes back.
pub fn check_chain<'a>(
    certs: &[&'a [u8]],
    roots: &[&[u8]],
    host: &str,
    now: u64,
) -> Result<RsaKey<'a>, Refused> {
    let parsed: Vec<Cert<'a>> = certs
        .iter()
        .map(|c| parse(c).ok_or(Refused::Broken))
        .collect::<Result<_, _>>()?;
    let leaf = parsed.first().ok_or(Refused::Broken)?;
    if !leaf.names.iter().any(|n| name_fits(n, host)) {
        return Err(Refused::WrongName);
    }
    let leaf_key = leaf.key.ok_or(Refused::Unsupported)?;
    let roots: Vec<Cert> = roots.iter().filter_map(|r| parse(r)).collect();
    let mut at = 0;
    // At most five steps up.
    for _ in 0..6 {
        let c = &parsed[at];
        if now < c.not_before || now > c.not_after {
            return Err(Refused::Expired);
        }
        if c.sig_alg == SigAlg::Other {
            return Err(Refused::Unsupported);
        }
        // Signed by a root?
        for r in &roots {
            if r.subject == c.issuer
                && let Some(k) = r.key
                && now <= r.not_after
                && signed_by(c, &k)
            {
                return Ok(leaf_key);
            }
        }
        // Else by the next certificate the server sent.
        let Some((i, up)) = parsed
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, p)| p.subject == c.issuer)
        else {
            return Err(Refused::UnknownRoot);
        };
        let Some(k) = up.key else {
            return Err(Refused::Unsupported);
        };
        if !up.ca || !signed_by(c, &k) {
            return Err(Refused::BadSignature);
        }
        at = i;
    }
    Err(Refused::UnknownRoot)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(days(1970, 1, 1), 0);
        assert_eq!(time(0x17, b"000101000000Z"), Some(946_684_800));
        assert_eq!(
            time(0x18, b"20361222000000Z").map(|t| t > 2_000_000_000),
            Some(true)
        );
    }

    #[test]
    fn roots_read_and_sign_themselves() {
        for der in crate::ROOTS {
            let c = parse(der).expect("a root reads");
            assert!(c.ca);
            assert_eq!(c.subject, c.issuer);
            assert!(signed_by(&c, &c.key.unwrap()), "root signs itself");
        }
    }

    #[test]
    fn names() {
        assert!(name_fits("*.googleapis.com", "storage.googleapis.com"));
        assert!(!name_fits("*.googleapis.com", "a.b.googleapis.com"));
        assert!(!name_fits("*.com", "googleapis.com"));
        assert!(name_fits("alaya.test", "ALAYA.test"));
    }
}
