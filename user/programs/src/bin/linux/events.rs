// SPDX-License-Identifier: GPL-3.0-only
//! Linux's event tools (milestone 8b, step 5b): eventfd, timerfd and
//! epoll, as a JavaScript engine's event loop uses them (Claude Code's
//! among them). Waiting works as for poll: the request is asked again on
//! every tick of the world's clock until something is ready.
//!
//! epoll watches open files and reports them by readiness each time it is
//! asked (level-triggered). EPOLLET (edge-triggered) is answered the same
//! way, which a program written for edges also handles (it reads until
//! EAGAIN); EPOLLONESHOT turns a watch off once it reported.

use alloc::collections::BTreeMap;

use crate::files::{Fd, Node};
use crate::tty::{POLLERR, POLLHUP};
use crate::{Ans, Block, World, e};

const EFD_SEMAPHORE: u64 = 1;
const O_NONBLOCK: u64 = 0o4000;
const O_CLOEXEC: u64 = 0o2000000;
const EPOLL_CTL_ADD: u64 = 1;
const EPOLL_CTL_DEL: u64 = 2;
const EPOLL_CTL_MOD: u64 = 3;
const EPOLLONESHOT: u32 = 1 << 30;
const EPOLLET: u32 = 1 << 31;
const TFD_TIMER_ABSTIME: u64 = 1;
const CLOCK_REALTIME: u64 = 0;

/// `struct epoll_event`: (size, where its data is). The PC packs it.
#[cfg(target_arch = "x86_64")]
const EVENT: (u64, u64) = (12, 4);
#[cfg(target_arch = "aarch64")]
const EVENT: (u64, u64) = (16, 8);

pub struct EventFd {
    count: u64,
    semaphore: bool,
}

pub struct Timer {
    clock: u64,
    /// When it next expires (clock ticks; 0: not armed), and every how
    /// many ticks after that (0: once).
    next: u64,
    every: u64,
    /// The interval as it was set, in nanoseconds (ticks would round it).
    every_ns: u64,
    /// Expirations not read yet.
    expired: u64,
}

/// One watched descriptor: (its open file, the events asked for, the data
/// to report, turned off after one report).
struct Watch {
    ofd: u64,
    events: u32,
    data: u64,
    off: bool,
}

#[derive(Default)]
pub struct Epoll {
    /// By descriptor number.
    watches: BTreeMap<u64, Watch>,
}

#[derive(Default)]
pub struct Events {
    pub eventfds: BTreeMap<u64, EventFd>,
    pub timers: BTreeMap<u64, Timer>,
    pub epolls: BTreeMap<u64, Epoll>,
    next: u64,
}

impl Events {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// The last descriptor to `node` closed.
    pub fn closed(&mut self, node: &Node) {
        match node {
            Node::EventFd(id) => {
                self.eventfds.remove(id);
            }
            Node::TimerFd(id) => {
                self.timers.remove(id);
            }
            Node::Epoll(id) => {
                self.epolls.remove(id);
            }
            _ => {}
        }
    }
}

impl Timer {
    /// Count expirations up to `now` (ticks).
    fn catch_up(&mut self, now: u64) {
        if self.next == 0 || now < self.next {
            return;
        }
        match (now - self.next).checked_div(self.every) {
            Some(k) => {
                self.expired += k + 1;
                self.next += (k + 1) * self.every;
            }
            None => {
                self.expired += 1;
                self.next = 0;
            }
        }
    }
}

impl World {
    fn new_fd(&mut self, p: usize, node: Node, flags: u64) -> i64 {
        let o = self.files.open_node(node, flags & O_NONBLOCK != 0);
        self.add_fd(p, 0, Fd::new(o, flags & O_CLOEXEC != 0))
    }

    pub fn eventfd(&mut self, p: usize, initial: u64, flags: u64) -> i64 {
        let id = self.files.events.id();
        self.files.events.eventfds.insert(
            id,
            EventFd {
                count: initial & 0xffff_ffff,
                semaphore: flags & EFD_SEMAPHORE != 0,
            },
        );
        self.new_fd(p, Node::EventFd(id), flags)
    }

    /// read on an eventfd.
    pub fn eventfd_read(&mut self, id: u64, nonblock: bool, dst: &mut [u8]) -> Ans {
        if dst.len() < 8 {
            return Ans::Now(-e::EINVAL);
        }
        let Some(ev) = self.files.events.eventfds.get_mut(&id) else {
            return Ans::Now(-e::EBADF);
        };
        if ev.count == 0 {
            return if nonblock {
                Ans::Now(-e::EAGAIN)
            } else {
                Ans::Wait(Block::Retry)
            };
        }
        let v = if ev.semaphore { 1 } else { ev.count };
        ev.count -= v;
        dst[..8].copy_from_slice(&v.to_le_bytes());
        Ans::Now(8)
    }

    /// write on an eventfd.
    pub fn eventfd_write(&mut self, id: u64, nonblock: bool, src: &[u8]) -> Ans {
        if src.len() < 8 {
            return Ans::Now(-e::EINVAL);
        }
        let v = u64::from_le_bytes(src[..8].try_into().unwrap());
        if v == u64::MAX {
            return Ans::Now(-e::EINVAL);
        }
        let Some(ev) = self.files.events.eventfds.get_mut(&id) else {
            return Ans::Now(-e::EBADF);
        };
        if ev.count.checked_add(v).is_none_or(|x| x == u64::MAX) {
            return if nonblock {
                Ans::Now(-e::EAGAIN)
            } else {
                Ans::Wait(Block::Retry)
            };
        }
        ev.count += v;
        Ans::Now(8)
    }

    pub fn timerfd_create(&mut self, p: usize, clock: u64, flags: u64) -> i64 {
        if clock > 11 {
            return -e::EINVAL;
        }
        let id = self.files.events.id();
        self.files.events.timers.insert(
            id,
            Timer {
                clock,
                next: 0,
                every: 0,
                every_ns: 0,
                expired: 0,
            },
        );
        self.new_fd(p, Node::TimerFd(id), flags)
    }

    fn timer_of(&self, p: usize, fd: u64) -> Result<u64, i64> {
        let o = self.ofd(p, fd).ok_or(-e::EBADF)?;
        match self.files.open[&o].node {
            Node::TimerFd(id) => Ok(id),
            _ => Err(-e::EINVAL),
        }
    }

    /// Nanoseconds now on Linux clock `clock` (the time of day for
    /// REALTIME once the network gave it).
    fn now_ns(&mut self, clock: u64) -> u64 {
        if clock == CLOCK_REALTIME
            && let Some(ns) = self.realtime_ns()
        {
            return ns;
        }
        self.ns_of(alaya_sys::clock())
    }

    fn ns_of(&self, ticks: u64) -> u64 {
        (u128::from(ticks) * 1_000_000_000 / u128::from(self.clock_hz.max(1))) as u64
    }

    /// The timer's (interval, value) in nanoseconds.
    fn timer_now(&mut self, id: u64) -> (u64, u64) {
        let now = alaya_sys::clock();
        let (every, next) = {
            let t = self.files.events.timers.get_mut(&id).unwrap();
            t.catch_up(now);
            (t.every_ns, t.next)
        };
        let left = if next == 0 {
            0
        } else {
            self.ns_of(next - now).max(1)
        };
        (if next == 0 { 0 } else { every }, left)
    }

    fn put_itimerspec(&self, p: usize, at: u64, (every, value): (u64, u64)) -> bool {
        let mut b = [0u8; 32];
        for (k, ns) in [every, value].into_iter().enumerate() {
            b[16 * k..16 * k + 8].copy_from_slice(&(ns / 1_000_000_000).to_le_bytes());
            b[16 * k + 8..16 * k + 16].copy_from_slice(&(ns % 1_000_000_000).to_le_bytes());
        }
        self.put(p, at, &b)
    }

    pub fn timerfd_settime(&mut self, p: usize, a: [u64; 6]) -> i64 {
        let (fd, flags, new, old) = (a[0], a[1], a[2], a[3]);
        let id = match self.timer_of(p, fd) {
            Ok(id) => id,
            Err(x) => return x,
        };
        let mut w = [0u64; 4];
        for (k, x) in w.iter_mut().enumerate() {
            match self.get_u64(p, new + 8 * k as u64) {
                Some(v) => *x = v,
                None => return -e::EFAULT,
            }
        }
        if w[1] >= 1_000_000_000 || w[3] >= 1_000_000_000 {
            return -e::EINVAL;
        }
        let interval = w[0].saturating_mul(1_000_000_000).saturating_add(w[1]);
        let mut value = w[2].saturating_mul(1_000_000_000).saturating_add(w[3]);
        if old != 0 {
            let was = self.timer_now(id);
            if !self.put_itimerspec(p, old, was) {
                return -e::EFAULT;
            }
        }
        let clock = self.files.events.timers[&id].clock;
        if flags & TFD_TIMER_ABSTIME != 0 && value != 0 {
            value = value.saturating_sub(self.now_ns(clock)).max(1);
        }
        let now = alaya_sys::clock();
        let (next, every) = match (value, interval) {
            (0, _) => (0, 0),
            (v, 0) => (now + self.ticks_for(v).max(1), 0),
            (v, i) => (now + self.ticks_for(v).max(1), self.ticks_for(i).max(1)),
        };
        let t = self.files.events.timers.get_mut(&id).unwrap();
        t.next = next;
        t.every = every;
        t.every_ns = if next == 0 { 0 } else { interval };
        t.expired = 0;
        0
    }

    pub fn timerfd_gettime(&mut self, p: usize, fd: u64, at: u64) -> i64 {
        let id = match self.timer_of(p, fd) {
            Ok(id) => id,
            Err(x) => return x,
        };
        let now = self.timer_now(id);
        if self.put_itimerspec(p, at, now) {
            0
        } else {
            -e::EFAULT
        }
    }

    /// read on a timerfd: expirations since the last read.
    pub fn timerfd_read(&mut self, id: u64, nonblock: bool, dst: &mut [u8]) -> Ans {
        if dst.len() < 8 {
            return Ans::Now(-e::EINVAL);
        }
        let now = alaya_sys::clock();
        let Some(t) = self.files.events.timers.get_mut(&id) else {
            return Ans::Now(-e::EBADF);
        };
        t.catch_up(now);
        if t.expired == 0 {
            return if nonblock {
                Ans::Now(-e::EAGAIN)
            } else {
                Ans::Wait(Block::Retry)
            };
        }
        let n = core::mem::take(&mut t.expired);
        dst[..8].copy_from_slice(&n.to_le_bytes());
        Ans::Now(8)
    }

    /// poll's view of an eventfd, timerfd or epoll file.
    pub fn event_ready(&self, node: &Node) -> u32 {
        use crate::tty::{POLLIN, POLLOUT};
        match node {
            Node::EventFd(id) => match self.files.events.eventfds.get(id) {
                Some(ev) => (if ev.count > 0 { POLLIN } else { 0 }) | POLLOUT,
                None => 0,
            },
            Node::TimerFd(id) => match self.files.events.timers.get(id) {
                Some(t) if t.expired > 0 || (t.next != 0 && alaya_sys::clock() >= t.next) => POLLIN,
                _ => 0,
            },
            Node::Epoll(id) => match self.files.events.epolls.get(id) {
                Some(ep) if ep.watches.values().any(|w| self.watch_ready(w) != 0) => POLLIN,
                _ => 0,
            },
            _ => 0,
        }
    }

    /// What of watch `w` is ready (nothing for a watch turned off, or on
    /// an epoll file, which would ask itself).
    fn watch_ready(&self, w: &Watch) -> u32 {
        if w.off
            || matches!(
                self.files.open.get(&w.ofd).map(|f| &f.node),
                Some(Node::Epoll(_))
            )
        {
            return 0;
        }
        self.ready(w.ofd) & (w.events | POLLERR | POLLHUP)
    }

    pub fn epoll_create(&mut self, p: usize, flags: u64) -> i64 {
        let id = self.files.events.id();
        self.files.events.epolls.insert(id, Epoll::default());
        self.new_fd(p, Node::Epoll(id), flags & O_CLOEXEC)
    }

    fn epoll_of(&self, p: usize, fd: u64) -> Result<u64, i64> {
        let o = self.ofd(p, fd).ok_or(-e::EBADF)?;
        match self.files.open[&o].node {
            Node::Epoll(id) => Ok(id),
            _ => Err(-e::EINVAL),
        }
    }

    pub fn epoll_ctl(&mut self, p: usize, epfd: u64, op: u64, fd: u64, ev: u64) -> i64 {
        let id = match self.epoll_of(p, epfd) {
            Ok(id) => id,
            Err(x) => return x,
        };
        let Some(ofd) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        if fd == epfd {
            return -e::EINVAL;
        }
        let (events, data) = if op == EPOLL_CTL_DEL {
            (0, 0)
        } else {
            match (self.get_u32(p, ev), self.get_u64(p, ev + EVENT.1)) {
                (Some(a), Some(b)) => (a, b),
                _ => return -e::EFAULT,
            }
        };
        let ep = self.files.events.epolls.get_mut(&id).unwrap();
        let have = ep.watches.contains_key(&fd);
        match op {
            EPOLL_CTL_ADD if have => -e::EEXIST,
            EPOLL_CTL_MOD | EPOLL_CTL_DEL if !have => -e::ENOENT,
            EPOLL_CTL_ADD | EPOLL_CTL_MOD => {
                ep.watches.insert(
                    fd,
                    Watch {
                        ofd,
                        events: events & !EPOLLET,
                        data,
                        off: false,
                    },
                );
                0
            }
            EPOLL_CTL_DEL => {
                ep.watches.remove(&fd);
                0
            }
            _ => -e::EINVAL,
        }
    }

    /// Report the ready watches of epoll `id` (at most `max`) to process
    /// `p` at `at`: how many.
    fn epoll_report(&mut self, id: u64, p: usize, at: u64, max: u64) -> i64 {
        let Some(ep) = self.files.events.epolls.get(&id) else {
            return 0;
        };
        let ready: alloc::vec::Vec<(u64, u32, u64, bool)> = ep
            .watches
            .iter()
            .map(|(&fd, w)| {
                (
                    fd,
                    self.watch_ready(w),
                    w.data,
                    w.events & EPOLLONESHOT != 0,
                )
            })
            .filter(|x| x.1 != 0)
            .take(max as usize)
            .collect();
        for (n, &(fd, got, data, once)) in ready.iter().enumerate() {
            let a = at + EVENT.0 * n as u64;
            self.put(p, a, &got.to_le_bytes());
            self.put(p, a + EVENT.1, &data.to_le_bytes());
            if once
                && let Some(w) = self
                    .files
                    .events
                    .epolls
                    .get_mut(&id)
                    .and_then(|e| e.watches.get_mut(&fd))
            {
                w.off = true;
            }
        }
        ready.len() as i64
    }

    /// epoll_wait, epoll_pwait (`limit` in nanoseconds; None: for ever)
    /// and epoll_pwait2.
    pub fn epoll_wait(
        &mut self,
        p: usize,
        epfd: u64,
        at: u64,
        max: u64,
        limit: Option<u64>,
    ) -> Ans {
        let id = match self.epoll_of(p, epfd) {
            Ok(id) => id,
            Err(x) => return Ans::Now(x),
        };
        if max == 0 || max > 1 << 16 {
            return Ans::Now(-e::EINVAL);
        }
        self.touch_range(p, at, EVENT.0 * max);
        if self.bytes(p, at, EVENT.0 * max).is_none() {
            return Ans::Now(-e::EFAULT);
        }
        let n = self.epoll_report(id, p, at, max);
        if n > 0 {
            return Ans::Now(n);
        }
        match self.limit(limit) {
            Some(0) => Ans::Now(0),
            Some(until) => Ans::Wait(Block::Until { until }),
            None => Ans::Wait(Block::Retry),
        }
    }
}
