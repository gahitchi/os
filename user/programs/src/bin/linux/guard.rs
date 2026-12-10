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

use crate::World;

/// Milliseconds between looks at the person's answer.
const LOOK_MS: u64 = 100;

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
    held: Option<Held>,
}

impl Guard {
    pub fn new(which: usize, window: u64) -> Guard {
        Guard {
            which,
            window,
            allowed: Vec::new(),
            refused: Vec::new(),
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
            Some(h) if !h.place.eq_ignore_ascii_case(&place) => return Verdict::Wait,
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
        let (name, ip, port) = (h.place.clone(), h.ip, h.port);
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
        let r = self.desktop_ask(&[
            pr::HOLD,
            ticket,
            which as u64,
            u64::from(ip),
            u64::from(port),
            window,
        ]);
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

    /// Job `j` ended: a question still up for it goes away.
    pub fn guard_ended(&mut self, guard: Option<Guard>) {
        if let Some(h) = guard.and_then(|g| g.held).filter(|h| h.shown) {
            let _ = self.desktop_ask(&[pr::HOLD_GONE, h.ticket]);
        }
    }
}
