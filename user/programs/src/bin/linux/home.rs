// SPDX-License-Identifier: GPL-3.0-only
//! Linux home (milestone 8b, step 3d; decisions 164 and 179): `/home` is
//! the folder "Linux home" in the person's documents. Every file a Linux
//! program writes there is a document of the person's like any other:
//! it has history, shows in "What happened?" as made by the Linux world,
//! and undo takes it back.
//!
//! A file is read whole when it is opened and written back whole when
//! its last descriptor closes (or on fsync). What was written is saved
//! (made safe, one moment in history) once a second at most, so a `git
//! commit` that writes forty files is one moment, not forty.
//!
//! Alaya's store keeps names up to 32 bytes. Linux programs use longer
//! ones (git's object files have 38 letters, its packs 50): such a name
//! is kept as its first 20 bytes, `~` and 11 letters of its fingerprint,
//! and the folder's file `~long names` remembers the whole name, so the
//! program sees exactly the name it gave.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use alaya_programs::files::{self as fs, st};

use crate::files::{Fd, Node, O_CLOEXEC, O_NONBLOCK};
use crate::store::Store;
use crate::{World, e};

/// The folder in the person's documents.
pub const FOLDER: &str = "Linux home";
/// Each folder's table of long names.
const LONG_NAMES: &str = "~long names";
/// The store's longest name.
const NAME_MAX: usize = 32;
/// Save what was written at most this often (in clock ticks of 10 ms).
const SAVE_EVERY_MS: u64 = 1000;

pub struct Home {
    store: Store,
    /// "Linux home" (0: not found or made yet).
    root: Cell<u64>,
    /// Written since the last save, and when that was.
    pub unsaved: bool,
    pub last_save: u64,
}

/// A store answer as a Linux error.
fn errno(s: u64) -> i64 {
    match s {
        st::NOT_FOUND => -e::ENOENT,
        st::EXISTS => -e::EEXIST,
        st::FULL => -e::ENOSPC,
        st::BAD_REQUEST => -e::EACCES,
        _ => -e::EIO,
    }
}

/// The name the store keeps for `name`.
pub fn stored(name: &str) -> String {
    if name.len() <= NAME_MAX && name != LONG_NAMES {
        return String::from(name);
    }
    let mut cut = 20;
    while !name.is_char_boundary(cut) {
        cut -= 1;
    }
    let h = crate::fnv(0xcbf2_9ce4_8422_2325, name.as_bytes()) & 0xfff_ffff_ffff;
    alloc::format!("{}~{h:011x}", &name[..cut])
}

impl Home {
    pub fn new(ep: u64) -> Home {
        Home {
            store: Store::new(ep),
            root: Cell::new(0),
            unsaved: false,
            last_save: 0,
        }
    }

    /// The store, as the person logged in.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// "Linux home", found or made (the Linux world's own folder).
    fn root(&self) -> Result<u64, i64> {
        if self.root.get() == 0 {
            let docs = self.store.root(fs::DOCS).map_err(errno)?;
            let f = match self.store.lookup(docs, FOLDER) {
                Ok(f) => f,
                Err(st::NOT_FOUND) => self.store.mkdir(docs, FOLDER).map_err(errno)?,
                Err(x) => return Err(errno(x)),
            };
            self.root.set(f);
        }
        Ok(self.root.get())
    }

    /// The parts of a path under `/home`.
    fn parts(path: &str) -> Vec<&str> {
        path.strip_prefix("/home")
            .unwrap_or("")
            .split('/')
            .filter(|s| !s.is_empty())
            .collect()
    }

    /// The store file at `path` (`/home/...`) and whether it is a folder.
    pub fn find(&self, path: &str) -> Result<(u64, bool), i64> {
        let mut f = self.root()?;
        let mut dir = true;
        for part in Self::parts(path) {
            if !dir {
                return Err(-e::ENOTDIR);
            }
            f = self.store.lookup(f, &stored(part)).map_err(errno)?;
            dir = self.store.stat(f).map_err(errno)?.2;
        }
        Ok((f, dir))
    }

    /// The folder holding `path`, and its last name.
    fn parent<'a>(&self, path: &'a str) -> Result<(u64, &'a str), i64> {
        let parts = Self::parts(path);
        let Some((&leaf, up)) = parts.split_last() else {
            return Err(-e::EEXIST);
        };
        let mut f = self.root()?;
        for part in up {
            f = self.store.lookup(f, &stored(part)).map_err(errno)?;
            if !self.store.stat(f).map_err(errno)?.2 {
                return Err(-e::ENOTDIR);
            }
        }
        if leaf.len() > 255 {
            return Err(-e::ENAMETOOLONG);
        }
        Ok((f, leaf))
    }

    /// The long names of folder `dir`: (kept as, whole name).
    fn long_names(&self, dir: u64) -> Vec<(String, String)> {
        let Ok(f) = self.store.lookup(dir, LONG_NAMES) else {
            return Vec::new();
        };
        let text = self.store.read_all(f).unwrap_or_default();
        String::from_utf8_lossy(&text)
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(a, b)| (String::from(a), String::from(b)))
            .collect()
    }

    /// Remember (or, with `None`, forget) the whole name of `kept`.
    fn set_long_name(&self, dir: u64, kept: &str, whole: Option<&str>) -> Result<(), i64> {
        let mut names = self.long_names(dir);
        names.retain(|(k, _)| k != kept);
        if let Some(w) = whole {
            names.push((String::from(kept), String::from(w)));
        }
        let mut text = String::new();
        for (k, w) in &names {
            text.push_str(k);
            text.push('\t');
            text.push_str(w);
            text.push('\n');
        }
        let f = self.store.open(dir, LONG_NAMES).map_err(errno)?;
        self.store.write_all(f, text.as_bytes()).map_err(errno)
    }

    /// Make `name` (a file, or a folder) in `dir`.
    fn make(&self, dir: u64, name: &str, folder: bool) -> Result<u64, i64> {
        let kept = stored(name);
        let f = if folder {
            self.store.mkdir(dir, &kept)
        } else {
            self.store.create(dir, &kept)
        }
        .map_err(errno)?;
        if kept != name {
            self.set_long_name(dir, &kept, Some(name))?;
        }
        Ok(f)
    }

    /// What folder `path` holds: names, and whether each is a folder.
    pub fn list(&self, path: &str) -> Result<Vec<(String, bool)>, i64> {
        let (dir, is_dir) = self.find(path)?;
        if !is_dir {
            return Err(-e::ENOTDIR);
        }
        let long = self.long_names(dir);
        let entries = self.store.list(dir).map_err(errno)?;
        Ok(entries
            .into_iter()
            .filter(|x| x.name != LONG_NAMES)
            .map(|x| {
                let name = long
                    .iter()
                    .find(|(k, _)| *k == x.name)
                    .map_or(x.name.clone(), |(_, w)| w.clone());
                (name, x.is_dir)
            })
            .collect())
    }

    /// Size and whether it is a folder.
    pub fn stat(&self, path: &str) -> Result<(u64, bool), i64> {
        let (f, dir) = self.find(path)?;
        let (size, _, _) = self.store.stat(f).map_err(errno)?;
        Ok((if dir { 4096 } else { size }, dir))
    }

    pub fn read(&self, f: u64) -> Result<Vec<u8>, i64> {
        self.store.read_all(f).map_err(errno)
    }

    /// Write file `f` back whole.
    pub fn write(&mut self, f: u64, data: &[u8]) -> Result<(), i64> {
        self.store.write_all(f, data).map_err(errno)?;
        self.unsaved = true;
        Ok(())
    }

    /// Save what was written, if a moment passed since the last save (or
    /// `now` says so).
    pub fn save_if_due(&mut self, clock: u64, ticks_per_ms: u64, force: bool) {
        if self.unsaved && (force || clock >= self.last_save + SAVE_EVERY_MS * ticks_per_ms) {
            let _ = self.store.save();
            self.unsaved = false;
            self.last_save = clock;
        }
    }

    pub fn mkdir(&mut self, path: &str) -> i64 {
        let r = (|| {
            let (dir, name) = self.parent(path)?;
            if self.store.lookup(dir, &stored(name)).is_ok() {
                return Err(-e::EEXIST);
            }
            self.make(dir, name, true)
        })();
        self.unsaved |= r.is_ok();
        r.map_or_else(|x| x, |_| 0)
    }

    /// unlink (`folder` false) or rmdir (true).
    pub fn remove(&mut self, path: &str, folder: bool) -> i64 {
        let r = (|| {
            let (dir, name) = self.parent(path)?;
            let kept = stored(name);
            let f = self.store.lookup(dir, &kept).map_err(errno)?;
            let is_dir = self.store.stat(f).map_err(errno)?.2;
            if is_dir != folder {
                return Err(if folder { -e::ENOTDIR } else { -e::EISDIR });
            }
            if folder
                && self
                    .store
                    .list(f)
                    .map_err(errno)?
                    .iter()
                    .any(|x| x.name != LONG_NAMES)
            {
                return Err(-e::ENOTEMPTY);
            }
            if folder {
                let _ = self.store.remove(f, LONG_NAMES);
            }
            self.store.remove(dir, &kept).map_err(errno)?;
            if kept != name {
                self.set_long_name(dir, &kept, None)?;
            }
            Ok(())
        })();
        self.unsaved |= r.is_ok();
        r.map_or_else(|x| x, |_| 0)
    }

    /// rename: what was at `to` is replaced (a file by a file, a folder
    /// by a folder that is empty), as on Linux.
    pub fn rename(&mut self, from: &str, to: &str) -> i64 {
        let r = (|| {
            let (fdir, fname) = self.parent(from)?;
            let (tdir, tname) = self.parent(to)?;
            let (fk, tk) = (stored(fname), stored(tname));
            let f = self.store.lookup(fdir, &fk).map_err(errno)?;
            if fdir == tdir && fk == tk {
                return Ok(());
            }
            if let Ok(t) = self.store.lookup(tdir, &tk) {
                let (fd, td) = (
                    self.store.stat(f).map_err(errno)?.2,
                    self.store.stat(t).map_err(errno)?.2,
                );
                if fd != td {
                    return Err(if td { -e::EISDIR } else { -e::ENOTDIR });
                }
                if td
                    && self
                        .store
                        .list(t)
                        .map_err(errno)?
                        .iter()
                        .any(|x| x.name != LONG_NAMES)
                {
                    return Err(-e::ENOTEMPTY);
                }
                self.store.remove(tdir, &tk).map_err(errno)?;
            }
            self.store.rename(fdir, &fk, tdir, &tk).map_err(errno)?;
            if fk != fname {
                self.set_long_name(fdir, &fk, None)?;
            }
            if tk != tname {
                self.set_long_name(tdir, &tk, Some(tname))?;
            }
            Ok(())
        })();
        self.unsaved |= r.is_ok();
        r.map_or_else(|x| x, |_| 0)
    }
}

impl World {
    /// Open `full` (a path under `/home`) for process `p`.
    pub fn home_open(&mut self, p: usize, full: &str, flags: u64) -> i64 {
        const O_ACCMODE: u64 = 3;
        const O_CREAT: u64 = 0o100;
        const O_EXCL: u64 = 0o200;
        const O_TRUNC: u64 = 0o1000;
        const O_APPEND: u64 = 0o2000;
        let Some(home) = self.home.as_mut() else {
            return -e::ENOENT;
        };
        let found = home.find(full);
        let (id, dir) = match found {
            Ok(_) if flags & O_CREAT != 0 && flags & O_EXCL != 0 => return -e::EEXIST,
            Ok(x) => x,
            Err(x) if x == -e::ENOENT && flags & O_CREAT != 0 => {
                let made = home
                    .parent(full)
                    .and_then(|(dir, name)| home.make(dir, name, false));
                match made {
                    Ok(f) => {
                        home.unsaved = true;
                        (f, false)
                    }
                    Err(x) => return x,
                }
            }
            Err(x) => return x,
        };
        let writing = flags & O_ACCMODE != 0;
        let node = if dir {
            if writing {
                return -e::EISDIR;
            }
            Node::Dir(String::from(full))
        } else {
            let data = if flags & O_TRUNC != 0 && writing {
                Vec::new()
            } else {
                match home.read(id) {
                    Ok(d) => d,
                    Err(x) => return x,
                }
            };
            Node::Home {
                path: String::from(full),
                id,
                data,
            }
        };
        let o = self.files.open_node(node, flags & O_NONBLOCK != 0);
        if let Some(f) = self.files.open.get_mut(&o) {
            f.writable = writing;
            f.append = flags & O_APPEND != 0;
            // Made empty: written back even if nothing else is written.
            f.dirty = writing && flags & O_TRUNC != 0;
        }
        let r = self.add_fd(p, 0, Fd::new(o, flags & O_CLOEXEC != 0));
        if r < 0 {
            self.files.close(o);
        }
        r
    }

    /// Files whose last descriptor closed: written back.
    pub fn write_back(&mut self) {
        let done = core::mem::take(&mut self.files.written);
        let Some(home) = self.home.as_mut() else {
            return;
        };
        for (id, data) in done {
            let _ = home.write(id, &data);
        }
    }

    /// fsync: written back now.
    pub fn home_sync(&mut self, p: usize, fd: u64) -> i64 {
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        let Some(f) = self.files.open.get_mut(&o) else {
            return -e::EBADF;
        };
        let Node::Home { id, data, .. } = &f.node else {
            return 0;
        };
        if !f.dirty {
            return 0;
        }
        f.dirty = false;
        let (id, data) = (*id, data.clone());
        match self.home.as_mut() {
            Some(h) => h.write(id, &data).map_or_else(|x| x, |_| 0),
            None => -e::EIO,
        }
    }
}
