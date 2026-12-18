// SPDX-License-Identifier: GPL-3.0-only
//! Terminals for Linux programs (milestone 8b, step 3a): terminal pairs
//! (pseudo-terminals), process groups and sessions, and waiting on many
//! descriptors at once (poll and select).
//!
//! A terminal pair has two ends. The *window end* (`/dev/ptmx`, the
//! master) is held by whatever shows the terminal: what it writes is
//! typing, what it reads is what to show. The *program end*
//! (`/dev/pts/N`, the slave) is what a shell and the programs it starts
//! read and write. Between them sits the line editor Linux has always had
//! (the "line discipline"): in line mode it keeps the line being typed,
//! handles Backspace, Ctrl+U and Ctrl+W, echoes typing back to the
//! window, turns Enter into a new line, and turns Ctrl+C into a signal to
//! the program in front; in raw mode (full-screen programs) it passes
//! every key on as it is.
//!
//! Like pipes, a terminal carries what went into it (decision 169).

use alloc::collections::{BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

use crate::files::{Fd, Node, O_CLOEXEC, O_NONBLOCK};
use crate::signals::{SIGHUP, SIGINT, SIGQUIT, SIGTSTP, SIGWINCH};
use crate::{Ans, Block, PROCS, World, e};

/// Input flags (`c_iflag`), the same on both processors.
mod i {
    pub const ISTRIP: u32 = 0o40;
    pub const INLCR: u32 = 0o100;
    pub const IGNCR: u32 = 0o200;
    pub const ICRNL: u32 = 0o400;
    pub const IXON: u32 = 0o2000;
    pub const IXANY: u32 = 0o4000;
    pub const IUTF8: u32 = 0o40000;
}
/// Output flags (`c_oflag`).
mod o {
    pub const OPOST: u32 = 0o1;
    pub const ONLCR: u32 = 0o4;
    pub const OCRNL: u32 = 0o10;
}
/// Local flags (`c_lflag`).
mod l {
    pub const ISIG: u32 = 0o1;
    pub const ICANON: u32 = 0o2;
    pub const ECHO: u32 = 0o10;
    pub const ECHOE: u32 = 0o20;
    pub const ECHOK: u32 = 0o40;
    pub const ECHONL: u32 = 0o100;
    pub const NOFLSH: u32 = 0o200;
    pub const ECHOCTL: u32 = 0o1000;
    pub const ECHOKE: u32 = 0o4000;
    pub const IEXTEN: u32 = 0o100000;
}
/// Special keys (`c_cc` places).
mod cc {
    pub const VINTR: usize = 0;
    pub const VQUIT: usize = 1;
    pub const VERASE: usize = 2;
    pub const VKILL: usize = 3;
    pub const VEOF: usize = 4;
    pub const VTIME: usize = 5;
    pub const VMIN: usize = 6;
    pub const VSTART: usize = 8;
    pub const VSTOP: usize = 9;
    pub const VSUSP: usize = 10;
    pub const VEOL: usize = 11;
    pub const VREPRINT: usize = 12;
    pub const VWERASE: usize = 14;
    pub const VLNEXT: usize = 15;
    pub const VEOL2: usize = 16;
}

/// Terminal requests (ioctl), the same on both processors.
mod req {
    pub const TCGETS: u64 = 0x5401;
    pub const TCSETS: u64 = 0x5402;
    pub const TCSETSW: u64 = 0x5403;
    pub const TCSETSF: u64 = 0x5404;
    pub const TCSBRK: u64 = 0x5409;
    pub const TCXONC: u64 = 0x540a;
    pub const TCFLSH: u64 = 0x540b;
    pub const TIOCSCTTY: u64 = 0x540e;
    pub const TIOCGPGRP: u64 = 0x540f;
    pub const TIOCSPGRP: u64 = 0x5410;
    pub const TIOCOUTQ: u64 = 0x5411;
    pub const TIOCGWINSZ: u64 = 0x5413;
    pub const TIOCSWINSZ: u64 = 0x5414;
    pub const FIONREAD: u64 = 0x541b;
    pub const FIONBIO: u64 = 0x5421;
    pub const TIOCNOTTY: u64 = 0x5422;
    pub const TIOCGSID: u64 = 0x5429;
    pub const TIOCGPTN: u64 = 0x8004_5430;
    pub const TIOCSPTLCK: u64 = 0x4004_5431;
    pub const FIONCLEX: u64 = 0x5450;
    pub const FIOCLEX: u64 = 0x5451;
}

/// Bytes the line editor holds for the program (as Linux: 4 KiB).
const INPUT_SIZE: usize = 4096;
/// Bytes waiting for the window to read.
const OUTPUT_SIZE: usize = 16 * 1024;
/// Terminal pairs at once.
pub const PTYS: u32 = 64;

/// `struct termios` as Linux's own requests pass it (36 bytes).
#[derive(Clone, Copy)]
pub struct Termios {
    iflag: u32,
    oflag: u32,
    cflag: u32,
    lflag: u32,
    line: u8,
    cc: [u8; 19],
}

impl Termios {
    /// A new terminal, as Linux starts one.
    fn new() -> Termios {
        Termios {
            iflag: i::ICRNL | i::IXON | i::IUTF8,
            oflag: o::OPOST | o::ONLCR,
            // 38400 baud, 8 bits, receiver on, hang up on close.
            cflag: 0o17 | 0o60 | 0o200 | 0o2000,
            lflag: l::ISIG
                | l::ICANON
                | l::ECHO
                | l::ECHOE
                | l::ECHOK
                | l::ECHOCTL
                | l::ECHOKE
                | l::IEXTEN,
            line: 0,
            cc: [
                3, 28, 127, 21, 4, 0, 1, 0, 17, 19, 26, 0, 18, 15, 23, 22, 0, 0, 0,
            ],
        }
    }

    fn bytes(&self) -> [u8; 36] {
        let mut b = [0u8; 36];
        for (k, x) in [self.iflag, self.oflag, self.cflag, self.lflag]
            .iter()
            .enumerate()
        {
            b[4 * k..4 * k + 4].copy_from_slice(&x.to_le_bytes());
        }
        b[16] = self.line;
        b[17..].copy_from_slice(&self.cc);
        b
    }

    fn from_bytes(b: &[u8]) -> Termios {
        let w = |k: usize| u32::from_le_bytes(b[4 * k..4 * k + 4].try_into().unwrap());
        let mut cc = [0u8; 19];
        cc.copy_from_slice(&b[17..36]);
        Termios {
            iflag: w(0),
            oflag: w(1),
            cflag: w(2),
            lflag: w(3),
            line: b[16],
            cc,
        }
    }

    fn has(&self, lflag: u32) -> bool {
        self.lflag & lflag != 0
    }

    /// Whether `c` is the special key at `k` (0 means "no key").
    fn is(&self, c: u8, k: usize) -> bool {
        self.cc[k] != 0 && self.cc[k] == c
    }
}

/// One terminal pair.
pub struct Pty {
    pub index: u32,
    pub locked: bool,
    pub masters: u32,
    pub slaves: u32,
    /// The program end was opened at least once.
    pub opened: bool,
    t: Termios,
    /// `struct winsize`: rows, columns, then pixels (unused).
    size: [u8; 8],
    /// Finished lines (line mode), oldest first; the first may be partly
    /// read. A line ended by Ctrl+D carries no new line, and an empty one
    /// reads as the end.
    lines: VecDeque<Vec<u8>>,
    /// The line being typed (line mode).
    edit: Vec<u8>,
    /// Keys waiting (raw mode).
    raw: VecDeque<u8>,
    /// What the window has to show.
    out: VecDeque<u8>,
    /// The next key is taken as it is (after Ctrl+V).
    literal: bool,
    /// Output stopped by Ctrl+S.
    stopped: bool,
    /// The process group in front, and the session the terminal belongs
    /// to (0: none).
    pub fg: u64,
    pub sid: u64,
    pub sources: BTreeSet<String>,
}

impl Pty {
    pub fn new(index: u32) -> Pty {
        Pty {
            index,
            locked: true,
            masters: 0,
            slaves: 0,
            opened: false,
            t: Termios::new(),
            size: [0; 8],
            lines: VecDeque::new(),
            edit: Vec::new(),
            raw: VecDeque::new(),
            out: VecDeque::new(),
            literal: false,
            stopped: false,
            fg: 0,
            sid: 0,
            sources: BTreeSet::new(),
        }
    }

    /// Typing from a window the world holds for Alaya's terminal app
    /// (milestone 8b, step 3b): as [`Pty::type_in`].
    pub fn type_keys(&mut self, keys: &[u8], sigs: &mut Vec<u64>) -> usize {
        self.type_in(keys, sigs)
    }

    /// Up to `max` bytes of what the window has to show.
    pub fn take_out(&mut self, max: usize) -> Vec<u8> {
        let n = self.out.len().min(max);
        self.out.drain(..n).collect()
    }

    /// The window is now `cols` by `rows`: whether that changed.
    pub fn resize(&mut self, cols: u16, rows: u16) -> bool {
        let mut b = [0u8; 8];
        b[..2].copy_from_slice(&rows.to_le_bytes());
        b[2..4].copy_from_slice(&cols.to_le_bytes());
        let changed = self.size != b;
        self.size = b;
        changed
    }

    fn canon(&self) -> bool {
        self.t.has(l::ICANON)
    }

    /// Bytes a read would find (line mode: finished lines only).
    fn waiting(&self) -> usize {
        if self.canon() {
            self.lines.iter().map(Vec::len).sum()
        } else {
            self.raw.len()
        }
    }

    /// Whether a read of the program end would not wait.
    fn readable(&self) -> bool {
        if self.canon() {
            !self.lines.is_empty()
        } else {
            !self.raw.is_empty()
        }
    }

    /// Output processing: bytes the program printed, on their way to
    /// the window.
    fn put_out(&mut self, b: u8) {
        let post = self.t.oflag & o::OPOST != 0;
        if post && b == b'\n' && self.t.oflag & o::ONLCR != 0 {
            self.out.push_back(b'\r');
            self.out.push_back(b'\n');
        } else if post && b == b'\r' && self.t.oflag & o::OCRNL != 0 {
            self.out.push_back(b'\n');
        } else {
            self.out.push_back(b);
        }
    }

    /// Show a typed key in the window (echo), control keys as `^X`.
    fn echo(&mut self, c: u8) {
        if c == b'\n' || c == b'\t' || !(c < 32 || c == 127) || !self.t.has(l::ECHOCTL) {
            self.put_out(c);
        } else {
            self.out.push_back(b'^');
            self.out.push_back(c ^ 64);
        }
    }

    /// Erase the last character of the line being typed, on screen too.
    fn erase_one(&mut self) {
        let Some(c) = self.edit.pop() else {
            return;
        };
        if !self.t.has(l::ECHO) {
            return;
        }
        // UTF-8: a character is one lead byte and its followers.
        if self.t.iflag & i::IUTF8 != 0 && c & 0xc0 == 0x80 {
            while let Some(&x) = self.edit.last() {
                self.edit.pop();
                if x & 0xc0 != 0x80 {
                    break;
                }
            }
        }
        if !self.t.has(l::ECHOE) {
            self.echo(self.t.cc[cc::VERASE]);
            return;
        }
        let width = if (c < 32 || c == 127) && c != b'\t' && self.t.has(l::ECHOCTL) {
            2
        } else {
            1
        };
        for _ in 0..width {
            self.out.extend(b"\x08 \x08");
        }
    }

    /// A line is finished (Enter, or Ctrl+D without its key).
    fn finish_line(&mut self) {
        let line = core::mem::take(&mut self.edit);
        self.lines.push_back(line);
    }

    /// Keys typed in the window, as far as the line editor has room for
    /// them: how many it took, and the signals they meant for the
    /// program in front.
    fn type_in(&mut self, keys: &[u8], sigs: &mut Vec<u64>) -> usize {
        let mut used = 0;
        for &k in keys {
            // Full: the window waits until the program reads. (A line
            // being typed is limited by itself, so Enter always fits.)
            if self.waiting() >= INPUT_SIZE - 1 {
                break;
            }
            used += 1;
            let mut c = k;
            let t = self.t;
            if t.iflag & i::ISTRIP != 0 {
                c &= 0x7f;
            }
            if self.literal {
                self.literal = false;
                if t.has(l::ECHO) && t.has(l::ECHOCTL) {
                    // Take back the "^" shown for Ctrl+V.
                    self.out.extend(b"\x08");
                }
                self.add(c);
                continue;
            }
            if t.iflag & i::IXON != 0 {
                if t.is(c, cc::VSTOP) {
                    self.stopped = true;
                    continue;
                }
                if t.is(c, cc::VSTART) {
                    self.stopped = false;
                    continue;
                }
                if self.stopped && t.iflag & i::IXANY != 0 {
                    self.stopped = false;
                }
            }
            if c == b'\r' {
                if t.iflag & i::IGNCR != 0 {
                    continue;
                }
                if t.iflag & i::ICRNL != 0 {
                    c = b'\n';
                }
            } else if c == b'\n' && t.iflag & i::INLCR != 0 {
                c = b'\r';
            }
            if t.has(l::ISIG) {
                let sig = if t.is(c, cc::VINTR) {
                    SIGINT
                } else if t.is(c, cc::VQUIT) {
                    SIGQUIT
                } else if t.is(c, cc::VSUSP) {
                    SIGTSTP
                } else {
                    0
                };
                if sig != 0 {
                    sigs.push(sig);
                    if !t.has(l::NOFLSH) {
                        self.lines.clear();
                        self.edit.clear();
                        self.raw.clear();
                        self.out.clear();
                    }
                    if t.has(l::ECHO) {
                        self.echo(c);
                    }
                    continue;
                }
            }
            if t.has(l::IEXTEN) && t.is(c, cc::VLNEXT) {
                self.literal = true;
                if t.has(l::ECHO) && t.has(l::ECHOCTL) {
                    self.out.push_back(b'^');
                }
                continue;
            }
            if !self.canon() {
                self.raw.push_back(c);
                if t.has(l::ECHO) {
                    self.echo(c);
                }
                continue;
            }
            if t.is(c, cc::VERASE) {
                self.erase_one();
            } else if t.is(c, cc::VKILL) {
                if t.has(l::ECHO) && !(t.has(l::ECHOKE) && t.has(l::ECHOE)) {
                    self.edit.clear();
                    self.echo(c);
                    if t.has(l::ECHOK) {
                        self.put_out(b'\n');
                    }
                } else {
                    while !self.edit.is_empty() {
                        self.erase_one();
                    }
                }
            } else if t.has(l::IEXTEN) && t.is(c, cc::VWERASE) {
                while self.edit.last().is_some_and(|x| *x == b' ' || *x == b'\t') {
                    self.erase_one();
                }
                while self.edit.last().is_some_and(|x| *x != b' ' && *x != b'\t') {
                    self.erase_one();
                }
            } else if t.has(l::IEXTEN) && t.is(c, cc::VREPRINT) {
                if t.has(l::ECHO) {
                    self.echo(c);
                    self.put_out(b'\n');
                    let line = self.edit.clone();
                    for x in line {
                        self.echo(x);
                    }
                }
            } else if t.is(c, cc::VEOF) {
                self.finish_line();
            } else {
                self.add(c);
            }
        }
        used
    }

    /// An ordinary key: into the line (line mode) or the keys waiting.
    fn add(&mut self, c: u8) {
        if !self.canon() {
            self.raw.push_back(c);
            if self.t.has(l::ECHO) {
                self.echo(c);
            }
            return;
        }
        let ends = c == b'\n' || self.t.is(c, cc::VEOL) || self.t.is(c, cc::VEOL2);
        if !ends && self.edit.len() >= INPUT_SIZE - 1 {
            return;
        }
        if self.t.has(l::ECHO) || (c == b'\n' && self.t.has(l::ECHONL)) {
            self.echo(c);
        }
        self.edit.push(c);
        if ends {
            self.finish_line();
        }
    }

    /// What a read of the program end takes now (up to `max` bytes):
    /// `None` if it has to wait.
    fn take(&mut self, max: usize) -> Option<Vec<u8>> {
        if self.canon() {
            let line = self.lines.front_mut()?;
            if line.len() <= max {
                return self.lines.pop_front();
            }
            let rest = line.split_off(max);
            return Some(core::mem::replace(line, rest));
        }
        if self.raw.is_empty() {
            return None;
        }
        let n = self.raw.len().min(max);
        Some(self.raw.drain(..n).collect())
    }

    /// New settings; keys typed so far move between line and raw mode.
    fn set(&mut self, t: Termios) {
        let was = self.canon();
        self.t = t;
        if was && !self.canon() {
            for line in self.lines.drain(..) {
                self.raw.extend(line);
            }
            self.raw.extend(self.edit.drain(..));
        } else if !was && self.canon() {
            self.edit.extend(self.raw.drain(..));
        }
        if self.t.iflag & i::IXON == 0 {
            self.stopped = false;
        }
    }

    fn flush_input(&mut self) {
        self.lines.clear();
        self.edit.clear();
        self.raw.clear();
    }
}

/// poll's bits.
pub const POLLIN: u32 = 0x1 | 0x40;
const POLLPRI: u32 = 0x2;
pub const POLLOUT: u32 = 0x4 | 0x100;
pub const POLLERR: u32 = 0x8;
pub const POLLHUP: u32 = 0x10;
const POLLNVAL: u32 = 0x20;

impl World {
    // ---- Process groups and sessions ----------------------------------

    /// The living processes of group `pgid`.
    pub fn group(&self, pgid: u64) -> Vec<usize> {
        (0..PROCS)
            .filter(|&q| {
                self.procs[q]
                    .as_ref()
                    .is_some_and(|x| x.alive() && x.pgid == pgid)
            })
            .collect()
    }

    /// Signal `sig` for every process of group `pgid`.
    pub fn signal_group(&mut self, pgid: u64, sig: u64) {
        if pgid == 0 {
            return;
        }
        for q in self.group(pgid) {
            self.post(q, sig);
        }
    }

    /// The process `pid` names, seen from `p` (0 = itself).
    fn named(&self, p: usize, pid: u64) -> Option<usize> {
        if pid == 0 {
            Some(p)
        } else {
            self.find_pid(pid).filter(|&q| self.proc(q).alive())
        }
    }

    pub fn getpgid(&self, p: usize, pid: u64) -> i64 {
        match self.named(p, pid) {
            Some(q) => self.proc(q).pgid as i64,
            None => -e::ESRCH,
        }
    }

    pub fn getsid(&self, p: usize, pid: u64) -> i64 {
        match self.named(p, pid) {
            Some(q) => self.proc(q).sid as i64,
            None => -e::ESRCH,
        }
    }

    /// setsid: a new session and group, led by the caller, without a
    /// terminal.
    pub fn setsid(&mut self, p: usize) -> i64 {
        let pid = self.proc(p).pid;
        if !self.group(pid).is_empty() {
            return -e::EPERM;
        }
        let pr = self.proc_mut(p);
        pr.sid = pid;
        pr.pgid = pid;
        pr.ctty = None;
        pid as i64
    }

    /// setpgid: move a process (the caller or its child) into a group of
    /// its session, or a new group of its own.
    pub fn setpgid(&mut self, p: usize, pid: u64, pgid: i64) -> i64 {
        if pgid < 0 {
            return -e::EINVAL;
        }
        let Some(q) = self.named(p, pid) else {
            return -e::ESRCH;
        };
        let (me, sid) = (self.proc(p).pid, self.proc(p).sid);
        let target = self.proc(q);
        if q != p && target.ppid != me {
            return -e::ESRCH;
        }
        if target.sid != sid || target.sid == target.pid {
            return -e::EPERM;
        }
        let pgid = if pgid == 0 { target.pid } else { pgid as u64 };
        if pgid != target.pid && !self.group(pgid).iter().any(|&x| self.proc(x).sid == sid) {
            return -e::EPERM;
        }
        self.proc_mut(q).pgid = pgid;
        0
    }

    /// A session leader that holds a terminal ended (or let it go): the
    /// group in front hears SIGHUP, and the session loses its terminal.
    pub fn leave_terminal(&mut self, p: usize) {
        let pr = self.proc(p);
        let (Some(id), true) = (pr.ctty, pr.sid == pr.pid) else {
            return;
        };
        let sid = pr.sid;
        let fg = match self.files.ptys.get_mut(&id) {
            Some(pty) if pty.sid == sid => {
                pty.sid = 0;
                core::mem::take(&mut pty.fg)
            }
            _ => 0,
        };
        for q in 0..PROCS {
            if let Some(x) = self.procs[q].as_mut()
                && x.sid == sid
                && x.ctty == Some(id)
            {
                x.ctty = None;
            }
        }
        if fg != 0 {
            self.signal_group(fg, SIGHUP);
        }
    }

    /// Windows closed since the last look: the leaders of their sessions
    /// hear SIGHUP, and the sessions lose their terminal.
    pub fn hang_up(&mut self) {
        while let Some((id, sid)) = self.files.hangups.pop() {
            for q in 0..PROCS {
                let Some(x) = self.procs[q].as_mut() else {
                    continue;
                };
                if x.ctty != Some(id) {
                    continue;
                }
                x.ctty = None;
                if sid != 0 && x.pid == sid && x.alive() {
                    self.post(q, SIGHUP);
                }
            }
        }
    }

    // ---- Opening -------------------------------------------------------

    /// open("/dev/ptmx"): a new terminal pair, its window end.
    pub fn open_ptmx(&mut self, p: usize, flags: u64) -> i64 {
        let used: BTreeSet<u32> = self.files.ptys.values().map(|x| x.index).collect();
        let Some(index) = (0..PTYS).find(|n| !used.contains(n)) else {
            return -e::ENOSPC;
        };
        let id = self.files.new_pty(index);
        let o = self
            .files
            .open_node(Node::PtyMaster(id), flags & O_NONBLOCK != 0);
        let r = self.add_fd(p, 0, Fd::new(o, flags & O_CLOEXEC != 0));
        if r < 0 {
            self.files.close(o);
        }
        r
    }

    /// The terminal pair numbered `n` (`/dev/pts/<n>`).
    pub fn pts(&self, n: &str) -> Option<u64> {
        let n = n.parse::<u32>().ok()?;
        self.files
            .ptys
            .iter()
            .find(|(_, x)| x.index == n && x.masters > 0)
            .map(|(id, _)| *id)
    }

    /// The program end of terminal `id` was opened by `p`: without
    /// O_NOCTTY, a session leader without a terminal takes it.
    pub fn opened_slave(&mut self, p: usize, id: u64, flags: u64) {
        const O_NOCTTY: u64 = 0o400;
        let pr = self.proc(p);
        let (pid, sid, pgid, has) = (pr.pid, pr.sid, pr.pgid, pr.ctty.is_some());
        let pty = self.files.ptys.get_mut(&id).unwrap();
        pty.opened = true;
        if flags & O_NOCTTY == 0 && pid == sid && !has && pty.sid == 0 {
            pty.sid = sid;
            pty.fg = pgid;
            self.proc_mut(p).ctty = Some(id);
        }
    }

    // ---- Reading and writing -------------------------------------------

    /// Read from terminal `id`: the window end reads what to show, the
    /// program end reads typing. `last` takes what there is (a time
    /// limit ran out).
    #[allow(clippy::too_many_arguments)]
    pub fn pty_read(
        &mut self,
        p: usize,
        id: u64,
        master: bool,
        nonblock: bool,
        dst: &mut [u8],
        last: bool,
    ) -> Ans {
        if dst.is_empty() {
            return Ans::Now(0);
        }
        let now = alaya_sys::clock();
        let tick = self.ticks_for(100_000_000);
        let pty = self.files.ptys.get_mut(&id).unwrap();
        let got: Vec<u8> = if master {
            if pty.out.is_empty() {
                return if pty.slaves == 0 && pty.opened {
                    Ans::Now(-e::EIO)
                } else if nonblock {
                    Ans::Now(-e::EAGAIN)
                } else {
                    Ans::Wait(Block::Retry)
                };
            }
            let n = pty.out.len().min(dst.len());
            pty.out.drain(..n).collect()
        } else {
            if pty.masters == 0 {
                return Ans::Now(0);
            }
            let (vmin, vtime) = (pty.t.cc[cc::VMIN] as usize, u64::from(pty.t.cc[cc::VTIME]));
            let enough = pty.canon() || last || pty.raw.len() >= vmin.min(dst.len()).max(1);
            match pty.take(dst.len()).filter(|_| enough) {
                Some(b) => b,
                None if !pty.canon() && vmin == 0 && vtime == 0 => return Ans::Now(0),
                None if nonblock => return Ans::Now(-e::EAGAIN),
                None if !pty.canon() && vtime > 0 && (vmin == 0 || !pty.raw.is_empty()) => {
                    return Ans::Wait(Block::Until {
                        until: now + vtime * tick,
                    });
                }
                None => return Ans::Wait(Block::Retry),
            }
        };
        dst[..got.len()].copy_from_slice(&got);
        let sources: Vec<String> = pty.sources.iter().cloned().collect();
        self.proc_mut(p).sources.extend(sources);
        Ans::Now(got.len() as i64)
    }

    /// Write to terminal `id`: the window end types, the program end
    /// prints.
    pub fn pty_write(
        &mut self,
        p: usize,
        id: u64,
        master: bool,
        nonblock: bool,
        src: &[u8],
    ) -> Ans {
        let sources: Vec<String> = self.proc(p).sources.iter().cloned().collect();
        let pty = self.files.ptys.get_mut(&id).unwrap();
        if src.is_empty() {
            return Ans::Now(0);
        }
        let mut sigs = Vec::new();
        let n = if master {
            pty.type_in(src, &mut sigs)
        } else {
            if pty.masters == 0 {
                return Ans::Now(-e::EIO);
            }
            let mut n = 0;
            if !pty.stopped {
                for &b in src {
                    if pty.out.len() + 2 > OUTPUT_SIZE {
                        break;
                    }
                    pty.put_out(b);
                    n += 1;
                }
            }
            n
        };
        if n == 0 {
            return if nonblock {
                Ans::Now(-e::EAGAIN)
            } else {
                Ans::Wait(Block::Retry)
            };
        }
        pty.sources.extend(sources);
        let fg = pty.fg;
        for sig in sigs {
            self.signal_group(fg, sig);
        }
        Ans::Now(n as i64)
    }

    /// The bits poll reports for open file `o`.
    pub fn ready(&self, o: u64) -> u32 {
        let Some(f) = self.files.open.get(&o) else {
            return POLLNVAL;
        };
        match &f.node {
            Node::Tty | Node::Null | Node::File { .. } | Node::Dir(_) | Node::Home { .. } => {
                POLLIN | POLLOUT
            }
            // No events to read yet: every request waits for the card.
            Node::Gpu => POLLOUT,
            Node::PipeRead(id) => {
                let (held, writers, _) = self.files.pipe_state(*id);
                (if held > 0 { POLLIN } else { 0 }) | if writers == 0 { POLLHUP } else { 0 }
            }
            Node::PipeWrite(id) => {
                let (held, _, readers) = self.files.pipe_state(*id);
                if readers == 0 {
                    POLLERR | POLLOUT
                } else if held < crate::files::PIPE_SIZE {
                    POLLOUT
                } else {
                    0
                }
            }
            Node::Pair { rx, tx } => {
                let (held, writers, _) = self.files.pipe_state(*rx);
                let (out, _, readers) = self.files.pipe_state(*tx);
                let mut r = 0;
                if held > 0 || writers == 0 {
                    r |= POLLIN;
                }
                if writers == 0 {
                    r |= POLLHUP;
                }
                if readers == 0 {
                    r |= POLLERR | POLLOUT;
                } else if out < crate::files::PIPE_SIZE {
                    r |= POLLOUT;
                }
                r
            }
            Node::Socket(id) => self.sock_ready(*id),
            n @ (Node::EventFd(_) | Node::TimerFd(_) | Node::Epoll(_)) => self.event_ready(n),
            Node::PtyMaster(id) => {
                let pty = &self.files.ptys[id];
                let mut r = POLLOUT;
                if !pty.out.is_empty() {
                    r |= POLLIN;
                } else if pty.slaves == 0 && pty.opened {
                    r |= POLLHUP;
                }
                r
            }
            Node::PtySlave(id) => {
                let pty = &self.files.ptys[id];
                if pty.masters == 0 {
                    return POLLIN | POLLHUP;
                }
                let mut r = 0;
                if pty.readable() {
                    r |= POLLIN;
                }
                if !pty.stopped && pty.out.len() + 2 <= OUTPUT_SIZE {
                    r |= POLLOUT;
                }
                r
            }
        }
    }

    /// The bits poll reports for descriptor `fd` of process `p`.
    fn fd_ready(&self, p: usize, fd: u64) -> u32 {
        match self.ofd(p, fd) {
            Some(o) => self.ready(o),
            None => POLLNVAL,
        }
    }

    /// A time limit for a wait: `None` waits for ever, `Some(0)` does not
    /// wait, else the clock reading it ends at.
    pub fn limit(&self, ns: Option<u64>) -> Option<u64> {
        ns.map(|ns| {
            if ns == 0 {
                0
            } else {
                alaya_sys::clock() + self.ticks_for(ns).max(1)
            }
        })
    }

    /// A time limit from a `struct timespec` (0: none given).
    pub fn timespec(&self, p: usize, at: u64) -> Result<Option<u64>, i64> {
        if at == 0 {
            return Ok(None);
        }
        let (Some(s), Some(ns)) = (self.get_u64(p, at), self.get_u64(p, at + 8)) else {
            return Err(-e::EFAULT);
        };
        if (s as i64) < 0 || ns >= 1_000_000_000 {
            return Err(-e::EINVAL);
        }
        Ok(Some(s.saturating_mul(1_000_000_000).saturating_add(ns)))
    }

    /// poll and ppoll: `limit` in nanoseconds (`None`: for ever).
    pub fn poll(&mut self, p: usize, fds: u64, n: u64, limit: Option<u64>) -> Ans {
        if n > 1024 {
            return Ans::Now(-e::EINVAL);
        }
        let mut count = 0;
        for k in 0..n {
            let at = fds + 8 * k;
            let (Some(fd), Some(ev)) = (self.get_u32(p, at), self.get_u32(p, at + 4)) else {
                return Ans::Now(-e::EFAULT);
            };
            let events = ev & 0xffff;
            let fd = fd as i32;
            let got = if fd < 0 {
                0
            } else {
                self.fd_ready(p, fd as u64) & (events | POLLERR | POLLHUP | POLLNVAL)
            };
            if got != 0 {
                count += 1;
            }
            let word = events | (got << 16);
            self.put(p, at + 4, &word.to_le_bytes());
        }
        if count > 0 {
            return Ans::Now(count);
        }
        match self.limit(limit) {
            Some(0) => Ans::Now(0),
            Some(until) => Ans::Wait(Block::Until { until }),
            None => Ans::Wait(Block::Retry),
        }
    }

    pub fn poll_ms(&mut self, p: usize, fds: u64, n: u64, ms: i64) -> Ans {
        let limit = (ms >= 0).then(|| ms as u64 * 1_000_000);
        self.poll(p, fds, n, limit)
    }

    pub fn ppoll(&mut self, p: usize, fds: u64, n: u64, ts: u64) -> Ans {
        match self.timespec(p, ts) {
            Ok(limit) => self.poll(p, fds, n, limit),
            Err(x) => Ans::Now(x),
        }
    }

    /// select and pselect6: three descriptor sets (read, write,
    /// exceptions).
    pub fn select(&mut self, p: usize, n: u64, sets: [u64; 3], limit: Option<u64>) -> Ans {
        if n > 1024 {
            return Ans::Now(-e::EINVAL);
        }
        let words = n.div_ceil(64);
        let mut out = [[0u64; 16]; 3];
        let mut count = 0;
        for (s, &at) in sets.iter().enumerate() {
            if at == 0 {
                continue;
            }
            for w in 0..words {
                let Some(bits) = self.get_u64(p, at + 8 * w) else {
                    return Ans::Now(-e::EFAULT);
                };
                for b in 0..64 {
                    let fd = 64 * w + b;
                    if fd >= n || bits & (1 << b) == 0 {
                        continue;
                    }
                    let r = self.fd_ready(p, fd);
                    if r & POLLNVAL != 0 {
                        return Ans::Now(-e::EBADF);
                    }
                    let hit = match s {
                        0 => r & (POLLIN | POLLHUP | POLLERR) != 0,
                        1 => r & (POLLOUT | POLLERR) != 0,
                        _ => r & POLLPRI != 0,
                    };
                    if hit {
                        out[s][w as usize] |= 1 << b;
                        count += 1;
                    }
                }
            }
        }
        let limit = self.limit(limit);
        if count == 0 && limit != Some(0) {
            return Ans::Wait(match limit {
                Some(until) => Block::Until { until },
                None => Block::Retry,
            });
        }
        for (s, &at) in sets.iter().enumerate() {
            if at == 0 {
                continue;
            }
            for w in 0..words {
                self.put(p, at + 8 * w, &out[s][w as usize].to_le_bytes());
            }
        }
        Ans::Now(count)
    }

    pub fn select_tv(&mut self, p: usize, a: [u64; 6]) -> Ans {
        let limit = if a[4] == 0 {
            None
        } else {
            let (Some(s), Some(us)) = (self.get_u64(p, a[4]), self.get_u64(p, a[4] + 8)) else {
                return Ans::Now(-e::EFAULT);
            };
            if (s as i64) < 0 || (us as i64) < 0 {
                return Ans::Now(-e::EINVAL);
            }
            Some(
                s.saturating_mul(1_000_000_000)
                    .saturating_add(us.saturating_mul(1000)),
            )
        };
        self.select(p, a[0], [a[1], a[2], a[3]], limit)
    }

    pub fn pselect(&mut self, p: usize, a: [u64; 6]) -> Ans {
        match self.timespec(p, a[4]) {
            Ok(limit) => self.select(p, a[0], [a[1], a[2], a[3]], limit),
            Err(x) => Ans::Now(x),
        }
    }

    /// The answer of a request whose time limit ran out while it waited:
    /// select finds nothing, a terminal read takes what there is.
    pub fn timed_out(&mut self, t: usize, nr: u64, a: [u64; 6]) -> i64 {
        use crate::calls::Sys;
        let p = self.task(t).proc;
        match crate::calls::sys_of(nr) {
            Sys::Select | Sys::Pselect6 => {
                let words = a[0].min(1024).div_ceil(64);
                for at in [a[1], a[2], a[3]] {
                    if at != 0 {
                        for w in 0..words {
                            self.put(p, at + 8 * w, &0u64.to_le_bytes());
                        }
                    }
                }
                0
            }
            Sys::Read => {
                let Some(o) = self.ofd(p, a[0]) else {
                    return -e::EBADF;
                };
                let Node::PtySlave(id) = self.files.open[&o].node else {
                    return 0;
                };
                let Some(dst) = self.bytes(p, a[1], a[2].min(1 << 20)) else {
                    return -e::EFAULT;
                };
                match self.pty_read(p, id, false, true, dst, true) {
                    Ans::Now(r) if r != -e::EAGAIN => r,
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    // ---- Terminal requests (ioctl) ---------------------------------------

    pub fn ioctl(&mut self, p: usize, fd: u64, request: u64, arg: u64) -> i64 {
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        // Requests every descriptor knows.
        match request & 0xffff_ffff {
            req::FIOCLEX | req::FIONCLEX => {
                self.proc_mut(p).fds[fd as usize].as_mut().unwrap().cloexec =
                    request == req::FIOCLEX;
                return 0;
            }
            req::FIONBIO => {
                let Some(on) = self.get_u32(p, arg) else {
                    return -e::EFAULT;
                };
                self.files.open.get_mut(&o).unwrap().nonblock = on != 0;
                return 0;
            }
            _ => {}
        }
        // The render node (milestone 9, step 2).
        if matches!(self.files.open[&o].node, Node::Gpu) {
            return self.gpu_ioctl(p, o, request & 0xffff_ffff, arg);
        }
        let (id, master) = match self.files.open[&o].node {
            Node::PtyMaster(id) => (id, true),
            Node::PtySlave(id) => (id, false),
            Node::Socket(id) if request == req::FIONREAD => {
                let k = self.sock_waiting(id) as u32;
                return if self.put(p, arg, &k.to_le_bytes()) {
                    0
                } else {
                    -e::EFAULT
                };
            }
            Node::PipeRead(id) | Node::Pair { rx: id, .. } if request == req::FIONREAD => {
                let n = self.files.pipe_state(id).0 as u32;
                return if self.put(p, arg, &n.to_le_bytes()) {
                    0
                } else {
                    -e::EFAULT
                };
            }
            _ => return -e::ENOTTY,
        };
        let pr = self.proc(p);
        let (pid, sid, pgid, mine, has) = (
            pr.pid,
            pr.sid,
            pr.pgid,
            pr.ctty == Some(id),
            pr.ctty.is_some(),
        );
        let pty = self.files.ptys.get_mut(&id).unwrap();
        let put = |w: &World, b: &[u8]| if w.put(p, arg, b) { 0 } else { -e::EFAULT };
        match request & 0xffff_ffff {
            req::TCGETS => {
                let b = pty.t.bytes();
                put(self, &b)
            }
            req::TCSETS | req::TCSETSW | req::TCSETSF => {
                let Some(b) = self.bytes(p, arg, 36) else {
                    return -e::EFAULT;
                };
                let pty = self.files.ptys.get_mut(&id).unwrap();
                if request == req::TCSETSF {
                    pty.flush_input();
                }
                pty.set(Termios::from_bytes(b));
                0
            }
            req::TCSBRK | req::TCXONC => 0,
            req::TCFLSH => {
                match arg {
                    0 => pty.flush_input(),
                    1 => pty.out.clear(),
                    2 => {
                        pty.flush_input();
                        pty.out.clear();
                    }
                    _ => return -e::EINVAL,
                }
                0
            }
            req::TIOCGWINSZ => {
                let b = pty.size;
                put(self, &b)
            }
            req::TIOCSWINSZ => {
                let Some(b) = self.bytes(p, arg, 8) else {
                    return -e::EFAULT;
                };
                let pty = self.files.ptys.get_mut(&id).unwrap();
                if pty.size[..] != b[..] {
                    pty.size.copy_from_slice(b);
                    let fg = pty.fg;
                    self.signal_group(fg, SIGWINCH);
                }
                0
            }
            req::FIONREAD | req::TIOCOUTQ => {
                let n = if master == (request == req::FIONREAD) {
                    pty.out.len()
                } else {
                    pty.waiting()
                } as u32;
                put(self, &n.to_le_bytes())
            }
            req::TIOCGPTN if master => {
                let n = pty.index;
                put(self, &n.to_le_bytes())
            }
            req::TIOCSPTLCK if master => {
                let Some(v) = self.get_u32(p, arg) else {
                    return -e::EFAULT;
                };
                self.files.ptys.get_mut(&id).unwrap().locked = v != 0;
                0
            }
            req::TIOCSCTTY => {
                if mine && pty.sid == sid {
                    return 0;
                }
                if pid != sid || has || pty.sid != 0 {
                    return -e::EPERM;
                }
                pty.sid = sid;
                pty.fg = pgid;
                self.proc_mut(p).ctty = Some(id);
                0
            }
            req::TIOCNOTTY => {
                if !mine {
                    return -e::ENOTTY;
                }
                if pid == sid {
                    self.leave_terminal(p);
                } else {
                    self.proc_mut(p).ctty = None;
                }
                0
            }
            req::TIOCGPGRP | req::TIOCGSID => {
                if !master && !mine {
                    return -e::ENOTTY;
                }
                let v = if request == req::TIOCGPGRP {
                    pty.fg
                } else if pty.sid == 0 {
                    return -e::ENOTTY;
                } else {
                    pty.sid
                };
                put(self, &(v as u32).to_le_bytes())
            }
            req::TIOCSPGRP => {
                if !mine || pty.sid != sid {
                    return -e::ENOTTY;
                }
                let Some(g) = self.get_u32(p, arg) else {
                    return -e::EFAULT;
                };
                let g = u64::from(g);
                if (g as i32) < 0 {
                    return -e::EINVAL;
                }
                if !self.group(g).iter().any(|&q| self.proc(q).sid == sid) {
                    return -e::EPERM;
                }
                self.files.ptys.get_mut(&id).unwrap().fg = g;
                0
            }
            _ => -e::ENOTTY,
        }
    }
}
