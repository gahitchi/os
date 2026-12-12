// SPDX-License-Identifier: GPL-3.0-only
//! Linux sockets (milestone 8b, step 4b; decision 181): IPv4 TCP and UDP
//! through Alaya's network program, on the Linux world's own channel.
//!
//! Names: `/etc/resolv.conf` names 127.0.0.53, as on many Linux systems.
//! A question a program sends there goes to the names server Alaya's
//! network uses, and the answer comes back as if from 127.0.0.53, so every
//! name a Linux program looks up passes through Alaya.
//!
//! Not yet: listening for connections, IPv6 (programs get "address family
//! not supported" and use IPv4), local (Unix) sockets.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

use alaya_programs::net as n;
use alaya_sys::{Caps, Msg};

use crate::files::{Fd, Node};
use crate::{Ans, Block, World, e};

pub const AF_INET: u64 = 2;
const SOCK_STREAM: u64 = 1;
const SOCK_DGRAM: u64 = 2;
const SOCK_NONBLOCK: u64 = 0o4000;
const SOCK_CLOEXEC: u64 = 0o2000000;
const MSG_DONTWAIT: u64 = 0x40;
const MSG_NOSIGNAL: u64 = 0x4000;
const SOL_SOCKET: u64 = 1;
const SO_TYPE: u64 = 3;
const SO_ERROR: u64 = 4;
pub const EAFNOSUPPORT: i64 = 97;
const EADDRINUSE: i64 = 98;
const ENETUNREACH: i64 = 101;
const ECONNRESET: i64 = 104;
const EISCONN: i64 = 106;
const ENOTCONN: i64 = 107;
const ECONNREFUSED: i64 = 111;
const EALREADY: i64 = 114;
const EINPROGRESS: i64 = 115;
const EOPNOTSUPP: i64 = 95;
const ENOTSOCK: i64 = 88;
const EDESTADDRREQ: i64 = 89;
const EMSGSIZE: i64 = 90;
const ENETDOWN: i64 = 100;

/// A message's pieces: (address, length) each.
type Pieces = Vec<(u64, u64)>;

/// The names server programs see.
const STUB: (u32, u16) = (0x7f00_0035, 53);

/// One socket of the Linux world.
pub struct Socket {
    stream: bool,
    /// The network program's socket, once there is one.
    id: Option<u64>,
    /// Where it sends (connected), as the program sees it.
    peer: Option<(u32, u16)>,
    /// Its local port, once bound.
    port: u16,
    /// A blocking connect is waiting for its answer.
    connecting: bool,
    /// The error SO_ERROR reports once.
    pending: i64,
    /// The program that made it, for the person's history.
    who: String,
    /// The last place an unconnected datagram went, for the history.
    sent_to: Option<(u32, u16)>,
    /// Made in a trial (job), on the fake internet (decision 184).
    trial: Option<usize>,
}

pub struct Net {
    ep: u64,
    /// Names programs looked up, by the address the answer gave (the
    /// last 256), so the history can say "github.com", not a number.
    names: BTreeMap<u32, String>,
}

/// Alaya mapped the transfer pages of the world's network channel.
pub static HAVE_XFER: AtomicBool = AtomicBool::new(false);

/// Room for a trial's fake internet when there is no network (and so no
/// transfer pages).
struct Spare(UnsafeCell<[u8; n::XFER_BYTES]>);
// SAFETY: the world handles one request at a time.
unsafe impl Sync for Spare {}
static SPARE: Spare = Spare(UnsafeCell::new([0; n::XFER_BYTES]));

/// The transfer pages calls to the network (or a trial's fake internet)
/// pass their bytes in.
pub fn xfer() -> &'static mut [u8] {
    if HAVE_XFER.load(Ordering::Relaxed) {
        // SAFETY: Alaya maps the Linux world's transfer pages here for good.
        unsafe { core::slice::from_raw_parts_mut(n::CLIENT_XFER as *mut u8, n::XFER_BYTES) }
    } else {
        // SAFETY: one request at a time, and no slice outlives it.
        unsafe { &mut *SPARE.0.get() }
    }
}

impl Net {
    pub fn new(ep: u64) -> Net {
        Net {
            ep,
            names: BTreeMap::new(),
        }
    }

    pub fn ask(&self, label: u64, w: &[u64]) -> (u64, [u64; 6]) {
        match alaya_sys::ipc_call(self.ep, &Msg::new(label, w), Caps::default()) {
            Ok(m) => (m.label(), m.words),
            Err(_) => (n::BAD, [0; 6]),
        }
    }

    /// The name a program looked up for `ip`, if one did.
    pub fn name_of(&self, ip: u32) -> Option<&str> {
        self.names.get(&ip).map(String::as_str)
    }

    /// The names server Alaya uses: (address, port).
    pub fn names(&self) -> (u32, u16) {
        let (_, w) = self.ask(n::INFO, &[]);
        (w[3] as u32, (w[3] >> 32) as u16)
    }
}

fn errno(err: u64) -> i64 {
    match err {
        n::REFUSED => -ECONNREFUSED,
        n::RESET => -ECONNRESET,
        n::TIMED_OUT => -e::ETIMEDOUT,
        n::UNREACHABLE => -ENETUNREACH,
        _ => -ECONNRESET,
    }
}

/// Read a sockaddr_in: (address, port).
fn sockaddr(b: &[u8]) -> Option<(u32, u16)> {
    if b.len() < 8 || u16::from_le_bytes([b[0], b[1]]) != AF_INET as u16 {
        return None;
    }
    Some((
        u32::from_be_bytes([b[4], b[5], b[6], b[7]]),
        u16::from_be_bytes([b[2], b[3]]),
    ))
}

fn sockaddr_bytes(ip: u32, port: u16) -> [u8; 16] {
    let mut s = [0u8; 16];
    s[..2].copy_from_slice(&(AF_INET as u16).to_le_bytes());
    s[2..4].copy_from_slice(&port.to_be_bytes());
    s[4..8].copy_from_slice(&ip.to_be_bytes());
    s
}

/// A socket's state: (network state, bytes waiting, room, error, local
/// port, peer).
struct Status {
    state: u64,
    waiting: u64,
    room: u64,
    err: u64,
    port: u16,
}

impl World {
    /// A socket pair's end (socketpair): its pipes in and out, and
    /// whether it does not wait.
    fn pair_of(&self, p: usize, fd: u64) -> Option<(u64, u64, bool)> {
        let f = &self.files.open[&self.ofd(p, fd)?];
        match f.node {
            Node::Pair { rx, tx } => Some((rx, tx, f.nonblock)),
            _ => None,
        }
    }

    fn sock_of(&mut self, p: usize, fd: u64) -> Result<(u64, &mut Socket), i64> {
        let o = self.ofd(p, fd).ok_or(-e::EBADF)?;
        match &self.files.open[&o].node {
            Node::Socket(s) => {
                let s = *s;
                Ok((o, self.files.sockets.get_mut(&s).unwrap()))
            }
            _ => Err(-ENOTSOCK),
        }
    }

    /// The trial process `p` runs in, if it does.
    fn trial_of(&self, p: usize) -> Option<usize> {
        let j = self.proc(p).job;
        self.jobs[j].as_ref().filter(|job| job.trial).map(|_| j)
    }

    /// A network call: to the fake internet in a trial (`trial`, for a
    /// new socket) or on a fake socket, else to Alaya's network.
    fn nask(&self, trial: Option<usize>, label: u64, w: &[u64]) -> (u64, [u64; 6]) {
        let fake_sock = matches!(
            label,
            n::SEND | n::RECV | n::STATUS | n::CLOSE | n::SHUTDOWN | n::COUNTS
        ) && w.first().is_some_and(|id| id & crate::trial::FAKE != 0);
        if trial.is_some() || fake_sock {
            return self.fake.borrow_mut().ask(trial, label, w);
        }
        match &self.net {
            Some(net) => net.ask(label, w),
            None => (n::NOT_UP, [0; 6]),
        }
    }

    /// The names server questions to 127.0.0.53 go to.
    fn names_server(&self, trial: Option<usize>) -> (u32, u16) {
        match (&self.net, trial) {
            (Some(net), None) => net.names(),
            _ => crate::trial::NAMES,
        }
    }

    fn status(&self, id: u64) -> Option<Status> {
        let (r, w) = self.nask(None, n::STATUS, &[id]);
        (r == n::OK).then_some(Status {
            state: w[0],
            waiting: w[1],
            room: w[2],
            err: w[3],
            port: w[4] as u16,
        })
    }

    pub fn socket(&mut self, p: usize, domain: u64, kind: u64, _proto: u64) -> i64 {
        if domain != AF_INET {
            return -EAFNOSUPPORT;
        }
        let stream = match kind & 0xf {
            SOCK_STREAM => true,
            SOCK_DGRAM => false,
            _ => return -e::EINVAL,
        };
        let trial = self.trial_of(p);
        if self.net.is_none() && trial.is_none() {
            return -EAFNOSUPPORT;
        }
        let who = self.proc(p).name.clone();
        let id = self.files.new_socket(Socket {
            stream,
            id: None,
            peer: None,
            port: 0,
            connecting: false,
            pending: 0,
            who,
            sent_to: None,
            trial,
        });
        let o = self
            .files
            .open_node(Node::Socket(id), kind & SOCK_NONBLOCK != 0);
        self.add_fd(p, 0, Fd::new(o, kind & SOCK_CLOEXEC != 0))
    }

    /// Open the network's side of a datagram socket, if not yet.
    fn udp_open(&mut self, p: usize, fd: u64, port: u16) -> Result<u64, i64> {
        let (_, s) = self.sock_of(p, fd)?;
        if let Some(id) = s.id {
            return Ok(id);
        }
        let trial = s.trial;
        if self.net.is_none() && trial.is_none() {
            return Err(-ENETDOWN);
        }
        let (r, w) = self.nask(trial, n::OPEN, &[n::UDP, 0, 0, u64::from(port)]);
        match r {
            n::OK => {}
            n::NOT_UP => return Err(-ENETDOWN),
            n::BAD => return Err(-EADDRINUSE),
            _ => return Err(-e::ENOMEM),
        }
        let st = self.status(w[0]);
        let (_, s) = self.sock_of(p, fd)?;
        s.id = Some(w[0]);
        s.port = st.map_or(port, |x| x.port);
        Ok(w[0])
    }

    pub fn bind(&mut self, p: usize, fd: u64, addr: u64, len: u64) -> i64 {
        let Some(b) = self.bytes(p, addr, len.min(16)) else {
            return -e::EFAULT;
        };
        let Some((_, port)) = sockaddr(b) else {
            return -e::EINVAL;
        };
        match self.sock_of(p, fd) {
            Ok((_, s)) if !s.stream => {}
            Ok(_) => return 0,
            Err(x) => return x,
        }
        self.udp_open(p, fd, port).map_or_else(|x| x, |_| 0)
    }

    pub fn connect(&mut self, p: usize, fd: u64, addr: u64, len: u64) -> Ans {
        let o = match self.sock_of(p, fd) {
            Ok(x) => x.0,
            Err(x) => return Ans::Now(x),
        };
        let nonblock = self.files.open[&o].nonblock;
        let (_, s) = self.sock_of(p, fd).unwrap();
        let (stream, trial) = (s.stream, s.trial);
        if let (true, Some(id)) = (stream, s.id) {
            let waiting = s.connecting;
            let Some(st) = self.status(id) else {
                return Ans::Now(-ECONNRESET);
            };
            let (_, s) = self.sock_of(p, fd).unwrap();
            return match st.state {
                n::CONNECTING if waiting => Ans::Wait(Block::Retry),
                n::CONNECTING => Ans::Now(-EALREADY),
                n::CLOSED if st.err != 0 => {
                    s.connecting = false;
                    Ans::Now(errno(st.err))
                }
                _ if waiting => {
                    s.connecting = false;
                    Ans::Now(0)
                }
                _ => Ans::Now(-EISCONN),
            };
        }
        let Some(b) = self.bytes(p, addr, len.min(16)) else {
            return Ans::Now(-e::EFAULT);
        };
        let Some((ip, port)) = sockaddr(b) else {
            return Ans::Now(-EAFNOSUPPORT);
        };
        if !stream {
            let (_, s) = self.sock_of(p, fd).unwrap();
            s.peer = Some((ip, port));
            return Ans::Now(0);
        }
        // Nothing listens inside the world yet.
        if ip >> 24 == 127 {
            return Ans::Now(-ECONNREFUSED);
        }
        // A place not on an approved program's list waits for the
        // person (decision 173).
        if trial.is_none()
            && let Some(x) = self.guarded(p, ip, port)
        {
            return x;
        }
        let (r, w) = self.nask(trial, n::OPEN, &[n::TCP, u64::from(ip), u64::from(port), 0]);
        if r != n::OK {
            return Ans::Now(if r == n::NOT_UP {
                -ENETUNREACH
            } else {
                -e::ENOMEM
            });
        }
        let st = self.status(w[0]);
        let (_, s) = self.sock_of(p, fd).unwrap();
        s.id = Some(w[0]);
        s.peer = Some((ip, port));
        s.port = st.map_or(0, |x| x.port);
        if nonblock {
            return Ans::Now(-EINPROGRESS);
        }
        s.connecting = true;
        Ans::Wait(Block::Retry)
    }

    /// Send `data` on socket `fd` (to `to` for a datagram, when given).
    pub fn sock_send(
        &mut self,
        p: usize,
        fd: u64,
        data: &[u8],
        to: Option<(u32, u16)>,
        flags: u64,
    ) -> Ans {
        if let Some((_, tx, nb)) = self.pair_of(p, fd) {
            const MSG_DONTWAIT: u64 = 0x40;
            return self.pipe_write(p, tx, nb || flags & MSG_DONTWAIT != 0, data);
        }
        let o = match self.sock_of(p, fd) {
            Ok(x) => x.0,
            Err(x) => return Ans::Now(x),
        };
        let nonblock = self.files.open[&o].nonblock || flags & MSG_DONTWAIT != 0;
        let (_, s) = self.sock_of(p, fd).unwrap();
        let _ = flags & MSG_NOSIGNAL;
        if s.stream {
            let Some(id) = s.id else {
                return Ans::Now(-ENOTCONN);
            };
            let Some(st) = self.status(id) else {
                return Ans::Now(-e::EPIPE);
            };
            match st.state {
                n::CONNECTING => {
                    return if nonblock {
                        Ans::Now(-e::EAGAIN)
                    } else {
                        Ans::Wait(Block::Retry)
                    };
                }
                n::OPEN_STATE | n::PEER_DONE => {}
                _ if st.err != 0 => return Ans::Now(errno(st.err)),
                _ => return Ans::Now(-e::EPIPE),
            }
            if data.is_empty() {
                return Ans::Now(0);
            }
            let k = data.len().min(n::XFER_BYTES);
            xfer()[..k].copy_from_slice(&data[..k]);
            let (_, w) = self.nask(None, n::SEND, &[id, k as u64]);
            return match w[0] {
                0 if nonblock => Ans::Now(-e::EAGAIN),
                0 => Ans::Wait(Block::Retry),
                k => Ans::Now(k as i64),
            };
        }
        let Some(mut dest) = to.or(s.peer) else {
            return Ans::Now(-EDESTADDRREQ);
        };
        if data.len() > 1472 {
            return Ans::Now(-EMSGSIZE);
        }
        let id = match self.udp_open(p, fd, 0) {
            Ok(id) => id,
            Err(x) => return Ans::Now(x),
        };
        let mut trial = None;
        if let Ok((_, s)) = self.sock_of(p, fd) {
            s.sent_to = Some(dest);
            trial = s.trial;
        }
        if dest == STUB {
            dest = self.names_server(trial);
        } else if dest.0 >> 24 == 127 {
            // Nothing answers inside the world yet: the datagram is lost.
            return Ans::Now(data.len() as i64);
        } else if trial.is_none()
            && let Some(x) = self.guarded(p, dest.0, dest.1)
        {
            return x;
        }
        xfer()[..data.len()].copy_from_slice(data);
        let (r, _) = self.nask(
            None,
            n::SEND,
            &[id, data.len() as u64, u64::from(dest.0), u64::from(dest.1)],
        );
        Ans::Now(if r == n::OK {
            data.len() as i64
        } else {
            -ENETUNREACH
        })
    }

    /// Receive into `dst`; the sender, for a datagram.
    pub fn sock_recv(
        &mut self,
        p: usize,
        fd: u64,
        dst: &mut [u8],
        flags: u64,
    ) -> (Ans, Option<(u32, u16)>) {
        if let Some((rx, _, nb)) = self.pair_of(p, fd) {
            const MSG_DONTWAIT: u64 = 0x40;
            return (
                self.pipe_read(p, rx, nb || flags & MSG_DONTWAIT != 0, dst),
                None,
            );
        }
        let o = match self.sock_of(p, fd) {
            Ok(x) => x.0,
            Err(x) => return (Ans::Now(x), None),
        };
        let nonblock = self.files.open[&o].nonblock || flags & MSG_DONTWAIT != 0;
        let (_, s) = self.sock_of(p, fd).unwrap();
        let (stream, peer, trial) = (s.stream, s.peer, s.trial);
        let wait = || {
            if nonblock {
                Ans::Now(-e::EAGAIN)
            } else {
                Ans::Wait(Block::Retry)
            }
        };
        let Some(id) = s.id else {
            return (if stream { Ans::Now(-ENOTCONN) } else { wait() }, None);
        };
        let Some(st) = self.status(id) else {
            return (Ans::Now(0), None);
        };
        if st.waiting == 0 {
            return match st.state {
                n::CONNECTING | n::OPEN_STATE | n::SENT_ALL => (wait(), None),
                _ if st.err != 0 && stream => (Ans::Now(errno(st.err)), None),
                _ => (Ans::Now(0), None),
            };
        }
        let (_, w) = self.nask(None, n::RECV, &[id, dst.len().min(n::XFER_BYTES) as u64]);
        let k = (w[0] as usize).min(dst.len());
        dst[..k].copy_from_slice(&xfer()[..k]);
        if stream {
            return (Ans::Now(k as i64), peer);
        }
        let mut from = (w[1] as u32, w[2] as u16);
        if from == self.names_server(trial) {
            from = STUB;
            if trial.is_none() {
                let answer = Vec::from(&dst[..k]);
                self.note_names(&answer);
            }
        }
        (Ans::Now(k as i64), Some(from))
    }

    pub fn sendto(&mut self, p: usize, a: [u64; 6]) -> Ans {
        let Some(data) = self.bytes(p, a[1], a[2].min(1 << 20)) else {
            return Ans::Now(-e::EFAULT);
        };
        let data = Vec::from(&*data);
        let to = if a[4] != 0 {
            match self.bytes(p, a[4], a[5].min(16)).and_then(|b| sockaddr(b)) {
                Some(t) => Some(t),
                None => return Ans::Now(-e::EINVAL),
            }
        } else {
            None
        };
        self.sock_send(p, a[0], &data, to, a[3])
    }

    pub fn recvfrom(&mut self, p: usize, a: [u64; 6]) -> Ans {
        let len = a[2].min(1 << 20);
        let Some(dst) = self.bytes(p, a[1], len) else {
            return Ans::Now(-e::EFAULT);
        };
        let (ans, from) = self.sock_recv(p, a[0], dst, a[3]);
        if let (Ans::Now(k), Some((ip, port))) = (&ans, from)
            && *k >= 0
            && a[4] != 0
        {
            self.put_addr(p, a[4], a[5], ip, port);
        }
        ans
    }

    fn put_addr(&self, p: usize, at: u64, len_at: u64, ip: u32, port: u16) {
        let room = self.get_u32(p, len_at).unwrap_or(0) as usize;
        let sa = sockaddr_bytes(ip, port);
        let k = room.min(16);
        self.put(p, at, &sa[..k]);
        self.put(p, len_at, &16u32.to_le_bytes());
    }

    /// sendmsg and recvmsg: the message header's name, its pieces.
    fn msghdr(&self, p: usize, at: u64) -> Option<(u64, u64, Pieces)> {
        let name = self.get_u64(p, at)?;
        let namelen = u64::from(self.get_u32(p, at + 8)?);
        let iov = self.get_u64(p, at + 16)?;
        let iovlen = self.get_u64(p, at + 24)?.min(64);
        let mut parts = Vec::new();
        for i in 0..iovlen {
            parts.push((
                self.get_u64(p, iov + 16 * i)?,
                self.get_u64(p, iov + 16 * i + 8)?,
            ));
        }
        Some((name, namelen, parts))
    }

    pub fn sendmsg(&mut self, p: usize, fd: u64, msg: u64, flags: u64) -> Ans {
        let Some((name, namelen, parts)) = self.msghdr(p, msg) else {
            return Ans::Now(-e::EFAULT);
        };
        let mut data = Vec::new();
        for (base, len) in parts {
            match self.bytes(p, base, len.min(1 << 20)) {
                Some(b) => data.extend_from_slice(b),
                None => return Ans::Now(-e::EFAULT),
            }
        }
        let to = if name != 0 {
            self.bytes(p, name, namelen.min(16))
                .and_then(|b| sockaddr(b))
        } else {
            None
        };
        self.sock_send(p, fd, &data, to, flags)
    }

    pub fn recvmsg(&mut self, p: usize, fd: u64, msg: u64, flags: u64) -> Ans {
        let Some((name, _, parts)) = self.msghdr(p, msg) else {
            return Ans::Now(-e::EFAULT);
        };
        let total: u64 = parts.iter().map(|x| x.1).sum();
        let mut buf = alloc::vec![0u8; total.min(1 << 20) as usize];
        let (ans, from) = self.sock_recv(p, fd, &mut buf, flags);
        let Ans::Now(k) = ans else {
            return ans;
        };
        if k < 0 {
            return ans;
        }
        let mut at = 0usize;
        for (base, len) in parts {
            let take = (k as usize - at).min(len as usize);
            if take == 0 {
                break;
            }
            self.put(p, base, &buf[at..at + take]);
            at += take;
        }
        if let Some((ip, port)) = from
            && name != 0
        {
            self.put_addr(p, name, msg + 8, ip, port);
        } else {
            self.put(p, msg + 8, &0u32.to_le_bytes());
        }
        // No control data, no flags.
        self.put(p, msg + 40, &0u64.to_le_bytes());
        self.put(p, msg + 48, &0u32.to_le_bytes());
        ans
    }

    pub fn shutdown(&mut self, p: usize, fd: u64, how: u64) -> i64 {
        if self.pair_of(p, fd).is_some() {
            // Both ends stay until closed (for now).
            return 0;
        }
        let (_, s) = match self.sock_of(p, fd) {
            Ok(x) => x,
            Err(x) => return x,
        };
        let Some(id) = s.id.filter(|_| s.stream) else {
            return -ENOTCONN;
        };
        if how >= 1 {
            self.nask(None, n::SHUTDOWN, &[id, 1]);
        }
        0
    }

    /// getsockname (`peer` false) and getpeername.
    pub fn sock_name(&mut self, p: usize, fd: u64, at: u64, len_at: u64, peer: bool) -> i64 {
        let (_, s) = match self.sock_of(p, fd) {
            Ok(x) => x,
            Err(x) => return x,
        };
        let (port, them, trial) = (s.port, s.peer, s.trial);
        let (ip, port) = if peer {
            match them {
                Some(x) => x,
                None => return -ENOTCONN,
            }
        } else {
            let me = self.nask(trial, n::INFO, &[]).1[0] as u32;
            (me, port)
        };
        self.put_addr(p, at, len_at, ip, port);
        0
    }

    pub fn getsockopt(
        &mut self,
        p: usize,
        fd: u64,
        level: u64,
        opt: u64,
        at: u64,
        len_at: u64,
    ) -> i64 {
        let (_, s) = match self.sock_of(p, fd) {
            Ok(x) => x,
            Err(x) => return x,
        };
        let v: u32 = match (level, opt) {
            (SOL_SOCKET, SO_TYPE) => {
                if s.stream {
                    SOCK_STREAM as u32
                } else {
                    SOCK_DGRAM as u32
                }
            }
            (SOL_SOCKET, SO_ERROR) => {
                let mut x = core::mem::take(&mut s.pending);
                if let Some(id) = s.id
                    && x == 0
                    && let Some(st) = self.status(id)
                    && st.err != 0
                    && st.state == n::CLOSED
                {
                    x = errno(st.err);
                }
                (-x) as u32
            }
            _ => 0,
        };
        self.put(p, at, &v.to_le_bytes());
        self.put(p, len_at, &4u32.to_le_bytes());
        0
    }

    /// What poll sees on socket `id` of the world.
    pub fn sock_ready(&self, sock: u64) -> u32 {
        use crate::tty::{POLLERR, POLLHUP, POLLIN, POLLOUT};
        let Some(s) = self.files.sockets.get(&sock) else {
            return POLLERR;
        };
        let Some(id) = s.id else {
            return if s.stream { POLLOUT | POLLHUP } else { POLLOUT };
        };
        let Some(st) = self.status(id) else {
            return POLLERR | POLLHUP;
        };
        let mut r = 0;
        if st.waiting > 0 {
            r |= POLLIN;
        }
        match st.state {
            n::CONNECTING => {}
            n::OPEN_STATE => {
                if st.room > 0 {
                    r |= POLLOUT;
                }
            }
            n::SENT_ALL => {}
            n::PEER_DONE => {
                r |= POLLIN;
                if st.room > 0 {
                    r |= POLLOUT;
                }
            }
            _ => {
                r |= POLLIN | POLLHUP;
                if st.err != 0 {
                    r |= POLLERR;
                }
            }
        }
        r
    }

    /// Bytes waiting (FIONREAD).
    pub fn sock_waiting(&self, sock: u64) -> u64 {
        self.files
            .sockets
            .get(&sock)
            .and_then(|s| s.id)
            .and_then(|id| self.status(id))
            .map_or(0, |st| st.waiting)
    }

    /// What the guard of an approved program says (decision 173): the
    /// answer for now, or none to go on.
    fn guarded(&mut self, p: usize, ip: u32, port: u16) -> Option<Ans> {
        match self.guard(p, ip, port) {
            crate::guard::Verdict::Go => None,
            crate::guard::Verdict::Wait => Some(Ans::Wait(Block::Retry)),
            crate::guard::Verdict::No => Some(Ans::Now(-e::EPERM)),
        }
    }

    /// Remember the names in a names answer that passed through.
    fn note_names(&mut self, b: &[u8]) {
        let Some(net) = self.net.as_mut() else { return };
        let Some((name, addrs)) = names_answer(b) else {
            return;
        };
        for a in addrs {
            if net.names.len() >= 256 {
                net.names.pop_first();
            }
            net.names.insert(a, name.clone());
        }
    }

    /// Close the network's side of sockets whose last descriptor closed,
    /// and write each connection in the person's history (decision 183).
    pub fn close_sockets(&mut self) {
        let gone: Vec<Socket> = core::mem::take(&mut self.files.closed_sockets);
        for s in gone {
            let Some(id) = s.id else { continue };
            let (r, w) = self.nask(None, n::COUNTS, &[id]);
            self.nask(None, n::CLOSE, &[id]);
            // A trial's connections are its summary, not the history.
            let Some(net) = self.net.as_ref().filter(|_| s.trial.is_none()) else {
                continue;
            };
            let Some((ip, port)) = s.peer.or(s.sent_to) else {
                continue;
            };
            let (sent, got) = if r == n::OK { (w[0], w[1]) } else { (0, 0) };
            if !s.stream && sent == 0 {
                continue;
            }
            let (ip, port, name) = if (ip, port) == STUB {
                let (a, p) = net.names();
                (a, p, String::from("names"))
            } else {
                (ip, port, net.names.get(&ip).cloned().unwrap_or_default())
            };
            let kind = if s.stream { n::TCP } else { n::UDP } as u8;
            if let Some(home) = &self.home {
                let _ = home
                    .store()
                    .connected(ip, port, kind, sent, got, &s.who, &name);
            }
        }
    }

    pub fn listen_or_accept(&self) -> i64 {
        -EOPNOTSUPP
    }

    /// Nanoseconds since 1970 (UTC), once Alaya's network knows the
    /// time of day. Asked of the network at most once a second.
    pub fn realtime_ns(&mut self) -> Option<u64> {
        let now = alaya_sys::rt::now_ms();
        let net = self.net.as_ref()?;
        if self
            .realtime
            .is_none_or(|(_, _, asked)| now >= asked + 1000)
        {
            let (r, w) = net.ask(n::TIME, &[]);
            self.realtime = (r == n::OK).then_some((w[0], w[1], now));
        }
        let (ms, at, _) = self.realtime?;
        let t = alaya_sys::clock();
        let hz = self.clock_hz.max(1);
        let us_now = (t as u128 * 1_000_000 / u128::from(hz)) as u64;
        let since = us_now.saturating_sub(at * 1000);
        Some(ms * 1_000_000 + since * 1000)
    }

    /// Nanoseconds since boot.
    pub fn since_boot_ns(&self) -> u64 {
        let t = alaya_sys::clock();
        let hz = self.clock_hz.max(1);
        (t / hz) * 1_000_000_000 + ((t % hz) as u128 * 1_000_000_000 / hz as u128) as u64
    }

    /// The time of day (ns since 1970): the network's, or, until it
    /// knows, the time since boot counted from 1970.
    pub fn day_ns(&mut self) -> u64 {
        self.realtime_ns().unwrap_or_else(|| self.since_boot_ns())
    }
}

impl Socket {
    /// The network's socket, for closing.
    pub fn net_id(&self) -> Option<u64> {
        self.id
    }
}

/// The name asked and the IPv4 addresses in a names answer.
fn names_answer(b: &[u8]) -> Option<(String, Vec<u32>)> {
    let be16 =
        |at: usize| -> Option<u16> { Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?])) };
    if b.len() < 12 || b[2] & 0x80 == 0 || be16(4)? != 1 {
        return None;
    }
    let mut name = String::new();
    let mut at = 12;
    while *b.get(at)? != 0 {
        let len = usize::from(b[at]);
        if len & 0xc0 != 0 {
            return None;
        }
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(core::str::from_utf8(b.get(at + 1..at + 1 + len)?).ok()?);
        at += 1 + len;
    }
    at += 5;
    let mut addrs = Vec::new();
    for _ in 0..be16(6)? {
        // The answer's name: a pointer or labels.
        loop {
            let l = *b.get(at)?;
            if l & 0xc0 == 0xc0 {
                at += 2;
                break;
            }
            at += 1 + usize::from(l);
            if l == 0 {
                break;
            }
        }
        let (kind, len) = (be16(at)?, usize::from(be16(at + 8)?));
        if kind == 1 && len == 4 {
            let d = b.get(at + 10..at + 14)?;
            addrs.push(u32::from_be_bytes([d[0], d[1], d[2], d[3]]));
        }
        at += 10 + len;
    }
    Some((name, addrs))
}
