// SPDX-License-Identifier: GPL-3.0-only
//! Places an approved program may reach (decision 173, "after approval";
//! decision 191).
//!
//! A program Alaya downloads (Claude Code) starts only after the person
//! approved its rules, and those rules name where its maker says it
//! connects. From then on, everything it and the programs it starts try
//! to reach is checked against that list: a connection to a place not on
//! it is **held**, and Alaya's desktop asks the person ("Claude Code
//! wants to connect to example.com, port 443. Allow it for this run?").
//! The program waits, as it would for a slow network. Yes lets that place
//! through until the program ends; no answers as a firewall would
//! ("operation not permitted"), and the program is not asked about it
//! again in this run.
//!
//! A place is the name the program looked up for that address (the world
//! sees every name answer pass through), or the address itself when it
//! looked up none. Name lookups themselves always go through: they say
//! only which name, to Alaya's own names server.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use alaya_programs::desktop::{self as dk, program_rules as pr};
use alaya_programs::linux as lx;
use alaya_sys::say;

use crate::{Ans, Block, World, e};

/// Milliseconds between looks at the person's answer.
const LOOK_MS: u64 = 100;
/// Milliseconds between asking the store which files are private.
const PRIVATE_MS: u64 = 1000;

/// What may happen to a connection.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Go,
    /// Held: the person is being asked.
    Wait,
    No,
}

/// One question to the person.
struct Held {
    place: String,
    port: u16,
    ip: u32,
    /// Not a place: a private file of the person's it asked for by name
    /// (decision 64).
    file: Option<u64>,
    ticket: u64,
    /// The desktop shows it.
    shown: bool,
    /// When to look (or try to show it) again.
    next_ms: u64,
}

/// The places one approved run may reach.
pub struct Guard {
    which: usize,
    window: u64,
    /// The person said yes to these, for this run.
    allowed: Vec<String>,
    /// And no to these.
    refused: Vec<String>,
    /// Private files the person did not hand over, this run.
    kept_back: Vec<u64>,
    /// It works directly in Linux home, not on a side copy (step 5l):
    /// the world itself hides the person's private files from it.
    direct: bool,
    /// Private files the person handed over, this run (direct only; on
    /// a side copy the store keeps them with the job).
    handed: Vec<u64>,
    /// The person's private files, as the store last said, and when to
    /// ask again (a file marked private meanwhile is hidden soon after).
    private: Vec<u64>,
    private_next_ms: u64,
    held: Option<Held>,
}

impl Guard {
    pub fn new(which: usize, window: u64, direct: bool) -> Guard {
        Guard {
            which,
            window,
            allowed: Vec::new(),
            refused: Vec::new(),
            kept_back: Vec::new(),
            direct,
            handed: Vec::new(),
            private: Vec::new(),
            private_next_ms: 0,
            held: None,
        }
    }
}

/// `ip` as people write it.
pub fn dotted(ip: u32) -> String {
    let b = ip.to_be_bytes();
    alloc::format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
}

/// What the guard says about `place`, without asking anyone.
fn known(g: &Guard, place: &str) -> Option<Verdict> {
    let same = |x: &str| x.eq_ignore_ascii_case(place);
    if lx::maker_places(g.which).any(same) || g.allowed.iter().any(|x| same(x)) {
        Some(Verdict::Go)
    } else if g.refused.iter().any(|x| same(x)) {
        Some(Verdict::No)
    } else {
        None
    }
}

impl World {
    /// May process `p` reach `ip`, port `port`? Its connection waits
    /// while the person is asked.
    pub fn guard(&mut self, p: usize, ip: u32, port: u16) -> Verdict {
        let j = self.proc(p).job;
        let place = self
            .net
            .as_ref()
            .and_then(|n| n.name_of(ip))
            .map_or_else(|| dotted(ip), ToString::to_string);
        let Some(g) = self.jobs[j].as_mut().and_then(|x| x.guard.as_mut()) else {
            return Verdict::Go;
        };
        if let Some(v) = known(g, &place) {
            return v;
        }
        let now = alaya_sys::rt::now_ms();
        match &g.held {
            // One question at a time: another place waits its turn.
            Some(h) if h.file.is_some() || !h.place.eq_ignore_ascii_case(&place) => {
                return Verdict::Wait;
            }
            Some(h) if now < h.next_ms => return Verdict::Wait,
            Some(_) => {}
            None => {
                self.tickets += 1;
                let ticket = self.tickets;
                say!(
                    "{} wants {place} port {port}, not on its maker's list: held, asking you",
                    lx::PROGRAMS[g.which].name
                );
                g.held = Some(Held {
                    place: place.clone(),
                    port,
                    ip,
                    file: None,
                    ticket,
                    shown: false,
                    next_ms: 0,
                });
            }
        }
        self.look_at_hold(j)
    }

    /// Show job `j`'s question, or look at the person's answer.
    fn look_at_hold(&mut self, j: usize) -> Verdict {
        let Some(g) = self.jobs[j].as_mut().and_then(|x| x.guard.as_mut()) else {
            return Verdict::Go;
        };
        let (which, window) = (g.which, g.window);
        let Some(h) = g.held.as_mut() else {
            return Verdict::Go;
        };
        h.next_ms = alaya_sys::rt::now_ms() + LOOK_MS;
        let (ticket, shown) = (h.ticket, h.shown);
        if shown {
            let r = self.desktop_ask(&[pr::HELD, ticket]);
            let g = self.jobs[j]
                .as_mut()
                .and_then(|x| x.guard.as_mut())
                .unwrap();
            if r[0] != dk::OK {
                // Its question is not up (any more): show it again.
                g.held.as_mut().unwrap().shown = false;
                return Verdict::Wait;
            }
            let v = match r[1] {
                pr::YES => Verdict::Go,
                pr::NO => Verdict::No,
                _ => return Verdict::Wait,
            };
            let h = g.held.take().unwrap();
            if let Some(f) = h.file {
                // Handed over: the store shows it to the job from now on
                // (the desktop told it). Kept back: "no such file".
                say!(
                    "{}: you {} {}",
                    lx::PROGRAMS[which].name,
                    if v == Verdict::Go {
                        "handed over your private file"
                    } else {
                        "kept back your private file"
                    },
                    h.place
                );
                if v == Verdict::No {
                    g.kept_back.push(f);
                } else if !g.handed.contains(&f) {
                    g.handed.push(f);
                }
                return v;
            }
            say!(
                "{}: you {} {} port {}",
                lx::PROGRAMS[which].name,
                if v == Verdict::Go {
                    "allowed"
                } else {
                    "did not allow"
                },
                h.place,
                h.port
            );
            if v == Verdict::Go {
                g.allowed.push(h.place);
            } else {
                g.refused.push(h.place);
            }
            return v;
        }
        let (name, ip, port) = match h.file {
            Some(f) => (h.place.clone(), f, u64::from(h.port) | pr::HOLD_FILE << 32),
            None => (h.place.clone(), u64::from(h.ip), u64::from(h.port)),
        };
        let b = name.as_bytes();
        let b = &b[..b.len().min(pr::NAME_MAX)];
        for (k, part) in b.chunks(24).enumerate() {
            let words: [u64; 3] = lx::pack(part);
            let r = self.desktop_ask(&[
                pr::HOLD_NAME,
                (k * 24) as u64,
                part.len() as u64,
                words[0],
                words[1],
                words[2],
            ]);
            if r[0] != dk::OK {
                return Verdict::Wait;
            }
        }
        let r = self.desktop_ask(&[pr::HOLD, ticket, which as u64, ip, port, window]);
        if r[0] == dk::OK
            && let Some(h) = self.jobs[j]
                .as_mut()
                .and_then(|x| x.guard.as_mut())
                .and_then(|g| g.held.as_mut())
        {
            h.shown = true;
        }
        Verdict::Wait
    }

    /// Process `p` names `path` (from `dirfd`): if it is a private file
    /// of the person's hidden from its approved program (by its side
    /// copy, or by the world when it works directly), the
    /// request waits while Alaya asks the person to hand it over
    /// (decision 64). The answer for now, or none to go on as usual.
    pub fn private_asked(&mut self, p: usize, dirfd: u64, path: u64) -> Option<Ans> {
        let j = self.proc(p).job;
        self.jobs[j].as_ref()?.guard.as_ref()?;
        let full = self.at_path(p, dirfd, path).ok()?;
        if !full.starts_with("/home/") {
            return None;
        }
        let home = self.home.as_ref()?;
        if home.find(&full) != Err(-e::ENOENT) {
            return None;
        }
        let (dir, leaf) = home.parent(&full).ok()?;
        let direct = self.jobs[j].as_ref()?.guard.as_ref()?.direct;
        let f = if direct {
            // Hidden by the world itself (step 5l): one of the person's
            // private files, not handed over yet.
            let f = home.store().lookup(dir, &crate::home::stored(leaf)).ok()?;
            home.hides(f).then_some(f)?
        } else {
            home.store().job_private(dir, leaf).ok()??
        };
        let g = self.jobs[j].as_mut()?.guard.as_mut()?;
        if g.kept_back.contains(&f) {
            return None;
        }
        // One question at a time: another waits its turn.
        if let Some(h) = &g.held {
            if h.file == Some(f) {
                return Some(self.answer_hold(j));
            }
            return Some(Ans::Wait(Block::Retry));
        }
        self.tickets += 1;
        let ticket = self.tickets;
        say!(
            "{} wants your private file {leaf}: held, asking you",
            lx::PROGRAMS[g.which].name
        );
        g.held = Some(Held {
            place: String::from(leaf),
            port: 0,
            ip: 0,
            file: Some(f),
            ticket,
            shown: false,
            next_ms: 0,
        });
        Some(self.answer_hold(j))
    }

    /// Look at a held private file's question: go on once answered (the
    /// request runs again and finds the file, or does not).
    fn answer_hold(&mut self, j: usize) -> Ans {
        let due = self.jobs[j]
            .as_ref()
            .and_then(|x| x.guard.as_ref())
            .and_then(|g| g.held.as_ref())
            .is_none_or(|h| alaya_sys::rt::now_ms() >= h.next_ms);
        if due {
            // Answered: the request, asked again, finds the file handed
            // over, or is told "no such file".
            let _ = self.look_at_hold(j);
        }
        Ans::Wait(Block::Retry)
    }

    /// The person's private files to hide from process `p`'s request:
    /// none, unless it runs for a program Alaya downloaded that works
    /// directly in Linux home (step 5l; decision 64). On a side copy the
    /// store hides them itself.
    pub fn hidden_for(&mut self, p: usize) -> Vec<u64> {
        let j = self.proc(p).job;
        let Some(home) = self.home.as_ref() else {
            return Vec::new();
        };
        let Some(g) = self.jobs[j].as_mut().and_then(|x| x.guard.as_mut()) else {
            return Vec::new();
        };
        if !g.direct {
            return Vec::new();
        }
        let now = alaya_sys::rt::now_ms();
        if now >= g.private_next_ms {
            match home.store().private_files() {
                Ok(v) => g.private = v,
                // Not known: hide what was private before.
                Err(x) => say!("private files not known ({x}): hiding the last list"),
            }
            g.private_next_ms = now + PRIVATE_MS;
        }
        g.private
            .iter()
            .filter(|f| !g.handed.contains(f))
            .copied()
            .collect()
    }

    /// Job `j` ended: a question still up for it goes away.
    pub fn guard_ended(&mut self, guard: Option<Guard>) {
        if let Some(h) = guard.and_then(|g| g.held).filter(|h| h.shown) {
            let _ = self.desktop_ask(&[pr::HOLD_GONE, h.ticket]);
        }
    }
}
