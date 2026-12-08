// SPDX-License-Identifier: GPL-3.0-only
//! Connections in the person's history (milestone 8b, step 4d; decisions
//! 27 and 183): every connection a program made to the internet is a
//! record of the moment it ended in, like a change to a file, so "What
//! happened?" can say "git connected to github.com, sent 2 KB, got 340
//! KB" and nothing goes out unseen.
//!
//! A record is two history values: the numbers (app, address, port,
//! kind, bytes each way), then the text (which program, 8 bytes; the
//! name it looked up, 32 bytes).

use alloc::vec::Vec;

use crate::disk::Disk;
use crate::format::{Key, word, words};
use crate::{App, Error, H_CONNECT, H_INFO, Person, Store};

/// How many past moments [`Store::connections`] looks back through at most.
const SCAN_MAX: u64 = 4096;

pub const TCP: u8 = 1;
pub const UDP: u8 = 2;

/// One connection, as the history keeps it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    pub app: App,
    pub ip: u32,
    pub port: u16,
    pub kind: u8,
    pub sent: u64,
    pub got: u64,
    /// Which program (inside the app; the Linux world names them).
    pub who: [u8; 8],
    /// The name it looked up for the address, when it did.
    pub name: [u8; 32],
}

impl Connection {
    fn numbers(&self) -> crate::format::Val {
        words(&[
            self.app,
            u64::from(self.ip) | u64::from(self.port) << 32 | u64::from(self.kind) << 48,
            self.sent,
            self.got,
        ])
    }

    fn text(&self) -> crate::format::Val {
        let mut v = [0u8; 40];
        v[..8].copy_from_slice(&self.who);
        v[8..].copy_from_slice(&self.name);
        v
    }

    fn from(n: &[u8], t: &[u8]) -> Connection {
        let a = word(n, 1);
        let mut who = [0u8; 8];
        let mut name = [0u8; 32];
        who.copy_from_slice(&t[..8]);
        name.copy_from_slice(&t[8..40]);
        Connection {
            app: word(n, 0),
            ip: a as u32,
            port: (a >> 32) as u16,
            kind: (a >> 48) as u8,
            sent: word(n, 2),
            got: word(n, 3),
            who,
            name,
        }
    }
}

impl<D: Disk> Store<D> {
    /// App `app` made connection `c` (its `app` is set here: an app
    /// records only its own).
    pub fn record_connection(
        &mut self,
        p: Person,
        app: App,
        mut c: Connection,
    ) -> Result<(), Error> {
        c.app = app;
        let b = self.branch(p)?;
        b.connections.push(c);
        b.touched = true;
        Ok(())
    }

    /// Connections, newest first, in moments below `before` (0: from the
    /// newest): (moment, time, connection). Ones not committed yet are
    /// not in it.
    pub fn connections(
        &mut self,
        p: Person,
        before: u64,
        max: usize,
    ) -> Result<Vec<(u64, u64, Connection)>, Error> {
        let Store { dev, branches, .. } = self;
        let b = branches.get_mut(&p).ok_or(Error::Locked)?;
        let mut out = Vec::new();
        let mut hi = if before == 0 {
            crate::GEN_MAX
        } else {
            before - 1
        };
        for _ in 0..SCAN_MAX {
            if out.len() >= max {
                break;
            }
            let Some((k, _)) =
                b.hist
                    .last_in(dev, &b.keys, Key::MIN, Key(hi << 8 | 0xff, u64::MAX))?
            else {
                break;
            };
            let cn = k.0 >> 8;
            let mut vals: Vec<(u64, [u8; 40])> = Vec::new();
            b.hist.range(
                dev,
                &b.keys,
                Key(cn << 8 | H_CONNECT, 0),
                Key(cn << 8 | H_CONNECT, u64::MAX),
                &mut |k, v| {
                    if k.0 & 0xff == H_CONNECT {
                        let mut x = [0u8; 40];
                        x.copy_from_slice(&v[..40]);
                        vals.push((k.1, x));
                    }
                    true
                },
            )?;
            if !vals.is_empty() {
                let mut time = 0;
                if let Some(v) = b.hist.get(dev, &b.keys, Key(cn << 8 | H_INFO, 0))? {
                    time = word(&v, 0);
                }
                let mut here = Vec::new();
                for pair in vals.chunks(2) {
                    if let [(s0, n), (s1, t)] = pair
                        && s0 % 2 == 0
                        && *s1 == s0 + 1
                    {
                        here.push(Connection::from(n, t));
                    }
                }
                for c in here.into_iter().rev() {
                    if out.len() < max {
                        out.push((cn, time, c));
                    }
                }
            }
            if cn == 0 {
                break;
            }
            hi = cn - 1;
        }
        Ok(out)
    }
}

/// The history values of a connection: numbers, then text.
pub(crate) fn values(c: &Connection) -> [crate::format::Val; 2] {
    [c.numbers(), c.text()]
}
