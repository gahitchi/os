// SPDX-License-Identifier: GPL-3.0-only
//! Alaya's network (milestone 8b, step 4; decision 180): the one program
//! that owns the network card and speaks the internet's protocols.
//!
//! It asks the network for an address (DHCP), finds its neighbours (ARP),
//! answers pings, and keeps sockets for the programs that may use the
//! network: TCP connections, UDP and pings, each owned by one channel
//! (the badge of the caller's handle) and never seen by another. Every
//! call is answered at once; a caller that wants to wait asks again.
//!
//! What it does not do yet: take connections from outside (nothing
//! listens), IPv6, fragments, and renewing an address after its lease.

#![no_std]
#![no_main]

extern crate alloc;

mod card;
mod tcp;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use alaya_programs::net as n;
use alaya_sys::abi::{StartInfo, start};
use alaya_sys::rt::{self, Mem};
use alaya_sys::{Msg, MsgInfo, say};

use card::Card;
use tcp::{Out, Tcp};

alaya_sys::entry!(main);
alaya_sys::heap!();

const IRQ_BIT: u64 = 1;
const TICK_BIT: u64 = 2;
const SOCKETS: usize = 64;
const BROADCAST: u32 = 0xffff_ffff;
/// Datagrams a UDP socket keeps until they are read.
const UDP_QUEUE: usize = 32;
const ARP_WAIT_MS: u64 = 3_000;
const FIRST_PORT: u16 = 49_152;
/// The network program's own ports: names questions, time questions.
const MY_NAMES_PORT: u16 = 40_053;
const MY_TIME_PORT: u16 = 40_123;
/// Seconds from 1900 (the time protocol's start) to 1970.
const NTP_TO_UNIX: u64 = 2_208_988_800;
/// The time server asked by default (its address from the names server).
const TIME_NAME: &str = "pool.ntp.org";

const ETH_IP: u16 = 0x0800;
const ETH_ARP: u16 = 0x0806;
const P_ICMP: u8 = 1;
const P_TCP: u8 = 6;
const P_UDP: u8 = 17;

enum What {
    Tcp(Tcp),
    Udp(VecDeque<(u32, u16, Vec<u8>)>),
    /// Echo request sent at this time; the round trip in µs once back.
    Ping(u64, Option<u64>),
}

struct Sock {
    channel: u64,
    lport: u16,
    rip: u32,
    rport: u16,
    what: What,
    /// The caller closed it; it goes once TCP is done.
    closed: bool,
    /// Bytes the caller sent and received on it.
    sent: u64,
    got: u64,
}

#[derive(PartialEq, Eq)]
enum Dhcp {
    Discover,
    Request { offered: u32, server: u32 },
    Bound,
}

struct Net {
    card: Card,
    mac: [u8; 6],
    ip: u32,
    mask: u32,
    router: u32,
    names: u32,
    names_port: u16,
    dhcp: Dhcp,
    xid: u32,
    dhcp_at: u64,
    arp: Vec<(u32, [u8; 6])>,
    /// IP packets waiting for a neighbour's address: (next hop, packet,
    /// given up at).
    waiting: Vec<(u32, Vec<u8>, u64)>,
    socks: Vec<Option<Sock>>,
    /// The time server (address, port; address 0: look it up), the time
    /// of day it gave (ms since 1970, at our ms since boot), when to ask
    /// next, and how long to wait after that.
    time_server: (u32, u16),
    time: Option<(u64, u64)>,
    time_at: u64,
    time_wait: u64,
    time_asked: u64,
    next_port: u16,
    ip_id: u16,
    seed: u64,
}

fn sum16(data: &[u8], mut acc: u32) -> u32 {
    let mut i = 0;
    while i + 1 < data.len() {
        acc += u32::from(u16::from_be_bytes([data[i], data[i + 1]]));
        i += 2;
    }
    if i < data.len() {
        acc += u32::from(data[i]) << 8;
    }
    acc
}

fn fold(mut acc: u32) -> u16 {
    while acc > 0xffff {
        acc = (acc & 0xffff) + (acc >> 16);
    }
    !(acc as u16)
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The pseudo header TCP and UDP sums cover.
fn pseudo(src: u32, dst: u32, proto: u8, len: usize) -> u32 {
    let mut p = [0u8; 12];
    p[..4].copy_from_slice(&src.to_be_bytes());
    p[4..8].copy_from_slice(&dst.to_be_bytes());
    p[9] = proto;
    p[10..].copy_from_slice(&(len as u16).to_be_bytes());
    sum16(&p, 0)
}

fn xfer(channel: u64) -> &'static mut [u8] {
    let base = n::XFER + (channel % n::CHANNELS) * n::XFER_PAGES * 4096;
    // SAFETY: Alaya maps every channel's transfer pages here, writable,
    // before starting the network program.
    unsafe { core::slice::from_raw_parts_mut(base as *mut u8, n::XFER_BYTES) }
}

/// A names question (type A) for `name`, with id `id`.
fn question(id: u16, name: &str) -> Vec<u8> {
    let mut q = Vec::from(id.to_be_bytes());
    q.extend_from_slice(&[1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for part in name.split('.') {
        q.push(part.len() as u8);
        q.extend_from_slice(part.as_bytes());
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]);
    q
}

/// Skip a name in a names message (labels or a pointer) from `at`.
fn skip_name(b: &[u8], mut at: usize) -> Option<usize> {
    loop {
        let len = *b.get(at)?;
        if len & 0xc0 == 0xc0 {
            return Some(at + 2);
        }
        if len == 0 {
            return Some(at + 1);
        }
        at += 1 + usize::from(len);
    }
}

/// The first IPv4 address in a names answer.
fn first_address(b: &[u8]) -> Option<u32> {
    if b.len() < 12 || b[2] & 0x80 == 0 || b[3] & 15 != 0 {
        return None;
    }
    let (questions, answers) = (be16(b, 4), be16(b, 6));
    let mut at = 12;
    for _ in 0..questions {
        at = skip_name(b, at)? + 4;
    }
    for _ in 0..answers {
        at = skip_name(b, at)?;
        let kind = be16(b.get(at..at + 2)?, 0);
        let len = usize::from(be16(b.get(at + 8..at + 10)?, 0));
        let data = b.get(at + 10..at + 10 + len)?;
        if kind == 1 && len == 4 {
            return Some(be32(data, 0));
        }
        at += 10 + len;
    }
    None
}

impl Net {
    fn rand(&mut self) -> u32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed ^ alaya_sys::clock()) as u32
    }

    // ---- sending ----

    fn send_eth(&mut self, to: [u8; 6], kind: u16, payload: &[u8]) {
        let mut f = Vec::with_capacity(14 + payload.len());
        f.extend_from_slice(&to);
        f.extend_from_slice(&self.mac);
        f.extend_from_slice(&kind.to_be_bytes());
        f.extend_from_slice(payload);
        while f.len() < 60 {
            f.push(0);
        }
        self.card.send(&f);
    }

    fn send_arp(&mut self, op: u16, to_mac: [u8; 6], to_ip: u32) {
        let mut a = [0u8; 28];
        a[..8].copy_from_slice(&[0, 1, 8, 0, 6, 4, 0, op as u8]);
        a[8..14].copy_from_slice(&self.mac);
        a[14..18].copy_from_slice(&self.ip.to_be_bytes());
        a[18..24].copy_from_slice(&if op == 1 { [0; 6] } else { to_mac });
        a[24..28].copy_from_slice(&to_ip.to_be_bytes());
        let dst = if op == 1 { [0xff; 6] } else { to_mac };
        self.send_eth(dst, ETH_ARP, &a);
    }

    /// Wrap `payload` in an IPv4 header and send it towards `dst`.
    fn send_ip(&mut self, dst: u32, proto: u8, payload: &[u8], now: u64) {
        let mut p = Vec::with_capacity(20 + payload.len());
        let total = (20 + payload.len()) as u16;
        self.ip_id = self.ip_id.wrapping_add(1);
        p.extend_from_slice(&[0x45, 0]);
        p.extend_from_slice(&total.to_be_bytes());
        p.extend_from_slice(&self.ip_id.to_be_bytes());
        p.extend_from_slice(&[0x40, 0, 64, proto, 0, 0]);
        p.extend_from_slice(&self.ip.to_be_bytes());
        p.extend_from_slice(&dst.to_be_bytes());
        let s = fold(sum16(&p[..20], 0));
        p[10..12].copy_from_slice(&s.to_be_bytes());
        p.extend_from_slice(payload);
        if dst == BROADCAST {
            self.send_eth([0xff; 6], ETH_IP, &p);
            return;
        }
        let hop = if dst & self.mask == self.ip & self.mask {
            dst
        } else {
            self.router
        };
        if let Some(&(_, mac)) = self.arp.iter().find(|a| a.0 == hop) {
            self.send_eth(mac, ETH_IP, &p);
            return;
        }
        if !self.waiting.iter().any(|w| w.0 == hop) {
            self.send_arp(1, [0; 6], hop);
        }
        if self.waiting.len() < 32 {
            self.waiting.push((hop, p, now + ARP_WAIT_MS));
        }
    }

    fn send_udp(&mut self, sport: u16, dst: u32, dport: u16, data: &[u8], now: u64) {
        let len = 8 + data.len();
        let mut u = Vec::with_capacity(len);
        u.extend_from_slice(&sport.to_be_bytes());
        u.extend_from_slice(&dport.to_be_bytes());
        u.extend_from_slice(&(len as u16).to_be_bytes());
        u.extend_from_slice(&[0, 0]);
        u.extend_from_slice(data);
        let mut s = fold(sum16(&u, pseudo(self.ip, dst, P_UDP, len)));
        if s == 0 {
            s = 0xffff;
        }
        u[6..8].copy_from_slice(&s.to_be_bytes());
        self.send_ip(dst, P_UDP, &u, now);
    }

    fn send_tcp(&mut self, sport: u16, dst: u32, dport: u16, o: &Out, now: u64) {
        let opts = if o.mss.is_some() { 4 } else { 0 };
        let len = 20 + opts + o.data.len();
        let mut t = Vec::with_capacity(len);
        t.extend_from_slice(&sport.to_be_bytes());
        t.extend_from_slice(&dport.to_be_bytes());
        t.extend_from_slice(&o.seq.to_be_bytes());
        t.extend_from_slice(&o.ack.to_be_bytes());
        t.push(((20 + opts) as u8 / 4) << 4);
        t.push(o.flags);
        t.extend_from_slice(&o.window.to_be_bytes());
        t.extend_from_slice(&[0, 0, 0, 0]);
        if let Some(m) = o.mss {
            t.extend_from_slice(&[2, 4]);
            t.extend_from_slice(&m.to_be_bytes());
        }
        t.extend_from_slice(&o.data);
        let s = fold(sum16(&t, pseudo(self.ip, dst, P_TCP, len)));
        t[16..18].copy_from_slice(&s.to_be_bytes());
        self.send_ip(dst, P_TCP, &t, now);
    }

    fn send_ping(&mut self, dst: u32, id: u16, now: u64) {
        let mut e = Vec::from([8u8, 0, 0, 0]);
        e.extend_from_slice(&id.to_be_bytes());
        e.extend_from_slice(&1u16.to_be_bytes());
        e.extend_from_slice(b"alaya ping");
        let s = fold(sum16(&e, 0));
        e[2..4].copy_from_slice(&s.to_be_bytes());
        self.send_ip(dst, P_ICMP, &e, now);
    }

    // ---- DHCP ----

    fn dhcp_send(&mut self, now: u64) {
        let mut b = Vec::from([0u8; 240]);
        b[..4].copy_from_slice(&[1, 1, 6, 0]);
        b[4..8].copy_from_slice(&self.xid.to_be_bytes());
        b[10] = 0x80; // answer by broadcast: we have no address yet
        b[28..34].copy_from_slice(&self.mac);
        b[236..240].copy_from_slice(&[99, 130, 83, 99]);
        match self.dhcp {
            Dhcp::Discover => b.extend_from_slice(&[53, 1, 1]),
            Dhcp::Request { offered, server } => {
                b.extend_from_slice(&[53, 1, 3, 50, 4]);
                b.extend_from_slice(&offered.to_be_bytes());
                b.extend_from_slice(&[54, 4]);
                b.extend_from_slice(&server.to_be_bytes());
            }
            Dhcp::Bound => return,
        }
        // Ask for: mask, router, names server.
        b.extend_from_slice(&[55, 3, 1, 3, 6, 255]);
        let ip = self.ip;
        self.ip = 0;
        self.send_udp(68, BROADCAST, 67, &b, now);
        self.ip = ip;
        self.dhcp_at = now + 2_000;
    }

    fn dhcp_input(&mut self, b: &[u8], now: u64) {
        if b.len() < 240 || b[0] != 2 || be32(b, 4) != self.xid || b[236..240] != [99, 130, 83, 99]
        {
            return;
        }
        let yours = be32(b, 16);
        let (mut kind, mut mask, mut router, mut names, mut server) = (0, 0, 0, 0, 0);
        let mut i = 240;
        while i + 1 < b.len() && b[i] != 255 {
            if b[i] == 0 {
                i += 1;
                continue;
            }
            let (code, len) = (b[i], usize::from(b[i + 1]));
            let v = &b[(i + 2).min(b.len())..(i + 2 + len).min(b.len())];
            let word = || if v.len() >= 4 { be32(v, 0) } else { 0 };
            match code {
                53 if !v.is_empty() => kind = v[0],
                1 => mask = word(),
                3 => router = word(),
                6 => names = word(),
                54 => server = word(),
                _ => {}
            }
            i += 2 + len;
        }
        match (&self.dhcp, kind) {
            (Dhcp::Discover, 2) => {
                self.dhcp = Dhcp::Request {
                    offered: yours,
                    server,
                };
                self.dhcp_send(now);
            }
            (Dhcp::Request { .. }, 5) => {
                self.ip = yours;
                self.mask = if mask == 0 { 0xffff_ff00 } else { mask };
                self.router = router;
                if self.names == 0 {
                    self.names = names;
                    self.names_port = 53;
                }
                self.dhcp = Dhcp::Bound;
                let d = |a: u32| a.to_be_bytes();
                let (a, r, s) = (d(self.ip), d(router), d(names));
                say!(
                    "up: address {}.{}.{}.{}/{}, router {}.{}.{}.{}, names {}.{}.{}.{}",
                    a[0],
                    a[1],
                    a[2],
                    a[3],
                    self.mask.count_ones(),
                    r[0],
                    r[1],
                    r[2],
                    r[3],
                    s[0],
                    s[1],
                    s[2],
                    s[3]
                );
            }
            (Dhcp::Request { .. }, 6) => {
                self.dhcp = Dhcp::Discover;
                self.dhcp_at = now;
            }
            _ => {}
        }
    }

    // ---- receiving ----

    fn frame(&mut self, f: &[u8], now: u64) {
        if f.len() < 14 {
            return;
        }
        let kind = be16(f, 12);
        let body = &f[14..];
        match kind {
            ETH_ARP if body.len() >= 28 => self.arp_input(body),
            ETH_IP => self.ip_input(body, now),
            _ => {}
        }
    }

    fn arp_input(&mut self, a: &[u8]) {
        let op = be16(a, 6);
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&a[8..14]);
        let from = be32(a, 14);
        let to = be32(a, 24);
        if from != 0 {
            match self.arp.iter_mut().find(|e| e.0 == from) {
                Some(e) => e.1 = mac,
                None => {
                    if self.arp.len() >= 64 {
                        self.arp.remove(0);
                    }
                    self.arp.push((from, mac));
                }
            }
            // Send what waited for this neighbour.
            let mut k = 0;
            while k < self.waiting.len() {
                if self.waiting[k].0 == from {
                    let (_, p, _) = self.waiting.remove(k);
                    self.send_eth(mac, ETH_IP, &p);
                } else {
                    k += 1;
                }
            }
        }
        if op == 1 && self.ip != 0 && to == self.ip {
            self.send_arp(2, mac, from);
        }
    }

    fn ip_input(&mut self, p: &[u8], now: u64) {
        if p.len() < 20 || p[0] >> 4 != 4 {
            return;
        }
        let hl = usize::from(p[0] & 15) * 4;
        let total = usize::from(be16(p, 2)).min(p.len());
        if hl < 20 || total < hl || fold(sum16(&p[..hl], 0)) != 0 {
            return;
        }
        // Fragments are not put together yet.
        if be16(p, 6) & 0x3fff != 0 {
            return;
        }
        let (src, dst, proto) = (be32(p, 12), be32(p, 16), p[9]);
        let mine = dst == self.ip || dst == BROADCAST || self.ip == 0;
        if !mine {
            return;
        }
        let body = &p[hl..total];
        match proto {
            P_ICMP => self.icmp_input(src, body, now),
            P_UDP => self.udp_input(src, dst, body, now),
            P_TCP => self.tcp_input(src, dst, body, now),
            _ => {}
        }
    }

    fn icmp_input(&mut self, src: u32, b: &[u8], now: u64) {
        if b.len() < 8 || fold(sum16(b, 0)) != 0 {
            return;
        }
        match b[0] {
            8 if self.ip != 0 => {
                let mut r = Vec::from(b);
                r[0] = 0;
                r[2] = 0;
                r[3] = 0;
                let s = fold(sum16(&r, 0));
                r[2..4].copy_from_slice(&s.to_be_bytes());
                self.send_ip(src, P_ICMP, &r, now);
            }
            0 => {
                let id = be16(b, 4);
                let us = rt::now_us();
                for s in self.socks.iter_mut().flatten() {
                    if let What::Ping(sent, got) = &mut s.what
                        && s.lport == id
                        && s.rip == src
                        && got.is_none()
                    {
                        *got = Some(us.saturating_sub(*sent));
                    }
                }
            }
            _ => {}
        }
    }

    fn udp_input(&mut self, src: u32, dst: u32, b: &[u8], now: u64) {
        if b.len() < 8 {
            return;
        }
        let len = usize::from(be16(b, 4)).min(b.len());
        if len < 8 {
            return;
        }
        let b = &b[..len];
        if be16(b, 6) != 0 && fold(sum16(b, pseudo(src, dst, P_UDP, len))) != 0 {
            return;
        }
        let (sport, dport) = (be16(b, 0), be16(b, 2));
        if dport == 68 && sport == 67 {
            self.dhcp_input(&b[8..], now);
            return;
        }
        if dport == MY_NAMES_PORT {
            if let Some(a) = first_address(&b[8..]) {
                self.time_server.0 = a;
                self.time_at = now;
            }
            return;
        }
        if dport == MY_TIME_PORT {
            self.time_input(src, sport, &b[8..], now);
            return;
        }
        for s in self.socks.iter_mut().flatten() {
            if let What::Udp(q) = &mut s.what
                && s.lport == dport
                && (s.rip == 0 || s.rip == src && s.rport == sport)
            {
                if q.len() < UDP_QUEUE {
                    q.push_back((src, sport, Vec::from(&b[8..])));
                }
                return;
            }
        }
    }

    fn tcp_input(&mut self, src: u32, dst: u32, b: &[u8], now: u64) {
        if b.len() < 20 || fold(sum16(b, pseudo(src, dst, P_TCP, b.len()))) != 0 {
            return;
        }
        let (sport, dport) = (be16(b, 0), be16(b, 2));
        let (seq, ack) = (be32(b, 4), be32(b, 8));
        let off = usize::from(b[12] >> 4) * 4;
        if off < 20 || off > b.len() {
            return;
        }
        let flags = b[13];
        let win = be16(b, 14);
        let mut mss = None;
        let mut i = 20;
        while i < off {
            match b[i] {
                0 => break,
                1 => i += 1,
                k => {
                    let l = usize::from(*b.get(i + 1).unwrap_or(&2)).max(2);
                    if k == 2 && l == 4 && i + 4 <= off {
                        mss = Some(be16(b, i + 2));
                    }
                    i += l;
                }
            }
        }
        let data = &b[off..];
        let found = self.socks.iter().position(|s| {
            s.as_ref().is_some_and(|s| {
                matches!(s.what, What::Tcp(_))
                    && s.lport == dport
                    && s.rip == src
                    && s.rport == sport
            })
        });
        let Some(k) = found else {
            // Nobody here: say so, unless it was a reset.
            if flags & tcp::RST == 0 {
                let len = data.len() as u32 + u32::from(flags & (tcp::SYN | tcp::FIN) != 0);
                let o = if flags & tcp::ACK != 0 {
                    Out {
                        flags: tcp::RST,
                        seq: ack,
                        ack: 0,
                        window: 0,
                        data: Vec::new(),
                        mss: None,
                    }
                } else {
                    Out {
                        flags: tcp::RST | tcp::ACK,
                        seq: 0,
                        ack: seq.wrapping_add(len),
                        window: 0,
                        data: Vec::new(),
                        mss: None,
                    }
                };
                self.send_tcp(dport, src, sport, &o, now);
            }
            return;
        };
        if let Some(Sock {
            what: What::Tcp(t), ..
        }) = &mut self.socks[k]
        {
            t.input(
                &tcp::In {
                    flags,
                    seq,
                    ack,
                    win,
                    data,
                    mss,
                },
                now,
            );
        }
        self.tcp_flush(k, now);
    }

    /// Send what socket `k`'s TCP wants sent; free it when done.
    fn tcp_flush(&mut self, k: usize, now: u64) {
        let mut out = Vec::new();
        let (lport, rip, rport, done) = match &mut self.socks[k] {
            Some(Sock {
                what: What::Tcp(t),
                lport,
                rip,
                rport,
                closed,
                ..
            }) => {
                t.output(now, &mut out);
                (*lport, *rip, *rport, *closed && t.is_done())
            }
            _ => return,
        };
        for o in &out {
            self.send_tcp(lport, rip, rport, o, now);
        }
        if done {
            self.socks[k] = None;
        }
    }

    fn tick(&mut self, now: u64) {
        if self.dhcp != Dhcp::Bound && now >= self.dhcp_at {
            if let Dhcp::Request { .. } = self.dhcp
                && now >= self.dhcp_at + 4_000
            {
                self.dhcp = Dhcp::Discover;
            }
            self.dhcp_send(now);
        }
        self.waiting.retain(|w| w.2 > now);
        if self.dhcp == Dhcp::Bound && now >= self.time_at {
            self.ask_time(now);
        }
        for k in 0..self.socks.len() {
            self.tcp_flush(k, now);
        }
    }

    // ---- time ----

    /// Ask for the time (or first the time server's address); again in a
    /// while, sooner while there is no answer.
    fn ask_time(&mut self, now: u64) {
        self.time_at = now + self.time_wait;
        if self.time.is_none() {
            self.time_wait = (self.time_wait * 2).min(60_000);
        }
        if self.time_server.0 == 0 {
            if self.names == 0 {
                return;
            }
            let q = question(0x7469, TIME_NAME);
            let (to, port) = (self.names, self.names_port);
            self.send_udp(MY_NAMES_PORT, to, port, &q, now);
            return;
        }
        let mut r = [0u8; 48];
        r[0] = 0x23; // version 4, a client
        self.time_asked = rt::now_us();
        let (to, port) = self.time_server;
        self.send_udp(MY_TIME_PORT, to, port, &r, now);
    }

    fn time_input(&mut self, src: u32, sport: u16, b: &[u8], now: u64) {
        if (src, sport) != self.time_server || b.len() < 48 || b[0] & 7 != 4 || b[1] == 0 {
            return;
        }
        let secs = u64::from(be32(b, 40));
        let frac = u64::from(be32(b, 44));
        if secs < NTP_TO_UNIX {
            return;
        }
        // Half the round trip went by since the server wrote its time.
        let half = (rt::now_us().saturating_sub(self.time_asked)) / 2000;
        let ms = (secs - NTP_TO_UNIX) * 1000 + ((frac * 1000) >> 32) + half;
        let first = self.time.is_none();
        self.time = Some((ms, now));
        // Ask again in an hour.
        self.time_wait = 2_000;
        self.time_at = now + 3_600_000;
        if first {
            say!("time: {} s since 1970, from the time server", ms / 1000);
        }
    }

    // ---- callers ----

    fn port(&mut self) -> u16 {
        loop {
            let p = self.next_port;
            self.next_port = if p == u16::MAX { FIRST_PORT } else { p + 1 };
            if !self.socks.iter().flatten().any(|s| s.lport == p) {
                return p;
            }
        }
    }

    fn sock(&mut self, channel: u64, id: u64) -> Option<&mut Sock> {
        self.socks
            .get_mut(id as usize)
            .and_then(|s| s.as_mut())
            .filter(|s| s.channel == channel && !s.closed)
    }

    fn call(&mut self, channel: u64, label: u64, w: [u64; 6], now: u64) -> [u64; 6] {
        if label == n::COUNTS {
            return match self.sock(channel, w[0]) {
                Some(s) => [n::OK, s.sent, s.got, 0, 0, 0],
                None => [n::NO_SOCKET, 0, 0, 0, 0, 0],
            };
        }
        let r = self.answer(channel, label, w, now);
        if r[0] == n::OK
            && (label == n::SEND || label == n::RECV)
            && let Some(s) = self.socks.get_mut(w[0] as usize).and_then(|s| s.as_mut())
        {
            if label == n::SEND {
                s.sent += r[1];
            } else {
                s.got += r[1];
            }
        }
        r
    }

    fn answer(&mut self, channel: u64, label: u64, w: [u64; 6], now: u64) -> [u64; 6] {
        let up = self.dhcp == Dhcp::Bound;
        match label {
            n::INFO => [
                if up { n::UP } else { n::ASKING },
                u64::from(self.ip),
                u64::from(self.mask.count_ones()),
                u64::from(self.router),
                u64::from(self.names) | u64::from(self.names_port) << 32,
                self.mac.iter().fold(0, |a, &b| a << 8 | u64::from(b)),
            ],
            n::TIME => match self.time {
                Some((ms, at)) => [n::OK, ms, at, 0, 0, 0],
                None => [n::NOT_UP, 0, 0, 0, 0, 0],
            },
            n::SET_TIME_SERVER if channel == n::CH_ALAYA => {
                self.time_server = (w[0] as u32, w[1] as u16);
                self.time = None;
                self.time_wait = 2_000;
                self.ask_time(now);
                [n::OK, 0, 0, 0, 0, 0]
            }
            n::SET_NAMES if channel == n::CH_ALAYA => {
                self.names = w[0] as u32;
                self.names_port = w[1] as u16;
                [n::OK, 0, 0, 0, 0, 0]
            }
            n::OPEN => {
                if !up {
                    return [n::NOT_UP, 0, 0, 0, 0, 0];
                }
                let (kind, rip, rport) = (w[0], w[1] as u32, w[2] as u16);
                let Some(id) = self.socks.iter().position(Option::is_none) else {
                    return [n::TOO_MANY, 0, 0, 0, 0, 0];
                };
                let lport = match (kind, w[3]) {
                    (n::UDP, l) if l != 0 => {
                        if self.socks.iter().flatten().any(|s| s.lport == l as u16) {
                            return [n::BAD, 0, 0, 0, 0, 0];
                        }
                        l as u16
                    }
                    _ => self.port(),
                };
                let what = match kind {
                    n::TCP if rip != 0 && rport != 0 => {
                        let iss = self.rand();
                        What::Tcp(Tcp::connect(iss, now))
                    }
                    n::UDP => What::Udp(VecDeque::new()),
                    n::PING if rip != 0 => What::Ping(rt::now_us(), None),
                    _ => return [n::BAD, 0, 0, 0, 0, 0],
                };
                let ping = matches!(what, What::Ping(..));
                self.socks[id] = Some(Sock {
                    channel,
                    lport,
                    rip,
                    rport,
                    what,
                    closed: false,
                    sent: 0,
                    got: 0,
                });
                if ping {
                    self.send_ping(rip, lport, now);
                }
                self.tcp_flush(id, now);
                [n::OK, id as u64, 0, 0, 0, 0]
            }
            n::SEND => {
                let (id, len) = (w[0], (w[1] as usize).min(n::XFER_BYTES));
                let data = &xfer(channel)[..len];
                let Some(s) = self.sock(channel, id) else {
                    return [n::NO_SOCKET, 0, 0, 0, 0, 0];
                };
                match &mut s.what {
                    What::Tcp(t) => {
                        let k = t.write(data);
                        self.tcp_flush(id as usize, now);
                        [n::OK, k as u64, 0, 0, 0, 0]
                    }
                    What::Udp(_) => {
                        let (to, port) = if w[2] != 0 {
                            (w[2] as u32, w[3] as u16)
                        } else {
                            (s.rip, s.rport)
                        };
                        if to == 0 || port == 0 || len > 1472 {
                            return [n::BAD, 0, 0, 0, 0, 0];
                        }
                        let lport = s.lport;
                        let copy = Vec::from(data);
                        self.send_udp(lport, to, port, &copy, now);
                        [n::OK, len as u64, 0, 0, 0, 0]
                    }
                    What::Ping(..) => [n::BAD, 0, 0, 0, 0, 0],
                }
            }
            n::RECV => {
                let (id, max) = (w[0], (w[1] as usize).min(n::XFER_BYTES));
                let buf = xfer(channel);
                let Some(s) = self.sock(channel, id) else {
                    return [n::NO_SOCKET, 0, 0, 0, 0, 0];
                };
                let (rip, rport) = (u64::from(s.rip), u64::from(s.rport));
                match &mut s.what {
                    What::Tcp(t) => {
                        let k = t.read(&mut buf[..max]);
                        self.tcp_flush(id as usize, now);
                        [n::OK, k as u64, rip, rport, 0, 0]
                    }
                    What::Udp(q) => match q.pop_front() {
                        Some((from, port, d)) => {
                            let k = d.len().min(max);
                            buf[..k].copy_from_slice(&d[..k]);
                            [
                                n::OK,
                                k as u64,
                                u64::from(from),
                                u64::from(port),
                                d.len() as u64,
                                0,
                            ]
                        }
                        None => [n::OK, 0, 0, 0, 0, 0],
                    },
                    What::Ping(_, got) => [n::OK, 0, got.unwrap_or(0), 0, 0, 0],
                }
            }
            n::STATUS => {
                let Some(s) = self.sock(channel, w[0]) else {
                    return [n::NO_SOCKET, 0, 0, 0, 0, 0];
                };
                let ports = u64::from(s.lport) | u64::from(s.rport) << 16;
                let rip = u64::from(s.rip);
                match &s.what {
                    What::Tcp(t) => [
                        n::OK,
                        t.state(),
                        t.rx.len() as u64,
                        t.room() as u64,
                        t.err,
                        ports | rip << 32,
                    ],
                    What::Udp(q) => [
                        n::OK,
                        n::OPEN_STATE,
                        q.front().map_or(0, |d| d.2.len().max(1) as u64),
                        1472,
                        0,
                        ports | rip << 32,
                    ],
                    What::Ping(_, got) => [
                        n::OK,
                        if got.is_some() {
                            n::CLOSED
                        } else {
                            n::OPEN_STATE
                        },
                        u64::from(got.is_some()),
                        0,
                        0,
                        ports | rip << 32,
                    ],
                }
            }
            n::SHUTDOWN => {
                let id = w[0];
                let Some(s) = self.sock(channel, id) else {
                    return [n::NO_SOCKET, 0, 0, 0, 0, 0];
                };
                if let What::Tcp(t) = &mut s.what {
                    t.finish();
                }
                self.tcp_flush(id as usize, now);
                [n::OK, 0, 0, 0, 0, 0]
            }
            n::CLOSE => {
                let id = w[0];
                let Some(s) = self.sock(channel, id) else {
                    return [n::NO_SOCKET, 0, 0, 0, 0, 0];
                };
                s.closed = true;
                let mut out = Vec::new();
                let keep = match &mut s.what {
                    What::Tcp(t) => {
                        if t.rx.is_empty() {
                            t.finish();
                        } else {
                            t.abort(&mut out);
                        }
                        !t.is_done()
                    }
                    _ => false,
                };
                let (lport, rip, rport) = (s.lport, s.rip, s.rport);
                for o in &out {
                    self.send_tcp(lport, rip, rport, o, now);
                }
                if keep {
                    self.tcp_flush(id as usize, now);
                } else {
                    self.socks[id as usize] = None;
                }
                [n::OK, 0, 0, 0, 0, 0]
            }
            _ => [n::BAD, 0, 0, 0, 0, 0],
        }
    }
}

fn main(info: &'static StartInfo) -> ! {
    let g = start::FIRST_GIVEN;
    let mut mem = Mem::new(info);
    alaya_sys::heap::init(&mut mem, 4).expect("heap");
    let ep = g + n::G_ENDPOINT;
    let me = mem
        .make(alaya_sys::Kind::Notification, 0)
        .expect("notification");
    alaya_sys::thread_bind(start::THREAD, me).expect("bind");
    let irq = g + n::G_IRQ;
    let _ = alaya_sys::irq_set(irq, me, IRQ_BIT);
    let bdf = info.args[n::ARG_BDF] as u16;
    let msi = alaya_sys::irq_msi(irq, bdf)
        .map(|(a, d, _)| (a, d))
        .unwrap_or((0, 0));
    let card = match Card::start(&mut mem, g + n::G_IO, msi) {
        Ok(c) => c,
        Err(e) => {
            say!("cannot start the network card (reason {e})");
            loop {
                let _ = alaya_sys::wait(me);
            }
        }
    };
    let mac = card.mac;
    say!(
        "network card ready, address {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0],
        mac[1],
        mac[2],
        mac[3],
        mac[4],
        mac[5]
    );
    rt::start_clock(&mut mem, me, TICK_BIT, 1, info.priority).expect("clock");
    let reply = mem.make(alaya_sys::Kind::Reply, 0).expect("reply");
    let mut net = Net {
        card,
        mac,
        ip: 0,
        mask: 0,
        router: 0,
        names: 0,
        names_port: 0,
        dhcp: Dhcp::Discover,
        xid: 0,
        dhcp_at: 0,
        arp: Vec::new(),
        waiting: Vec::new(),
        socks: (0..SOCKETS).map(|_| None).collect(),
        time_server: (0, 123),
        time: None,
        time_at: 0,
        time_wait: 2_000,
        time_asked: 0,
        next_port: FIRST_PORT,
        ip_id: 0,
        seed: alaya_sys::clock() | 1,
    };
    net.xid = net.rand();
    net.next_port = FIRST_PORT + (net.rand() % 8192) as u16;
    let mut answer: Option<Msg> = None;
    loop {
        let got = match answer.take() {
            Some(a) => alaya_sys::reply_recv(ep, reply, &a),
            None => alaya_sys::recv(ep, reply),
        };
        let now = rt::now_ms();
        let Ok(m) = got else { continue };
        if m.info.has(MsgInfo::SIGNAL) {
            if m.badge & IRQ_BIT != 0 {
                let mut frames = Vec::new();
                net.card.receive(|f| frames.push(Vec::from(f)));
                for f in frames {
                    net.frame(&f, now);
                }
                net.card.reclaim();
            }
            if m.badge & TICK_BIT != 0 {
                // Interrupts can be missed while busy: look anyway.
                let mut frames = Vec::new();
                net.card.receive(|f| frames.push(Vec::from(f)));
                for f in frames {
                    net.frame(&f, now);
                }
                net.tick(now);
            }
            continue;
        }
        if m.badge == 0 || m.badge > n::CHANNELS {
            answer = Some(Msg::new(n::BAD, &[]));
            continue;
        }
        let w = net.call(m.badge - 1, m.label(), m.words, now);
        answer = Some(Msg::new(w[0], &w[1..]));
    }
}
