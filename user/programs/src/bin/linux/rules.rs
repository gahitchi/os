// SPDX-License-Identifier: GPL-3.0-only
//! Claude Code's rules screen (milestone 8b, step 5f; decisions 64, 173
//! and 190).
//!
//! A program Alaya downloads for the Linux world (Claude Code, or the
//! test publisher's program in the checks) never starts just because the
//! terminal named it. The world asks the desktop to show the person its
//! rules first: who made it, what it may change, what stays protected,
//! where it connects, and how its work is kept. The terminal only carries
//! a ticket; before the program starts, the world asks the desktop itself
//! whether that ticket was approved, and how.
//!
//! On a **side copy**, the world asks the desktop to start the Linux
//! world's job on Linux home: from then on everything Linux programs
//! write there goes to a copy, the person's private files in it are
//! invisible, and when the program ends Alaya's checks run and the person
//! keeps the work or throws it away (decision 117). **Directly**, every
//! change is a version in the person's history, with undo, as for any
//! Linux program.

use alloc::string::String;
use alloc::vec::Vec;

use alaya_programs::desktop::{self as dk, program_rules as pr};
use alaya_programs::linux as lx;
use alaya_sys::{Caps, Error, Msg, say};

use crate::World;
use crate::install::SOURCES;

/// Clock ticks (10 ms) between looks at whether a side copy's work was
/// settled.
const WATCH_TICKS: u32 = 50;

/// A version's numbers, for "newest".
fn version_key(v: &str) -> Vec<u64> {
    v.split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .map(|p| p.parse().unwrap_or(0))
        .collect()
}

impl World {
    fn desktop_call(&self, words: &[u64]) -> [u64; 6] {
        alaya_sys::ipc_call(
            self.desktop,
            &Msg::new(dk::PROGRAM_RULES, words),
            Caps::default(),
        )
        .map_or([u64::MAX; 6], |m| m.words)
    }

    /// The downloaded program the terminal knows as `name`: one already
    /// on this computer first.
    pub fn program_named(&mut self, name: &str) -> Option<usize> {
        let named: Vec<usize> = (0..SOURCES.len())
            .filter(|&k| lx::PROGRAMS.get(k).is_some_and(|p| p.command == name))
            .collect();
        named
            .iter()
            .copied()
            .find(|&k| self.find_installed(k).is_some())
            .or_else(|| named.first().copied())
    }

    /// Where source `which`'s program is in Linux home, if it is: the
    /// newest version there (also after Alaya started again).
    pub fn find_installed(&mut self, which: usize) -> Option<String> {
        if let Some(p) = &self.installed[which] {
            return Some(p.clone());
        }
        let home = self.home.as_ref()?;
        let folder = SOURCES[which].folder;
        let newest = home
            .list(folder)
            .ok()?
            .into_iter()
            .filter(|(n, dir)| !dir && n != "download.part")
            .max_by(|a, b| version_key(&a.0).cmp(&version_key(&b.0)))?;
        let path = alloc::format!("{folder}/{}", newest.0);
        self.installed[which] = Some(path.clone());
        Some(path)
    }

    /// Ask the desktop to show program `which`'s rules over the
    /// terminal's `window`: the ticket the answer will carry.
    pub fn ask_rules(&mut self, which: usize, window: u64) -> Result<u64, Option<Error>> {
        self.tickets += 1;
        let ticket = self.tickets;
        let here = u64::from(self.find_installed(which).is_some());
        let r = self.desktop_call(&[pr::ASK, ticket, which as u64, here, window]);
        if r[0] != dk::OK {
            say!("the desktop did not show the rules ({})", r[0]);
            return Err(Some(Error::InvalidArgument));
        }
        say!("{}: the rules are on the screen", lx::PROGRAMS[which].name);
        Ok(ticket)
    }

    /// The desktop's word on `ticket`: whether it works on a side copy.
    /// Refused unless the person approved exactly this.
    pub fn rules_taken(&mut self, which: usize, ticket: u64) -> Result<bool, Option<Error>> {
        let r = self.desktop_call(&[pr::TAKE, ticket, which as u64]);
        if r[0] != dk::OK {
            say!("{}: not approved, not started", lx::PROGRAMS[which].name);
            return Err(Some(Error::InvalidArgument));
        }
        let side = r[1] == pr::SIDE;
        say!(
            "{}: approved, {}",
            lx::PROGRAMS[which].name,
            if side {
                "on a side copy of Linux home"
            } else {
                "directly in Linux home"
            }
        );
        Ok(side)
    }

    /// Program `which`, fetched first if it is not here yet: its path,
    /// its first part (the headers), its store file and size.
    pub fn installed_image(
        &mut self,
        which: usize,
    ) -> Result<(String, Vec<u8>, u64, usize), Error> {
        let path = match self.find_installed(which) {
            Some(p) => p,
            None => {
                say!("{}: fetching it first", lx::PROGRAMS[which].name);
                let r = self.install(which);
                if r[0] != 0 {
                    return Err(Error::InvalidArgument);
                }
                self.installed[which]
                    .clone()
                    .ok_or(Error::InvalidArgument)?
            }
        };
        let home = self.home.as_ref().ok_or(Error::InvalidArgument)?;
        let (id, dir) = home.find(&path).map_err(|_| Error::InvalidArgument)?;
        if dir {
            return Err(Error::InvalidArgument);
        }
        let len = home.size_of(id).map_err(|_| Error::InvalidArgument)?;
        // Its headers are in its first part; the rest is read on first
        // touch.
        let mut head = alloc::vec![0u8; len.min(64 << 10) as usize];
        home.read_at(id, 0, &mut head)
            .map_err(|_| Error::InvalidArgument)?;
        Ok((path, head, id, len as usize))
    }

    /// The person chose a side copy: everything written so far is saved,
    /// and the desktop starts the job (Linux home is the job's folder).
    pub fn side_copy(&mut self) -> Result<(), Error> {
        let home = self.home.as_ref().ok_or(Error::InvalidArgument)?;
        home.root().map_err(|_| Error::InvalidArgument)?;
        home.give_all();
        let r = self.desktop_call(&[pr::SIDE_START]);
        if r[0] != dk::OK {
            say!("the side copy did not start ({})", r[0]);
            return Err(Error::InvalidArgument);
        }
        home.read_again();
        say!("Linux home: a side copy from now on");
        Ok(())
    }

    /// A side copy's program ended: its work is saved, the job is done
    /// (nothing more changes), and the desktop shows what Alaya's checks
    /// found, over the terminal's `window`.
    pub fn side_ended(&mut self, window: u64) {
        let Some(home) = self.home.as_ref() else {
            return;
        };
        home.give_all();
        let _ = home.store().job_done();
        let r = self.desktop_call(&[pr::DONE, window]);
        say!(
            "Linux home: the side copy's program ended; Alaya checks its work ({})",
            r[0]
        );
        self.job_watch = Some(WATCH_TICKS);
    }

    /// Once the person kept or threw away a side copy's work, Linux home
    /// is the person's own again: read it again.
    pub fn watch_job(&mut self) {
        let Some(n) = self.job_watch else {
            return;
        };
        if n > 0 {
            self.job_watch = Some(n - 1);
            return;
        }
        let Some(home) = self.home.as_ref() else {
            self.job_watch = None;
            return;
        };
        match home.store().job() {
            Ok(Some(_)) => self.job_watch = Some(WATCH_TICKS),
            Ok(None) => {
                home.read_again();
                self.job_watch = None;
                say!("Linux home: your own again");
            }
            Err(_) => self.job_watch = None,
        }
    }
}
