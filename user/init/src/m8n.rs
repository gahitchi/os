// SPDX-License-Identifier: GPL-3.0-only
//! Milestone 8b, step 4: the network (decision 180).
//!
//! The first program, as device manager, finds the network card, locks it
//! to its own memory and starts the `network` program with it. Programs
//! reach the network through channels: Alaya's own (these checks) and the
//! Linux world's, each with its own transfer pages.
//!
//! The test machine (`cargo xtask test`) runs a small test internet next
//! to Alaya, on its own loopback, which QEMU's network reaches as
//! 10.0.2.2: a TCP service that answers each line, and a names server
//! that knows one name. Nothing leaves the test machine. Without it (the
//! phone script) the conversation part is skipped and said so.

use core::sync::atomic::{AtomicU64, Ordering::SeqCst};

use alaya_programs::driver::bar_page;
use alaya_programs::files::{self as fs, st};
use alaya_programs::net as n;
use alaya_sys::abi::{map, rights};
use alaya_sys::program::{self, Parent, Slots, Spec};
use alaya_sys::{Caps, Kind, Msg};

use crate::m3::{Kit, sleep_ms, sleep_until};
use crate::m4b::{bar_address, cfg8, cfg16, map_config, module, unmap_config, virtio_pages};
use crate::m6::{SCRATCH, carve, sc};
use crate::m6b::Session;
use crate::say;

/// Where the first program sees its own channel's transfer pages.
const MY_XFER: u64 = 0x3800_0000_0000;
const NET_PRIORITY: u64 = 160;
const VIRTIO_NET: u16 = 0x1041;
/// The test internet's ports on the test machine (keep in sync with
/// `xtask/src/testnet.rs`).
pub(crate) const HOST: u64 = n::ip(10, 0, 2, 2);
pub(crate) const LINES_PORT: u64 = 47_001;
pub(crate) const NAMES_PORT: u64 = 47_053;
pub(crate) const TIME_PORT: u64 = 47_123;

static EP: AtomicU64 = AtomicU64::new(0);
/// The network program runs (there is a card).
static RUNNING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// The test machine runs the test internet (found by check 140).
pub(crate) static TEST_INTERNET: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);
static CHANNEL: [AtomicU64; n::CHANNELS as usize] =
    [const { AtomicU64::new(0) }; n::CHANNELS as usize];
static XFER: [AtomicU64; (n::CHANNELS * n::XFER_PAGES) as usize] =
    [const { AtomicU64::new(0) }; (n::CHANNELS * n::XFER_PAGES) as usize];

/// The network's endpoint, a badged handle per channel and every
/// channel's transfer pages, made once (the Linux world gets its channel
/// when it starts, maybe before the network does).
fn ensure(k: &mut Kit) {
    if EP.load(SeqCst) != 0 {
        return;
    }
    let ep = k.make(Kind::Endpoint, 0);
    EP.store(ep, SeqCst);
    for (c, h) in CHANNEL.iter().enumerate() {
        let b = k.slot();
        alaya_sys::mint(k.at(b), k.at(ep), rights::ALL, c as u64 + 1).unwrap();
        h.store(b, SeqCst);
    }
    for (i, p) in XFER.iter().enumerate() {
        let i = i as u64;
        let h = if i / n::XFER_PAGES == n::CH_ALAYA {
            k.page_at(
                k.info.space,
                MY_XFER + (i % n::XFER_PAGES) * 4096,
                map::WRITE,
            )
        } else {
            k.make(Kind::Page, 12)
        };
        p.store(h, SeqCst);
    }
}

/// The Linux world's handle to the network and its transfer pages, to
/// map at [`n::CLIENT_XFER`]; None without a network (a call would wait
/// for good).
pub(crate) fn linux_handles(k: &mut Kit) -> Option<(u64, [u64; n::XFER_PAGES as usize])> {
    if !RUNNING.load(SeqCst) {
        return None;
    }
    ensure(k);
    let mut pages = [0; n::XFER_PAGES as usize];
    for (i, p) in pages.iter_mut().enumerate() {
        *p = XFER[(n::CH_LINUX * n::XFER_PAGES) as usize + i].load(SeqCst);
    }
    Some((CHANNEL[n::CH_LINUX as usize].load(SeqCst), pages))
}

/// Start the network before the Linux world, which uses it (milestone
/// 8b, step 4). The checks come later ([`run`]).
pub(crate) fn start_network(x: &mut Session<'_>) {
    let info = x.s.k.info;
    let big = info.untyped[..info.untyped_count as usize]
        .iter()
        .max_by_key(|b| b.size_bits)
        .unwrap()
        .handle;
    if start(&mut x.s.k, big) {
        RUNNING.store(true, SeqCst);
        // The test internet's names and time servers (on the phone, where
        // there are none, names and the time of day stay unknown).
        let (r, _) = ask(n::SET_TIME_SERVER, &[HOST, TIME_PORT]);
        assert!(r == n::OK, "the network did not take a time server");
        let (r, _) = ask(n::SET_NAMES, &[HOST, NAMES_PORT]);
        assert!(r == n::OK, "the network did not take a names server");
    }
}

/// Find the network card and start the network program with it; false
/// when there is no card.
fn start(k: &mut Kit, big: u64) -> bool {
    let info = k.info;
    let mut card = None;
    let bus = info.ecam_bus_start as u16;
    'scan: for dev in 0..32u16 {
        for func in 0..8u16 {
            let bdf = bus << 8 | dev << 3 | func;
            let h = map_config(k, info.ecam_base, bdf);
            let (vendor, device) = (cfg16(0), cfg16(2));
            let multi = cfg8(0x0e) & 0x80 != 0;
            unmap_config(k, h);
            if vendor == 0x1af4 && device == VIRTIO_NET {
                card = Some(bdf);
                break 'scan;
            }
            if vendor == 0xffff || (func == 0 && !multi) {
                break;
            }
        }
    }
    let Some(bdf) = card else {
        return false;
    };
    ensure(k);
    let cfg = map_config(k, info.ecam_base, bdf);
    let mut codes = [0u64; 12];
    let ncodes = virtio_pages(&mut codes);
    let mut bars = [0u64; 6];
    for (i, b) in bars.iter_mut().enumerate() {
        *b = bar_address(i as u64);
    }
    alaya_sys::page_unmap(cfg).unwrap();
    let mut shared = [(0u64, 0u64, 0u64); 13 + (n::CHANNELS * n::XFER_PAGES) as usize];
    let mut ns = 0;
    let mut args = [0u64; 16];
    args[n::ARG_BDF] = u64::from(bdf);
    args[n::ARG_DEV_PAGES] = ncodes as u64;
    let mut given = [0u64; 4 + 12];
    for i in 0..ncodes {
        let (bar, page) = (codes[i] >> 16, codes[i] & 0xffff);
        let h = k.slot();
        alaya_sys::device_page(
            info.device_control,
            bars[bar as usize] + page * 4096,
            12,
            k.at(h),
        )
        .unwrap();
        shared[ns] = (h, bar_page(bar, page), map::WRITE);
        ns += 1;
        given[n::G_DEV as usize + i] = h;
        args[n::ARG_DEV_CODES + i] = codes[i];
    }
    shared[ns] = (cfg, alaya_programs::driver::CONFIG_PAGE, map::WRITE);
    ns += 1;
    for (i, p) in XFER.iter().enumerate() {
        shared[ns] = (p.load(SeqCst), n::XFER + i as u64 * 4096, map::WRITE);
        ns += 1;
    }
    let io = k.make(Kind::IoSpace, 13);
    let pool = k.make(Kind::Untyped, 16);
    alaya_sys::iospace_assign(io, pool).unwrap();
    alaya_sys::device_bind(info.device_control, io, bdf).unwrap();
    let irq = k.slot();
    alaya_sys::irq_get(info.irq_control, 0, k.at(irq)).unwrap();
    given[n::G_ENDPOINT as usize] = EP.load(SeqCst);
    given[n::G_IO as usize] = io;
    given[n::G_IRQ as usize] = irq;
    given[n::G_CONFIG as usize] = cfg;
    let ut = carve(k, big, 24, "16 MiB for the network");
    let own = sc(k, 1000, 1000);
    let clock = sc(k, 50, 10_000);
    let mut parent = Parent {
        space: info.space,
        scratch: SCRATCH,
        slots: Slots {
            table: info.table,
            next: k.next,
            end: 1 << info.table_bits,
        },
    };
    program::start(
        &mut parent,
        &Spec {
            name: "network",
            image: module(info, "network"),
            untyped: ut,
            table_bits: 10,
            own_bits: 23,
            priority: NET_PRIORITY,
            sc: own,
            clock_sc: clock,
            fault: 0,
            given: &given[..n::G_DEV as usize + ncodes],
            shared: &shared[..ns],
            args: &args[..n::ARG_DEV_CODES + ncodes],
            clock_hz: info.clock_hz,
            cores: info.cores,
        },
    )
    .expect("start the network");
    k.next = parent.slots.next;
    say!(
        "network: card {:02x}:{:02x}.{}, {} register page(s)",
        bdf >> 8,
        (bdf >> 3) & 31,
        bdf & 7,
        ncodes
    );
    true
}

/// Ask the network: (answer, words).
fn ask(label: u64, w: &[u64]) -> (u64, [u64; 6]) {
    let m = alaya_sys::ipc_call(
        CHANNEL[n::CH_ALAYA as usize].load(SeqCst),
        &Msg::new(label, w),
        Caps::default(),
    )
    .expect("the network");
    (m.label(), m.words)
}

fn buf() -> &'static mut [u8] {
    // SAFETY: Alaya's channel pages are mapped here for good.
    unsafe { core::slice::from_raw_parts_mut(MY_XFER as *mut u8, n::XFER_BYTES) }
}

fn dotted(a: u64) -> [u64; 4] {
    [a >> 24 & 255, a >> 16 & 255, a >> 8 & 255, a & 255]
}

/// One line to the test internet's line service and its answer; None
/// when the test internet is not there.
fn talk(line: &[u8]) -> Option<([u8; 128], usize)> {
    let (r, w) = ask(n::OPEN, &[n::TCP, HOST, LINES_PORT, 0]);
    assert!(r == n::OK, "the network refused a TCP socket ({r})");
    let s = w[0];
    let state = || ask(n::STATUS, &[s]).1;
    sleep_until(10_000, || state()[0] != n::CONNECTING);
    let st = state();
    if st[0] != n::OPEN_STATE {
        ask(n::CLOSE, &[s]);
        assert!(
            st[3] == n::REFUSED,
            "TCP to the test machine ended with {} (state {})",
            st[3],
            st[0]
        );
        return None;
    }
    buf()[..line.len()].copy_from_slice(line);
    let (r, w) = ask(n::SEND, &[s, line.len() as u64]);
    assert!(
        r == n::OK && w[0] == line.len() as u64,
        "TCP took {} of {} bytes",
        w[0],
        line.len()
    );
    let mut got = [0u8; 128];
    let mut have = 0;
    sleep_until(10_000, || {
        let st = state();
        st[1] > 0 || st[0] == n::CLOSED || st[0] == n::PEER_DONE
    });
    // Read until the answer's end of line.
    for _ in 0..100 {
        let (_, w) = ask(n::RECV, &[s, (got.len() - have) as u64]);
        let k = w[0] as usize;
        got[have..have + k].copy_from_slice(&buf()[..k]);
        have += k;
        if got[..have].contains(&b'\n') || have == got.len() {
            break;
        }
        sleep_ms(20);
    }
    ask(n::SHUTDOWN, &[s, 1]);
    // The other side ends too, politely.
    let ended = sleep_until(10_000, || {
        let st = state();
        st[0] == n::CLOSED || st[0] == n::PEER_DONE
    });
    assert!(
        ended,
        "the TCP connection did not end after both sides finished"
    );
    ask(n::CLOSE, &[s]);
    Some((got, have))
}

/// A names question for `name` (type A) to the test internet's names
/// server: the first address in the answer.
fn names(name: &str) -> Option<u64> {
    let (r, w) = ask(n::OPEN, &[n::UDP, HOST, NAMES_PORT, 0]);
    assert!(r == n::OK, "the network refused a UDP socket ({r})");
    let s = w[0];
    let b = buf();
    let mut q = [0u8; 64];
    q[..12].copy_from_slice(&[0x41, 0x1a, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    let mut at = 12;
    for part in name.split('.') {
        q[at] = part.len() as u8;
        q[at + 1..at + 1 + part.len()].copy_from_slice(part.as_bytes());
        at += 1 + part.len();
    }
    q[at..at + 5].copy_from_slice(&[0, 0, 1, 0, 1]);
    at += 5;
    let mut answer = None;
    for _ in 0..3 {
        b[..at].copy_from_slice(&q[..at]);
        let (r, _) = ask(n::SEND, &[s, at as u64]);
        assert!(r == n::OK, "UDP send refused ({r})");
        if sleep_until(2_000, || ask(n::STATUS, &[s]).1[1] > 0) {
            let (_, w) = ask(n::RECV, &[s, 512]);
            let len = w[0] as usize;
            let a = &buf()[..len];
            // Same question id, an answer, one record: its address is last.
            if len >= at + 16 && a[0] == 0x41 && a[1] == 0x1a && a[3] & 15 == 0 && a[7] >= 1 {
                answer = Some(
                    u64::from(a[len - 4]) << 24
                        | u64::from(a[len - 3]) << 16
                        | u64::from(a[len - 2]) << 8
                        | u64::from(a[len - 1]),
                );
            }
            break;
        }
    }
    ask(n::CLOSE, &[s]);
    answer
}

pub(crate) fn run(x: &mut Session<'_>, pass: &mut dyn FnMut(&str)) {
    if !RUNNING.load(SeqCst) {
        say!("network: no network card; the network checks are skipped");
        pass("the network (skipped: no network card)");
        return;
    }
    // An address from the network (DHCP).
    let up = sleep_until(20_000, || ask(n::INFO, &[]).0 == n::UP);
    let (_, w) = ask(n::INFO, &[]);
    assert!(up && w[0] != 0, "the network gave no address");
    let (a, r) = (dotted(w[0]), dotted(w[2]));
    say!(
        "network: address {}.{}.{}.{}/{}, router {}.{}.{}.{}",
        a[0],
        a[1],
        a[2],
        a[3],
        w[1],
        r[0],
        r[1],
        r[2],
        r[3]
    );
    // The router answers a ping.
    let (rr, p) = ask(n::OPEN, &[n::PING, w[2], 0, 0]);
    assert!(rr == n::OK, "the network refused a ping ({rr})");
    let back = sleep_until(5_000, || ask(n::STATUS, &[p[0]]).1[1] > 0);
    assert!(back, "the router did not answer a ping");
    let us = ask(n::RECV, &[p[0], 0]).1[1];
    ask(n::CLOSE, &[p[0]]);
    say!("network: the router answered a ping in {us} us");
    // Sockets stay with their channel: another channel cannot use them.
    let (_, o) = ask(n::OPEN, &[n::UDP, 0, 0, 0]);
    let other = alaya_sys::ipc_call(
        CHANNEL[n::CH_LINUX as usize].load(SeqCst),
        &Msg::new(n::STATUS, &[o[0]]),
        Caps::default(),
    )
    .unwrap();
    assert!(
        other.label() == n::NO_SOCKET,
        "a channel saw another channel's socket"
    );
    ask(n::CLOSE, &[o[0]]);

    // The test internet, when the test machine runs one.
    match talk(b"hello from Alaya\n") {
        Some((got, len)) => {
            assert!(
                &got[..len] == b"alaya-host: hello from Alaya\n",
                "the line service answered {:?}",
                core::str::from_utf8(&got[..len])
            );
            let addr = names("alaya.test").expect("the names server did not answer");
            assert!(addr == HOST, "alaya.test is {addr:#x}");
            assert!(
                names("nowhere.test").is_none(),
                "a name that does not exist got an address"
            );
            say!("network: the test internet answered (TCP and names)");
            TEST_INTERNET.store(true, SeqCst);
            let timed = sleep_until(15_000, || ask(n::TIME, &[]).0 == n::OK);
            assert!(timed, "the network did not get the time of day");
            let (_, t) = ask(n::TIME, &[]);
            say!("network: the time is {} s since 1970 (UTC)", t[0] / 1000);
            pass(
                "the network: Alaya asks for an address, pings its router, keeps each program's sockets apart, and gets TCP, names and the time of day from the test internet",
            );
            linux_on_the_network(pass);
            connections_in_history(x, pass);
        }
        None => {
            say!("network: no test internet on this machine; TCP and names skipped");
            pass(
                "the network: Alaya asks for an address, pings its router and keeps each program's sockets apart (no test internet here)",
            );
        }
    }
}

/// What the Linux test program `net` prints (`user/linux/tests/net.c`).
const NET_SAYS: &str = "alaya.test is 10.0.2.2\n\
the line service says: alaya-host: hello from Linux\n\
then it finished (0)\n\
connect without waiting: in progress, then connected\n\
port 47999: Connection refused\n\
nowhere.test: Name does not resolve\n\
the clock knows the date: yes\n";

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3)
    })
}

/// Check 141: a Linux program (musl) looks up a name through
/// /etc/resolv.conf and talks TCP, through the Linux world's channel.
fn linux_on_the_network(pass: &mut dyn FnMut(&str)) {
    let w = crate::m8f::run_linux_words(alaya_programs::linux::NET);
    assert!(
        w[0] == 0 && w[1] == NET_SAYS.len() as u64 && w[2] == fnv(NET_SAYS.as_bytes()),
        "the Linux program net ended with {} after printing {} bytes (see its lines above)",
        w[0],
        w[1]
    );
    pass(
        "a Linux program looks up a name through Alaya, talks TCP with the test internet, connects without waiting, meets a closed port and an unknown name as on Linux, and knows the date",
    );
}

/// One entry of [`fs::CONNECTIONS`]: (app, address, port, kind, sent,
/// received, program, name).
type Entry = (u64, u32, u16, u8, u64, u64, [u8; 8], [u8; 32]);

fn entry(b: &[u8], i: usize) -> Entry {
    let at = fs::CONNECTION_BYTES * i;
    let w = |k: usize| u64::from_le_bytes(b[at + 8 * k..at + 8 * k + 8].try_into().unwrap());
    let a = w(3);
    let mut who = [0u8; 8];
    let mut name = [0u8; 32];
    who.copy_from_slice(&b[at + 48..at + 56]);
    name.copy_from_slice(&b[at + 56..at + 88]);
    (
        w(2),
        a as u32,
        (a >> 32) as u16,
        (a >> 48) as u8,
        w(4),
        w(5),
        who,
        name,
    )
}

fn text<const N: usize>(b: &[u8; N]) -> &str {
    let end = b.iter().position(|&c| c == 0).unwrap_or(N);
    core::str::from_utf8(&b[..end]).unwrap_or("?")
}

/// Check 142 (decision 183): the Linux program's connections are in the
/// person's history: which program, where (with the name it looked up),
/// and how many bytes went each way.
fn connections_in_history(x: &mut Session<'_>, pass: &mut dyn FnMut(&str)) {
    let me = x.files();
    let linux = fs::app_id(alaya_programs::desktop::role::LINUX);
    let fetch = |all: &mut [Entry; 16]| -> usize {
        me.call(fs::SAVE, &[]);
        let r = me.call(fs::CONNECTIONS, &[0, 16]);
        if r[0] != st::OK {
            return 0;
        }
        let count = (r[1] as usize).min(16);
        for (i, e) in all.iter_mut().enumerate().take(count) {
            *e = entry(me.buf(), i);
        }
        count
    };
    let the_line = |e: &Entry| e.2 == 47001 && e.4 > 0;
    let seen = sleep_until(10_000, || {
        let mut all = [(0, 0, 0, 0, 0, 0, [0u8; 8], [0u8; 32]); 16];
        let count = fetch(&mut all);
        all[..count].iter().any(the_line)
    });
    let mut all = [(0, 0, 0, 0, 0, 0, [0u8; 8], [0u8; 32]); 16];
    let count = fetch(&mut all);
    let found = &all[..count];
    for e in found {
        let a = dotted(u64::from(e.1));
        say!(
            "network: history: {} ({}) {} {}.{}.{}.{}:{} \"{}\", sent {} got {}",
            text(&e.6),
            e.0,
            if e.3 == n::TCP as u8 { "TCP" } else { "UDP" },
            a[0],
            a[1],
            a[2],
            a[3],
            e.2,
            text(&e.7),
            e.4,
            e.5
        );
    }
    assert!(seen, "the Linux program's connection is not in the history");
    let line = found.iter().find(|e| the_line(e)).unwrap();
    assert!(
        line.0 == linux
            && line.1 == HOST as u32
            && line.3 == n::TCP as u8
            && (line.4, line.5) == (17, 29)
            && text(&line.6) == "net"
            && text(&line.7) == "alaya.test",
        "the history has the wrong connection"
    );
    assert!(
        found
            .iter()
            .any(|e| e.0 == linux && e.3 == n::UDP as u8 && text(&e.7) == "names"),
        "the Linux program's name lookups are not in the history"
    );
    assert!(
        found.iter().any(|e| e.2 == 47999 && e.4 == 0),
        "the refused connection is not in the history"
    );
    pass(
        "every connection is written in the person's history: which program, where and under which name, and how many bytes each way",
    );
}

/// What the Linux program `sends` would send, as its trial with a fake
/// internet says it (`user/linux/tests/sends.c`).
const SENDS_SAYS: &str = "connects to updates.example.com port 443 (TCP; a secure connection to updates.example.com): sends 80 bytes\n\
sends to 203.0.113.5 port 9999 (UDP): 12 bytes\n\
looks up updates.example.com\n\
its file mentions telemetry.example.net (a guess: not seen in the trial)\n";

/// Check 143 (decision 184): "what this app sends". A Linux program runs
/// in a trial with a fake internet: its names, connections and bytes are
/// seen, the secure connection's server is named, the web address its
/// file mentions is a guess, and nothing reaches the network or the
/// history.
pub(crate) fn what_it_sends(pass: &mut dyn FnMut(&str)) {
    let m = alaya_sys::ipc_call(
        crate::m8f::world_ep(),
        &Msg::new(
            alaya_programs::linux::TRIAL,
            &[alaya_programs::linux::SENDS],
        ),
        Caps::default(),
    )
    .expect("the Linux world");
    let w = m.words;
    assert!(
        m.label() == alaya_programs::linux::DONE
            && w[0] == 0
            && w[1] == SENDS_SAYS.len() as u64
            && w[2] == fnv(SENDS_SAYS.as_bytes())
            && (w[3], w[4]) == (2, 1),
        "the trial of sends said something else ({} {} {} {} {}; see its lines above)",
        m.label(),
        w[0],
        w[1],
        w[3],
        w[4]
    );
    pass(
        "what an app sends: a Linux program's trial with a fake internet names where it connects (a secure one too), what it sends and looks up, and what its file mentions",
    );
}
