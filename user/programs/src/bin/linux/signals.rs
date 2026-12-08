// SPDX-License-Identifier: GPL-3.0-only
//! Signals (milestone 8b, step 2; decision 167).
//!
//! A signal with a handler is delivered when its thread next gets an
//! answer: the world keeps the thread's registers, FPU state included, in
//! a spare thread object (its snapshot), points the thread at the handler
//! with the arguments Linux gives, and on `rt_sigreturn` puts the kept
//! registers back. The kept registers never sit on the program's own
//! stack, so a program cannot forge them to take over its own threads
//! (sigreturn-oriented programming does not work here).
//!
//! A thread that waits for an answer (a pipe, a child, a futex, a sleep)
//! is interrupted with `EINTR`. A thread that never asks for anything
//! gets its handler at its next request; signals that end a process end
//! it at once.

use alaya_sys::abi::Kind;

use crate::calls::reg;
use crate::{Ans, Block, World, e, killed};

pub const SIGHUP: u64 = 1;
pub const SIGINT: u64 = 2;
pub const SIGQUIT: u64 = 3;
pub const SIGKILL: u64 = 9;
pub const SIGSEGV: u64 = 11;
pub const SIGPIPE: u64 = 13;
pub const SIGCHLD: u64 = 17;
pub const SIGSTOP: u64 = 19;
pub const SIGTSTP: u64 = 20;
pub const SIGWINCH: u64 = 28;

pub const SIG_DFL: u64 = 0;
pub const SIG_IGN: u64 = 1;

const SA_SIGINFO: u64 = 4;
const SA_RESTORER: u64 = 0x0400_0000;
const SA_NODEFER: u64 = 0x4000_0000;
const SA_RESETHAND: u64 = 0x8000_0000;

/// What a process does with a signal (the kernel's `struct sigaction`).
#[derive(Clone, Copy, Default)]
pub struct Action {
    pub handler: u64,
    pub flags: u64,
    pub restorer: u64,
    pub mask: u64,
}

fn bit(sig: u64) -> u64 {
    1 << (sig - 1)
}

/// Signals that cannot be blocked or caught.
const UNCATCHABLE: u64 = (1 << (SIGKILL - 1)) | (1 << (SIGSTOP - 1));

/// What a signal does when nobody catches it: true = nothing (SIGCHLD,
/// SIGCONT, SIGURG, SIGWINCH, and the stop signals while there is no job
/// control).
fn ignored_by_default(sig: u64) -> bool {
    matches!(sig, 17 | 18 | 19 | 20 | 21 | 22 | 23 | 28)
}

impl World {
    /// Signal `sig` for process `p`.
    pub fn post(&mut self, p: usize, sig: u64) {
        if !(1..=64).contains(&sig) || !self.procs[p].as_ref().is_some_and(|x| x.alive()) {
            return;
        }
        if sig == SIGKILL {
            self.end_proc(p, killed(SIGKILL));
            return;
        }
        let act = self.proc(p).actions[sig as usize - 1];
        if act.handler == SIG_IGN || (act.handler == SIG_DFL && ignored_by_default(sig)) {
            return;
        }
        let tasks = self.tasks_of(p);
        let open = tasks
            .iter()
            .copied()
            .find(|&t| self.task(t).mask & bit(sig) == 0);
        if act.handler == SIG_DFL && open.is_some() {
            self.end_proc(p, killed(sig));
            return;
        }
        self.proc_mut(p).pending |= bit(sig);
        // A waiting thread that may take it is interrupted.
        let waiting = tasks.into_iter().find(|&t| {
            let x = self.task(t);
            x.mask & bit(sig) == 0 && x.saved_mask.is_none() && x.waiting.is_some()
        });
        if let Some(t) = waiting {
            self.interrupt(t);
        }
    }

    /// Signal `sig` for thread `t` only.
    pub fn post_thread(&mut self, t: usize, sig: u64) {
        let p = self.task(t).proc;
        let act = self.proc(p).actions[sig as usize - 1];
        if sig == SIGKILL || (act.handler == SIG_DFL && !ignored_by_default(sig)) {
            // Its default ends the whole process.
            self.post(p, sig);
            return;
        }
        if act.handler == SIG_IGN || act.handler == SIG_DFL {
            return;
        }
        self.task_mut(t).pending |= bit(sig);
        let x = self.task(t);
        if x.mask & bit(sig) == 0 && x.saved_mask.is_none() && x.waiting.is_some() {
            self.interrupt(t);
        }
    }

    /// A signal arrived for waiting thread `t`: its request ends, with
    /// its answer if it has one by now, else with EINTR.
    fn interrupt(&mut self, t: usize) {
        let Some(w) = self.task(t).waiting.as_ref() else {
            return;
        };
        let (nr, args, block) = (w.nr, w.args, w.block);
        if let Block::Retry | Block::Until { .. } = block
            && let Ans::Now(r) = self.request(t, nr, args)
        {
            self.finish(t, r);
            return;
        }
        if self.tasks[t].as_ref().is_some_and(|x| x.waiting.is_some()) {
            self.finish(t, -e::EINTR);
        }
    }

    /// The signal thread `t` should take now, if any (taken off the
    /// pending sets). Signals whose default ends the process end it.
    fn next_signal(&mut self, t: usize) -> Option<u64> {
        loop {
            let task = self.task(t);
            if task.saved_mask.is_some() {
                return None;
            }
            let p = task.proc;
            let open = (task.pending | self.proc(p).pending) & !task.mask;
            if open == 0 {
                return None;
            }
            let sig = u64::from(open.trailing_zeros()) + 1;
            if task.pending & bit(sig) != 0 {
                self.task_mut(t).pending &= !bit(sig);
            } else {
                self.proc_mut(p).pending &= !bit(sig);
            }
            let act = self.proc(p).actions[sig as usize - 1];
            if act.handler == SIG_IGN || (act.handler == SIG_DFL && ignored_by_default(sig)) {
                continue;
            }
            if act.handler == SIG_DFL {
                self.end_proc(p, killed(sig));
                return Some(0);
            }
            return Some(sig);
        }
    }

    /// Before task `t` gets answer `r` through `rep`: if a signal waits
    /// for it, start its handler instead. Returns true if the thread was
    /// dealt with (answered into its handler, or its process ended).
    pub fn deliver(&mut self, t: usize, rep: u64, r: i64) -> bool {
        let Some(sig) = self.next_signal(t) else {
            return false;
        };
        if sig == 0 {
            return true;
        }
        let p = self.task(t).proc;
        if self.start_handler(t, sig, r).is_err() {
            // No room for its frame: as Linux does, it dies of it.
            self.end_proc(p, killed(SIGSEGV));
            return true;
        }
        let first = if reg::RESULT == reg::ARGS && !reg::ARGS_BACKWARDS {
            sig
        } else {
            0
        };
        let _ = alaya_sys::reply(rep, &alaya_sys::Msg::new(0, &[first]));
        true
    }

    fn start_handler(&mut self, t: usize, sig: u64, r: i64) -> Result<(), ()> {
        let p = self.task(t).proc;
        let act = self.proc(p).actions[sig as usize - 1];
        let th = self.task(t).thread;
        // The answer it was getting goes into its kept registers.
        alaya_sys::thread_linux_set_regs(th, reg::RESULT, &[r as u64]).map_err(|_| ())?;
        let snap = match self.task(t).snap {
            0 => {
                let s = match self.proc_mut(p).spare.pop() {
                    Some(s) => s,
                    None => {
                        let s = self.slot().map_err(|_| ())?;
                        self.proc_retype(p, Kind::Thread, 12, s).map_err(|_| ())?;
                        s
                    }
                };
                self.task_mut(t).snap = s;
                s
            }
            s => s,
        };
        alaya_sys::thread_linux_clone(snap, th, 0, 0, 0).map_err(|_| ())?;
        // Its frame: below the red zone, a siginfo and an empty context.
        let sp = alaya_sys::thread_linux_regs(th, reg::SP).map_err(|_| ())?[0];
        let info = (sp.wrapping_sub(128 + 128)) & !15;
        let uc = (info - 1024) & !15;
        let mut top = uc;
        // A thread's stack may be lazy memory not touched yet.
        self.touch_range(p, uc - 64, sp - (uc - 64));
        let mut si = [0u8; 128];
        si[..4].copy_from_slice(&(sig as u32).to_le_bytes());
        let pid = self.proc(p).pid as u32;
        si[16..20].copy_from_slice(&pid.to_le_bytes());
        si[20..24].copy_from_slice(&1000u32.to_le_bytes());
        if !self.put(p, info, &si) || !self.put(p, uc, &[0u8; 1024]) {
            return Err(());
        }
        let restorer = if act.flags & SA_RESTORER != 0 {
            act.restorer
        } else {
            0
        };
        if cfg!(target_arch = "x86_64") {
            // As if called: the return address on the stack.
            top -= 8;
            if !self.put(p, top, &restorer.to_le_bytes()) {
                return Err(());
            }
        }
        #[cfg(target_arch = "aarch64")]
        alaya_sys::thread_linux_set_regs(th, reg::LR, &[restorer]).map_err(|_| ())?;
        let (a0, a1, a2) = if act.flags & SA_SIGINFO != 0 {
            (sig, info, uc)
        } else {
            (sig, 0, 0)
        };
        let args = if reg::ARGS_BACKWARDS {
            [a2, a1, a0]
        } else {
            [a0, a1, a2]
        };
        alaya_sys::thread_linux_set_regs(th, reg::ARGS, &args).map_err(|_| ())?;
        alaya_sys::thread_linux_set_regs(th, reg::SP, &[top]).map_err(|_| ())?;
        alaya_sys::thread_linux_set_regs(th, reg::PC, &[act.handler]).map_err(|_| ())?;
        let task = self.task_mut(t);
        task.saved_mask = Some(task.mask);
        task.mask |= act.mask;
        if act.flags & SA_NODEFER == 0 {
            task.mask |= bit(sig);
        }
        task.mask &= !UNCATCHABLE;
        if act.flags & SA_RESETHAND != 0 {
            self.proc_mut(p).actions[sig as usize - 1] = Action::default();
        }
        Ok(())
    }

    /// rt_sigreturn: the kept registers come back, and so does the mask.
    pub fn sigreturn(&mut self, t: usize) -> Ans {
        let p = self.task(t).proc;
        let Some(mask) = self.task_mut(t).saved_mask.take() else {
            self.end_proc(p, killed(SIGSEGV));
            return Ans::Gone;
        };
        let (th, snap) = (self.task(t).thread, self.task(t).snap);
        let r = alaya_sys::thread_linux_regs(snap, reg::RESULT).map_or(0, |v| v[0]);
        if alaya_sys::thread_linux_clone(th, snap, 0, 0, 0).is_err() {
            self.end_proc(p, killed(SIGSEGV));
            return Ans::Gone;
        }
        self.task_mut(t).mask = mask;
        Ans::Now(r as i64)
    }

    pub fn sigaction(&mut self, p: usize, sig: u64, new: u64, old: u64, size: u64) -> i64 {
        if !(1..=64).contains(&sig) || size != 8 {
            return -e::EINVAL;
        }
        let i = sig as usize - 1;
        let cur = self.proc(p).actions[i];
        if old != 0 {
            let mut b = [0u8; 32];
            for (k, v) in [cur.handler, cur.flags, cur.restorer, cur.mask]
                .iter()
                .enumerate()
            {
                b[8 * k..8 * k + 8].copy_from_slice(&v.to_le_bytes());
            }
            if !self.put(p, old, &b) {
                return -e::EFAULT;
            }
        }
        if new != 0 {
            if bit(sig) & UNCATCHABLE != 0 {
                return -e::EINVAL;
            }
            let Some(b) = self.bytes(p, new, 32) else {
                return -e::EFAULT;
            };
            let w = |k: usize| u64::from_le_bytes(b[8 * k..8 * k + 8].try_into().unwrap());
            self.proc_mut(p).actions[i] = Action {
                handler: w(0),
                flags: w(1),
                restorer: w(2),
                mask: w(3) & !UNCATCHABLE,
            };
        }
        0
    }

    pub fn sigprocmask(&mut self, t: usize, how: u64, set: u64, old: u64, size: u64) -> i64 {
        if size != 8 {
            return -e::EINVAL;
        }
        let p = self.task(t).proc;
        let cur = self.task(t).mask;
        if old != 0 && !self.put(p, old, &cur.to_le_bytes()) {
            return -e::EFAULT;
        }
        if set == 0 {
            return 0;
        }
        let Some(s) = self.get_u64(p, set) else {
            return -e::EFAULT;
        };
        let new = match how {
            0 => cur | s,
            1 => cur & !s,
            2 => s,
            _ => return -e::EINVAL,
        };
        self.task_mut(t).mask = new & !UNCATCHABLE;
        0
    }

    /// kill(pid, sig).
    pub fn kill(&mut self, p: usize, pid: i64, sig: u64) -> i64 {
        if sig > 64 {
            return -e::EINVAL;
        }
        let targets: alloc::vec::Vec<usize> = if pid > 0 {
            match self.find_pid(pid as u64) {
                Some(q) if self.proc(q).alive() => alloc::vec![q],
                _ => return -e::ESRCH,
            }
        } else {
            // A group (0: its own) or everyone (-1), within the same job.
            let job = self.proc(p).job;
            let group = match pid {
                0 => Some(self.proc(p).pgid),
                -1 => None,
                g => Some(g.unsigned_abs()),
            };
            (0..crate::PROCS)
                .filter(|&q| {
                    self.procs[q].as_ref().is_some_and(|x| {
                        x.alive()
                            && x.job == job
                            && group.is_none_or(|g| x.pgid == g)
                            && (group.is_some() || q != p)
                    })
                })
                .collect()
        };
        if targets.is_empty() {
            return -e::ESRCH;
        }
        if sig != 0 {
            for q in targets {
                self.post(q, sig);
            }
        }
        0
    }

    /// tkill and tgkill.
    pub fn tkill(&mut self, tgid: Option<u64>, tid: u64, sig: u64) -> i64 {
        if sig > 64 {
            return -e::EINVAL;
        }
        let Some(t) = (0..crate::TASKS).find(|&t| {
            self.tasks[t]
                .as_ref()
                .is_some_and(|x| x.tid == tid && tgid.is_none_or(|g| self.proc(x.proc).pid == g))
        }) else {
            return -e::ESRCH;
        };
        if sig != 0 {
            self.post_thread(t, sig);
        }
        0
    }
}
