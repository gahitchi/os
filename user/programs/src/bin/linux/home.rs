// SPDX-License-Identifier: GPL-3.0-only
//! Linux home (milestone 8b, step 3d; decisions 164 and 179): `/home` is
//! the folder "Linux home" in the person's documents. Every file a Linux
//! program writes there is a document of the person's like any other:
//! it has history, shows in "What happened?" as made by the Linux world,
//! and undo takes it back.
//!
//! An open file is read and written a piece (4 KiB) at a time: the world
//! holds at most a few MiB of pieces of all files together and gives
//! written pieces to the store when many wait, when the file's last
//! descriptor closes, or on fsync, so a file may be far bigger than the
//! world's memory (milestone 8b, step 5c). What was written is saved
//! (made safe, one moment in history) once a second at most, so a `git
//! commit` that writes forty files is one moment, not forty.
//!
//! Alaya's store keeps names up to 32 bytes. Linux programs use longer
//! ones (git's object files have 38 letters, its packs 50): such a name
//! is kept as its first 20 bytes, `~` and 11 letters of its fingerprint,
//! and the folder's file `~long names` remembers the whole name, so the
//! program sees exactly the name it gave.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use alaya_programs::files::{self as fs, st};
use alaya_sys::say;

use crate::files::{Fd, Node, O_CLOEXEC, O_NONBLOCK};
use crate::store::Store;
use crate::{World, e};

/// The folder in the person's documents.
pub const FOLDER: &str = "Linux home";
/// The folder in Linux home that Linux programs see as `/tmp`.
pub const TMP: &str = ".tmp";
/// Each folder's table of long names.
const LONG_NAMES: &str = "~long names";
/// The store's longest name.
const NAME_MAX: usize = 32;
/// Save what was written at most this often (in clock ticks of 10 ms).
const SAVE_EVERY_MS: u64 = 1000;
/// The piece of a file the world reads and writes at once.
const PIECE: u64 = 4096;
/// Pieces held for all files together before the clean ones are let go
/// (2 MiB).
const KEEP: usize = 512;
/// Written pieces of one file are given to the store once this many
/// wait (1 MiB).
const GIVE_AT: usize = 256;
/// Pieces read from the store at once (one request's worth).
const AHEAD: u64 = (fs::XFER_BYTES as u64) / PIECE;

/// What the world holds of a Linux home file while it is open.
#[derive(Default)]
struct Held {
    /// Its size as Linux programs see it.
    size: u64,
    /// The store's bytes are right up to here (a file cut shorter and
    /// grown again reads zeros past the cut).
    valid: u64,
    /// Cut or grown without writing (ftruncate): the store is told.
    resized: bool,
    pieces: BTreeMap<u64, Box<[u8; PIECE as usize]>>,
    dirty: BTreeSet<u64>,
    /// Open file descriptions that lead to it.
    opens: u32,
}

pub struct Home {
    store: Store,
    /// "Linux home" (0: not found or made yet).
    root: Cell<u64>,
    /// Written since the last save, and when that was.
    pub unsaved: Cell<bool>,
    pub last_save: u64,
    /// Open files, by the store's number.
    held: RefCell<BTreeMap<u64, Held>>,
    /// The time of day (ns since 1970) of the request being answered,
    /// and of the first one: files and folders get times from it
    /// (step 5h: programs sweep away files that look years old, and
    /// with no times every file looked 56 years old).
    now: Cell<u64>,
    born: Cell<u64>,
    /// When each file or folder was last changed this run.
    changed: RefCell<BTreeMap<u64, u64>>,
    /// The person's private files hidden from the request being answered
    /// (step 5l): a program Alaya downloads, working directly in Linux
    /// home, finds them nowhere, as on a side copy (decision 64).
    hidden: RefCell<Vec<u64>>,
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
            unsaved: Cell::new(false),
            last_save: 0,
            held: RefCell::new(BTreeMap::new()),
            now: Cell::new(0),
            born: Cell::new(0),
            changed: RefCell::new(BTreeMap::new()),
            hidden: RefCell::new(Vec::new()),
        }
    }

    /// The time of day now (ns since 1970), for the changes that follow.
    pub fn set_now(&self, ns: u64) {
        self.now.set(ns);
        if self.born.get() == 0 {
            self.born.set(ns);
        }
    }

    /// File or folder `f` changes now.
    fn mark(&self, f: u64) {
        if self.now.get() != 0 {
            self.changed.borrow_mut().insert(f, self.now.get());
        }
    }

    /// When file or folder `f` last changed: this run's change, or the
    /// world's start for one not changed since (never older: what a
    /// program may sweep away as old is never something new).
    pub fn time(&self, f: u64) -> u64 {
        self.changed
            .borrow()
            .get(&f)
            .copied()
            .unwrap_or(self.born.get())
    }

    /// When the world started (the time of things that never change).
    pub fn born(&self) -> u64 {
        self.born.get()
    }

    /// Hide these files (and what is in them) from the requests that
    /// follow; an empty list hides nothing.
    pub fn hide(&self, files: Vec<u64>) {
        *self.hidden.borrow_mut() = files;
    }

    /// Is file or folder `f` hidden now?
    pub fn hides(&self, f: u64) -> bool {
        self.hidden.borrow().contains(&f)
    }

    /// `name` in folder `dir`, unless it is hidden.
    fn look(&self, dir: u64, name: &str) -> Result<u64, i64> {
        match self.store.lookup(dir, name).map_err(errno)? {
            f if self.hides(f) => Err(-e::ENOENT),
            f => Ok(f),
        }
    }

    /// The store, as the person logged in.
    pub fn store(&self) -> &Store {
        &self.store
    }

    /// "Linux home", found or made (the Linux world's own folder).
    pub fn root(&self) -> Result<u64, i64> {
        if self.root.get() == 0 {
            let docs = self.store.root(fs::DOCS).map_err(errno)?;
            let f = match self.store.lookup(docs, FOLDER) {
                Ok(f) => f,
                Err(st::NOT_FOUND) => self.store.mkdir(docs, FOLDER).map_err(errno)?,
                Err(x) => return Err(errno(x)),
            };
            // Linux programs' /tmp lives here (step 5h; `Files::full_path`).
            match self.store.lookup(f, &stored(TMP)) {
                Ok(_) => {}
                Err(st::NOT_FOUND) => {
                    self.store.mkdir(f, &stored(TMP)).map_err(errno)?;
                }
                Err(x) => return Err(errno(x)),
            }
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
            f = self.look(f, &stored(part))?;
            dir = self.store.stat(f).map_err(errno)?.2;
        }
        Ok((f, dir))
    }

    /// The folder holding `path`, and its last name.
    pub fn parent<'a>(&self, path: &'a str) -> Result<(u64, &'a str), i64> {
        let parts = Self::parts(path);
        let Some((&leaf, up)) = parts.split_last() else {
            return Err(-e::EEXIST);
        };
        let mut f = self.root()?;
        for part in up {
            f = self.look(f, &stored(part))?;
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
        // A hidden file's name stays taken, without saying by what.
        if !self.hidden.borrow().is_empty()
            && let Ok(f) = self.store.lookup(dir, &kept)
            && self.hides(f)
        {
            return Err(-e::EACCES);
        }
        let f = if folder {
            self.store.mkdir(dir, &kept)
        } else {
            self.store.create(dir, &kept)
        }
        .map_err(errno)?;
        if kept != name {
            self.set_long_name(dir, &kept, Some(name))?;
        }
        self.mark(dir);
        self.mark(f);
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
            .filter(|x| x.name != LONG_NAMES && !self.hides(x.file))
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
        Ok((if dir { 4096 } else { self.size_of(f)? }, dir))
    }

    /// File `f` is opened once more.
    pub fn opened(&self, f: u64) -> Result<(), i64> {
        self.with(f, |_, h| {
            h.opens += 1;
            Ok(())
        })
    }

    /// One open of file `f` closed: what was written goes to the store,
    /// and after the last, the world lets go of the file.
    pub fn closed(&self, f: u64) -> Result<(), i64> {
        let r = self.give(f);
        let mut held = self.held.borrow_mut();
        if let Some(h) = held.get_mut(&f) {
            h.opens = h.opens.saturating_sub(1);
            if h.opens == 0 {
                held.remove(&f);
            }
        }
        r
    }

    /// The size of file `f` as Linux programs see it.
    pub fn size_of(&self, f: u64) -> Result<u64, i64> {
        if let Some(h) = self.held.borrow().get(&f) {
            return Ok(h.size);
        }
        let (size, _, dir) = self.store.stat(f).map_err(errno)?;
        Ok(if dir { 4096 } else { size })
    }

    /// Do `op` with what the world holds of file `f`.
    fn with<R>(
        &self,
        f: u64,
        op: impl FnOnce(&Store, &mut Held) -> Result<R, i64>,
    ) -> Result<R, i64> {
        let mut held = self.held.borrow_mut();
        let h = match held.entry(f) {
            alloc::collections::btree_map::Entry::Occupied(o) => o.into_mut(),
            alloc::collections::btree_map::Entry::Vacant(v) => {
                let (size, _, dir) = self.store.stat(f).map_err(errno)?;
                if dir {
                    return Err(-e::EISDIR);
                }
                v.insert(Held {
                    size,
                    valid: size,
                    ..Held::default()
                })
            }
        };
        op(&self.store, h)
    }

    /// Piece `i` of a held file, read from the store if it is not held.
    fn piece<'a>(
        store: &Store,
        f: u64,
        h: &'a mut Held,
        i: u64,
        whole: bool,
    ) -> Result<&'a mut [u8; PIECE as usize], i64> {
        if !h.pieces.contains_key(&i) {
            let at = i * PIECE;
            if whole || at >= h.valid {
                h.pieces.insert(i, Box::new([0u8; PIECE as usize]));
            } else {
                // The pieces after it are read with it, up to one
                // request's worth: files are mostly read in order.
                let mut last = i;
                while last + 1 < i + AHEAD
                    && (last + 1) * PIECE < h.valid
                    && !h.pieces.contains_key(&(last + 1))
                {
                    last += 1;
                }
                let end = ((last + 1) * PIECE).min(h.valid);
                let mut buf = alloc::vec![0u8; (end - at) as usize];
                // The store may answer a read with fewer bytes than asked
                // (its own pieces): ask on for the rest, and never keep
                // zeros for bytes it did not give (step 5h: a page of
                // Claude Code's program read as zeros crashed it).
                let mut got = 0;
                while got < buf.len() {
                    let n = store
                        .read_at(f, at + got as u64, &mut buf[got..])
                        .map_err(errno)?;
                    if n == 0 {
                        say!(
                            "home: file {f} gave no bytes at {} of {}",
                            at + got as u64,
                            h.valid
                        );
                        return Err(-e::EIO);
                    }
                    got += n;
                }
                for (k, chunk) in buf.chunks(PIECE as usize).enumerate() {
                    let mut b = Box::new([0u8; PIECE as usize]);
                    b[..chunk.len()].copy_from_slice(chunk);
                    h.pieces.insert(i + k as u64, b);
                }
            }
        }
        Ok(h.pieces.get_mut(&i).unwrap())
    }

    /// Bytes of file `f` from `off` into `dst`: how many.
    pub fn read_at(&self, f: u64, off: u64, dst: &mut [u8]) -> Result<usize, i64> {
        let n = self.with(f, |store, h| {
            let end = h.size.min(off.saturating_add(dst.len() as u64));
            let mut at = off;
            while at < end {
                let i = at / PIECE;
                let from = (at % PIECE) as usize;
                let n = ((end - at) as usize).min(PIECE as usize - from);
                let p = Self::piece(store, f, h, i, false)?;
                let d = (at - off) as usize;
                dst[d..d + n].copy_from_slice(&p[from..from + n]);
                at += n as u64;
            }
            Ok(end.saturating_sub(off) as usize)
        })?;
        self.let_go()?;
        Ok(n)
    }

    /// Write `src` into file `f` at `off`.
    pub fn write_at(&self, f: u64, off: u64, src: &[u8]) -> Result<(), i64> {
        let end = off.checked_add(src.len() as u64).ok_or(-e::EFBIG)?;
        let many = self.with(f, |store, h| {
            let mut at = off;
            while at < end {
                let i = at / PIECE;
                let from = (at % PIECE) as usize;
                let n = ((end - at) as usize).min(PIECE as usize - from);
                // A piece written whole, or wholly past the file's end,
                // is not read first.
                let whole = n == PIECE as usize || i * PIECE >= h.size;
                let p = Self::piece(store, f, h, i, whole)?;
                let s = (at - off) as usize;
                p[from..from + n].copy_from_slice(&src[s..s + n]);
                h.dirty.insert(i);
                at += n as u64;
            }
            h.size = h.size.max(end);
            Ok(h.dirty.len() >= GIVE_AT)
        })?;
        self.mark(f);
        if many {
            self.give(f)?;
        }
        self.let_go()
    }

    /// Make file `f` exactly `len` bytes long.
    pub fn set_size(&self, f: u64, len: u64) -> Result<(), i64> {
        self.with(f, |_, h| {
            if len < h.size {
                let keep = len.div_ceil(PIECE);
                h.pieces.retain(|&i, _| i < keep);
                h.dirty.retain(|&i| i < keep);
                if !len.is_multiple_of(PIECE)
                    && let Some(p) = h.pieces.get_mut(&(len / PIECE))
                {
                    p[(len % PIECE) as usize..].fill(0);
                }
                h.valid = h.valid.min(len);
            }
            h.size = len;
            h.resized = true;
            Ok(())
        })?;
        self.mark(f);
        Ok(())
    }

    /// Give the written pieces of file `f` to the store.
    pub fn give(&self, f: u64) -> Result<(), i64> {
        let mut held = self.held.borrow_mut();
        let Some(h) = held.get_mut(&f) else {
            return Ok(());
        };
        if h.dirty.is_empty() && !h.resized {
            return Ok(());
        }
        // Pieces in a row go together, as much as one request carries.
        let dirty: Vec<u64> = core::mem::take(&mut h.dirty).into_iter().collect();
        let mut buf: Vec<u8> = Vec::new();
        let mut start = 0;
        let flush = |buf: &mut Vec<u8>, start: u64| -> Result<(), i64> {
            if !buf.is_empty() {
                self.store.write_at(f, start, buf).map_err(errno)?;
                buf.clear();
            }
            Ok(())
        };
        for i in dirty {
            let at = i * PIECE;
            if at >= h.size {
                continue;
            }
            if buf.is_empty() || start + buf.len() as u64 != at || buf.len() >= fs::XFER_BYTES {
                flush(&mut buf, start)?;
                start = at;
            }
            let n = (h.size - at).min(PIECE) as usize;
            buf.extend_from_slice(&h.pieces[&i][..n]);
        }
        flush(&mut buf, start)?;
        if h.resized {
            self.store.truncate(f, h.size).map_err(errno)?;
            h.resized = false;
        }
        h.valid = h.size;
        self.unsaved.set(true);
        Ok(())
    }

    /// Everything written goes to the store and is saved: Linux home is
    /// about to change under the world (a side copy starts or ends;
    /// milestone 8b, step 5f).
    pub fn give_all(&self) {
        let files: Vec<u64> = self.held.borrow().keys().copied().collect();
        for f in files {
            let _ = self.give(f);
        }
        let _ = self.store.save();
        self.unsaved.set(false);
    }

    /// Linux home changed under the world (the person kept or threw away
    /// a side copy's work): what it holds of open files is read again.
    pub fn read_again(&self) {
        for (f, h) in self.held.borrow_mut().iter_mut() {
            h.pieces.clear();
            h.dirty.clear();
            h.resized = false;
            if let Ok((size, _, _)) = self.store.stat(*f) {
                h.size = size;
                h.valid = size;
            }
        }
    }

    /// Too many pieces held: written ones go to the store, and all are
    /// let go (read again when wanted).
    fn let_go(&self) -> Result<(), i64> {
        let total: usize = self.held.borrow().values().map(|h| h.pieces.len()).sum();
        if total <= KEEP {
            return Ok(());
        }
        let files: Vec<u64> = self.held.borrow().keys().copied().collect();
        for f in files {
            self.give(f)?;
        }
        for h in self.held.borrow_mut().values_mut() {
            h.pieces.clear();
        }
        Ok(())
    }

    /// Save what was written, if a moment passed since the last save (or
    /// `now` says so).
    pub fn save_if_due(&mut self, clock: u64, ticks_per_ms: u64, force: bool) {
        if self.unsaved.get() && (force || clock >= self.last_save + SAVE_EVERY_MS * ticks_per_ms) {
            let _ = self.store.save();
            self.unsaved.set(false);
            self.last_save = clock;
        }
    }

    /// An empty file at `path` (folders made as needed; a file there is
    /// emptied): its store file.
    pub fn fresh_file(&mut self, path: &str) -> Result<u64, i64> {
        let mut at = 0;
        while let Some(i) = path[at + 1..].find('/') {
            let dir = &path[..at + 1 + i];
            if dir.len() > "/home".len() {
                let r = self.mkdir(dir);
                if r != 0 && r != -e::EEXIST {
                    return Err(r);
                }
            }
            at += 1 + i;
        }
        let id = match self.find(path) {
            Ok((id, false)) => id,
            Ok((_, true)) => return Err(-e::EISDIR),
            Err(_) => {
                let (dir, name) = self.parent(path)?;
                self.make(dir, name, false)?
            }
        };
        self.store.truncate(id, 0).map_err(errno)?;
        self.unsaved.set(true);
        self.mark(id);
        Ok(id)
    }

    pub fn mkdir(&mut self, path: &str) -> i64 {
        let r = (|| {
            let (dir, name) = self.parent(path)?;
            if let Ok(f) = self.store.lookup(dir, &stored(name)) {
                return Err(if self.hides(f) {
                    -e::EACCES
                } else {
                    -e::EEXIST
                });
            }
            self.make(dir, name, true)
        })();
        if r.is_ok() {
            self.unsaved.set(true);
        }
        r.map_or_else(|x| x, |_| 0)
    }

    /// unlink (`folder` false) or rmdir (true).
    pub fn remove(&mut self, path: &str, folder: bool) -> i64 {
        let r = (|| {
            let (dir, name) = self.parent(path)?;
            let kept = stored(name);
            let f = self.look(dir, &kept)?;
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
            self.mark(dir);
            Ok(())
        })();
        if r.is_ok() {
            self.unsaved.set(true);
        }
        r.map_or_else(|x| x, |_| 0)
    }

    /// rename: what was at `to` is replaced (a file by a file, a folder
    /// by a folder that is empty), as on Linux.
    pub fn rename(&mut self, from: &str, to: &str) -> i64 {
        let r = (|| {
            let (fdir, fname) = self.parent(from)?;
            let (tdir, tname) = self.parent(to)?;
            let (fk, tk) = (stored(fname), stored(tname));
            let f = self.look(fdir, &fk)?;
            if fdir == tdir && fk == tk {
                return Ok(());
            }
            if let Ok(t) = self.store.lookup(tdir, &tk) {
                if self.hides(t) {
                    return Err(-e::EACCES);
                }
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
            self.mark(fdir);
            self.mark(tdir);
            Ok(())
        })();
        if r.is_ok() {
            self.unsaved.set(true);
        }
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
                        home.unsaved.set(true);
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
            if let Err(x) = home.opened(id) {
                return x;
            }
            if flags & O_TRUNC != 0
                && writing
                && let Err(x) = home.set_size(id, 0)
            {
                let _ = home.closed(id);
                return x;
            }
            Node::Home {
                path: String::from(full),
                id,
            }
        };
        let o = self.files.open_node(node, flags & O_NONBLOCK != 0);
        if let Some(f) = self.files.open.get_mut(&o) {
            f.writable = writing;
            f.append = flags & O_APPEND != 0;
        }
        let r = self.add_fd(p, 0, Fd::new(o, flags & O_CLOEXEC != 0));
        if r < 0 {
            self.files.close(o);
            self.write_back();
        }
        r
    }

    /// Files whose last descriptor closed: what was written goes to the
    /// store.
    pub fn write_back(&mut self) {
        let done = core::mem::take(&mut self.files.written);
        let Some(home) = self.home.as_ref() else {
            return;
        };
        for id in done {
            let _ = home.closed(id);
        }
    }

    /// fsync: what was written goes to the store now.
    pub fn home_sync(&mut self, p: usize, fd: u64) -> i64 {
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        let Some(f) = self.files.open.get(&o) else {
            return -e::EBADF;
        };
        let Node::Home { id, .. } = &f.node else {
            return 0;
        };
        match self.home.as_ref() {
            Some(h) => h.give(*id).map_or_else(|x| x, |_| 0),
            None => -e::EIO,
        }
    }
}
