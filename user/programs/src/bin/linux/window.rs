// SPDX-License-Identifier: GPL-3.0-only
//! Alaya's terminal app runs Linux programs (milestone 8b, step 3b;
//! decision 177).
//!
//! The terminal app has no Linux of its own: it asks the world to start
//! a program from `/bin` in a new terminal pair. The world holds the
//! window end for it. What the person types goes in at that end, through
//! the same line editor a Linux program's own terminal window would use
//! (so Backspace, Ctrl+C and raw mode behave exactly as on Linux), and
//! what the program prints comes back out of it for the app to show.
//!
//! A session ends when its program and everything it started ended and
//! the app has read all there was to show; closing the window ends its
//! programs (decision 168).

use alloc::string::String;
use alloc::vec::Vec;

use alaya_programs::linux as lx;
use alaya_sys::{Error, Msg, say};

use crate::files::{self, Fd, Node};
use crate::signals::{SIGHUP, SIGWINCH};
use crate::{World, killed};

/// Sessions the terminal app may have at once.
const SESSIONS: usize = 4;
/// The longest command line.
const LINE_MAX: usize = 1024;

/// A Linux program the terminal app runs.
pub struct Session {
    id: u64,
    pty: u64,
    /// The window end, held by the world for the app.
    master: u64,
    job: Option<usize>,
    /// How it ended (exit code, 128 + signal), once it did.
    pub code: Option<u64>,
    /// On a side copy of Linux home (step 5f).
    side: bool,
    /// The terminal app's window.
    window: u64,
}

/// What starting a command line did.
pub enum Started {
    Session(u64),
    /// A program Alaya downloads: the person sees its rules first.
    Rules(u64),
}

/// The terminal app's sessions and the command line it is putting
/// together.
#[derive(Default)]
pub struct Windows {
    pub sessions: Vec<Session>,
    line: Vec<u8>,
    next: u64,
}

impl World {
    /// A request from the terminal app: answer it at once through `rep`.
    pub fn window_request(&mut self, rep: u64, label: u64, w: [u64; 6]) {
        let ok = |words: &[u64]| Msg::new(lx::T_OK, words);
        let answer = match label {
            lx::T_ADD => {
                let n = (w[0] as usize).min(lx::T_ADD_MAX);
                let mut b = [0u8; lx::T_ADD_MAX];
                lx::unpack(&w[1..], &mut b[..n]);
                if self.windows.line.len() + n > LINE_MAX {
                    Msg::new(lx::BAD, &[])
                } else {
                    self.windows.line.extend_from_slice(&b[..n]);
                    ok(&[])
                }
            }
            lx::T_START => {
                let line = core::mem::take(&mut self.windows.line);
                match self.start_session(&line, w[0], w[1], w[2], w[3]) {
                    Ok(Started::Session(id)) => ok(&[id]),
                    Ok(Started::Rules(ticket)) => Msg::new(lx::T_RULES, &[ticket]),
                    Err(Some(Error::NoMemory)) => Msg::new(lx::BUSY, &[]),
                    Err(Some(_)) => Msg::new(lx::BAD, &[]),
                    Err(None) => Msg::new(lx::T_NOT_FOUND, &[]),
                }
            }
            lx::T_TYPE => match self.session(w[0]) {
                Some(s) => {
                    let n = (w[1] as usize).min(lx::T_TYPE_MAX);
                    let mut b = [0u8; lx::T_TYPE_MAX];
                    lx::unpack(&w[2..], &mut b[..n]);
                    let pty = self.windows.sessions[s].pty;
                    ok(&[self.window_type(pty, &b[..n]) as u64])
                }
                None => Msg::new(lx::BAD, &[]),
            },
            lx::T_READ => match self.session(w[0]) {
                Some(s) => {
                    let (n, b, done) = self.window_take(s);
                    let words: [u64; 5] = lx::pack(&b[..n]);
                    let mut all = [0u64; 6];
                    all[0] = n as u64 | done.map_or(0, |c| 1 << 16 | c << 24);
                    all[1..].copy_from_slice(&words);
                    ok(&all)
                }
                None => Msg::new(lx::BAD, &[]),
            },
            lx::T_SIZE => match self.session(w[0]) {
                Some(s) => {
                    let pty = self.windows.sessions[s].pty;
                    self.window_size(pty, w[1], w[2]);
                    ok(&[])
                }
                None => Msg::new(lx::BAD, &[]),
            },
            lx::T_CLOSE => match self.session(w[0]) {
                Some(s) => {
                    self.end_session(s);
                    ok(&[])
                }
                None => Msg::new(lx::BAD, &[]),
            },
            lx::T_RESET => {
                while !self.windows.sessions.is_empty() {
                    self.end_session(0);
                }
                self.windows.line.clear();
                ok(&[])
            }
            _ => Msg::new(lx::BAD, &[]),
        };
        let _ = alaya_sys::reply(rep, &answer);
    }

    fn session(&self, id: u64) -> Option<usize> {
        self.windows.sessions.iter().position(|s| s.id == id)
    }

    /// Start `line` (a program in `/bin`, or one Alaya downloads, then its
    /// arguments) in a new terminal pair. `Err(None)`: no such program. A
    /// downloaded program answers [`Started::Rules`] until the terminal
    /// comes back with the ticket the person approved (step 5f).
    fn start_session(
        &mut self,
        line: &[u8],
        cols: u64,
        rows: u64,
        window: u64,
        ticket: u64,
    ) -> Result<Started, Option<Error>> {
        let text = core::str::from_utf8(line).map_err(|_| Some(Error::InvalidArgument))?;
        let argv: Vec<String> = text.split_whitespace().map(String::from).collect();
        let first = argv.first().ok_or(Some(Error::InvalidArgument))?;
        let name = String::from(first.strip_prefix("/bin/").unwrap_or(first));
        if self.windows.sessions.len() >= SESSIONS {
            return Err(Some(Error::NoMemory));
        }
        let mut env: Vec<String> = lx::ENV.iter().map(|s| String::from(*s)).collect();
        // What the app understands of a terminal's control codes: plain
        // text, new lines, Backspace, a few colours (it skips the rest).
        env.push(String::from("TERM=dumb"));
        let mut head = Vec::new();
        let (exe, image, home, len, side, guarded) = match files::program(&name) {
            Some(image) => {
                let mut exe = String::from("/bin/");
                exe.push_str(&name);
                (exe, Some(image), None, image.len(), false, None)
            }
            None => {
                let which = self.program_named(&name).ok_or(None)?;
                if ticket == 0 {
                    return self.ask_rules(which, window).map(Started::Rules);
                }
                let side = self.rules_taken(which, ticket)?;
                let (path, h, id, len) = self.installed_image(which).map_err(Some)?;
                head = h;
                for x in crate::install::SOURCES[which].env {
                    if !env.iter().any(|y| y == x) {
                        env.push(String::from(*x));
                    }
                }
                if side {
                    // Its work goes to a side copy of Linux home from now.
                    self.side_copy().map_err(Some)?;
                }
                (path, None, Some(id), len, side, Some(which))
            }
        };
        let pty = self.new_window_pty().ok_or(Some(Error::NoMemory))?;
        self.window_size(pty, cols, rows);
        let master = self.files.open_node(Node::PtyMaster(pty), true);
        let slave = self.files.open_node(Node::PtySlave(pty), false);
        self.files.share(slave, 2);
        let fds = alloc::vec![Some(Fd::new(slave, false)); 3];
        let started = self.start_program(
            name,
            &exe,
            crate::Image {
                bytes: image.unwrap_or(&head),
                home,
                len,
            },
            &argv,
            &env,
            fds,
            None,
        );
        let (j, p) = match started {
            Ok(x) => x,
            Err(e) => {
                self.files.close(master);
                if side {
                    self.side_ended(window);
                }
                return Err(Some(e));
            }
        };
        // Where it may connect: its maker's list, then what the person
        // allows (decision 173).
        if let (Some(which), Some(job)) = (guarded, self.jobs[j].as_mut()) {
            job.guard = Some(crate::guard::Guard::new(which, window, !side));
        }
        // It leads its own session, and this terminal is its terminal.
        let pid = self.proc(p).pid;
        self.proc_mut(p).ctty = Some(pty);
        if let Some(t) = self.files.ptys.get_mut(&pty) {
            t.opened = true;
            t.sid = pid;
            t.fg = pid;
        }
        self.windows.next += 1;
        let id = self.windows.next;
        self.windows.sessions.push(Session {
            id,
            pty,
            master,
            job: Some(j),
            code: None,
            side,
            window,
        });
        say!("terminal session {id}: {text}");
        Ok(Started::Session(id))
    }

    /// Job `j` ended with `code`: its session (if a terminal app's) shows
    /// what is left, then says so. Returns whether it was a session's.
    pub fn session_ended(&mut self, j: usize, code: u64) -> bool {
        match self.windows.sessions.iter_mut().find(|s| s.job == Some(j)) {
            Some(s) => {
                s.job = None;
                s.code = Some(code);
                true
            }
            None => false,
        }
    }

    /// Session `s` ends now: its window end closes (the program in front
    /// hears SIGHUP), and its programs end.
    fn end_session(&mut self, s: usize) {
        if let Some(j) = self.windows.sessions[s].job {
            let root = self.jobs[j].as_ref().map(|x| x.root);
            if let Some(p) = root.and_then(|pid| self.find_pid(pid)) {
                self.end_proc(p, killed(SIGHUP));
            }
        }
        let s = self.windows.sessions.remove(s);
        self.files.close(s.master);
        if s.side {
            self.side_ended(s.window);
        }
        say!("terminal session {} closed", s.id);
    }

    /// Up to [`lx::T_READ_MAX`] bytes session `s` has to show, and its
    /// exit code once it ended and nothing is left (the session is gone
    /// then).
    fn window_take(&mut self, s: usize) -> (usize, [u8; lx::T_READ_MAX], Option<u64>) {
        let mut b = [0u8; lx::T_READ_MAX];
        let pty = self.windows.sessions[s].pty;
        let n = match self.files.ptys.get_mut(&pty) {
            Some(t) => {
                let got = t.take_out(lx::T_READ_MAX);
                b[..got.len()].copy_from_slice(&got);
                got.len()
            }
            None => 0,
        };
        let code = self.windows.sessions[s].code;
        if n == 0
            && let Some(c) = code
        {
            let s = self.windows.sessions.remove(s);
            self.files.close(s.master);
            if s.side {
                self.side_ended(s.window);
            }
            return (0, b, Some(c));
        }
        (n, b, None)
    }

    /// The person typed `keys` into terminal `pty`: how many were taken.
    fn window_type(&mut self, pty: u64, keys: &[u8]) -> usize {
        let mut sigs = Vec::new();
        let Some(t) = self.files.ptys.get_mut(&pty) else {
            return 0;
        };
        let n = t.type_keys(keys, &mut sigs);
        let fg = t.fg;
        for sig in sigs {
            self.signal_group(fg, sig);
        }
        n
    }

    /// Terminal `pty`'s window is now `cols` by `rows`: the program in
    /// front hears SIGWINCH if that changed.
    fn window_size(&mut self, pty: u64, cols: u64, rows: u64) {
        let Some(t) = self.files.ptys.get_mut(&pty) else {
            return;
        };
        if t.resize(cols.min(999) as u16, rows.min(999) as u16) {
            let fg = t.fg;
            self.signal_group(fg, SIGWINCH);
        }
    }

    /// A new terminal pair for a session, unlocked (the world opens its
    /// program end itself).
    fn new_window_pty(&mut self) -> Option<u64> {
        let used: alloc::collections::BTreeSet<u32> =
            self.files.ptys.values().map(|x| x.index).collect();
        let index = (0..crate::tty::PTYS).find(|n| !used.contains(n))?;
        let id = self.files.new_pty(index);
        self.files.ptys.get_mut(&id).unwrap().locked = false;
        Some(id)
    }
}
