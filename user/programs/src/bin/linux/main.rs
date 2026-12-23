// SPDX-License-Identifier: GPL-3.0-only
//! The Linux world (milestone 8b; decisions 66, 92, 163 to 169).
//!
//! A Linux program runs here unchanged. Its threads "speak Linux": the
//! kernel turns every system call they make into a message to this
//! program, which answers it as Linux would. The Linux program has no
//! capabilities at all, so it cannot reach anything of Alaya's except
//! through these answers.
//!
//! Step 2 adds processes: a Linux program can copy itself (fork), start
//! another program in its place (execve), wait for its children, run
//! threads, sleep, wait on futexes, talk through pipes and get signals.
//!
//! Each process gets its own address space, made from its own piece of
//! this program's memory (one revoke ends it and takes all of it back).
//! Every page it has is also mapped here, in a window kept for it, so its
//! memory can be read and written directly.
//!
//! An answer can wait: a request that has to wait (reading an empty
//! pipe, waiting for a child, a futex, a sleep) keeps its reply object,
//! and the world takes a fresh one for the next request.
//!
//! The flight recorder (decision 165): the last requests of each process
//! are kept, and when it crashes the Linux world says in plain words what
//! it was doing just before.

#![no_std]
#![no_main]

extern crate alloc;

mod calls;
mod events;
mod files;
mod gpu;
mod guard;
mod home;
mod install;
mod net;
mod requests;
mod rules;
mod signals;
#[allow(dead_code)]
#[path = "../../../../apps/src/store.rs"]
mod store;
mod sysfs;
mod trial;
mod tty;
mod window;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use alaya_programs::linux as lx;
use alaya_sys::abi::{FAULT_LABEL, LINUX_LABEL, StartInfo, linux, map, rights, start};
use alaya_sys::elf::Elf;
use alaya_sys::rt::{self, Mem};
use alaya_sys::{At, Error, Kind, Msg, MsgInfo, say};

use calls::{MACHINE, Sys};
use files::{Fd, Node};
use signals::Action;

alaya_sys::entry!(main);
alaya_sys::heap!();

/// Linux threads at once: one scheduling context each.
const TASKS: usize = lx::SCS as usize;
/// Linux processes at once (each has its own window here).
const PROCS: usize = 8;
/// Linux addresses are below this (512 GiB).
const LIMIT: u64 = 0x80_0000_0000;
/// Where each process's memory is seen here: process slot `i` at
/// `WINDOW + i * LIMIT`.
const WINDOW: u64 = 0x3000_0000_0000;
const STACK_TOP: u64 = 0x7f_ff00_0000;
const STACK_PAGES: u64 = 32;
/// How far a stack may grow (as on Linux, 8 MiB).
const STACK_MAX: u64 = 8 << 20;
/// Where a movable Linux program is placed (2 MiB aligned, as programs
/// built for 64 KiB pages need too).
const PROGRAM_BASE: u64 = 0x55_5540_0000;
/// Where the program that loads shared libraries is placed.
const LOADER_BASE: u64 = 0x7f_8000_0000;
/// Where anonymous memory goes, upwards.
const MMAP_BASE: u64 = 0x10_0000_0000;
/// Each process's own memory: 2 MiB, as a power of two.
const PROC_BITS: u8 = 21;
/// Requests the flight recorder keeps.
const RECORD: usize = 64;
/// The first process number.
const FIRST_PID: u64 = 100;

const PAGE: u64 = 4096;
/// Page flags of memory a program may not touch at all (PROT_NONE).
/// A program to start: one of the world's own, or the first part of a
/// file in Linux home (its store file and whole length), read further a
/// piece at a time.
#[derive(Clone, Copy)]
pub struct Image<'a> {
    pub bytes: &'a [u8],
    pub home: Option<u64>,
    pub len: usize,
}

impl<'a> Image<'a> {
    pub fn elf(&self) -> Option<Elf<'a>> {
        Elf::parse_movable_head(self.bytes, self.len)
    }
}

pub const NO_ACCESS: u64 = u64::MAX;

/// Page tables added at a time when a space runs out (256 of them).
const TABLE_POOL_BITS: u8 = 20;

/// Linux error numbers.
#[allow(dead_code)]
pub mod e {
    pub const EPERM: i64 = 1;
    pub const ENOENT: i64 = 2;
    pub const E2BIG: i64 = 7;
    pub const ESRCH: i64 = 3;
    pub const EINTR: i64 = 4;
    pub const EIO: i64 = 5;
    pub const EBADF: i64 = 9;
    pub const ENOEXEC: i64 = 8;
    pub const ECHILD: i64 = 10;
    pub const EAGAIN: i64 = 11;
    pub const ENOMEM: i64 = 12;
    pub const EACCES: i64 = 13;
    pub const EFAULT: i64 = 14;
    pub const ENODEV: i64 = 19;
    pub const EINVAL: i64 = 22;
    pub const EMFILE: i64 = 24;
    pub const EEXIST: i64 = 17;
    pub const EXDEV: i64 = 18;
    pub const ENXIO: i64 = 6;
    pub const ENOTDIR: i64 = 20;
    pub const EISDIR: i64 = 21;
    pub const ENOTTY: i64 = 25;
    pub const ENOSPC: i64 = 28;
    pub const ESPIPE: i64 = 29;
    pub const EROFS: i64 = 30;
    pub const EPIPE: i64 = 32;
    pub const ERANGE: i64 = 34;
    pub const ENAMETOOLONG: i64 = 36;
    pub const ENOSYS: i64 = 38;
    pub const ENOTEMPTY: i64 = 39;
    pub const EFBIG: i64 = 27;
    pub const ETIMEDOUT: i64 = 110;
}

/// One request, as the flight recorder keeps it.
#[derive(Clone, Copy)]
struct Seen {
    sys: Sys,
    args: [u64; 3],
    result: i64,
}

impl Seen {
    /// What it did, in plain words.
    fn words(&self, out: &mut String) {
        let [a, _, c] = self.args;
        let _ = match self.sys {
            Sys::Write if self.result >= 0 && (a == 1 || a == 2) => {
                write!(out, "wrote {} bytes to the screen", self.result)
            }
            Sys::Write | Sys::Writev => write!(out, "wrote to descriptor {a}"),
            Sys::Read | Sys::Readv => write!(out, "read from descriptor {a}"),
            Sys::Open | Sys::Openat => write!(out, "opened a file"),
            Sys::Close => write!(out, "closed descriptor {a}"),
            Sys::Mmap if self.result >= 0 => match self.args[1].div_ceil(PAGE) {
                1 => write!(out, "asked for a page of memory"),
                n => write!(out, "asked for {n} pages of memory"),
            },
            Sys::Mmap => write!(out, "asked for memory and was refused"),
            Sys::Munmap => write!(out, "gave memory back"),
            Sys::Brk => write!(out, "moved its memory break"),
            Sys::Getpid | Sys::Gettid | Sys::Getppid => write!(out, "asked who it is"),
            Sys::Getuid => write!(out, "asked which user it runs as"),
            Sys::Uname => write!(out, "asked which system this is"),
            Sys::ClockGettime => write!(out, "read the clock"),
            Sys::ArchPrctl | Sys::SetTidAddress => write!(out, "set up its threads"),
            Sys::Fork | Sys::Vfork => write!(out, "made a copy of itself"),
            Sys::Clone => write!(out, "started a thread or a copy of itself"),
            Sys::Execve => write!(out, "tried to start another program"),
            Sys::Wait4 => write!(out, "waited for a child"),
            Sys::Pipe | Sys::Pipe2 => write!(out, "made a pipe"),
            Sys::Kill | Sys::Tkill | Sys::Tgkill => write!(out, "sent a signal"),
            Sys::Futex => write!(out, "waited on or woke a futex"),
            Sys::Nanosleep | Sys::ClockNanosleep => write!(out, "slept"),
            Sys::Unknown(n) => write!(
                out,
                "asked for something the Linux world does not know yet (call {n})"
            ),
            _ => write!(out, "made a {:?} request ({c:#x})", self.sys),
        };
    }
}

/// One page of a process: its handle here, its handle there, its flags.
#[derive(Clone, Copy)]
struct Page {
    here: u64,
    there: u64,
    flags: u64,
}

/// A Linux process.
pub struct Proc {
    pid: u64,
    ppid: u64,
    job: usize,
    /// Its process group and session (job control, milestone 8b, step 3a).
    pgid: u64,
    sid: u64,
    /// Its controlling terminal (a terminal pair), if any.
    ctty: Option<u64>,
    /// Its short name (what `ps` shows).
    name: String,
    /// The program file it runs.
    exe: String,
    argv: Vec<String>,
    ut: u64,
    /// More pieces it grew into (big programs: bash, git).
    more: Vec<u64>,
    space: u64,
    pages: BTreeMap<u64, Page>,
    /// Memory it asked for that gets its pages when first touched
    /// (milestone 8b, step 5a): start → (end, flags, or [`NO_ACCESS`]).
    lazy: BTreeMap<u64, (u64, u64)>,
    /// Lazy memory that holds a Linux home file's bytes once touched
    /// (step 5c: a very big program, a mapped file): start → (end, the
    /// store file, where `start` is in it).
    backed: BTreeMap<u64, (u64, u64, u64)>,
    brk_start: u64,
    brk: u64,
    /// Where the next search for free addresses starts (`mmap`).
    mmap_next: u64,
    /// Addresses its `mmap` requests hold: start → end (step 5k). Freed
    /// by `munmap`, used again, and a free address a program names is
    /// given, as on Linux.
    areas: BTreeMap<u64, u64>,
    fds: Vec<Option<Fd>>,
    cwd: String,
    /// Its file mode mask (umask).
    umask: u64,
    actions: [Action; 64],
    /// Signals sent to the whole process, not delivered yet.
    pending: u64,
    /// Thread objects made from its memory and free again.
    spare: Vec<u64>,
    /// Ended (a zombie until its parent waits): its wait status.
    status: Option<u64>,
    requests: u64,
    unknown: u64,
    record: [Option<Seen>; RECORD],
    /// What it read: files, and what came through pipes (decision 169).
    sources: BTreeSet<String>,
}

impl Proc {
    fn note(&mut self, s: Seen) {
        self.record[(self.requests as usize) % RECORD] = Some(s);
        self.requests += 1;
        if let Sys::Unknown(n) = s.sys {
            // Each request it is the first to make that the world does
            // not know, by number, for whoever makes it work next.
            if self.unknown < 16 {
                say!(
                    "{} made request {n}, which the world does not know (ENOSYS)",
                    self.name
                );
            }
            self.unknown += 1;
        }
    }

    /// The last `n` requests, oldest first.
    fn last(&self, n: usize) -> Vec<Seen> {
        let have = (self.requests as usize).min(RECORD).min(n);
        (0..have)
            .rev()
            .filter_map(|k| self.record[(self.requests as usize - 1 - k) % RECORD])
            .collect()
    }

    fn alive(&self) -> bool {
        self.status.is_none()
    }
}

/// Why a request waits.
#[derive(Clone, Copy, Debug)]
pub enum Block {
    /// Ask again whenever something changed (pipes, children).
    Retry,
    /// A futex wait, until woken or the clock reaches `until` (0: never).
    Futex { addr: u64, until: u64 },
    /// A sleep until the clock reaches `until`.
    Sleep { until: u64 },
    /// As [`Block::Retry`], but only until the clock reaches `until`
    /// (poll, select and terminal reads with a time limit).
    Until { until: u64 },
}

/// A request that waits for its answer.
pub struct Wait {
    rep: u64,
    nr: u64,
    args: [u64; 6],
    block: Block,
}

/// A Linux thread.
pub struct Task {
    tid: u64,
    proc: usize,
    thread: u64,
    /// Where its registers are kept while a signal handler runs (0: not
    /// made yet).
    snap: u64,
    waiting: Option<Wait>,
    mask: u64,
    /// Signals sent to this thread only.
    pending: u64,
    /// In a signal handler: the mask to go back to.
    saved_mask: Option<u64>,
    clear_tid: u64,
    /// The page (plus one) whose fault was last answered "try again"
    /// because another thread had just been given it.
    retried: u64,
}

/// How a request is answered.
pub enum Ans {
    Now(i64),
    Wait(Block),
    /// The asking thread is gone (it exited, its process ended, or it
    /// became another program).
    Gone,
}

/// A run Alaya asked for: a Linux program and everything it starts.
struct Job {
    name: String,
    /// The reply object of whoever asked, answered when it ends (none
    /// for a terminal app's session, which reads how it ended).
    asker: Option<u64>,
    root: u64,
    line: Vec<u8>,
    out_bytes: u64,
    out_hash: u64,
    requests: u64,
    unknown: u64,
    /// Processes still running when the first one ended, ended with it.
    leftovers: u64,
    code: Option<u64>,
    sources: u64,
    /// A trial with a fake internet ("what this app sends", decision 184).
    trial: bool,
    /// Places an approved program may reach (decision 173): only for a
    /// program Alaya downloads.
    guard: Option<guard::Guard>,
}

pub struct World {
    mem: Mem,
    free: Vec<u64>,
    ep: u64,
    scs: [u64; TASKS],
    /// Each task's fault endpoint (badge: task index + 1).
    faults: [u64; TASKS],
    tasks: [Option<Task>; TASKS],
    procs: [Option<Proc>; PROCS],
    jobs: Vec<Option<Job>>,
    files: files::Files,
    /// The terminal app's sessions (milestone 8b, step 3b).
    windows: window::Windows,
    /// Linux home, if the world may reach the person's documents.
    home: Option<home::Home>,
    /// Its channel to Alaya's network (milestone 8b, step 4b).
    net: Option<net::Net>,
    /// Its way to the screen card's 3D part (milestone 9, step 2).
    gpu: Option<gpu::Gpu>,
    /// The time of day the network gave: (ms since 1970, at ms since
    /// boot, asked at ms since boot).
    realtime: Option<(u64, u64, u64)>,
    /// The fake internet of trials (decision 184).
    fake: core::cell::RefCell<trial::Fake>,
    /// Free reply objects.
    pool: Vec<u64>,
    /// Memory pieces of ended processes, empty and ready again.
    pieces: Vec<u64>,
    next_pid: u64,
    priority: u64,
    clock_hz: u64,
    seed: u64,
    /// The world's notification (its clock ticks there).
    ntfn: u64,
    /// Programs Alaya downloaded, by source (step 5d).
    installed: [Option<String>; install::SOURCES.len()],
    /// The desktop (the Linux world is an app): it shows a downloaded
    /// program's rules (step 5f).
    desktop: u64,
    /// Rules tickets given so far.
    tickets: u64,
    /// A side copy's program ended: Linux home is read again once the
    /// person kept or threw away its work (clock ticks to the next look).
    job_watch: Option<u32>,
}

fn at(index: u64) -> At {
    At {
        table: start::TABLE,
        index,
    }
}

/// FNV-1a over what a program printed (init compares it).
pub fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

/// Wait statuses as Linux encodes them.
fn exited(code: u64) -> u64 {
    (code & 0xff) << 8
}
pub fn killed(sig: u64) -> u64 {
    sig & 0x7f
}

impl World {
    fn slot(&mut self) -> Result<u64, Error> {
        match self.free.pop() {
            Some(s) => Ok(s),
            None => self.mem.slot(),
        }
    }

    fn new_rep(&mut self) -> u64 {
        match self.pool.pop() {
            Some(r) => r,
            None => self.mem.make(Kind::Reply, 0).expect("a reply object"),
        }
    }

    fn window(p: usize) -> u64 {
        WINDOW + p as u64 * LIMIT
    }

    pub fn proc(&self, p: usize) -> &Proc {
        self.procs[p].as_ref().unwrap()
    }

    pub fn proc_mut(&mut self, p: usize) -> &mut Proc {
        self.procs[p].as_mut().unwrap()
    }

    pub fn task(&self, t: usize) -> &Task {
        self.tasks[t].as_ref().unwrap()
    }

    pub fn task_mut(&mut self, t: usize) -> &mut Task {
        self.tasks[t].as_mut().unwrap()
    }

    /// The process slot of a living process `pid`.
    fn find_pid(&self, pid: u64) -> Option<usize> {
        (0..PROCS).find(|&p| self.procs[p].as_ref().is_some_and(|x| x.pid == pid))
    }

    /// The tasks of process `p`.
    fn tasks_of(&self, p: usize) -> Vec<usize> {
        (0..TASKS)
            .filter(|&t| self.tasks[t].as_ref().is_some_and(|x| x.proc == p))
            .collect()
    }

    fn free_task(&self) -> Option<usize> {
        (0..TASKS).find(|&t| self.tasks[t].is_none())
    }

    fn free_proc(&self) -> Option<usize> {
        (0..PROCS).find(|&p| self.procs[p].is_none())
    }

    // ---- Memory --------------------------------------------------------

    /// A fresh zeroed page at Linux address `addr` of process `p`.
    fn map_page(&mut self, p: usize, addr: u64, flags: u64) -> Result<(), Error> {
        let pr = self.proc(p);
        if pr.pages.contains_key(&addr) {
            return Ok(());
        }
        if !(PAGE..LIMIT).contains(&addr) {
            return Err(Error::InvalidArgument);
        }
        let space = pr.space;
        let here = self.slot()?;
        if let Err(e) = self.proc_retype(p, Kind::Page, 12, here) {
            self.free.push(here);
            return Err(e);
        }
        self.map_growing(None, here, start::SPACE, Self::window(p) + addr, map::WRITE)?;
        let there = self.slot()?;
        alaya_sys::copy(at(there), at(here), rights::ALL)?;
        if flags != NO_ACCESS {
            self.map_growing(Some(p), there, space, addr, flags)?;
        }
        self.proc_mut(p)
            .pages
            .insert(addr, Page { here, there, flags });
        Ok(())
    }

    /// A page of zeros at `addr` in process `p`, with `flags`: the page
    /// already there is cleared and reused (a loader of shared libraries
    /// maps over its own reservations; memory once given is not given
    /// twice), else a new one.
    fn fresh_page(&mut self, p: usize, addr: u64, flags: u64) -> Result<(), Error> {
        if self.proc(p).pages.contains_key(&addr) {
            if let Some(b) = self.bytes(p, addr, PAGE) {
                b.fill(0);
            }
            return self.protect_page(p, addr, flags);
        }
        self.map_page(p, addr, flags)
    }

    /// Change what process `p` may do with its page at `addr`, if it has
    /// one there (mprotect). The page keeps its contents.
    fn protect_page(&mut self, p: usize, addr: u64, flags: u64) -> Result<(), Error> {
        let space = self.proc(p).space;
        let Some(pg) = self.proc_mut(p).pages.get_mut(&addr) else {
            return Ok(());
        };
        if pg.flags == flags {
            return Ok(());
        }
        let was = core::mem::replace(&mut pg.flags, flags);
        let there = pg.there;
        if was != NO_ACCESS {
            alaya_sys::page_unmap(there)?;
        }
        if flags == NO_ACCESS {
            return Ok(());
        }
        self.map_growing(Some(p), there, space, addr, flags)
    }

    /// Map `page` into `space` (process `p`'s, or the world's own for
    /// None); when the space has no page tables left, it gets 256 more
    /// (1 MiB, from the process's memory or the world's) and the page is
    /// mapped again. Big programs spread over gigabytes (step 5e).
    fn map_growing(
        &mut self,
        p: Option<usize>,
        page: u64,
        space: u64,
        addr: u64,
        flags: u64,
    ) -> Result<(), Error> {
        match alaya_sys::page_map(page, space, addr, flags) {
            Err(Error::NoMemory) => {}
            r => return r,
        }
        let pool = self.slot()?;
        let made = match p {
            Some(p) => self.proc_retype(p, Kind::Untyped, TABLE_POOL_BITS, pool),
            None => alaya_sys::retype(self.mem.ut, Kind::Untyped, TABLE_POOL_BITS, 1, at(pool)),
        };
        if let Err(e) = made.and_then(|_| alaya_sys::space_assign(space, pool)) {
            self.free.push(pool);
            return Err(e);
        }
        self.free.push(pool);
        alaya_sys::page_map(page, space, addr, flags)
    }

    /// Free memory the world has left for its programs, in KiB.
    pub fn free_kib(&self) -> u64 {
        alaya_sys::inspect(at(self.mem.ut)).map_or(0, |i| i.badge_or_free >> 10)
    }

    /// The flags of the lazy memory of process `p` at `addr`, if any.
    pub fn lazy_flags(&self, p: usize, addr: u64) -> Option<u64> {
        let (_, &(end, f)) = self.proc(p).lazy.range(..=addr).next_back()?;
        (addr < end).then_some(f)
    }

    /// Give the page at `addr` of process `p` now, if it is lazy memory
    /// the process may touch and has no page yet. False if not possible.
    pub fn touch(&mut self, p: usize, addr: u64) -> bool {
        let page = addr & !(PAGE - 1);
        if self.proc(p).pages.contains_key(&page) {
            return true;
        }
        match self.lazy_flags(p, page) {
            Some(f) if f != NO_ACCESS => {
                // A page with bytes of a file is filled before the
                // program can see it (step 5h): mapped at once, another
                // of its threads read zeros there while this one waited
                // for the file (Claude Code's engine crashed on such a
                // pointer).
                let backed = self
                    .proc(p)
                    .backed
                    .range(..page + PAGE)
                    .next_back()
                    .is_some_and(|(_, (end, _, _))| *end > page);
                let first = if backed { NO_ACCESS } else { f };
                if let Err(e) = self.map_page(p, page, first) {
                    say!(
                        "{}: no page at {page:#x} on first touch: {e:?} (the world has {} KiB free)",
                        self.proc(p).name,
                        self.free_kib()
                    );
                    return false;
                }
                if backed {
                    self.fill_backed(p, page);
                    if let Err(e) = self.protect_page(p, page, f) {
                        say!("{}: page at {page:#x} not opened: {e:?}", self.proc(p).name);
                        return false;
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// The parts of the fresh page at `page` of process `p` that hold a
    /// Linux home file's bytes, read in.
    pub fn fill_backed(&mut self, p: usize, page: u64) {
        let parts: Vec<(u64, u64, u64, u64)> = self
            .proc(p)
            .backed
            .range(..page + PAGE)
            .rev()
            .take_while(|(_, (end, _, _))| *end > page)
            .map(|(&s, &(e, f, o))| (s, e, f, o))
            .collect();
        for (s, e, f, o) in parts {
            let (from, to) = (s.max(page), e.min(page + PAGE));
            if let (Some(dst), Some(h)) = (self.bytes(p, from, to - from), self.home.as_ref())
                && let Err(x) = h.read_at(f, o + (from - s), dst)
            {
                say!("no bytes for the page at {page:#x} from Linux home: {x}");
            }
        }
    }

    /// Memory of process `p` in `start..end` holds nothing of a file any
    /// more, or (with `from`) holds file `from.0` from `from.1` on.
    pub fn set_backed(&mut self, p: usize, start: u64, end: u64, from: Option<(u64, u64)>) {
        let backed = &mut self.proc_mut(p).backed;
        let first = backed
            .range(..start)
            .next_back()
            .map(|(&s, _)| s)
            .unwrap_or(start);
        let keys: Vec<u64> = backed.range(first..end).map(|(&s, _)| s).collect();
        for k in keys {
            let (e, f, o) = backed[&k];
            if e <= start {
                continue;
            }
            backed.remove(&k);
            if k < start {
                backed.insert(k, (start, f, o));
            }
            if e > end {
                backed.insert(end, (e, f, o + (end - k)));
            }
        }
        if let Some((f, o)) = from
            && start < end
        {
            backed.insert(start, (end, f, o));
        }
    }

    /// Give every page of `addr..addr + len` of process `p` that is lazy
    /// memory (at most 64 MiB at once), so the world can read or write it
    /// for the process.
    pub fn touch_range(&mut self, p: usize, addr: u64, len: u64) {
        let end = addr.saturating_add(len.min(64 << 20)).min(LIMIT);
        let mut page = addr & !(PAGE - 1);
        while page < end {
            self.touch(p, page);
            page += PAGE;
        }
    }

    /// Change the lazy memory of process `p` in `start..end`: each part
    /// already there gets `f(its flags)` (None: no longer lazy), and with
    /// `fill`, the whole range becomes lazy memory with those flags.
    pub fn set_lazy(
        &mut self,
        p: usize,
        start: u64,
        end: u64,
        change: impl Fn(u64) -> Option<u64>,
        fill: Option<u64>,
    ) {
        let lazy = &mut self.proc_mut(p).lazy;
        let mut parts: Vec<(u64, u64, u64)> = Vec::new();
        let first = lazy
            .range(..start)
            .next_back()
            .map(|(&s, _)| s)
            .unwrap_or(start);
        let keys: Vec<u64> = lazy.range(first..end).map(|(&s, _)| s).collect();
        for k in keys {
            let (e, f) = lazy[&k];
            if e <= start {
                continue;
            }
            lazy.remove(&k);
            if k < start {
                parts.push((k, start, f));
            }
            if e > end {
                parts.push((end, e, f));
            }
            if fill.is_none()
                && let Some(g) = change(f)
            {
                parts.push((k.max(start), e.min(end), g));
            }
        }
        if let Some(g) = fill {
            parts.push((start, end, g));
        }
        for (a, b, f) in parts {
            if a < b {
                lazy.insert(a, (b, f));
            }
        }
        // Fresh memory holds nothing of a file.
        if fill.is_some() {
            self.set_backed(p, start, end, None);
        }
    }

    fn unmap_page(&mut self, p: usize, addr: u64) {
        let Some(pg) = self.proc_mut(p).pages.remove(&addr) else {
            return;
        };
        for h in [pg.there, pg.here] {
            let _ = alaya_sys::page_unmap(h);
            let _ = alaya_sys::delete(at(h));
            self.free.push(h);
        }
    }

    /// Process `p`'s memory from `addr`, `len` bytes, if all of it is
    /// mapped.
    pub fn bytes(&self, p: usize, addr: u64, len: u64) -> Option<&'static mut [u8]> {
        let pr = self.procs[p].as_ref()?;
        let end = addr.checked_add(len)?;
        if end > LIMIT {
            return None;
        }
        let mut page = addr & !(PAGE - 1);
        while page < end {
            pr.pages.get(&page)?;
            page += PAGE;
        }
        // SAFETY: every page of the range is mapped writable in this
        // program's window for process `p`, and nothing else uses it.
        Some(unsafe {
            core::slice::from_raw_parts_mut((Self::window(p) + addr) as *mut u8, len as usize)
        })
    }

    pub fn put(&self, p: usize, addr: u64, data: &[u8]) -> bool {
        match self.bytes(p, addr, data.len() as u64) {
            Some(b) => {
                b.copy_from_slice(data);
                true
            }
            None => false,
        }
    }

    pub fn get_u64(&self, p: usize, addr: u64) -> Option<u64> {
        let b = self.bytes(p, addr, 8)?;
        Some(u64::from_le_bytes((&*b).try_into().unwrap()))
    }

    pub fn get_u32(&self, p: usize, addr: u64) -> Option<u32> {
        let b = self.bytes(p, addr, 4)?;
        Some(u32::from_le_bytes((&*b).try_into().unwrap()))
    }

    /// A text the program points at (at most 4 KiB).
    pub fn cstr(&self, p: usize, addr: u64) -> Option<String> {
        let mut s = Vec::new();
        let mut a = addr;
        loop {
            let b = self.bytes(p, a, 1)?[0];
            if b == 0 {
                break;
            }
            s.push(b);
            if s.len() > 4096 {
                return None;
            }
            a += 1;
        }
        String::from_utf8(s).ok()
    }

    /// A list of texts for a new program (execve's argv and envp):
    /// pointers ending with a null. As on Linux, one text may be up to
    /// 128 KiB (a whole script for `bash -c`) and all of them together
    /// up to 2 MiB; more is E2BIG. Lazy pages they sit on are given
    /// first, also in a copied process (step 5k).
    fn texts(&mut self, p: usize, addr: u64, total: &mut usize) -> Result<Vec<String>, i64> {
        const ONE: usize = 128 << 10;
        const ALL: usize = 2 << 20;
        let mut v = Vec::new();
        if addr == 0 {
            return Ok(v);
        }
        for k in 0..(ALL as u64 / 8) {
            let at = addr + 8 * k;
            self.touch(p, at);
            let ptr = self.get_u64(p, at).ok_or(-e::EFAULT)?;
            if ptr == 0 {
                return Ok(v);
            }
            let mut s = Vec::new();
            let mut a = ptr;
            loop {
                if a == ptr || a.is_multiple_of(PAGE) {
                    self.touch(p, a);
                }
                let b = self.bytes(p, a, 1).ok_or(-e::EFAULT)?[0];
                if b == 0 {
                    break;
                }
                s.push(b);
                if s.len() >= ONE {
                    return Err(-e::E2BIG);
                }
                a += 1;
            }
            // Each text costs its bytes, its end and its pointer.
            *total += s.len() + 1 + 8;
            if *total > ALL {
                return Err(-e::E2BIG);
            }
            v.push(String::from_utf8_lossy(&s).into_owned());
        }
        Err(-e::E2BIG)
    }

    /// Fresh memory for process `p`: its own piece, an address space and
    /// page-table pool. Returns (piece, space).
    fn new_memory(&mut self) -> Result<(u64, u64), Error> {
        let ut = self.new_piece()?;
        let space = self.slot()?;
        alaya_sys::retype(ut, Kind::AddressSpace, 13, 1, at(space))?;
        // Page tables: 64 of them (256 KiB), for programs that spread
        // their memory over gigabytes (milestone 8b, step 5a). A pool
        // that grows comes with the biggest programs.
        let pool = self.slot()?;
        alaya_sys::retype(ut, Kind::Untyped, 18, 1, at(pool))?;
        alaya_sys::space_assign(space, pool)?;
        self.free.push(pool);
        Ok((ut, space))
    }

    /// Make an object of `kind` from process `p`'s memory into slot
    /// `dst`. A process that used up its pieces grows by one more (2 MiB
    /// each), while the world has memory left.
    pub fn proc_retype(&mut self, p: usize, kind: Kind, bits: u8, dst: u64) -> Result<(), Error> {
        let pr = self.proc(p);
        let mut have: Vec<u64> = Vec::with_capacity(1 + pr.more.len());
        have.push(pr.ut);
        have.extend(pr.more.iter().rev());
        for ut in have {
            match alaya_sys::retype(ut, kind, bits, 1, at(dst)) {
                Err(Error::NoMemory) => continue,
                r => return r,
            }
        }
        let piece = self.new_piece()?;
        self.proc_mut(p).more.push(piece);
        alaya_sys::retype(piece, kind, bits, 1, at(dst))
    }

    /// A piece of memory for a process: one an ended process gave back,
    /// else a new one.
    fn new_piece(&mut self) -> Result<u64, Error> {
        if let Some(u) = self.pieces.pop() {
            return Ok(u);
        }
        let u = self.slot()?;
        if let Err(e) = alaya_sys::retype(self.mem.ut, Kind::Untyped, PROC_BITS, 1, at(u)) {
            self.free.push(u);
            return Err(e);
        }
        Ok(u)
    }

    /// A stopped thread made from process `p`'s memory, set up to run in
    /// its space as task `t`.
    fn new_thread(&mut self, p: usize, t: usize) -> Result<u64, Error> {
        let th = match self.proc_mut(p).spare.pop() {
            Some(th) => th,
            None => {
                let th = self.slot()?;
                if let Err(e) = self.proc_retype(p, Kind::Thread, 12, th) {
                    self.free.push(th);
                    return Err(e);
                }
                th
            }
        };
        alaya_sys::thread_configure(th, 0, self.proc(p).space, self.faults[t])?;
        alaya_sys::thread_priority(th, self.priority, self.priority)?;
        Ok(th)
    }

    /// Take back everything process `p`'s memory held: one revoke.
    fn drop_memory(&mut self, p: usize) {
        self.gpu_unmapped(p, 0, LIMIT);
        let pr = self.proc_mut(p);
        let ut = core::mem::take(&mut pr.ut);
        if ut == 0 {
            return;
        }
        let pages = core::mem::take(&mut pr.pages);
        pr.lazy.clear();
        pr.backed.clear();
        let spare = core::mem::take(&mut pr.spare);
        let space = pr.space;
        // The piece itself stays, empty again, for the next process: only
        // a revoke of a piece resets it, and memory once carved from the
        // world's own would never come back.
        let more = core::mem::take(&mut pr.more);
        for u in core::iter::once(ut).chain(more) {
            let _ = alaya_sys::revoke(at(u));
            self.pieces.push(u);
        }
        self.free.push(space);
        for pg in pages.values() {
            self.free.push(pg.here);
            self.free.push(pg.there);
        }
        self.free.extend(spare);
    }

    /// Place the segments of `elf` in process `p`'s memory, moved by
    /// `bias`. Returns the end of its highest segment and where its
    /// program headers are (0 if no segment holds them).
    /// Place program `elf` at `bias` in process `p`'s memory. A program
    /// in Linux home (`home`: its store file) gets its pages when they
    /// are first touched, read from the file then (step 5c): a very big
    /// program need not fit in memory at once.
    fn place(
        &mut self,
        p: usize,
        elf: &Elf,
        bias: u64,
        home: Option<u64>,
    ) -> Result<(u64, u64), Error> {
        // Each page once, with what all its segments need.
        let mut flags: BTreeMap<u64, u64> = BTreeMap::new();
        let mut top = 0;
        for s in elf.segments() {
            let mut f = 0;
            if s.write {
                f |= map::WRITE;
            }
            if s.execute {
                f |= map::EXECUTE;
            }
            let from = s.vaddr.checked_add(bias).ok_or(Error::InvalidArgument)?;
            let end = from.checked_add(s.mem_size).ok_or(Error::InvalidArgument)?;
            if end > LIMIT {
                return Err(Error::InvalidArgument);
            }
            let mut page = from & !(PAGE - 1);
            while page < end {
                *flags.entry(page).or_insert(0) |= f;
                page += PAGE;
            }
            top = top.max(end);
        }
        let mut phdr = 0;
        let (phoff, _, _) = elf.headers();
        for s in elf.segments() {
            if phoff >= s.offset && phoff < s.offset + s.file_size {
                phdr = s.vaddr + bias + (phoff - s.offset) as u64;
            }
        }
        if let Some(id) = home {
            // Runs of pages with the same flags, each lazy memory.
            let mut run: Option<(u64, u64, u64)> = None;
            for (&page, &f) in &flags {
                match run {
                    Some((a, b, g)) if b == page && g == f => run = Some((a, page + PAGE, g)),
                    _ => {
                        if let Some((a, b, g)) = run {
                            self.set_lazy(p, a, b, |_| None, Some(g));
                        }
                        run = Some((page, page + PAGE, f));
                    }
                }
            }
            if let Some((a, b, g)) = run {
                self.set_lazy(p, a, b, |_| None, Some(g));
            }
            for s in elf.segments() {
                let from = s.vaddr + bias;
                self.set_backed(
                    p,
                    from,
                    from + s.file_size as u64,
                    Some((id, s.offset as u64)),
                );
            }
            return Ok((top, phdr));
        }
        for (&page, &f) in &flags {
            self.map_page(p, page, f)?;
        }
        for s in elf.segments() {
            let b = self
                .bytes(p, s.vaddr + bias, s.file_size as u64)
                .ok_or(Error::NoMemory)?;
            b.copy_from_slice(&elf.bytes[s.offset..s.offset + s.file_size]);
        }
        Ok((top, phdr))
    }

    /// Load the ELF program `image` into process `p`'s (fresh) memory
    /// with its stack; returns (where it starts, stack pointer).
    ///
    /// A movable program (most programs today) is placed at
    /// [`PROGRAM_BASE`]. A program that shares its libraries names the
    /// program that loads them (its interpreter, from `/lib`), which is
    /// placed at [`LOADER_BASE`] and started first: it finds the
    /// program in memory through the auxiliary vector, loads the
    /// libraries and then jumps to the program (milestone 8b, step 2c).
    fn load(
        &mut self,
        p: usize,
        image: Image,
        argv: &[String],
        env: &[String],
    ) -> Result<(u64, u64), Error> {
        let elf = image.elf().ok_or(Error::InvalidArgument)?;
        let bias = if elf.movable { PROGRAM_BASE } else { 0 };
        let (top, phdr) = self.place(p, &elf, bias, image.home)?;
        let (_, phent, phnum) = elf.headers();
        let mut start = elf.entry + bias;
        let mut loader = 0;
        let mut loader_top = 0;
        if let Some(path) = elf.interpreter() {
            let ld = files::library(path).ok_or(Error::InvalidArgument)?;
            let le = Elf::parse_movable(ld).ok_or(Error::InvalidArgument)?;
            if !le.movable || le.interpreter().is_some() {
                return Err(Error::InvalidArgument);
            }
            loader_top = self.place(p, &le, LOADER_BASE, None)?.0;
            loader = LOADER_BASE;
            start = le.entry + LOADER_BASE;
        }
        let brk = top.next_multiple_of(PAGE);
        {
            let pr = self.proc_mut(p);
            pr.brk_start = brk;
            pr.brk = brk;
            pr.mmap_next = MMAP_BASE;
            pr.areas.clear();
            // Where the program and its loader sit is not free for `mmap`.
            if elf.movable {
                pr.areas.insert(bias, brk);
            }
            if loader != 0 {
                pr.areas
                    .insert(LOADER_BASE, loader_top.next_multiple_of(PAGE));
            }
        }

        // Its stack: strings at the top, then the vectors Linux programs
        // expect (argument count, arguments, environment, auxiliary).
        // Pages for all of that and 64 KiB more are given at once; below
        // them the stack grows as on Linux, up to 8 MiB, a page when
        // first touched (step 5k: a long script for `bash -c` and deep
        // shell functions need more than the old fixed 128 KiB).
        let strings: u64 = argv
            .iter()
            .chain(env)
            .map(|s| s.len() as u64 + 1)
            .sum::<u64>()
            + MACHINE.len() as u64
            + 1;
        let vectors = 8 * (argv.len() + env.len() + 40) as u64 + 64;
        let given = (strings + vectors).div_ceil(PAGE) + STACK_PAGES / 2;
        if given * PAGE > STACK_MAX / 2 {
            return Err(Error::NoMemory);
        }
        for k in 0..given {
            self.map_page(p, STACK_TOP - (k + 1) * PAGE, map::WRITE)?;
        }
        self.set_lazy(
            p,
            STACK_TOP - STACK_MAX,
            STACK_TOP - given * PAGE,
            |_| None,
            Some(map::WRITE),
        );
        let mut sp = STACK_TOP;
        let mut push_str = |w: &World, s: &str| -> Result<u64, Error> {
            sp -= s.len() as u64 + 1;
            w.put(p, sp, s.as_bytes());
            w.put(p, sp + s.len() as u64, &[0]);
            Ok(sp)
        };
        let mut arg_at = Vec::new();
        for a in argv {
            arg_at.push(push_str(self, a)?);
        }
        let mut env_at = Vec::new();
        for e in env {
            env_at.push(push_str(self, e)?);
        }
        let platform = push_str(self, MACHINE)?;
        let execfn = arg_at.first().copied().unwrap_or(0);
        sp &= !15;
        sp -= 16;
        let random = sp;
        let r = [self.random(), self.random()];
        self.put(p, random, &r[0].to_le_bytes());
        self.put(p, random + 8, &r[1].to_le_bytes());
        let aux: [(u64, u64); 15] = [
            (3, phdr),
            (4, phent as u64),
            (5, phnum as u64),
            (6, PAGE),
            (7, loader),
            (9, elf.entry + bias),
            (11, 1000),
            (12, 1000),
            (13, 1000),
            (14, 1000),
            (15, platform),
            (23, 0),
            (25, random),
            (31, execfn),
            (0, 0),
        ];
        let mut words: Vec<u64> = Vec::new();
        words.push(argv.len() as u64);
        words.extend(&arg_at);
        words.push(0);
        words.extend(&env_at);
        words.push(0);
        for (k, v) in aux {
            words.push(k);
            words.push(v);
        }
        sp -= 8 * words.len() as u64;
        sp &= !15;
        for (k, w) in words.iter().enumerate() {
            self.put(p, sp + 8 * k as u64, &w.to_le_bytes());
        }
        Ok((start, sp))
    }

    pub fn random(&mut self) -> u64 {
        self.seed = self
            .seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.seed ^ self.seed.rotate_left(29) ^ alaya_sys::clock()
    }

    /// Start thread `th` as task `t` at `entry` with stack `sp`.
    fn run_thread(&mut self, t: usize, th: u64, entry: u64, sp: u64) -> Result<(), Error> {
        alaya_sys::thread_write(th, entry, sp, 0, 0, 0)?;
        alaya_sys::thread_linux(th, linux::ON, 0, 0)?;
        alaya_sys::sc_bind(self.scs[t], th)?;
        alaya_sys::thread_start(th)?;
        Ok(())
    }

    fn new_pid(&mut self) -> u64 {
        let pid = self.next_pid;
        self.next_pid += 1;
        pid
    }

    /// A new process record in slot `p` (memory not made yet).
    fn blank_proc(&mut self, pid: u64, ppid: u64, job: usize, exe: &str) -> Proc {
        Proc {
            pid,
            ppid,
            job,
            pgid: pid,
            sid: pid,
            ctty: None,
            name: files::base_name(exe),
            exe: String::from(exe),
            argv: Vec::new(),
            ut: 0,
            more: Vec::new(),
            space: 0,
            pages: BTreeMap::new(),
            lazy: BTreeMap::new(),
            backed: BTreeMap::new(),
            brk_start: 0,
            brk: 0,
            mmap_next: MMAP_BASE,
            areas: BTreeMap::new(),
            fds: Vec::new(),
            cwd: String::from("/bin"),
            umask: 0o022,
            actions: [Action::default(); 64],
            pending: 0,
            spare: Vec::new(),
            status: None,
            requests: 0,
            unknown: 0,
            record: [None; RECORD],
            sources: BTreeSet::new(),
        }
    }

    /// Start a job: the Linux test program `name`, with the arguments and
    /// environment the two-world check also uses, writing to Alaya's
    /// record.
    fn start_job(&mut self, name: &'static str, asker: u64) -> Result<usize, Error> {
        let image = files::program(name).ok_or(Error::InvalidArgument)?;
        let tty = self.files.open_node(Node::Tty, false);
        self.files.share(tty, 2);
        let fds = alloc::vec![Some(Fd::new(tty, false)); 3];
        let mut argv = alloc::vec![String::from(name)];
        argv.extend(lx::ARGS.iter().map(|s| String::from(*s)));
        let env: Vec<String> = lx::ENV.iter().map(|s| String::from(*s)).collect();
        let mut exe = String::from("/bin/");
        exe.push_str(name);
        self.start_program(
            String::from(name),
            &exe,
            Image {
                bytes: image,
                home: None,
                len: image.len(),
            },
            &argv,
            &env,
            fds,
            Some(asker),
        )
        .map(|(j, _)| j)
    }

    /// Start a job: program file `exe` (its contents `image`) with these
    /// arguments, environment and descriptors (which it owns from now
    /// on, even if it does not start). Returns the job and its first
    /// process's slot.
    #[allow(clippy::too_many_arguments)]
    fn start_program(
        &mut self,
        name: String,
        exe: &str,
        image: Image,
        argv: &[String],
        env: &[String],
        fds: Vec<Option<Fd>>,
        asker: Option<u64>,
    ) -> Result<(usize, usize), Error> {
        let close = |w: &mut World, fds: &[Option<Fd>]| {
            for f in fds.iter().flatten() {
                w.files.close(f.ofd);
            }
        };
        let (Some(p), Some(t)) = (self.free_proc(), self.free_task()) else {
            close(self, &fds);
            return Err(Error::NoMemory);
        };
        let j = match self.jobs.iter().position(Option::is_none) {
            Some(j) => j,
            None => {
                self.jobs.push(None);
                self.jobs.len() - 1
            }
        };
        let pid = self.new_pid();
        let mut pr = self.blank_proc(pid, 1, j, exe);
        pr.fds = fds;
        pr.argv = argv.to_vec();
        self.procs[p] = Some(pr);
        self.jobs[j] = Some(Job {
            name,
            asker,
            root: pid,
            line: Vec::new(),
            out_bytes: 0,
            out_hash: 0xcbf2_9ce4_8422_2325,
            requests: 0,
            unknown: 0,
            leftovers: 0,
            code: None,
            sources: 0,
            trial: false,
            guard: None,
        });
        let started = (|| {
            let (ut, space) = self.new_memory()?;
            let pr = self.proc_mut(p);
            pr.ut = ut;
            pr.space = space;
            let (entry, sp) = self.load(p, image, argv, env)?;
            let th = self.new_thread(p, t)?;
            self.tasks[t] = Some(Task {
                tid: pid,
                proc: p,
                thread: th,
                snap: 0,
                waiting: None,
                mask: 0,
                pending: 0,
                saved_mask: None,
                clear_tid: 0,
                retried: 0,
            });
            self.run_thread(t, th, entry, sp)
        })();
        if let Err(e) = started {
            say!("{exe} did not start: {e:?}");
            self.tasks[t] = None;
            // Nobody is told: the caller hears the error instead.
            if let Some(job) = self.jobs[j].as_mut() {
                job.asker = None;
            }
            self.end_proc(p, killed(9));
            self.jobs[j] = None;
            return Err(e);
        }
        Ok((j, p))
    }

    // ---- Ending --------------------------------------------------------

    /// Stop task `t`'s thread and forget the task. Its waiting reply
    /// object goes back to the pool once the thread can no longer use
    /// it.
    fn drop_task(&mut self, t: usize, keep_thread: bool) {
        let Some(task) = self.tasks[t].take() else {
            return;
        };
        let _ = alaya_sys::thread_stop(task.thread);
        let _ = alaya_sys::sc_unbind(self.scs[t]);
        if let Some(w) = task.waiting {
            // Stopping the thread cancelled its wait for this answer.
            self.pool.push(w.rep);
        }
        if keep_thread && let Some(pr) = self.procs[task.proc].as_mut() {
            pr.spare.push(task.thread);
            if task.snap != 0 {
                pr.spare.push(task.snap);
            }
        }
    }

    /// Process `p` ends with wait status `status`: its threads stop, its
    /// descriptors close, its memory goes back, its parent hears of it.
    pub fn end_proc(&mut self, p: usize, status: u64) {
        if !self.procs[p].as_ref().is_some_and(Proc::alive) {
            return;
        }
        // A program that gives up with an error leaves its last requests
        // and their answers in the log, for whoever makes it work next
        // (decision 165): what failed is usually among them.
        if status & 0x7f == 0 && status >> 8 != 0 {
            let pr = self.proc(p);
            let mut s = String::new();
            for seen in pr.last(10) {
                let _ = write!(s, " {:?}({:#x})={}", seen.sys, seen.args[0], seen.result);
            }
            say!(
                "{} ended with code {}; last requests:{s}",
                pr.name,
                status >> 8
            );
        }
        for t in self.tasks_of(p) {
            self.drop_task(t, false);
        }
        self.leave_terminal(p);
        let fds = core::mem::take(&mut self.proc_mut(p).fds);
        for fd in fds.into_iter().flatten() {
            self.files.close(fd.ofd);
        }
        self.drop_memory(p);
        let (pid, ppid, job) = {
            let pr = self.proc_mut(p);
            pr.status = Some(status);
            (pr.pid, pr.ppid, pr.job)
        };
        let (requests, unknown, sources) = {
            let pr = self.proc(p);
            (pr.requests, pr.unknown, pr.sources.len() as u64)
        };
        let root = self.jobs[job].as_ref().map_or(0, |j| j.root);
        if let Some(j) = self.jobs[job].as_mut() {
            j.requests += requests;
            j.unknown += unknown;
        }
        if pid == root {
            if let Some(j) = self.jobs[job].as_mut() {
                j.code = Some(status);
                j.sources = sources;
            }
            self.report_sources(p);
            self.end_job(job);
            return;
        }
        self.report_sources(p);
        // Its children go to the job's first process (decision 168).
        for q in 0..PROCS {
            if let Some(c) = self.procs[q].as_mut()
                && c.ppid == pid
            {
                c.ppid = root;
            }
        }
        // Its parent hears of it.
        match self.find_pid(ppid) {
            Some(pp) if self.proc(pp).alive() => {
                if self.proc(pp).actions[16].handler == signals::SIG_IGN {
                    // Children of a parent that ignores SIGCHLD go at once.
                    self.procs[p] = None;
                } else {
                    self.post(pp, signals::SIGCHLD);
                }
            }
            _ => self.procs[p] = None,
        }
    }

    /// The job's first process ended: everything it started that still
    /// runs ends too (decision 168), and Alaya gets its answer.
    fn end_job(&mut self, j: usize) {
        for q in 0..PROCS {
            let Some(pr) = self.procs[q].as_ref() else {
                continue;
            };
            if pr.job != j {
                continue;
            }
            if pr.alive() {
                say!("{} (process {}) ended with the job", pr.name, pr.pid);
                if let Some(job) = self.jobs[j].as_mut() {
                    job.leftovers += 1;
                }
                self.end_proc(q, killed(9));
            }
            self.procs[q] = None;
        }
        let Some(mut job) = self.jobs[j].take() else {
            return;
        };
        self.guard_ended(job.guard.take());
        if !job.line.is_empty() {
            say!(
                "{}> {}",
                job.name,
                core::str::from_utf8(&job.line).unwrap_or("?")
            );
        }
        let status = job.code.unwrap_or(0);
        let code = if status & 0x7f != 0 {
            128 + (status & 0x7f)
        } else {
            (status >> 8) & 0xff
        };
        say!(
            "{} ended with {code}: {} requests, {} unknown, {} bytes printed, {} left running (world heap {} KiB in use)",
            job.name,
            job.requests,
            job.unknown,
            job.out_bytes,
            job.leftovers,
            alaya_sys::heap::HEAP.used() / 1024
        );
        let Some(asker) = job.asker else {
            self.session_ended(j, code);
            return;
        };
        if job.trial {
            let (text, places, guesses) = self.fake.borrow_mut().end(j);
            for line in text.lines() {
                say!("{} would: {line}", job.name);
            }
            let _ = alaya_sys::reply(
                asker,
                &Msg::new(
                    lx::DONE,
                    &[
                        code,
                        text.len() as u64,
                        fnv(0xcbf2_9ce4_8422_2325, text.as_bytes()),
                        places,
                        guesses,
                        0,
                    ],
                ),
            );
            self.pool.push(asker);
            return;
        }
        let _ = alaya_sys::reply(
            asker,
            &Msg::new(
                lx::DONE,
                &[
                    code,
                    job.out_bytes,
                    job.out_hash,
                    job.requests,
                    job.unknown,
                    job.leftovers | job.sources << 16,
                ],
            ),
        );
        self.pool.push(asker);
    }

    /// What a process made its output from (decision 169).
    fn report_sources(&self, p: usize) {
        let pr = self.proc(p);
        if pr.sources.is_empty() {
            return;
        }
        let mut s = String::new();
        for (k, x) in pr.sources.iter().enumerate() {
            if k > 0 {
                s.push_str(", ");
            }
            s.push_str(x);
        }
        say!("{} (process {}) read: {s}", pr.name, pr.pid);
    }

    /// Bytes a process printed: whole lines are shown, under its job's
    /// name, in the order they were written.
    pub fn printed(&mut self, p: usize, data: &[u8]) {
        let j = self.proc(p).job;
        let Some(job) = self.jobs[j].as_mut() else {
            return;
        };
        job.out_bytes += data.len() as u64;
        job.out_hash = fnv(job.out_hash, data);
        for &b in data {
            if b == b'\n' {
                let line = core::str::from_utf8(&job.line).unwrap_or("(not text)");
                say!("{}> {}", job.name, line);
                job.line.clear();
            } else if job.line.len() < 200 {
                job.line.push(b);
            }
        }
    }

    /// Process `p` crashed (task `t`'s fault): what it was doing, in
    /// plain words.
    fn crashed(&mut self, p: usize, w: [u64; 6]) {
        let pr = self.proc(p);
        let addr = w[2];
        let mut s = String::new();
        let _ = write!(s, "{} crashed. Just before, it ", pr.name);
        let last = pr.last(5);
        for (k, seen) in last.iter().enumerate() {
            if k > 0 {
                s.push_str(", ");
            }
            seen.words(&mut s);
        }
        if last.is_empty() {
            s.push_str("had not asked for anything yet");
        }
        let page = addr & !(PAGE - 1);
        if pr.pages.contains_key(&page) || self.lazy_flags(p, page).is_some() {
            let _ = write!(
                s,
                "; then it used its memory at {addr:#x} in a way it may not"
            );
        } else {
            let _ = write!(
                s,
                "; then it touched memory at {addr:#x} that it never asked for"
            );
        }
        say!("flight record: {s}");
    }

    /// After a crash: where it was (and where that is in its file, for a
    /// program from Linux home) and its registers, for whoever makes it
    /// work next.
    fn crash_details(&mut self, t: usize, p: usize, w: [u64; 6]) {
        let pc = w[3];
        let pr = self.proc(p);
        let mut s = String::new();
        let _ = write!(s, "{} at pc {pc:#x}, stack {:#x}", pr.name, w[4]);
        if let Some((&start, &(end, _, off))) = pr.backed.range(..=pc).next_back()
            && pc < end
        {
            let _ = write!(s, " (file offset {:#x})", off + (pc - start));
        }
        say!("crash: {s}");
        let th = self.task(t).thread;
        let mut regs = String::new();
        for i in (0..calls::reg::PC + 1).step_by(4) {
            if let Ok(v) = alaya_sys::thread_linux_regs(th, i) {
                for (k, r) in v.iter().enumerate() {
                    if i + (k as u64) <= calls::reg::PC {
                        let _ = write!(regs, " r{}={r:#x}", i + k as u64);
                    }
                }
            }
        }
        say!("crash: registers{regs}");
    }

    // ---- Answers -------------------------------------------------------

    /// Answer task `t`'s request with `r` through `rep`, delivering a
    /// signal first if one is waiting. The reply object is free again
    /// afterwards.
    fn answer(&mut self, t: usize, rep: u64, nr: u64, a: [u64; 6], r: i64) {
        let p = self.task(t).proc;
        let sys = calls::sys_of(nr);
        self.proc_mut(p).note(Seen {
            sys,
            args: [a[0], a[1], a[2]],
            result: r,
        });
        if !self.deliver(t, rep, r) {
            let _ = alaya_sys::reply(rep, &Msg::new(0, &[r as u64]));
        }
    }

    /// Answer a waiting task now.
    fn finish(&mut self, t: usize, r: i64) {
        let Some(w) = self.task_mut(t).waiting.take() else {
            return;
        };
        self.answer(t, w.rep, w.nr, w.args, r);
        self.pool.push(w.rep);
    }

    /// Ask every waiting request again, until nothing changes.
    fn settle(&mut self) {
        loop {
            self.hang_up();
            self.write_back();
            self.close_sockets();
            self.gpu_closed();
            let mut moved = false;
            for t in 0..TASKS {
                let Some(task) = self.tasks[t].as_ref() else {
                    continue;
                };
                let Some(w) = task.waiting.as_ref() else {
                    continue;
                };
                if !matches!(w.block, Block::Retry | Block::Until { .. }) {
                    continue;
                }
                let (nr, args) = (w.nr, w.args);
                match self.request(t, nr, args) {
                    Ans::Now(r) => {
                        self.finish(t, r);
                        moved = true;
                    }
                    Ans::Wait(_) => {}
                    Ans::Gone => moved = true,
                }
            }
            if !moved {
                break;
            }
        }
    }

    /// The clock ticked: sleeps and futex waits that ran out end.
    fn tick(&mut self) {
        let now = alaya_sys::clock();
        let per_ms = self.ticks_for(1_000_000).max(1);
        if let Some(h) = self.home.as_mut() {
            h.save_if_due(now, per_ms, false);
        }
        self.watch_job();
        for t in 0..TASKS {
            let Some(w) = self.tasks[t].as_ref().and_then(|x| x.waiting.as_ref()) else {
                continue;
            };
            match w.block {
                Block::Sleep { until } if until <= now => self.finish(t, 0),
                Block::Until { until } if until <= now => {
                    let (nr, args) = (w.nr, w.args);
                    let r = match self.request(t, nr, args) {
                        Ans::Now(r) => r,
                        Ans::Wait(_) => self.timed_out(t, nr, args),
                        Ans::Gone => continue,
                    };
                    self.finish(t, r);
                }
                Block::Futex { until, .. } if until != 0 && until <= now => {
                    self.finish(t, -e::ETIMEDOUT)
                }
                _ => {}
            }
        }
    }

    /// Clock ticks for a span of time in nanoseconds.
    pub fn ticks_for(&self, ns: u64) -> u64 {
        (u128::from(ns) * u128::from(self.clock_hz.max(1)) / 1_000_000_000) as u64
    }
}

fn main(info: &'static StartInfo) -> ! {
    let g = start::FIRST_GIVEN;
    let mut mem = Mem::new(info);
    // Its own records grow with what its programs touch: a big world
    // (Claude Code's machines) gets a bigger heap (step 5h: 4 MiB ran out
    // in Claude Code's second run).
    let heap_mib = match info.untyped_bits {
        29.. => (1 << (info.untyped_bits - 25)).min(64),
        _ => 4,
    };
    alaya_sys::heap::init(&mut mem, heap_mib).expect("heap");
    let ep = g + lx::G_WORLD;
    let ntfn = g + alaya_programs::desktop::APP_G_NTFN;
    let mut scs = [0; TASKS];
    let mut faults = [0; TASKS];
    for (k, s) in scs.iter_mut().enumerate() {
        *s = g + lx::G_SCS + k as u64;
    }
    for (k, f) in faults.iter_mut().enumerate() {
        *f = mem.slot().expect("slot");
        alaya_sys::mint(at(*f), at(ep), rights::ALL, k as u64 + 1).expect("fault endpoint");
    }
    // The clock wakes the world for sleeps and timeouts.
    alaya_sys::thread_bind(start::THREAD, ntfn).expect("bind");
    rt::start_clock(&mut mem, ntfn, 1, 1, info.priority).expect("clock");
    let mut w = World {
        mem,
        free: Vec::new(),
        ep,
        scs,
        faults,
        tasks: [const { None }; TASKS],
        procs: [const { None }; PROCS],
        jobs: Vec::new(),
        files: files::Files::default(),
        windows: window::Windows::default(),
        home: None,
        net: None,
        gpu: None,
        realtime: None,
        fake: core::cell::RefCell::new(trial::Fake::default()),
        pool: Vec::new(),
        pieces: Vec::new(),
        next_pid: FIRST_PID,
        priority: info.priority,
        clock_hz: info.clock_hz,
        seed: alaya_sys::clock() | 1,
        ntfn,
        installed: [const { None }; install::SOURCES.len()],
        desktop: g + alaya_programs::desktop::APP_G_DESKTOP,
        tickets: 0,
        job_watch: None,
    };
    // Linux home: through the store, as the person logged in.
    let store = g + alaya_programs::desktop::APP_G_STORE;
    if alaya_sys::inspect(at(store)).is_ok_and(|i| i.is(Kind::Endpoint)) {
        w.home = Some(home::Home::new(store));
    }
    let net = g + lx::G_NET;
    if alaya_sys::inspect(at(net)).is_ok_and(|i| i.is(Kind::Endpoint)) {
        w.net = Some(net::Net::new(net));
        net::HAVE_XFER.store(true, core::sync::atomic::Ordering::Relaxed);
    }
    // The render node (milestone 9, step 2), when the card can draw.
    let gpu = g + lx::G_GPU;
    if alaya_sys::inspect(at(gpu)).is_ok_and(|i| i.is(Kind::Endpoint)) {
        w.gpu = gpu::Gpu::new(gpu);
    }
    let mut rep = w.new_rep();
    say!("the Linux world is ready ({MACHINE})");
    loop {
        let m = match alaya_sys::recv(w.ep, rep) {
            Ok(m) => m,
            Err(e) => {
                say!("receive failed: {e:?}");
                continue;
            }
        };
        if m.info.has(MsgInfo::SIGNAL) {
            w.tick();
            w.settle();
            continue;
        }
        let label = m.label();
        if m.badge == 0 && label == lx::INSTALL {
            // Alaya asks for a program from the internet (step 5d): the
            // world answers once it is in Linux home, or why not.
            let r = w.install(m.words[0] as usize);
            let _ = alaya_sys::reply(rep, &Msg::new(lx::DONE, &r));
            w.settle();
            continue;
        }
        if m.badge == 0 && label == lx::RUN_INSTALLED {
            match w.start_installed(m.words[0] as usize, m.words[1] == lx::SESSION, rep) {
                Ok(_) => rep = w.new_rep(),
                Err(Error::NoMemory) => {
                    let _ = alaya_sys::reply(rep, &Msg::new(lx::BUSY, &[]));
                }
                Err(_) => {
                    let _ = alaya_sys::reply(rep, &Msg::new(lx::BAD, &[]));
                }
            }
            continue;
        }
        if m.badge == 0 {
            // Alaya asks: run a Linux program and answer when it ends.
            let test = files::TESTS
                .get(m.words[0] as usize)
                .filter(|t| (label == lx::RUN || label == lx::TRIAL) && !t.image.is_empty());
            let Some(test) = test else {
                let _ = alaya_sys::reply(rep, &Msg::new(lx::BAD, &[]));
                continue;
            };
            match w.start_job(test.name, rep) {
                // The answer waits for the end: this reply object stays
                // with the asker.
                Ok(j) => {
                    if label == lx::TRIAL {
                        w.jobs[j].as_mut().unwrap().trial = true;
                        w.fake.borrow_mut().begin(j, test.image);
                    }
                    rep = w.new_rep();
                }
                Err(Error::NoMemory) => {
                    let _ = alaya_sys::reply(rep, &Msg::new(lx::BUSY, &[]));
                }
                Err(_) => {
                    let _ = alaya_sys::reply(rep, &Msg::new(lx::BAD, &[]));
                }
            }
            continue;
        }
        if m.badge == lx::TERMINAL_BADGE {
            // Alaya's terminal app: answered at once.
            w.window_request(rep, label, m.words);
            w.settle();
            continue;
        }
        let t = (m.badge - 1) as usize;
        if t >= TASKS || w.tasks[t].is_none() {
            continue;
        }
        if label == FAULT_LABEL {
            let p = w.task(t).proc;
            // Lazy memory gets its page on first touch, and the program
            // goes on (milestone 8b, step 5a).
            let page = m.words[2] & !(PAGE - 1);
            if !w.proc(p).pages.contains_key(&page) && w.touch(p, page) {
                w.task_mut(t).retried = 0;
                let _ = alaya_sys::reply(rep, &Msg::new(0, &[]));
                continue;
            }
            // Two threads touched the same new page at once: the other
            // one was given it first. Try again, once; a second fault
            // there is the program's own.
            if w.proc(p).pages.contains_key(&page) && w.task(t).retried != page + 1 {
                w.task_mut(t).retried = page + 1;
                let _ = alaya_sys::reply(rep, &Msg::new(0, &[]));
                continue;
            }
            w.crashed(p, m.words);
            w.crash_details(t, p, m.words);
            w.end_proc(p, killed(signals::SIGSEGV));
        } else if (LINUX_LABEL..LINUX_LABEL + linux::CALLS).contains(&label) {
            let nr = label - LINUX_LABEL;
            match w.request(t, nr, m.words) {
                Ans::Now(r) => w.answer(t, rep, nr, m.words, r),
                Ans::Wait(block) => {
                    w.task_mut(t).waiting = Some(Wait {
                        rep,
                        nr,
                        args: m.words,
                        block,
                    });
                    rep = w.new_rep();
                }
                Ans::Gone => {}
            }
        }
        w.settle();
    }
}
