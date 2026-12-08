// SPDX-License-Identifier: GPL-3.0-only
//! ChaCha20-Poly1305 (RFC 8439): the scrambling Alaya's secure
//! connections use (TLS 1.3, milestone 8b, step 5d). Written to take the
//! same time whatever the key and the bytes are.

fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

/// One 64-byte ChaCha20 block.
pub fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let w = |b: &[u8], i: usize| u32::from_le_bytes(b[4 * i..4 * i + 4].try_into().unwrap());
    let mut s = [0u32; 16];
    s[..4].copy_from_slice(&[0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574]);
    for i in 0..8 {
        s[4 + i] = w(key, i);
    }
    s[12] = counter;
    for i in 0..3 {
        s[13 + i] = w(nonce, i);
    }
    let start = s;
    for _ in 0..10 {
        quarter(&mut s, 0, 4, 8, 12);
        quarter(&mut s, 1, 5, 9, 13);
        quarter(&mut s, 2, 6, 10, 14);
        quarter(&mut s, 3, 7, 11, 15);
        quarter(&mut s, 0, 5, 10, 15);
        quarter(&mut s, 1, 6, 11, 12);
        quarter(&mut s, 2, 7, 8, 13);
        quarter(&mut s, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[4 * i..4 * i + 4].copy_from_slice(&s[i].wrapping_add(start[i]).to_le_bytes());
    }
    out
}

/// XOR `data` with the ChaCha20 stream from block `counter` on.
pub fn chacha20(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    for (i, chunk) in data.chunks_mut(64).enumerate() {
        let k = chacha20_block(key, counter.wrapping_add(i as u32), nonce);
        for (d, x) in chunk.iter_mut().zip(k) {
            *d ^= x;
        }
    }
}

/// Poly1305, 44-bit limbs.
pub struct Poly1305 {
    r: [u64; 3],
    h: [u64; 3],
    pad: [u64; 2],
    buf: [u8; 16],
    have: usize,
}

const M44: u64 = (1 << 44) - 1;
const M42: u64 = (1 << 42) - 1;

impl Poly1305 {
    pub fn new(key: &[u8; 32]) -> Poly1305 {
        let t0 = u64::from_le_bytes(key[0..8].try_into().unwrap());
        let t1 = u64::from_le_bytes(key[8..16].try_into().unwrap());
        Poly1305 {
            r: [
                t0 & 0xffc_0fff_ffff,
                ((t0 >> 44) | (t1 << 20)) & 0xfff_ffc0_ffff,
                (t1 >> 24) & 0x00f_ffff_fc0f,
            ],
            h: [0; 3],
            pad: [
                u64::from_le_bytes(key[16..24].try_into().unwrap()),
                u64::from_le_bytes(key[24..32].try_into().unwrap()),
            ],
            buf: [0; 16],
            have: 0,
        }
    }

    fn block(&mut self, m: &[u8; 16], hibit: u64) {
        let [r0, r1, r2] = self.r.map(u128::from);
        let s1 = r1 * (5 << 2);
        let s2 = r2 * (5 << 2);
        let t0 = u64::from_le_bytes(m[0..8].try_into().unwrap());
        let t1 = u64::from_le_bytes(m[8..16].try_into().unwrap());
        let mut h0 = self.h[0] + (t0 & M44);
        let mut h1 = self.h[1] + (((t0 >> 44) | (t1 << 20)) & M44);
        let mut h2 = self.h[2] + (((t1 >> 24) & M42) | (hibit << 40));
        let (a0, a1, a2) = (u128::from(h0), u128::from(h1), u128::from(h2));
        let d0 = a0 * r0 + a1 * s2 + a2 * s1;
        let d1 = a0 * r1 + a1 * r0 + a2 * s2;
        let d2 = a0 * r2 + a1 * r1 + a2 * r0;
        let mut c = (d0 >> 44) as u64;
        h0 = d0 as u64 & M44;
        let d1 = d1 + u128::from(c);
        c = (d1 >> 44) as u64;
        h1 = d1 as u64 & M44;
        let d2 = d2 + u128::from(c);
        c = (d2 >> 42) as u64;
        h2 = d2 as u64 & M42;
        h0 += c * 5;
        c = h0 >> 44;
        h0 &= M44;
        h1 += c;
        self.h = [h0, h1, h2];
    }

    pub fn update(&mut self, mut data: &[u8]) {
        if self.have > 0 {
            let n = (16 - self.have).min(data.len());
            self.buf[self.have..self.have + n].copy_from_slice(&data[..n]);
            self.have += n;
            data = &data[n..];
            if self.have < 16 {
                return;
            }
            let b = self.buf;
            self.block(&b, 1);
            self.have = 0;
        }
        while data.len() >= 16 {
            self.block(data[..16].try_into().unwrap(), 1);
            data = &data[16..];
        }
        self.buf[..data.len()].copy_from_slice(data);
        self.have = data.len();
    }

    /// Pad to 16 bytes with zeros (as the AEAD does between parts).
    fn pad16(&mut self) {
        if self.have > 0 {
            self.update(&[0u8; 16][..16 - self.have]);
        }
    }

    pub fn finish(mut self) -> [u8; 16] {
        if self.have > 0 {
            let mut b = [0u8; 16];
            b[..self.have].copy_from_slice(&self.buf[..self.have]);
            b[self.have] = 1;
            self.block(&b, 0);
        }
        let [mut h0, mut h1, mut h2] = self.h;
        let mut c = h1 >> 44;
        h1 &= M44;
        h2 += c;
        c = h2 >> 42;
        h2 &= M42;
        h0 += c * 5;
        c = h0 >> 44;
        h0 &= M44;
        h1 += c;
        c = h1 >> 44;
        h1 &= M44;
        h2 += c;
        c = h2 >> 42;
        h2 &= M42;
        h0 += c * 5;
        c = h0 >> 44;
        h0 &= M44;
        h1 += c;
        // h - p, chosen without branching.
        let mut g0 = h0 + 5;
        c = g0 >> 44;
        g0 &= M44;
        let mut g1 = h1 + c;
        c = g1 >> 44;
        g1 &= M44;
        let g2 = h2.wrapping_add(c).wrapping_sub(1 << 42);
        let mask = (g2 >> 63).wrapping_sub(1);
        let g0 = (h0 & !mask) | (g0 & mask);
        let g1 = (h1 & !mask) | (g1 & mask);
        let g2 = (h2 & !mask) | (g2 & mask);
        // + pad.
        let t0 = self.pad[0];
        let t1 = self.pad[1];
        let mut h0 = g0 + (t0 & M44);
        c = h0 >> 44;
        h0 &= M44;
        let mut h1 = g1 + (((t0 >> 44) | (t1 << 20)) & M44) + c;
        c = h1 >> 44;
        h1 &= M44;
        let h2 = (g2 + ((t1 >> 24) & M42) + c) & M42;
        let lo = h0 | (h1 << 44);
        let hi = (h1 >> 20) | (h2 << 24);
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&lo.to_le_bytes());
        out[8..].copy_from_slice(&hi.to_le_bytes());
        out
    }
}

fn tag(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], text: &[u8]) -> [u8; 16] {
    let block = chacha20_block(key, 0, nonce);
    let mut p = Poly1305::new(block[..32].try_into().unwrap());
    p.update(aad);
    p.pad16();
    p.update(text);
    p.pad16();
    let mut lens = [0u8; 16];
    lens[..8].copy_from_slice(&(aad.len() as u64).to_le_bytes());
    lens[8..].copy_from_slice(&(text.len() as u64).to_le_bytes());
    p.update(&lens);
    p.finish()
}

/// Scramble `data` in place; returns the 16-byte tag that goes after it.
pub fn seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> [u8; 16] {
    chacha20(key, 1, nonce, data);
    tag(key, nonce, aad, data)
}

/// Check `tag` and unscramble `data` in place; false (and `data` left
/// scrambled) if anything was changed.
pub fn open(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], data: &mut [u8], t: &[u8; 16]) -> bool {
    if !crate::same(&tag(key, nonce, aad, data), t) {
        return false;
    }
    chacha20(key, 1, nonce, data);
    true
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::String;
    use std::vec::Vec;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn poly1305_rfc8439() {
        let key: [u8; 32] = hex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b")
            .try_into()
            .unwrap();
        let mut p = Poly1305::new(&key);
        p.update(b"Cryptographic Forum ");
        p.update(b"Research Group");
        assert_eq!(p.finish().to_vec(), hex("a8061dc1305136c6c22b8baf0c0127a9"));
    }

    #[test]
    fn aead_rfc8439() {
        let key: [u8; 32] = hex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f")
            .try_into()
            .unwrap();
        let nonce: [u8; 12] = hex("070000004041424344454647").try_into().unwrap();
        let aad = hex("50515253c0c1c2c3c4c5c6c7");
        let plain = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let mut d = plain.to_vec();
        let t = seal(&key, &nonce, &aad, &mut d);
        assert_eq!(
            d,
            hex(
                "d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6
                 3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36
                 92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc
                 3ff4def08e4b7a9de576d26586cec64b6116"
            )
        );
        assert_eq!(t.to_vec(), hex("1ae10b594f09e26a7e902ecbd0600691"));
        assert!(open(&key, &nonce, &aad, &mut d, &t));
        assert_eq!(&d[..], &plain[..]);
        d[3] ^= 1;
        assert!(!open(&key, &nonce, &aad, &mut d, &t));
    }
}
