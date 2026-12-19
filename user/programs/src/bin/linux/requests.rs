// SPDX-License-Identifier: GPL-3.0-only
//! Answering Linux requests: memory, processes, threads, futexes, time
//! (files are in `files.rs`, signals in `signals.rs`).

use alloc::vec::Vec;

use alaya_sys::abi::{linux, map};

use crate::calls::{MACHINE, Sys, clone_args, sys_of};
use crate::signals;
use crate::{
    Ans, Block, LIMIT, MMAP_BASE, PAGE, PROCS, STACK_MAX, STACK_TOP, Task, World, e, exited,
};

const CLONE_VM: u64 = 0x100;
const CLONE_THREAD: u64 = 0x10000;
const CLONE_SETTLS: u64 = 0x80000;
const CLONE_PARENT_SETTID: u64 = 0x100000;
const CLONE_CHILD_CLEARTID: u64 = 0x200000;
const CLONE_CHILD_SETTID: u64 = 0x1000000;

impl World {
    /// Answer one Linux request of task `t`. Requests that wait are asked
    /// again later with the same arguments, so they change nothing before
    /// they know they can finish.
    pub fn request(&mut self, t: usize, nr: u64, a: [u64; 6]) -> Ans {
        // The person's private files, for a program Alaya downloaded that
        // works directly in Linux home: nowhere to be found (step 5l).
        let hide = self.hidden_for(self.task(t).proc);
        if hide.is_empty() {
            return self.answer_request(t, nr, a);
        }
        if let Some(h) = self.home.as_ref() {
            h.hide(hide);
        }
        let r = self.answer_request(t, nr, a);
        if let Some(h) = self.home.as_ref() {
            h.hide(Vec::new());
        }
        r
    }

    fn answer_request(&mut self, t: usize, nr: u64, a: [u64; 6]) -> Ans {
        let p = self.task(t).proc;
        let sys = sys_of(nr);
        self.touch_args(p, sys, a);
        // Requests that may change or look at Linux home files tell it
        // the time of day first (step 5h: files have times).
        if self.home.is_some()
            && matches!(
                sys,
                Sys::Write
                    | Sys::Writev
                    | Sys::Pwrite
                    | Sys::Ftruncate
                    | Sys::Open
                    | Sys::Openat
                    | Sys::Mkdir
                    | Sys::Mkdirat
                    | Sys::Unlink
                    | Sys::Unlinkat
                    | Sys::Rmdir
                    | Sys::Rename
                    | Sys::Renameat
                    | Sys::Renameat2
                    | Sys::Fstat
                    | Sys::Newfstatat
                    | Sys::Statx
                    | Sys::Stat
                    | Sys::Lstat
            )
        {
            let now = self.day_ns();
            if let Some(h) = self.home.as_ref() {
                h.set_now(now);
            }
        }
        // A private file of the person's, hidden on a side copy: an
        // approved program that names it waits while Alaya asks the
        // person to hand it over (decision 64).
        let named = match sys {
            Sys::Open | Sys::Stat | Sys::Lstat | Sys::Access => Some((AT_CWD, a[0])),
            Sys::Openat | Sys::Newfstatat | Sys::Statx | Sys::Faccessat => Some((a[0], a[1])),
            _ => None,
        };
        if let Some((dirfd, path)) = named
            && let Some(ans) = self.private_asked(p, dirfd, path)
        {
            return ans;
        }
        let r: i64 = match sys {
            Sys::Read => return self.read(p, a[0], a[1], a[2]),
            Sys::Pread => self.pread(p, a[0], a[1], a[2], a[3]),
            Sys::Write => return self.write(p, a[0], a[1], a[2]),
            Sys::Readv => return self.vector(p, a[0], a[1], a[2], false),
            Sys::Writev => return self.vector(p, a[0], a[1], a[2], true),
            Sys::Open => self.openat(p, (-100i64) as u64, a[0], a[1]),
            Sys::Openat => self.openat(p, a[0], a[1], a[2]),
            Sys::Close => self.close_fd(p, a[0]),
            Sys::Lseek => self.lseek(p, a[0], a[1] as i64, a[2]),
            Sys::Fstat => self.fstat(p, a[0], a[1]),
            Sys::Newfstatat => self.stat_path(p, a[0], a[1], a[2], a[3]),
            Sys::Statx => self.statx(p, a[0], a[1], a[2], a[4]),
            Sys::Getrusage => self.rusage(p, a[1]),
            Sys::Statfs => match self.access(p, AT_CWD, a[0]) {
                0 => self.statfs(p, a[1]),
                x => x,
            },
            Sys::Fstatfs => match self.ofd(p, a[0]) {
                Some(_) => self.statfs(p, a[1]),
                None => -e::EBADF,
            },
            Sys::Access => self.access(p, AT_CWD, a[0]),
            Sys::Faccessat => self.access(p, a[0], a[1]),
            Sys::Pipe => self.pipe(p, a[0], 0),
            Sys::Pipe2 => self.pipe(p, a[0], a[1]),
            Sys::Socket => self.socket(p, a[0], a[1], a[2]),
            // Event tools (milestone 8b, step 5b).
            Sys::Eventfd => self.eventfd(p, a[0], 0),
            Sys::Eventfd2 => self.eventfd(p, a[0], a[1]),
            Sys::EpollCreate if (a[0] as i32) <= 0 => -e::EINVAL,
            Sys::EpollCreate => self.epoll_create(p, 0),
            Sys::EpollCreate1 => self.epoll_create(p, a[0]),
            Sys::EpollCtl => self.epoll_ctl(p, a[0], a[1], a[2], a[3]),
            Sys::EpollWait | Sys::EpollPwait => {
                let ms = a[3] as i32;
                let limit = (ms >= 0).then(|| ms as u64 * 1_000_000);
                return self.epoll_wait(p, a[0], a[1], a[2], limit);
            }
            Sys::EpollPwait2 => match self.timespec(p, a[3]) {
                Ok(limit) => return self.epoll_wait(p, a[0], a[1], a[2], limit),
                Err(x) => x,
            },
            Sys::TimerfdCreate => self.timerfd_create(p, a[0], a[1]),
            Sys::TimerfdSettime => self.timerfd_settime(p, a),
            Sys::TimerfdGettime => self.timerfd_gettime(p, a[0], a[1]),
            Sys::SchedGetaffinity => {
                // One processor for each Linux program, for now: what it
                // may count on (Alaya places threads by itself).
                if a[1] < 8 {
                    -e::EINVAL
                } else if self.put(p, a[2], &1u64.to_le_bytes()) {
                    8
                } else {
                    -e::EFAULT
                }
            }
            Sys::Prctl => self.prctl(p, a),
            Sys::Connect => return self.connect(p, a[0], a[1], a[2]),
            Sys::Sendto => return self.sendto(p, a),
            Sys::Recvfrom => return self.recvfrom(p, a),
            Sys::Sendmsg => return self.sendmsg(p, a[0], a[1], a[2]),
            Sys::Recvmsg => return self.recvmsg(p, a[0], a[1], a[2]),
            Sys::Shutdown => self.shutdown(p, a[0], a[1]),
            Sys::Bind => self.bind(p, a[0], a[1], a[2]),
            Sys::Getsockname => self.sock_name(p, a[0], a[1], a[2], false),
            Sys::Getpeername => self.sock_name(p, a[0], a[1], a[2], true),
            Sys::Getsockopt => self.getsockopt(p, a[0], a[1], a[2], a[3], a[4]),
            // Options are taken and change nothing yet.
            Sys::Setsockopt => 0,
            Sys::Listen | Sys::Accept => self.listen_or_accept(),
            Sys::Socketpair => self.socketpair(p, a[0], a[1], a[3]),
            Sys::Dup => self.dup(p, a[0], 0, false, false),
            Sys::Dup2 => {
                if self.ofd(p, a[0]).is_none() {
                    -e::EBADF
                } else {
                    self.dup(p, a[0], a[1], true, false)
                }
            }
            Sys::Dup3 => {
                if a[0] == a[1] {
                    -e::EINVAL
                } else {
                    self.dup(p, a[0], a[1], true, a[2] & crate::files::O_CLOEXEC != 0)
                }
            }
            Sys::Fcntl => self.fcntl(p, a[0], a[1], a[2]),
            Sys::Readlink => self.readlink(p, AT_CWD, a[0], a[1], a[2]),
            Sys::Readlinkat => self.readlink(p, a[0], a[1], a[2], a[3]),
            Sys::Getcwd => self.getcwd(p, a[0], a[1]),
            Sys::Chdir => self.chdir(p, a[0]),
            Sys::Brk => self.brk(p, a[0]) as i64,
            Sys::Mmap => self.mmap(p, a),
            Sys::Munmap => {
                if !a[0].is_multiple_of(PAGE) {
                    -e::EINVAL
                } else {
                    let end = a[0].saturating_add(a[1]).min(LIMIT);
                    let gone: Vec<u64> = self
                        .proc(p)
                        .pages
                        .range(a[0]..end)
                        .map(|(&k, _)| k)
                        .collect();
                    for page in gone {
                        self.unmap_page(p, page);
                    }
                    self.set_lazy(p, a[0], end, |_| None, None);
                    self.area_remove(p, a[0], end);
                    self.gpu_unmapped(p, a[0], end);
                    0
                }
            }
            Sys::Mprotect => self.mprotect(p, a[0], a[1], a[2]),
            Sys::Madvise => self.madvise(p, a[0], a[1], a[2]),
            Sys::Msync => self.msync(p, a[0], a[1]),
            Sys::Mincore => self.mincore(p, a[0], a[1], a[2]),
            // Milestone 8b, step 3c (what bash and git ask).
            Sys::Stat | Sys::Lstat => self.stat_path(p, (-100i64) as u64, a[0], a[1], 0),
            Sys::Getdents64 => self.getdents(p, a[0], a[1], a[2]),
            Sys::Getresuid => {
                let id = 1000u32.to_le_bytes();
                if a.iter().take(3).all(|&at| self.put(p, at, &id)) {
                    0
                } else {
                    -e::EFAULT
                }
            }
            Sys::Getgroups => 0,
            Sys::Getrlimit => self.rlimit(p, a[0], a[1]),
            Sys::Prlimit => {
                if a[0] != 0 && a[0] != self.proc(p).pid {
                    -e::EPERM
                } else if a[3] != 0 {
                    self.rlimit(p, a[1], a[3])
                } else {
                    0
                }
            }
            // Limits are Alaya's to keep: a program may lower them in its
            // own eyes, nothing changes.
            Sys::Setrlimit => 0,
            // Linux home (milestone 8b, step 3d).
            Sys::Mkdir => self.home_mkdir(p, AT_CWD, a[0]),
            Sys::Mkdirat => self.home_mkdir(p, a[0], a[1]),
            Sys::Unlink => {
                let r = self.home_path_op(p, AT_CWD, a[0], |h, f| h.remove(f, false));
                self.tell_removed(p, AT_CWD, a[0], r);
                r
            }
            Sys::Rmdir => self.home_path_op(p, AT_CWD, a[0], |h, f| h.remove(f, true)),
            Sys::Unlinkat => {
                let dir = a[2] & 0x200 != 0;
                let r = self.home_path_op(p, a[0], a[1], |h, f| h.remove(f, dir));
                self.tell_removed(p, a[0], a[1], r);
                r
            }
            Sys::Rename => self.home_rename(p, [AT_CWD, a[0], AT_CWD, a[1]]),
            Sys::Renameat => self.home_rename(p, [a[0], a[1], a[2], a[3]]),
            Sys::Renameat2 => self.home_rename2(p, [a[0], a[1], a[2], a[3]], a[4]),
            Sys::Ftruncate => self.home_truncate(p, a[0], a[1]),
            Sys::Truncate => match self.at_path(p, AT_CWD, a[0]) {
                Ok(_) => -e::EROFS,
                Err(x) => x,
            },
            Sys::Fsync => self.home_sync(p, a[0]),
            Sys::Fadvise => 0,
            Sys::Pwrite => self.home_pwrite(p, a[0], a[1], a[2], a[3]),
            Sys::Fchmod => {
                if self.ofd(p, a[0]).is_some() {
                    0
                } else {
                    -e::EBADF
                }
            }
            Sys::Chmod => self.exists(p, AT_CWD, a[0]),
            Sys::Fchmodat | Sys::Utimensat => {
                if a[1] == 0 {
                    0
                } else {
                    self.exists(p, a[0], a[1])
                }
            }
            Sys::Link => -e::EPERM,
            Sys::Sysinfo => self.sysinfo(p, a[0]),
            Sys::CloseRange => {
                // close_range(first, last, flags): CLOSE_RANGE_CLOEXEC (4)
                // only marks them; other flags are not known.
                let (first, last, flags) = (a[0], a[1], a[2]);
                if flags & !4 != 0 || first > last {
                    return Ans::Now(-e::EINVAL);
                }
                let open: Vec<u64> = (0..self.proc(p).fds.len() as u64)
                    .filter(|&fd| fd >= first && fd <= last)
                    .filter(|&fd| self.proc(p).fds[fd as usize].is_some())
                    .collect();
                for fd in open {
                    if flags & 4 != 0 {
                        if let Some(f) = self.proc_mut(p).fds[fd as usize].as_mut() {
                            f.cloexec = true;
                        }
                    } else {
                        self.close_fd(p, fd);
                    }
                }
                0
            }
            Sys::Umask => {
                let old = self.proc(p).umask;
                self.proc_mut(p).umask = a[0] & 0o777;
                old as i64
            }
            Sys::Ioctl => self.ioctl(p, a[0], a[1], a[2]),
            Sys::Poll => return self.poll_ms(p, a[0], a[1], a[2] as i32 as i64),
            Sys::Ppoll => return self.ppoll(p, a[0], a[1], a[2]),
            Sys::Select => return self.select_tv(p, a),
            Sys::Pselect6 => return self.pselect(p, a),
            Sys::Getpid => self.proc(p).pid as i64,
            Sys::Getppid => self.proc(p).ppid as i64,
            Sys::Gettid => self.task(t).tid as i64,
            Sys::Getpgid => self.getpgid(p, a[0]),
            Sys::Getpgrp => self.proc(p).pgid as i64,
            Sys::Getsid => self.getsid(p, a[0]),
            Sys::Setsid => self.setsid(p),
            Sys::Setpgid => self.setpgid(p, a[0], a[1] as i32 as i64),
            Sys::Getuid => 1000,
            Sys::SetTidAddress => {
                self.task_mut(t).clear_tid = a[0];
                self.task(t).tid as i64
            }
            Sys::SetRobustList | Sys::SigAltStack | Sys::SchedYield => 0,
            Sys::Uname => {
                let mut u = [0u8; 65 * 6];
                for (k, s) in [
                    "Linux",
                    "alaya",
                    "6.1.0-alaya",
                    "#1 Alaya",
                    MACHINE,
                    "(none)",
                ]
                .iter()
                .enumerate()
                {
                    u[65 * k..65 * k + s.len()].copy_from_slice(s.as_bytes());
                }
                if self.put(p, a[0], &u) { 0 } else { -e::EFAULT }
            }
            Sys::ClockGettime => {
                // The time of day (REALTIME, its coarse and alarm kinds,
                // TAI), once the network knows it (milestone 8b, step 4c);
                // until then it counts from 1970 at boot, as the other
                // clocks do.
                let ns = if matches!(a[0], 0 | 5 | 8 | 11) {
                    self.day_ns()
                } else {
                    self.since_boot_ns()
                };
                let (sec, nsec) = (ns / 1_000_000_000, ns % 1_000_000_000);
                let mut b = [0u8; 16];
                b[..8].copy_from_slice(&sec.to_le_bytes());
                b[8..].copy_from_slice(&nsec.to_le_bytes());
                if self.put(p, a[1], &b) { 0 } else { -e::EFAULT }
            }
            Sys::Nanosleep => return self.sleep(p, a[0], false),
            Sys::ClockNanosleep => return self.sleep(p, a[2], a[1] & 1 != 0),
            Sys::Getrandom => {
                let len = a[1].min(1 << 16);
                let mut v = Vec::with_capacity(len as usize);
                while (v.len() as u64) < len {
                    v.extend(self.random().to_le_bytes());
                }
                v.truncate(len as usize);
                if self.put(p, a[0], &v) {
                    len as i64
                } else {
                    -e::EFAULT
                }
            }
            Sys::ArchPrctl => match a[0] {
                // ARCH_SET_FS
                0x1002 if a[1] < LIMIT => {
                    let th = self.task(t).thread;
                    match alaya_sys::thread_linux(th, linux::TLS, a[1], 0) {
                        Ok(()) => 0,
                        Err(_) => -e::EINVAL,
                    }
                }
                _ => -e::EINVAL,
            },
            Sys::SigAction => self.sigaction(p, a[0], a[1], a[2], a[3]),
            Sys::SigProcMask => self.sigprocmask(t, a[0], a[1], a[2], a[3]),
            Sys::SigReturn => return self.sigreturn(t),
            Sys::Kill => self.kill(p, a[0] as i32 as i64, a[1]),
            Sys::Tkill => self.tkill(None, a[0], a[1]),
            Sys::Tgkill => self.tkill(Some(a[0]), a[1], a[2]),
            Sys::Futex => return self.futex(t, a),
            Sys::Fork | Sys::Vfork => self.fork(t, 0, 0, 0, 0, 0),
            Sys::Clone => {
                let (flags, stack, ptid, ctid, tls) = clone_args(a);
                if flags & CLONE_THREAD != 0 {
                    self.new_task(t, flags, stack, ptid, ctid, tls)
                } else {
                    self.fork(t, flags, stack, ptid, ctid, tls)
                }
            }
            Sys::Execve => return self.execve(t, a[0], a[1], a[2]),
            Sys::Wait4 => return self.wait4(p, a[0] as i32 as i64, a[1], a[2]),
            Sys::Exit => {
                self.proc_mut(p).note(crate::Seen {
                    sys,
                    args: [a[0], a[1], a[2]],
                    result: 0,
                });
                self.exit_task(t, a[0] & 0xff);
                return Ans::Gone;
            }
            Sys::ExitGroup => {
                self.proc_mut(p).note(crate::Seen {
                    sys,
                    args: [a[0], a[1], a[2]],
                    result: 0,
                });
                self.end_proc(p, exited(a[0]));
                return Ans::Gone;
            }
            // membarrier: "make every thread of mine see my writes". This
            // Linux world answers as a Linux built without it does; C
            // libraries then do the same with a signal to each thread,
            // which the world delivers (musl does so when a program
            // starts its first thread or loads a library with
            // thread-local storage).
            Sys::Membarrier => -e::ENOSYS,
            Sys::Unknown(_) => -e::ENOSYS,
        };
        Ans::Now(r)
    }

    fn brk(&mut self, p: usize, want: u64) -> u64 {
        let (start, now) = {
            let pr = self.proc(p);
            (pr.brk_start, pr.brk)
        };
        if want < start || want >= MMAP_BASE {
            return now;
        }
        let mut page = now;
        while page < want {
            if self.map_page(p, page, map::WRITE).is_err() {
                return now;
            }
            page += PAGE;
        }
        let new = want.next_multiple_of(PAGE);
        self.proc_mut(p).brk = new.max(now);
        want
    }

    /// mmap: fresh memory, or a copy of part of a file (shared libraries
    /// are loaded so). Each page of a file's mapping is the process's
    /// own copy: a write to it never reaches the file, as with Linux's
    /// MAP_PRIVATE (the world's files are not written through memory).
    fn mmap(&mut self, p: usize, a: [u64; 6]) -> i64 {
        const MAP_FIXED: u64 = 0x10;
        const MAP_ANONYMOUS: u64 = 0x20;
        const MAP_FIXED_NOREPLACE: u64 = 0x10_0000;
        let (hint, len, prot, flags, fd, off) = (a[0], a[1], a[2], a[3], a[4], a[5]);
        if len == 0 || len > LIMIT || !off.is_multiple_of(PAGE) {
            return -e::EINVAL;
        }
        // A render node's buffer object (milestone 9, step 2).
        let gpu = if flags & MAP_ANONYMOUS == 0 {
            self.gpu_ofd(p, fd)
        } else {
            None
        };
        let file = if flags & MAP_ANONYMOUS == 0 && gpu.is_none() {
            match self.file_of(p, fd) {
                Ok(f) => Some(f),
                Err(x) => return x,
            }
        } else {
            None
        };
        let len = len.next_multiple_of(PAGE);
        let top = STACK_TOP - STACK_MAX;
        let base = if flags & (MAP_FIXED | MAP_FIXED_NOREPLACE) != 0 {
            if !hint.is_multiple_of(PAGE) {
                return -e::EINVAL;
            }
            if flags & MAP_FIXED == 0 && !self.area_free(p, hint, hint.saturating_add(len)) {
                return -e::EEXIST;
            }
            hint
        } else if hint.is_multiple_of(PAGE)
            && hint >= MMAP_BASE
            && hint.saturating_add(len) <= top
            && self.area_free(p, hint, hint + len)
        {
            // A free address the program names is its own, as on Linux
            // (a JavaScript engine places its heap at an address of its
            // choosing, step 5k).
            hint
        } else {
            match self.area_find(p, len, top) {
                Some(b) => b,
                None => return -e::ENOMEM,
            }
        };
        if base + len > top {
            return -e::ENOMEM;
        }
        self.area_remove(p, base, base + len);
        self.gpu_unmapped(p, base, base + len);
        self.proc_mut(p).areas.insert(base, base + len);
        let f = page_flags(prot);
        if let Some(o) = gpu {
            self.set_lazy(p, base, base + len, |_| None, None);
            let mut page = base;
            while page < base + len {
                if self.fresh_page(p, page, f).is_err() {
                    return -e::ENOMEM;
                }
                page += PAGE;
            }
            return match self.gpu_map(p, o, base, len, off) {
                Ok(()) => base as i64,
                Err(x) => x,
            };
        }
        if file.is_none() {
            // Fresh memory gets its pages when first touched (milestone
            // 8b, step 5a): a program may reserve far more than it uses.
            // Pages already there (MAP_FIXED) are cleared and reused.
            let have: Vec<u64> = self
                .proc(p)
                .pages
                .range(base..base + len)
                .map(|(&k, _)| k)
                .collect();
            for page in have {
                if self.fresh_page(p, page, f).is_err() {
                    return -e::ENOMEM;
                }
            }
            self.set_lazy(p, base, base + len, |_| None, Some(f));
            return base as i64;
        }
        let (source, path) = file.unwrap();
        if crate::files::is_data(&path) {
            self.proc_mut(p).sources.insert(path);
        }
        if let crate::files::Source::Home(id) = source {
            // A Linux home file: each page read from it when first
            // touched (step 5c). Pages already there are made fresh.
            let size = match self.home.as_ref().map(|h| h.size_of(id)) {
                Some(Ok(s)) => s,
                Some(Err(x)) => return x,
                None => return -e::EIO,
            };
            self.set_lazy(p, base, base + len, |_| None, Some(f));
            let have = size.saturating_sub(off).min(len);
            self.set_backed(p, base, base + have, Some((id, off)));
            let there: Vec<u64> = self
                .proc(p)
                .pages
                .range(base..base + len)
                .map(|(&k, _)| k)
                .collect();
            for page in there {
                // Filled before the program sees it again (as in
                // `touch`).
                if self.fresh_page(p, page, crate::NO_ACCESS).is_err() {
                    return -e::ENOMEM;
                }
                self.fill_backed(p, page);
                if self.protect_page(p, page, f).is_err() {
                    return -e::ENOMEM;
                }
            }
            return base as i64;
        }
        self.set_lazy(p, base, base + len, |_| None, None);
        let mut page = base;
        while page < base + len {
            if self.fresh_page(p, page, f).is_err() {
                return -e::ENOMEM;
            }
            page += PAGE;
        }
        if let crate::files::Source::Bytes(bytes) = source {
            let b = bytes.get();
            let from = (off as usize).min(b.len());
            let n = (b.len() - from).min(len as usize);
            self.put(p, base, &b[from..from + n]);
        }
        base as i64
    }

    /// True if no `mmap` area of process `p` overlaps `start..end`.
    fn area_free(&self, p: usize, start: u64, end: u64) -> bool {
        self.proc(p)
            .areas
            .range(..end)
            .next_back()
            .is_none_or(|(_, &e)| e <= start)
    }

    /// Free addresses for `len` bytes below `top`: searched from where
    /// the last search ended, then from the start again, so addresses a
    /// program gave back are used again (step 5k: a JavaScript engine
    /// that reserves 32 GiB a few times and gives most of it back ran
    /// out of the 512 GiB before).
    fn area_find(&mut self, p: usize, len: u64, top: u64) -> Option<u64> {
        let from = self.proc(p).mmap_next.clamp(MMAP_BASE, top);
        let found = [from, MMAP_BASE].into_iter().find_map(|start| {
            let areas = &self.proc(p).areas;
            let mut at = start;
            // An area that reaches over `start` pushes it on.
            if let Some((_, &e)) = areas.range(..=start).next_back() {
                at = at.max(e);
            }
            for (&s, &e) in areas.range(start..) {
                if s >= at + len {
                    break;
                }
                at = at.max(e);
            }
            (at + len <= top).then_some(at)
        })?;
        // A page left free after it, as before: an overrun meets a fault.
        self.proc_mut(p).mmap_next = found + len + PAGE;
        Some(found)
    }

    /// `start..end` of process `p` is no longer held by `mmap`.
    pub fn area_remove(&mut self, p: usize, start: u64, end: u64) {
        let areas = &mut self.proc_mut(p).areas;
        let hit: Vec<(u64, u64)> = areas
            .range(..end)
            .rev()
            .take_while(|(_, e)| **e > start)
            .map(|(&s, &e)| (s, e))
            .collect();
        for (s, e) in hit {
            areas.remove(&s);
            if s < start {
                areas.insert(s, start);
            }
            if e > end {
                areas.insert(end, e);
            }
        }
    }

    /// mprotect: what a program may do with its pages. A C library asks
    /// for a thread's stack as untouchable memory, then opens all of it
    /// but the guard page at the bottom; a JavaScript engine reserves
    /// gigabytes untouchable and opens what it uses. Untouchable
    /// (PROT_NONE) pages really are (milestone 8b, step 5a).
    fn mprotect(&mut self, p: usize, addr: u64, len: u64, prot: u64) -> i64 {
        if !addr.is_multiple_of(PAGE) || addr.saturating_add(len) > LIMIT {
            return -e::EINVAL;
        }
        let f = page_flags(prot);
        let end = addr + len.next_multiple_of(PAGE);
        let have: Vec<u64> = self
            .proc(p)
            .pages
            .range(addr..end)
            .map(|(&k, _)| k)
            .collect();
        for page in have {
            if self.protect_page(p, page, f).is_err() {
                return -e::ENOMEM;
            }
        }
        self.set_lazy(p, addr, end, |_| Some(f), None);
        0
    }

    /// True if some page of `start..end` of process `p` is not mapped
    /// (neither given nor lazy memory). Linux answers ENOMEM then to
    /// `madvise`, `msync` and `mincore`; Claude Code's engine asks so
    /// whether the lowest pages are free (step 5k).
    fn unmapped_in(&self, p: usize, start: u64, end: u64) -> bool {
        let mut at = start & !(PAGE - 1);
        while at < end {
            if let Some((_, &(e, _))) = self.proc(p).lazy.range(..=at).next_back()
                && e > at
            {
                at = e;
            } else if self.proc(p).pages.contains_key(&at) {
                at += PAGE;
            } else {
                return true;
            }
        }
        false
    }

    /// msync: memory is never written back to files here, so only the
    /// checks remain.
    fn msync(&mut self, p: usize, addr: u64, len: u64) -> i64 {
        if !addr.is_multiple_of(PAGE) {
            return -e::EINVAL;
        }
        if self.unmapped_in(p, addr, addr.saturating_add(len).min(LIMIT + PAGE)) {
            return -e::ENOMEM;
        }
        0
    }

    /// mincore: one byte per page, 1 for a page given, 0 for lazy
    /// memory not touched yet.
    fn mincore(&mut self, p: usize, addr: u64, len: u64, vec: u64) -> i64 {
        if !addr.is_multiple_of(PAGE) {
            return -e::EINVAL;
        }
        let end = addr.saturating_add(len).min(LIMIT + PAGE);
        if self.unmapped_in(p, addr, end) {
            return -e::ENOMEM;
        }
        let n = (end - addr).div_ceil(PAGE).min(1 << 20);
        let have: Vec<u8> = (0..n)
            .map(|k| u8::from(self.proc(p).pages.contains_key(&(addr + k * PAGE))))
            .collect();
        self.touch_range(p, vec, n);
        if self.put(p, vec, &have) {
            0
        } else {
            -e::EFAULT
        }
    }

    /// madvise: MADV_DONTNEED gives back what the pages held: they read
    /// as zeros next time, as on Linux for private memory. MADV_FREE
    /// keeps them as they are (step 5h): Linux frees such pages only
    /// later, under memory pressure, and a write after the call keeps
    /// the page; zeroing at once lost what another thread was writing
    /// there. Other advice changes nothing.
    fn madvise(&mut self, p: usize, addr: u64, len: u64, advice: u64) -> i64 {
        const DONTNEED: u64 = 4;
        if !addr.is_multiple_of(PAGE) {
            return -e::EINVAL;
        }
        if advice == DONTNEED {
            let end = addr.saturating_add(len).min(LIMIT);
            let have: Vec<u64> = self
                .proc(p)
                .pages
                .range(addr..end)
                .map(|(&k, _)| k)
                .collect();
            for page in have {
                if let Some(b) = self.bytes(p, page, PAGE) {
                    b.fill(0);
                }
            }
        }
        let end = addr.saturating_add(len).min(LIMIT + PAGE);
        if self.unmapped_in(p, addr, end) {
            return -e::ENOMEM;
        }
        0
    }

    /// Give the lazy pages the world is about to read or write for
    /// process `p` in request `sys` (what its pointers point at).
    fn touch_args(&mut self, p: usize, sys: Sys, a: [u64; 6]) {
        if self.proc(p).lazy.is_empty() {
            return;
        }
        // Requests about memory itself name addresses, not things to
        // read: touching them would change what `mincore` sees.
        if matches!(
            sys,
            Sys::Mmap | Sys::Munmap | Sys::Mprotect | Sys::Madvise | Sys::Msync | Sys::Mincore
        ) {
            return;
        }
        for &x in &a {
            if (PAGE..LIMIT).contains(&x) && self.lazy_flags(p, x).is_some() {
                self.touch_range(p, x, 2 * PAGE - (x & (PAGE - 1)));
            }
        }
        match sys {
            Sys::Read
            | Sys::Write
            | Sys::Pread
            | Sys::Pwrite
            | Sys::Getdents64
            | Sys::Sendto
            | Sys::Recvfrom => self.touch_range(p, a[1], a[2]),
            Sys::Getrandom => self.touch_range(p, a[0], a[1]),
            Sys::Readv | Sys::Writev => {
                for k in 0..a[2].min(64) {
                    let (Some(base), Some(len)) = (
                        self.get_u64(p, a[1] + 16 * k),
                        self.get_u64(p, a[1] + 16 * k + 8),
                    ) else {
                        break;
                    };
                    self.touch_range(p, base, len);
                }
            }
            _ => {}
        }
    }

    /// nanosleep and clock_nanosleep: wait for the clock.
    fn sleep(&mut self, p: usize, req: u64, absolute: bool) -> Ans {
        let (Some(sec), Some(nsec)) = (self.get_u64(p, req), self.get_u64(p, req + 8)) else {
            return Ans::Now(-e::EFAULT);
        };
        if nsec >= 1_000_000_000 {
            return Ans::Now(-e::EINVAL);
        }
        let span = self.ticks_for(sec.saturating_mul(1_000_000_000).saturating_add(nsec));
        let now = alaya_sys::clock();
        let until = if absolute { span } else { now + span };
        if until <= now {
            return Ans::Now(0);
        }
        Ans::Wait(Block::Sleep { until })
    }

    fn futex(&mut self, t: usize, a: [u64; 6]) -> Ans {
        const WAIT: u64 = 0;
        const WAKE: u64 = 1;
        const REQUEUE: u64 = 3;
        const CMP_REQUEUE: u64 = 4;
        const WAIT_BITSET: u64 = 9;
        const WAKE_BITSET: u64 = 10;
        let p = self.task(t).proc;
        let (addr, op, val) = (a[0], a[1] & 0x7f, a[2] as u32);
        if !addr.is_multiple_of(4) {
            return Ans::Now(-e::EINVAL);
        }
        match op {
            WAIT | WAIT_BITSET => {
                let Some(now) = self.get_u32(p, addr) else {
                    return Ans::Now(-e::EFAULT);
                };
                if now != val {
                    return Ans::Now(-e::EAGAIN);
                }
                let until = if a[3] == 0 {
                    0
                } else {
                    let (Some(s), Some(ns)) = (self.get_u64(p, a[3]), self.get_u64(p, a[3] + 8))
                    else {
                        return Ans::Now(-e::EFAULT);
                    };
                    let span = self.ticks_for(s.saturating_mul(1_000_000_000).saturating_add(ns));
                    // WAIT's timeout is relative, WAIT_BITSET's absolute.
                    if op == WAIT {
                        alaya_sys::clock() + span.max(1)
                    } else {
                        span.max(1)
                    }
                };
                Ans::Wait(Block::Futex { addr, until })
            }
            WAKE | WAKE_BITSET => Ans::Now(self.futex_wake(p, addr, a[2]) as i64),
            // Wake some waiters and move others to wait on a second
            // address (C libraries' condition variables: the waiters go
            // over to the lock instead of all waking at once). The
            // number to move is in the timeout's place.
            REQUEUE | CMP_REQUEUE => {
                let to = a[4];
                if !to.is_multiple_of(4) {
                    return Ans::Now(-e::EINVAL);
                }
                if op == CMP_REQUEUE {
                    let Some(now) = self.get_u32(p, addr) else {
                        return Ans::Now(-e::EFAULT);
                    };
                    if now != a[5] as u32 {
                        return Ans::Now(-e::EAGAIN);
                    }
                }
                let woken = self.futex_wake(p, addr, a[2]);
                let moved = self.futex_requeue(p, addr, to, a[3]);
                Ans::Now((woken + moved) as i64)
            }
            _ => Ans::Now(-e::ENOSYS),
        }
    }

    /// Move up to `n` threads of process `p` waiting on `from` to wait
    /// on `to` instead (their time limits stay).
    fn futex_requeue(&mut self, p: usize, from: u64, to: u64, n: u64) -> u64 {
        let mut moved = 0;
        for task in self.tasks.iter_mut().flatten() {
            if moved >= n.min(i32::MAX as u64) {
                break;
            }
            if task.proc != p {
                continue;
            }
            if let Some(w) = task.waiting.as_mut()
                && let Block::Futex { addr, until } = w.block
                && addr == from
            {
                w.block = Block::Futex { addr: to, until };
                moved += 1;
            }
        }
        moved
    }

    /// Wake up to `n` threads of process `p` waiting on `addr`.
    fn futex_wake(&mut self, p: usize, addr: u64, n: u64) -> u64 {
        let mut woken = 0;
        for u in 0..crate::TASKS {
            if woken >= n.min(i32::MAX as u64) {
                break;
            }
            let waits = self.tasks[u].as_ref().is_some_and(|x| {
                x.proc == p
                    && matches!(x.waiting.as_ref().map(|w| w.block),
                        Some(Block::Futex { addr: a, .. }) if a == addr)
            });
            if waits {
                self.finish(u, 0);
                woken += 1;
            }
        }
        woken
    }

    /// A new process copied from task `t`'s (fork, vfork, clone without
    /// CLONE_THREAD). Memory is copied, never shared: CLONE_VM and
    /// CLONE_VFORK copy too (decision 167).
    fn fork(&mut self, t: usize, flags: u64, stack: u64, ptid: u64, ctid: u64, tls: u64) -> i64 {
        let _ = CLONE_VM;
        let p = self.task(t).proc;
        let (Some(c), Some(ct)) = (self.free_proc(), self.free_task()) else {
            return -e::EAGAIN;
        };
        let pid = self.new_pid();
        let (ppid, job, exe) = {
            let pr = self.proc(p);
            (pr.pid, pr.job, pr.exe.clone())
        };
        let mut child = self.blank_proc(pid, ppid, job, &exe);
        {
            let pr = self.proc(p);
            child.name = pr.name.clone();
            child.argv = pr.argv.clone();
            child.cwd = pr.cwd.clone();
            child.actions = pr.actions;
            child.brk_start = pr.brk_start;
            child.brk = pr.brk;
            child.mmap_next = pr.mmap_next;
            child.areas = pr.areas.clone();
            child.lazy = pr.lazy.clone();
            child.backed = pr.backed.clone();
            child.umask = pr.umask;
            child.sources = pr.sources.clone();
            child.pgid = pr.pgid;
            child.sid = pr.sid;
            child.ctty = pr.ctty;
        }
        child.fds = self.copy_fds(p);
        self.procs[c] = Some(child);
        let made = (|| {
            let (ut, space) = self.new_memory()?;
            let ch = self.proc_mut(c);
            ch.ut = ut;
            ch.space = space;
            let pages: Vec<(u64, u64)> = self
                .proc(p)
                .pages
                .iter()
                .map(|(&a, pg)| (a, pg.flags))
                .collect();
            for (addr, f) in pages {
                self.map_page(c, addr, f)?;
                let src = self.bytes(p, addr, PAGE).unwrap();
                self.bytes(c, addr, PAGE).unwrap().copy_from_slice(src);
            }
            let th = self.new_thread(c, ct)?;
            let parent = self.task(t);
            let mask = parent.mask;
            let mut cf = linux::clone::CHILD;
            if stack != 0 {
                cf |= linux::clone::SP;
            }
            if flags & CLONE_SETTLS != 0 {
                cf |= linux::clone::TLS;
            }
            alaya_sys::thread_linux_clone(th, parent.thread, cf, stack, tls)?;
            self.tasks[ct] = Some(Task {
                tid: pid,
                proc: c,
                thread: th,
                snap: 0,
                waiting: None,
                mask,
                pending: 0,
                saved_mask: None,
                clear_tid: if flags & CLONE_CHILD_CLEARTID != 0 {
                    ctid
                } else {
                    0
                },
                retried: 0,
            });
            Ok::<u64, alaya_sys::Error>(th)
        })();
        let th = match made {
            Ok(th) => th,
            Err(_) => {
                self.tasks[ct] = None;
                self.end_proc(c, crate::killed(9));
                self.procs[c] = None;
                return -e::ENOMEM;
            }
        };
        if flags & CLONE_CHILD_SETTID != 0 {
            self.put(c, ctid, &(pid as u32).to_le_bytes());
        }
        if flags & CLONE_PARENT_SETTID != 0 {
            self.put(p, ptid, &(pid as u32).to_le_bytes());
        }
        if alaya_sys::sc_bind(self.scs[ct], th).is_err() || alaya_sys::thread_start(th).is_err() {
            self.end_proc(c, crate::killed(9));
            return -e::EAGAIN;
        }
        pid as i64
    }

    /// A new thread in task `t`'s process (clone with CLONE_THREAD).
    fn new_task(
        &mut self,
        t: usize,
        flags: u64,
        stack: u64,
        ptid: u64,
        ctid: u64,
        tls: u64,
    ) -> i64 {
        let p = self.task(t).proc;
        let Some(nt) = self.free_task() else {
            return -e::EAGAIN;
        };
        let Ok(th) = self.new_thread(p, nt) else {
            return -e::ENOMEM;
        };
        let mut cf = linux::clone::CHILD;
        if stack != 0 {
            cf |= linux::clone::SP;
        }
        if flags & CLONE_SETTLS != 0 {
            cf |= linux::clone::TLS;
        }
        if alaya_sys::thread_linux_clone(th, self.task(t).thread, cf, stack, tls).is_err() {
            self.proc_mut(p).spare.push(th);
            return -e::EINVAL;
        }
        let tid = self.new_pid();
        let mask = self.task(t).mask;
        self.tasks[nt] = Some(Task {
            tid,
            proc: p,
            thread: th,
            snap: 0,
            waiting: None,
            mask,
            pending: 0,
            saved_mask: None,
            clear_tid: if flags & CLONE_CHILD_CLEARTID != 0 {
                ctid
            } else {
                0
            },
            retried: 0,
        });
        if flags & CLONE_CHILD_SETTID != 0 {
            self.put(p, ctid, &(tid as u32).to_le_bytes());
        }
        if flags & CLONE_PARENT_SETTID != 0 {
            self.put(p, ptid, &(tid as u32).to_le_bytes());
        }
        if alaya_sys::sc_bind(self.scs[nt], th).is_err() || alaya_sys::thread_start(th).is_err() {
            self.drop_task(nt, true);
            return -e::EAGAIN;
        }
        tid as i64
    }

    /// Thread `t` ends (exit). The last thread ends its process.
    fn exit_task(&mut self, t: usize, code: u64) {
        let p = self.task(t).proc;
        if self.tasks_of(p).len() == 1 {
            self.end_proc(p, exited(code));
            return;
        }
        let ct = self.task(t).clear_tid;
        self.drop_task(t, true);
        if ct != 0 && self.put(p, ct, &0u32.to_le_bytes()) {
            self.futex_wake(p, ct, 1);
        }
    }

    /// execve: the process runs another program in place of its own.
    fn execve(&mut self, t: usize, path: u64, argv: u64, envp: u64) -> Ans {
        let p = self.task(t).proc;
        self.touch_range(p, path, 2 * PAGE - (path & (PAGE - 1)));
        let Some(path) = self.cstr(p, path) else {
            return Ans::Now(-e::EFAULT);
        };
        let full = self.full_path(p, &path);
        // A program in Linux home is read a piece at a time: its first
        // part holds its headers (step 5c).
        let head: Vec<u8>;
        let image = match full.strip_prefix("/bin/").and_then(crate::files::program) {
            Some(i) => crate::Image {
                bytes: i,
                home: None,
                len: i.len(),
            },
            None => match self.lookup(p, &full) {
                Ok(crate::files::Node::Home { id, .. }) => {
                    let Some(h) = self.home.as_ref() else {
                        return Ans::Now(-e::EIO);
                    };
                    let len = match h.size_of(id) {
                        Ok(n) => n,
                        Err(x) => return Ans::Now(x),
                    };
                    let mut b = alloc::vec![0u8; len.min(64 << 10) as usize];
                    if let Err(x) = h.read_at(id, 0, &mut b) {
                        return Ans::Now(x);
                    }
                    head = b;
                    crate::Image {
                        bytes: &head,
                        home: Some(id),
                        len: len as usize,
                    }
                }
                Ok(crate::files::Node::Dir(_)) => return Ans::Now(-e::EACCES),
                Ok(_) | Err(-13) => return Ans::Now(-e::EACCES),
                Err(x) => return Ans::Now(x),
            },
        };
        // Checked before the old program is let go: a broken file, or one
        // whose loader of shared libraries is missing, is refused here.
        match image.elf() {
            None => {
                return Ans::Now(if image.home.is_some() {
                    -e::ENOEXEC
                } else {
                    -e::EACCES
                });
            }
            Some(elf) => {
                if let Some(ld) = elf.interpreter()
                    && crate::files::library(ld).is_none()
                {
                    return Ans::Now(-e::ENOENT);
                }
            }
        }
        let mut total = 0;
        let args = match self.texts(p, argv, &mut total) {
            Ok(v) => v,
            Err(x) => return Ans::Now(x),
        };
        let env = match self.texts(p, envp, &mut total) {
            Ok(v) => v,
            Err(x) => return Ans::Now(x),
        };
        // From here on the old program is gone: its other threads, its
        // memory, its handlers.
        for u in self.tasks_of(p) {
            if u != t {
                self.drop_task(u, false);
            }
        }
        let old = self.task(t).thread;
        let _ = alaya_sys::thread_stop(old);
        let _ = alaya_sys::sc_unbind(self.scs[t]);
        self.drop_memory(p);
        self.close_on_exec(p);
        {
            let pr = self.proc_mut(p);
            pr.exe = full.clone();
            pr.name = crate::files::base_name(&full);
            pr.argv = args.clone();
            for act in pr.actions.iter_mut() {
                if act.handler != signals::SIG_IGN {
                    *act = signals::Action::default();
                }
            }
        }
        let started = (|| {
            let (ut, space) = self.new_memory()?;
            let pr = self.proc_mut(p);
            pr.ut = ut;
            pr.space = space;
            let (entry, sp) = self.load(p, image, &args, &env)?;
            let th = self.new_thread(p, t)?;
            let task = self.task_mut(t);
            task.thread = th;
            task.snap = 0;
            task.saved_mask = None;
            task.clear_tid = 0;
            self.run_thread(t, th, entry, sp)
        })();
        if let Err(e) = started {
            // Too late to say no: as on Linux, the process dies.
            say_failed(&full, e);
            self.end_proc(p, crate::killed(signals::SIGSEGV));
        }
        Ans::Gone
    }

    /// wait4: a child that ended, or wait for one.
    fn wait4(&mut self, p: usize, pid: i64, status: u64, options: u64) -> Ans {
        const WNOHANG: u64 = 1;
        let me = self.proc(p).pid;
        let mut any = false;
        for c in 0..PROCS {
            let Some(ch) = self.procs[c].as_ref() else {
                continue;
            };
            if ch.ppid != me || (pid > 0 && ch.pid != pid as u64) {
                continue;
            }
            any = true;
            if let Some(st) = ch.status {
                let cpid = ch.pid;
                if status != 0 && !self.put(p, status, &(st as u32).to_le_bytes()) {
                    return Ans::Now(-e::EFAULT);
                }
                self.procs[c] = None;
                return Ans::Now(cpid as i64);
            }
        }
        if !any {
            Ans::Now(-e::ECHILD)
        } else if options & WNOHANG != 0 {
            Ans::Now(0)
        } else {
            Ans::Wait(Block::Retry)
        }
    }
}

fn say_failed(path: &str, e: alaya_sys::Error) {
    alaya_sys::say!("{path} could not start after execve: {e:?}");
}

impl World {
    /// getrlimit: what process `p` may use of `resource`, into `at`
    /// (current, then maximum). Open files: 1024; a stack: 8 MiB, as
    /// Linux starts; anything else: no limit.
    fn rlimit(&self, p: usize, resource: u64, at: u64) -> i64 {
        const INFINITY: u64 = u64::MAX;
        let (cur, max) = match resource {
            3 => (8 << 20, INFINITY),
            7 => (1024, 4096),
            _ if resource < 16 => (INFINITY, INFINITY),
            _ => return -e::EINVAL,
        };
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&cur.to_le_bytes());
        b[8..].copy_from_slice(&max.to_le_bytes());
        if self.put(p, at, &b) { 0 } else { -e::EFAULT }
    }
}

/// "The current folder" as a `*at` call names it.
const AT_CWD: u64 = (-100i64) as u64;

impl World {
    /// 0 if the path a `*at` call names is there.
    fn exists(&self, p: usize, dirfd: u64, path: u64) -> i64 {
        match self
            .at_path(p, dirfd, path)
            .and_then(|f| self.lookup(p, &f))
        {
            Ok(_) => 0,
            Err(x) => x,
        }
    }

    /// A change by path: in Linux home, `op` does it; anywhere else
    /// nothing may change.
    fn home_path_op(
        &mut self,
        p: usize,
        dirfd: u64,
        path: u64,
        op: impl FnOnce(&mut crate::home::Home, &str) -> i64,
    ) -> i64 {
        let full = match self.at_path(p, dirfd, path) {
            Ok(f) => f,
            Err(x) => return x,
        };
        if !full.starts_with("/home/") {
            return if self.lookup(p, &full).is_ok() || full == "/home" {
                -e::EROFS
            } else {
                -e::ENOENT
            };
        }
        match self.home.as_mut() {
            Some(h) => op(h, &full),
            None => -e::ENOENT,
        }
    }

    /// A file removed from Linux home's scratch folder (`/tmp`) is told
    /// in the log (step 5h: Claude Code found its command's output gone;
    /// this shows who removed what).
    fn tell_removed(&self, p: usize, dirfd: u64, path: u64, r: i64) {
        if r != 0 {
            return;
        }
        if let Ok(full) = self.at_path(p, dirfd, path)
            && full.starts_with("/home/.tmp/")
        {
            let pr = self.proc(p);
            alaya_sys::say!("{} (process {}) removed {full}", pr.name, pr.pid);
        }
    }

    /// mkdir: in Linux home; a folder that is already there, anywhere,
    /// is EEXIST (`mkdir -p` and its like walk down from `/`).
    fn home_mkdir(&mut self, p: usize, dirfd: u64, path: u64) -> i64 {
        if let Ok(full) = self.at_path(p, dirfd, path)
            && !full.starts_with("/home/")
            && (matches!(
                full.as_str(),
                "/" | "/bin" | "/lib" | "/proc" | "/dev" | "/dev/pts" | "/home"
            ) || self.lookup(p, &full).is_ok())
        {
            return -e::EEXIST;
        }
        self.home_path_op(p, dirfd, path, |h, f| h.mkdir(f))
    }

    /// rename and renameat: [from folder, from, to folder, to].
    fn home_rename(&mut self, p: usize, a: [u64; 4]) -> i64 {
        let (from, to) = match (self.at_path(p, a[0], a[1]), self.at_path(p, a[2], a[3])) {
            (Ok(f), Ok(t)) => (f, t),
            (Err(x), _) | (_, Err(x)) => return x,
        };
        if !from.starts_with("/home/") || !to.starts_with("/home/") {
            return -e::EXDEV;
        }
        // Files open in the world are written back first.
        self.write_back();
        match self.home.as_mut() {
            Some(h) => h.rename(&from, &to),
            None => -e::ENOENT,
        }
    }

    /// renameat2 (step 5h): RENAME_NOREPLACE (the target must not be
    /// there) and RENAME_EXCHANGE (the two swap places), as Claude Code
    /// swaps its tasks' output files. Not atomic in the store yet: three
    /// renames, while the world does nothing else.
    fn home_rename2(&mut self, p: usize, a: [u64; 4], flags: u64) -> i64 {
        const NOREPLACE: u64 = 1;
        const EXCHANGE: u64 = 2;
        if flags == 0 {
            return self.home_rename(p, a);
        }
        let (from, to) = match (self.at_path(p, a[0], a[1]), self.at_path(p, a[2], a[3])) {
            (Ok(f), Ok(t)) => (f, t),
            (Err(x), _) | (_, Err(x)) => return x,
        };
        if !from.starts_with("/home/") || !to.starts_with("/home/") {
            return -e::EXDEV;
        }
        self.write_back();
        let Some(h) = self.home.as_mut() else {
            return -e::ENOENT;
        };
        match flags {
            NOREPLACE => {
                if h.find(&to).is_ok() {
                    -e::EEXIST
                } else {
                    h.rename(&from, &to)
                }
            }
            EXCHANGE => {
                if let Err(x) = h.find(&from).and(h.find(&to)) {
                    return x;
                }
                let mut aside = to.clone();
                aside.push_str(".~alaya-swap");
                match h.rename(&to, &aside) {
                    0 => {}
                    x => return x,
                }
                match h.rename(&from, &to) {
                    0 => h.rename(&aside, &from),
                    x => {
                        let _ = h.rename(&aside, &to);
                        x
                    }
                }
            }
            _ => -e::EINVAL,
        }
    }

    /// ftruncate: a Linux home file open for writing gets `len` bytes.
    fn home_truncate(&mut self, p: usize, fd: u64, len: u64) -> i64 {
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        let f = &self.files.open[&o];
        match &f.node {
            crate::files::Node::Home { id, .. } if f.writable => match self.home.as_ref() {
                Some(h) => h.set_size(*id, len).map_or_else(|x| x, |_| 0),
                None => -e::EIO,
            },
            _ => -e::EINVAL,
        }
    }

    /// pwrite64: write at a place, the file's own position unchanged.
    fn home_pwrite(&mut self, p: usize, fd: u64, buf: u64, len: u64, at: u64) -> i64 {
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        let len = len.min(1 << 20);
        let Some(src) = self.bytes(p, buf, len) else {
            return -e::EFAULT;
        };
        let f = &self.files.open[&o];
        match &f.node {
            crate::files::Node::Home { id, .. } if f.writable => match self.home.as_ref() {
                Some(h) => h.write_at(*id, at, src).map_or_else(|x| x, |_| len as i64),
                None => -e::EIO,
            },
            crate::files::Node::Home { .. } => -e::EBADF,
            _ => -e::ESPIPE,
        }
    }
}

/// Page flags for Linux protection bits `prot`.
fn page_flags(prot: u64) -> u64 {
    const PROT_READ: u64 = 1;
    const PROT_WRITE: u64 = 2;
    const PROT_EXEC: u64 = 4;
    if prot & (PROT_READ | PROT_WRITE | PROT_EXEC) == 0 {
        return crate::NO_ACCESS;
    }
    let mut f = 0;
    if prot & PROT_WRITE != 0 {
        f |= map::WRITE;
    }
    if prot & PROT_EXEC != 0 {
        f |= map::EXECUTE;
    }
    f
}

impl World {
    /// prctl: a thread's name, and the settings programs set and forget.
    fn prctl(&mut self, p: usize, a: [u64; 6]) -> i64 {
        const SET_PDEATHSIG: u64 = 1;
        const SET_DUMPABLE: u64 = 4;
        const SET_NAME: u64 = 15;
        const GET_NAME: u64 = 16;
        const SET_NO_NEW_PRIVS: u64 = 38;
        match a[0] {
            SET_NAME => match self.cstr(p, a[1]) {
                Some(mut name) => {
                    name.truncate(15);
                    while !name.is_char_boundary(name.len()) {
                        name.pop();
                    }
                    self.proc_mut(p).name = name;
                    0
                }
                None => -e::EFAULT,
            },
            GET_NAME => {
                let mut b = [0u8; 16];
                let name = self.proc(p).name.as_bytes();
                let k = name.len().min(15);
                b[..k].copy_from_slice(&name[..k]);
                if self.put(p, a[1], &b) { 0 } else { -e::EFAULT }
            }
            SET_PDEATHSIG | SET_DUMPABLE | SET_NO_NEW_PRIVS => 0,
            _ => -e::EINVAL,
        }
    }
}

impl World {
    /// sysinfo: the time since boot, and memory as the Linux world has
    /// it (JavaScript engines size their heaps from it).
    fn sysinfo(&mut self, p: usize, at: u64) -> i64 {
        let hz = self.clock_hz.max(1);
        let up = alaya_sys::clock() / hz;
        let (total, free) = match alaya_sys::inspect(alaya_sys::At {
            table: alaya_sys::abi::start::TABLE,
            index: self.mem.ut,
        }) {
            Ok(i) => (
                1u64 << i.size_bits,
                i.badge_or_free.min(1u64 << i.size_bits),
            ),
            Err(_) => (1 << 30, 1 << 29),
        };
        let mut b = [0u8; 112];
        b[0..8].copy_from_slice(&up.to_le_bytes());
        b[32..40].copy_from_slice(&total.to_le_bytes());
        b[40..48].copy_from_slice(&free.to_le_bytes());
        let procs = self.procs.iter().flatten().count() as u16;
        b[80..82].copy_from_slice(&procs.to_le_bytes());
        b[104..108].copy_from_slice(&1u32.to_le_bytes());
        if self.put(p, at, &b) { 0 } else { -e::EFAULT }
    }
}
