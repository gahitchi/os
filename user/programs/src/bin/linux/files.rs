// SPDX-License-Identifier: GPL-3.0-only
//! Descriptors, pipes and the files the Linux world shows (milestone 8b,
//! step 2): `/bin` holds the Linux programs the world carries, `/proc`
//! describes the running processes, and `/dev/null` is empty. Linux home
//! (a folder in the person's documents) comes next.
//!
//! Each pipe also carries what went into it (decision 169): a process
//! that reads from a pipe has read whatever the writers had read.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use crate::{Ans, Block, World, e, sysfs};

/// A Linux test program carried by the world.
pub struct Test {
    pub name: &'static str,
    pub image: &'static [u8],
}

macro_rules! tests {
    ($($name:literal),*) => {
        [$(Test {
            name: $name,
            image: include_bytes!(concat!(env!("OUT_DIR"), "/linux-", $name)),
        }),*]
    };
}

/// The programs in `/bin`, in the order Alaya names them
/// (`alaya_programs::linux::HELLO`...).
pub static TESTS: [Test; 18] = tests!(
    "hello", "sandbox", "crash", "procs", "threads", "signals", "libc", "shared", "pty", "ask",
    "net", "sends", "mem", "events", "bigfile", "gpu", "cxx", "cube"
);

/// Real Linux programs in `/bin` (milestone 8b, step 3c), built from
/// their source at fixed versions (`xtask/src/ports.rs`).
pub static PORTS: [Test; 4] = tests!("bash", "git", "rg", "coreutils");

/// The everyday commands in `/bin` (step 5j, decision 195): each is the
/// one `coreutils` program, which acts as the command it is started as.
/// The same list `xtask/src/ports.rs` builds it with (its first tier).
#[rustfmt::skip]
pub const COMMANDS: [&str; 91] = [
    "[", "arch", "b2sum", "base32", "base64", "basename", "basenc", "cat", "cksum", "comm", "cp",
    "csplit", "cut", "date", "dd", "df", "dir", "dircolors", "dirname", "du", "echo", "env",
    "expand", "expr", "factor", "false", "fmt", "fold", "head", "hostid", "hostname", "join",
    "kill", "link", "ln", "ls", "md5sum", "mkdir", "mktemp", "more", "mv", "nice", "nl", "nohup",
    "nproc", "numfmt", "od", "paste", "pathchk", "pr", "printenv", "printf", "ptx", "pwd",
    "readlink", "realpath", "rm", "rmdir", "seq", "sha1sum", "sha224sum", "sha256sum",
    "sha384sum", "sha512sum", "shred", "shuf", "sleep", "sort", "split", "sum", "sync", "tac",
    "tail", "tee", "test", "timeout", "touch", "tr", "true", "truncate", "tsort", "tty", "uname",
    "unexpand", "uniq", "unlink", "uptime", "vdir", "wc", "whoami", "yes",
];

/// The shared libraries in `/lib` (milestone 8b, step 2c): musl's C
/// library, which is also the program that loads shared libraries
/// (under the name Linux programs built with musl ask for), and a small
/// library of Alaya's own that the test program `shared` uses.
macro_rules! libs {
    ($($name:expr => $file:literal),*) => {
        [$(Test {
            name: $name,
            image: include_bytes!(concat!(env!("OUT_DIR"), "/linux-lib-", $file)),
        }),*]
    };
}

#[cfg(target_arch = "x86_64")]
const LOADER: &str = "ld-musl-x86_64.so.1";
#[cfg(target_arch = "aarch64")]
const LOADER: &str = "ld-musl-aarch64.so.1";
/// The name musl's C library has on Alpine Linux, which programs built
/// there ask for (Claude Code does): the same file (step 5e).
#[cfg(target_arch = "x86_64")]
const ALPINE_LIBC: &str = "libc.musl-x86_64.so.1";
#[cfg(target_arch = "aarch64")]
const ALPINE_LIBC: &str = "libc.musl-aarch64.so.1";

/// Then the 3D library Mesa (milestone 9, step 3b, `xtask/src/mesa.rs`):
/// EGL and OpenGL ES, and the driver both use, under the name they ask
/// for it by (its version is in it).
pub static LIBS: [Test; 6] = libs!(
    LOADER => "libc.so", "libc.so" => "libc.so", "libgreet.so" => "libgreet.so",
    "libEGL.so.1" => "libEGL.so.1", "libGLESv2.so.2" => "libGLESv2.so.2",
    concat!("libgallium-", env!("ALAYA_MESA_VERSION"), ".so") => "libgallium.so"
);

/// The library file at `path` (`/lib/...`).
pub fn library(path: &str) -> Option<&'static [u8]> {
    let mut name = path.strip_prefix("/lib/")?;
    if name == ALPINE_LIBC {
        name = "libc.so";
    }
    LIBS.iter()
        .find(|t| t.name == name && !t.image.is_empty())
        .map(|t| t.image)
}

/// Whether what a program reads from `path` is data that travels with
/// what it writes (decision 169). Descriptions of processes and the
/// system's own libraries and settings are not.
pub fn is_data(path: &str) -> bool {
    !["/proc/", "/lib/", "/etc/", "/sys/"]
        .iter()
        .any(|own| path.starts_with(own))
}

/// The program file named `name` in `/bin`.
pub fn program(name: &str) -> Option<&'static [u8]> {
    let name = if COMMANDS.contains(&name) {
        "coreutils"
    } else {
        name
    };
    TESTS
        .iter()
        .chain(PORTS.iter())
        .find(|t| t.name == name && !t.image.is_empty())
        .map(|t| t.image)
}

/// The last part of a path.
pub fn base_name(path: &str) -> String {
    let s = path.rsplit('/').next().unwrap_or(path);
    String::from(&s[..s.len().min(15)])
}

/// What a mapping of a file is filled from.
pub enum Source {
    Bytes(Bytes),
    /// A Linux home file: read a page at a time, when touched.
    Home(u64),
}

/// Bytes of a file.
#[derive(Clone)]
pub enum Bytes {
    Static(&'static [u8]),
    Owned(Vec<u8>),
}

impl Bytes {
    pub fn get(&self) -> &[u8] {
        match self {
            Bytes::Static(b) => b,
            Bytes::Owned(v) => v,
        }
    }
}

/// What a descriptor leads to.
#[derive(Clone)]
pub enum Node {
    /// The screen: what is written is shown; reading finds nothing.
    Tty,
    Null,
    PipeRead(u64),
    PipeWrite(u64),
    /// One end of a local socket pair (socketpair, step 5h): two pipes,
    /// read from `rx`, written to `tx`.
    Pair {
        rx: u64,
        tx: u64,
    },
    File {
        bytes: Bytes,
        path: String,
    },
    /// A folder of the world's own (milestone 8b, step 3c), or of Linux
    /// home: read with getdents64.
    Dir(String),
    /// A file in Linux home (milestone 8b, step 3d): its path and its
    /// store file (read and written a piece at a time, step 5c).
    Home {
        path: String,
        id: u64,
    },
    /// The window end of a terminal pair (milestone 8b, step 3a); id 0
    /// is `/dev/ptmx` itself, before it is opened.
    PtyMaster(u64),
    /// The program end of a terminal pair.
    PtySlave(u64),
    /// A socket (milestone 8b, step 4b), by the world's own number.
    Socket(u64),
    /// Linux's event tools (milestone 8b, step 5b).
    EventFd(u64),
    TimerFd(u64),
    Epoll(u64),
    /// The render node, `/dev/dri/renderD128` (milestone 9, step 2): its
    /// state is the world's, by open file (`gpu.rs`).
    Gpu,
}

/// An open file, shared by the descriptors copied from one open (as
/// Linux shares the position).
pub struct Open {
    pub node: Node,
    refs: u32,
    pub pos: u64,
    pub nonblock: bool,
    /// Opened for writing, and writing at the end (O_APPEND).
    pub writable: bool,
    pub append: bool,
}

/// One descriptor of a process.
#[derive(Clone, Copy)]
pub struct Fd {
    pub ofd: u64,
    pub cloexec: bool,
}

impl Fd {
    pub fn new(ofd: u64, cloexec: bool) -> Fd {
        Fd { ofd, cloexec }
    }
}

/// Bytes a pipe holds at most.
pub const PIPE_SIZE: usize = 16 * 1024;

pub struct Pipe {
    buf: VecDeque<u8>,
    readers: u32,
    writers: u32,
    sources: BTreeSet<String>,
}

#[derive(Default)]
pub struct Files {
    pub open: BTreeMap<u64, Open>,
    pipes: BTreeMap<u64, Pipe>,
    pub ptys: BTreeMap<u64, crate::tty::Pty>,
    /// Terminals whose window closed, with their session, for the world
    /// to tell (SIGHUP).
    pub hangups: Vec<(u64, u64)>,
    /// Linux home files one of whose opens closed, for the world to
    /// give what was written to the store.
    pub written: Vec<u64>,
    /// Sockets, and the network's sockets to close (their last
    /// descriptor closed).
    pub sockets: BTreeMap<u64, crate::net::Socket>,
    pub closed_sockets: Vec<crate::net::Socket>,
    /// eventfd, timerfd and epoll files (milestone 8b, step 5b).
    pub events: crate::events::Events,
    /// Render nodes whose last descriptor closed, for the world to end
    /// their context on the card.
    pub gpu_closed: Vec<u64>,
    next: u64,
}

impl Files {
    pub fn new_socket(&mut self, s: crate::net::Socket) -> u64 {
        self.next += 1;
        self.sockets.insert(self.next, s);
        self.next
    }

    pub fn open_node(&mut self, node: Node, nonblock: bool) -> u64 {
        self.next += 1;
        match node {
            Node::PipeRead(p) => self.pipes.get_mut(&p).unwrap().readers += 1,
            Node::PipeWrite(p) => self.pipes.get_mut(&p).unwrap().writers += 1,
            Node::Pair { rx, tx } => {
                self.pipes.get_mut(&rx).unwrap().readers += 1;
                self.pipes.get_mut(&tx).unwrap().writers += 1;
            }
            Node::PtyMaster(t) => self.ptys.get_mut(&t).unwrap().masters += 1,
            Node::PtySlave(t) => self.ptys.get_mut(&t).unwrap().slaves += 1,
            _ => {}
        }
        self.open.insert(
            self.next,
            Open {
                node,
                refs: 1,
                pos: 0,
                nonblock,
                writable: false,
                append: false,
            },
        );
        self.next
    }

    /// `n` more descriptors lead to open file `o`.
    pub fn share(&mut self, o: u64, n: u32) {
        if let Some(f) = self.open.get_mut(&o) {
            f.refs += n;
        }
    }

    /// One descriptor to open file `o` closed.
    pub fn close(&mut self, o: u64) {
        let Some(f) = self.open.get_mut(&o) else {
            return;
        };
        f.refs -= 1;
        if f.refs > 0 {
            return;
        }
        let f = self.open.remove(&o).unwrap();
        let (p, read) = match f.node {
            Node::Socket(s) => {
                if let Some(x) = self.sockets.remove(&s).filter(|x| x.net_id().is_some()) {
                    self.closed_sockets.push(x);
                }
                return;
            }
            n @ (Node::EventFd(_) | Node::TimerFd(_) | Node::Epoll(_)) => {
                self.events.closed(&n);
                return;
            }
            Node::Home { id, .. } => {
                self.written.push(id);
                return;
            }
            Node::Gpu => {
                self.gpu_closed.push(o);
                return;
            }
            Node::PipeRead(p) => (p, true),
            Node::PipeWrite(p) => (p, false),
            Node::Pair { rx, tx } => {
                self.pipe_end_closed(rx, true);
                self.pipe_end_closed(tx, false);
                return;
            }
            Node::PtyMaster(t) | Node::PtySlave(t) => {
                let master = matches!(f.node, Node::PtyMaster(_));
                let pty = self.ptys.get_mut(&t).unwrap();
                if master {
                    pty.masters -= 1;
                    if pty.masters == 0 {
                        self.hangups.push((t, pty.sid));
                        pty.sid = 0;
                        pty.fg = 0;
                    }
                } else {
                    pty.slaves -= 1;
                }
                if pty.masters == 0 && pty.slaves == 0 {
                    self.ptys.remove(&t);
                }
                return;
            }
            _ => return,
        };
        self.pipe_end_closed(p, read);
    }

    /// A reading (`read`) or writing end of pipe `p` closed.
    fn pipe_end_closed(&mut self, p: u64, read: bool) {
        let pipe = self.pipes.get_mut(&p).unwrap();
        if read {
            pipe.readers -= 1;
        } else {
            pipe.writers -= 1;
        }
        if pipe.readers == 0 && pipe.writers == 0 {
            self.pipes.remove(&p);
        }
    }

    /// A new terminal pair numbered `index`, not open yet.
    pub fn new_pty(&mut self, index: u32) -> u64 {
        self.next += 1;
        self.ptys.insert(self.next, crate::tty::Pty::new(index));
        self.next
    }

    /// A pipe's bytes held, writers and readers.
    pub fn pipe_state(&self, id: u64) -> (usize, u32, u32) {
        let x = &self.pipes[&id];
        (x.buf.len(), x.writers, x.readers)
    }

    pub fn new_pipe(&mut self) -> u64 {
        self.next += 1;
        self.pipes.insert(
            self.next,
            Pipe {
                buf: VecDeque::new(),
                readers: 0,
                writers: 0,
                sources: BTreeSet::new(),
            },
        );
        self.next
    }
}

/// `O_*` flags (the same on both processors for these).
const O_ACCMODE: u64 = 3;
const O_CREAT: u64 = 0o100;
pub const O_NONBLOCK: u64 = 0o4000;
pub const O_CLOEXEC: u64 = 0o2000000;

const S_IFCHR: u32 = 0o020000;
const S_IFIFO: u32 = 0o010000;
const S_IFREG: u32 = 0o100000;
const S_IFDIR: u32 = 0o040000;

impl World {
    /// The open file behind descriptor `fd` of process `p`.
    pub fn ofd(&self, p: usize, fd: u64) -> Option<u64> {
        self.proc(p)
            .fds
            .get(fd as usize)
            .copied()
            .flatten()
            .map(|f| f.ofd)
    }

    /// The lowest free descriptor of process `p` from `from`.
    pub fn add_fd(&mut self, p: usize, from: u64, fd: Fd) -> i64 {
        let fds = &mut self.proc_mut(p).fds;
        let mut i = from as usize;
        while i < fds.len() && fds[i].is_some() {
            i += 1;
        }
        if i >= 1024 {
            return -e::EMFILE;
        }
        if i >= fds.len() {
            fds.resize(i + 1, None);
        }
        fds[i] = Some(fd);
        i as i64
    }

    /// Put open file `o` at descriptor `to` of process `p`, closing what
    /// was there.
    pub fn set_fd(&mut self, p: usize, to: u64, fd: Fd) {
        let fds = &mut self.proc_mut(p).fds;
        let i = to as usize;
        if i >= fds.len() {
            fds.resize(i + 1, None);
        }
        let old = fds[i].replace(fd);
        if let Some(old) = old {
            self.files.close(old.ofd);
        }
    }

    pub fn close_fd(&mut self, p: usize, fd: u64) -> i64 {
        let fds = &mut self.proc_mut(p).fds;
        match fds.get_mut(fd as usize).and_then(Option::take) {
            Some(f) => {
                self.files.close(f.ofd);
                0
            }
            None => -e::EBADF,
        }
    }

    /// A path as seen from process `p`: absolute, without `.` parts.
    pub fn full_path(&self, p: usize, path: &str) -> String {
        let mut parts: Vec<&str> = Vec::new();
        let cwd = self.proc(p).cwd.clone();
        let whole = if path.starts_with('/') {
            String::from(path)
        } else {
            let mut s = cwd;
            s.push('/');
            s.push_str(path);
            s
        };
        // A path through an open folder, `/proc/<pid>/fd/<n>/rest` (step
        // 5h: Claude Code makes and opens its folders this way, so that
        // nothing can swap them under it): the folder's own path.
        let whole = match self.through_open_folder(p, &whole) {
            Some(s) => s,
            None => whole,
        };
        for part in whole.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                x => parts.push(x),
            }
        }
        let mut s = String::new();
        for x in parts {
            s.push('/');
            s.push_str(x);
        }
        if s.is_empty() {
            s.push('/');
        }
        // `/tmp` is a folder in Linux home (step 5h): programs that keep
        // their scratch files there (Claude Code does) find a place
        // they may write.
        if s == "/tmp" || s.starts_with("/tmp/") {
            s.replace_range(..4, "/home/.tmp");
        }
        s
    }

    /// `/proc/<x>/fd/<n>/rest` where descriptor `n` of process `x` is a
    /// folder: that folder's path, then `/rest`.
    fn through_open_folder(&self, p: usize, whole: &str) -> Option<String> {
        let rest = whole.strip_prefix("/proc/")?;
        let (who, after) = rest.split_once("/fd/")?;
        let (n, tail) = after.split_once('/')?;
        let q = self.proc_named(p, who)?;
        let o = self.ofd(q, n.parse().ok()?)?;
        let Node::Dir(d) = &self.files.open.get(&o)?.node else {
            return None;
        };
        let mut s = d.clone();
        s.push('/');
        s.push_str(tail);
        Some(s)
    }

    /// The process a `/proc/<x>` path names, seen from process `p`.
    fn proc_named(&self, p: usize, x: &str) -> Option<usize> {
        if x == "self" || x == "thread-self" {
            return Some(p);
        }
        let pid = x.parse::<u64>().ok()?;
        self.find_pid(pid)
    }

    /// What a full path leads to, seen from process `p`.
    pub fn lookup(&self, p: usize, path: &str) -> Result<Node, i64> {
        if path == "/dev/null" {
            return Ok(Node::Null);
        }
        if path == "/dev/tty" {
            // Its terminal; programs started by Alaya have the screen.
            return Ok(match self.proc(p).ctty {
                Some(id) if self.files.ptys.contains_key(&id) => Node::PtySlave(id),
                _ => Node::Tty,
            });
        }
        // Names go through Alaya (milestone 8b, step 4b, `net.rs`).
        if path == "/etc/resolv.conf" || path == "/etc/hosts" {
            let text: &'static [u8] = if path == "/etc/hosts" {
                b"127.0.0.1 localhost\n::1 localhost\n"
            } else {
                b"nameserver 127.0.0.53\n"
            };
            return Ok(Node::File {
                bytes: Bytes::Static(text),
                path: String::from(path),
            });
        }
        if path == "/dev/ptmx" {
            return Ok(Node::PtyMaster(0));
        }
        if path == "/dev/dri/renderD128" && self.has_gpu() {
            return Ok(Node::Gpu);
        }
        if path == "/dev/dri" && self.has_gpu() {
            return Ok(Node::Dir(String::from(path)));
        }
        // What the 3D library looks up about the card (step 3b).
        if self.has_gpu()
            && let Some((path, entry)) = sysfs::find(path)
        {
            return Ok(match entry {
                sysfs::Entry::File(text) => Node::File {
                    bytes: Bytes::Static(text.as_bytes()),
                    path,
                },
                _ => Node::Dir(path),
            });
        }
        if let Some(n) = path.strip_prefix("/dev/pts/") {
            return self.pts(n).map(Node::PtySlave).ok_or(-e::ENOENT);
        }
        if let Some(name) = path.strip_prefix("/bin/") {
            return match program(name) {
                Some(b) => Ok(Node::File {
                    bytes: Bytes::Static(b),
                    path: String::from(path),
                }),
                None => Err(-e::ENOENT),
            };
        }
        if path.starts_with("/lib/") {
            return match library(path) {
                Some(b) => Ok(Node::File {
                    bytes: Bytes::Static(b),
                    path: String::from(path),
                }),
                None => Err(-e::ENOENT),
            };
        }
        if let Some(rest) = path.strip_prefix("/proc/") {
            let (who, what) = rest.split_once('/').ok_or(-e::ENOENT)?;
            let q = self.proc_named(p, who).ok_or(-e::ENOENT)?;
            let pr = self.proc(q);
            let mut s = String::new();
            match what {
                "stat" => {
                    let threads = self.tasks_of(q).len().max(1);
                    let _ = writeln!(
                        s,
                        "{} ({}) R {} {} {} 0 -1 0 0 0 0 0 0 0 0 0 20 0 {threads} 0 0 0 0",
                        pr.pid, pr.name, pr.ppid, pr.pid, pr.pid
                    );
                }
                "status" => {
                    let _ = write!(
                        s,
                        "Name:\t{}\nState:\tR (running)\nTgid:\t{}\nPid:\t{}\nPPid:\t{}\nThreads:\t{}\n",
                        pr.name,
                        pr.pid,
                        pr.pid,
                        pr.ppid,
                        self.tasks_of(q).len().max(1)
                    );
                }
                "cmdline" => {
                    for a in &pr.argv {
                        s.push_str(a);
                        s.push('\0');
                    }
                }
                "comm" => {
                    let _ = writeln!(s, "{}", pr.name);
                }
                "exe" => return self.lookup(q, &pr.exe.clone()),
                _ => return Err(-e::ENOENT),
            }
            return Ok(Node::File {
                bytes: Bytes::Owned(s.into_bytes()),
                path: String::from(path),
            });
        }
        if path == "/home" || path.starts_with("/home/") {
            let home = self.home.as_ref().ok_or(-e::ENOENT)?;
            let (id, dir) = home.find(path)?;
            return Ok(if dir {
                Node::Dir(String::from(path))
            } else {
                Node::Home {
                    path: String::from(path),
                    id,
                }
            });
        }
        if matches!(path, "/" | "/bin" | "/lib" | "/proc" | "/dev" | "/dev/pts")
            || path
                .strip_prefix("/proc/")
                .is_some_and(|who| self.proc_named(p, who).is_some())
        {
            return Ok(Node::Dir(String::from(path)));
        }
        Err(-e::ENOENT)
    }

    /// What folder `path` holds: names, and whether each is a folder (4),
    /// a file (8) or a device (2).
    fn dir_entries(&self, p: usize, path: &str) -> Vec<(String, u8)> {
        let mut v: Vec<(String, u8)> = alloc::vec![(String::from("."), 4), (String::from(".."), 4)];
        let mut add = |n: &str, t: u8| v.push((String::from(n), t));
        match path {
            "/" => {
                for d in ["bin", "dev", "home", "lib", "proc", "tmp"] {
                    add(d, 4);
                }
                if self.has_gpu() {
                    add("sys", 4);
                }
            }
            "/bin" => {
                for t in TESTS.iter().chain(PORTS.iter()) {
                    if !t.image.is_empty() {
                        add(t.name, 8);
                    }
                }
                if program("coreutils").is_some() {
                    for c in COMMANDS {
                        add(c, 8);
                    }
                }
            }
            "/lib" => {
                for t in LIBS.iter().filter(|t| !t.image.is_empty()) {
                    add(t.name, 8);
                }
            }
            "/dev" => {
                for d in ["null", "ptmx", "tty"] {
                    add(d, 2);
                }
                add("pts", 4);
                if self.has_gpu() {
                    add("dri", 4);
                }
            }
            "/dev/dri" => add("renderD128", 2),
            "/dev/pts" => {
                for x in self.files.ptys.values().filter(|x| x.masters > 0) {
                    add(&alloc::format!("{}", x.index), 2);
                }
            }
            "/proc" => {
                add("self", 4);
                for q in self.procs.iter().flatten().filter(|q| q.alive()) {
                    add(&alloc::format!("{}", q.pid), 4);
                }
            }
            _ if path == "/sys" || path.starts_with("/sys/") => {
                for (name, kind) in sysfs::list(path) {
                    add(name, kind);
                }
            }
            _ if path.starts_with("/proc/") => {
                for f in ["cmdline", "exe", "stat", "status"] {
                    add(f, 8);
                }
            }
            _ => {}
        }
        let _ = p;
        v
    }

    /// getdents64: the next entries of folder descriptor `fd` that fit
    /// in `len` bytes at `buf`.
    pub fn getdents(&mut self, p: usize, fd: u64, buf: u64, len: u64) -> i64 {
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        let (path, pos) = match &self.files.open[&o] {
            Open {
                node: Node::Dir(d),
                pos,
                ..
            } => (d.clone(), *pos as usize),
            _ => return -e::ENOTDIR,
        };
        let entries = if path == "/home" || path.starts_with("/home/") {
            let Some(home) = self.home.as_ref() else {
                return -e::ENOENT;
            };
            let mut v: Vec<(String, u8)> =
                alloc::vec![(String::from("."), 4), (String::from(".."), 4)];
            match home.list(&path) {
                Ok(l) => v.extend(l.into_iter().map(|(n, d)| (n, if d { 4 } else { 8 }))),
                Err(x) => return x,
            }
            v
        } else {
            self.dir_entries(p, &path)
        };
        let mut out: Vec<u8> = Vec::new();
        let mut next = pos;
        for (k, (name, kind)) in entries.iter().enumerate().skip(pos) {
            let reclen = (19 + name.len() + 1).next_multiple_of(8);
            if out.len() + reclen > len as usize {
                break;
            }
            let mut full = path.clone();
            if !full.ends_with('/') {
                full.push('/');
            }
            full.push_str(name);
            let ino = crate::fnv(0xcbf2_9ce4_8422_2325, full.as_bytes()) | 1;
            let start = out.len();
            out.extend_from_slice(&ino.to_le_bytes());
            out.extend_from_slice(&((k + 1) as u64).to_le_bytes());
            out.extend_from_slice(&(reclen as u16).to_le_bytes());
            out.push(*kind);
            out.extend_from_slice(name.as_bytes());
            // Its ending zero, then zeros up to the next multiple of 8.
            out.resize(start + reclen, 0);
            next = k + 1;
        }
        if out.is_empty() && next < entries.len() {
            return -e::EINVAL;
        }
        if !self.put(p, buf, &out) {
            return -e::EFAULT;
        }
        if let Some(f) = self.files.open.get_mut(&o) {
            f.pos = next as u64;
        }
        out.len() as i64
    }

    /// The whole path a `*at` call names: `path` from folder descriptor
    /// `dirfd` (or the current folder).
    pub fn at_path(&self, p: usize, dirfd: u64, path: u64) -> Result<String, i64> {
        const AT_FDCWD: u64 = (-100i64) as u64;
        let path = self.cstr(p, path).ok_or(-e::EFAULT)?;
        if path.len() >= 4096 {
            return Err(-e::ENAMETOOLONG);
        }
        // Linux reads a descriptor as a 32-bit number: Rust programs
        // (through rustix) pass the current folder as 0xffffff9c.
        if path.starts_with('/') || dirfd as u32 == AT_FDCWD as u32 {
            return Ok(self.full_path(p, &path));
        }
        let o = self.ofd(p, dirfd).ok_or(-e::EBADF)?;
        match &self.files.open[&o].node {
            Node::Dir(d) => {
                let mut s = d.clone();
                s.push('/');
                s.push_str(&path);
                Ok(self.full_path(p, &s))
            }
            _ => Err(-e::ENOTDIR),
        }
    }

    pub fn openat(&mut self, p: usize, dirfd: u64, path: u64, flags: u64) -> i64 {
        let full = match self.at_path(p, dirfd, path) {
            Ok(f) => f,
            Err(x) => return x,
        };
        if full == "/home" || full.starts_with("/home/") {
            return self.home_open(p, &full, flags);
        }
        let node = match self.lookup(p, &full) {
            Ok(n) => n,
            Err(x) if x == -e::ENOENT && flags & O_CREAT != 0 => return -e::EROFS,
            Err(x) => return x,
        };
        if matches!(node, Node::File { .. }) && flags & O_ACCMODE != 0 {
            return -e::EROFS;
        }
        match node {
            Node::PtyMaster(0) => return self.open_ptmx(p, flags),
            Node::PtySlave(id) if self.files.ptys[&id].locked => return -e::EIO,
            _ => {}
        }
        let slave = match node {
            Node::PtySlave(id) => Some(id),
            _ => None,
        };
        let o = self.files.open_node(node, flags & O_NONBLOCK != 0);
        let r = self.add_fd(p, 0, Fd::new(o, flags & O_CLOEXEC != 0));
        if r < 0 {
            self.files.close(o);
        } else if let Some(id) = slave {
            self.opened_slave(p, id, flags);
        }
        r
    }

    /// Read up to `len` bytes from `fd` into `buf`.
    pub fn read(&mut self, p: usize, fd: u64, buf: u64, len: u64) -> Ans {
        let Some(o) = self.ofd(p, fd) else {
            return Ans::Now(-e::EBADF);
        };
        let len = len.min(1 << 20);
        let Some(dst) = self.bytes(p, buf, len) else {
            return Ans::Now(-e::EFAULT);
        };
        if let Node::Socket(_) = self.files.open[&o].node {
            return self.sock_recv(p, fd, dst, 0).0;
        }
        let nb = self.files.open[&o].nonblock;
        match self.files.open[&o].node {
            Node::EventFd(id) => return self.eventfd_read(id, nb, dst),
            Node::TimerFd(id) => return self.timerfd_read(id, nb, dst),
            Node::Epoll(_) => return Ans::Now(-e::EINVAL),
            _ => {}
        }
        let f = self.files.open.get_mut(&o).unwrap();
        match &f.node {
            Node::Tty | Node::Null => Ans::Now(0),
            Node::Gpu => Ans::Now(-e::EINVAL),
            Node::Socket(_) | Node::EventFd(_) | Node::TimerFd(_) | Node::Epoll(_) => {
                Ans::Now(-e::EBADF)
            }
            Node::PipeWrite(_) => Ans::Now(-e::EBADF),
            Node::Dir(_) => Ans::Now(-e::EISDIR),
            Node::Home { id, path } => {
                let n = match self.home.as_ref().map(|h| h.read_at(*id, f.pos, dst)) {
                    Some(Ok(n)) => n,
                    Some(Err(x)) => return Ans::Now(x),
                    None => return Ans::Now(-e::EIO),
                };
                f.pos += n as u64;
                let path = path.clone();
                if n > 0 {
                    self.proc_mut(p).sources.insert(path);
                }
                Ans::Now(n as i64)
            }
            Node::File { bytes, path } => {
                let b = bytes.get();
                let at = (f.pos as usize).min(b.len());
                let n = (b.len() - at).min(dst.len());
                dst[..n].copy_from_slice(&b[at..at + n]);
                f.pos += n as u64;
                let path = path.clone();
                if n > 0 && is_data(&path) {
                    self.proc_mut(p).sources.insert(path);
                }
                Ans::Now(n as i64)
            }
            Node::PtyMaster(id) | Node::PtySlave(id) => {
                let (id, master, nb) = (*id, matches!(f.node, Node::PtyMaster(_)), f.nonblock);
                self.pty_read(p, id, master, nb, dst, false)
            }
            Node::PipeRead(id) | Node::Pair { rx: id, .. } => {
                let (id, nonblock) = (*id, f.nonblock);
                self.pipe_read(p, id, nonblock, dst)
            }
        }
    }

    /// Write `len` bytes from `buf` to `fd`.
    /// pread64: read a file at a position, leaving its own position as it
    /// is (a loader of shared libraries reads their headers so).
    pub fn pread(&mut self, p: usize, fd: u64, buf: u64, len: u64, at: u64) -> i64 {
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        let len = len.min(1 << 20);
        let Some(dst) = self.bytes(p, buf, len) else {
            return -e::EFAULT;
        };
        let (n, path) = match &self.files.open[&o].node {
            Node::File { bytes, path } => {
                let b = bytes.get();
                let from = (at as usize).min(b.len());
                let n = (b.len() - from).min(dst.len());
                dst[..n].copy_from_slice(&b[from..from + n]);
                (n, path.clone())
            }
            Node::Home { id, path } => match self.home.as_ref().map(|h| h.read_at(*id, at, dst)) {
                Some(Ok(n)) => (n, path.clone()),
                Some(Err(x)) => return x,
                None => return -e::EIO,
            },
            _ => return -e::ESPIPE,
        };
        if n > 0 && is_data(&path) {
            self.proc_mut(p).sources.insert(path);
        }
        n as i64
    }

    /// The bytes (or the Linux home file) and path of the file open as
    /// `fd` in process `p` (for mmap of a file).
    pub fn file_of(&self, p: usize, fd: u64) -> Result<(Source, String), i64> {
        let o = self.ofd(p, fd).ok_or(-e::EBADF)?;
        match &self.files.open[&o].node {
            Node::File { bytes, path } => Ok((Source::Bytes(bytes.clone()), path.clone())),
            Node::Home { id, path } => Ok((Source::Home(*id), path.clone())),
            _ => Err(-e::ENODEV),
        }
    }

    pub fn write(&mut self, p: usize, fd: u64, buf: u64, len: u64) -> Ans {
        let Some(o) = self.ofd(p, fd) else {
            return Ans::Now(-e::EBADF);
        };
        let len = len.min(1 << 20);
        let Some(src) = self.bytes(p, buf, len) else {
            return Ans::Now(-e::EFAULT);
        };
        if let Some(f) = self.files.open.get_mut(&o)
            && let Node::Home { id, .. } = &f.node
        {
            if !f.writable {
                return Ans::Now(-e::EBADF);
            }
            let Some(home) = self.home.as_ref() else {
                return Ans::Now(-e::EIO);
            };
            let at = if f.append {
                match home.size_of(*id) {
                    Ok(s) => s,
                    Err(x) => return Ans::Now(x),
                }
            } else {
                f.pos
            };
            if let Err(x) = home.write_at(*id, at, src) {
                return Ans::Now(x);
            }
            f.pos = at + src.len() as u64;
            return Ans::Now(len as i64);
        }
        let nb = self.files.open[&o].nonblock;
        match self.files.open[&o].node {
            Node::EventFd(id) => return self.eventfd_write(id, nb, src),
            Node::TimerFd(_) | Node::Epoll(_) => return Ans::Now(-e::EINVAL),
            _ => {}
        }
        if let Node::Socket(_) = self.files.open[&o].node {
            let src = Vec::from(&*src);
            let r = self.sock_send(p, fd, &src, None, 0);
            if let Ans::Now(x) = r
                && x == -e::EPIPE
            {
                self.post(p, crate::signals::SIGPIPE);
            }
            return r;
        }
        let f = self.files.open.get(&o).unwrap();
        match &f.node {
            Node::Home { .. }
            | Node::Socket(_)
            | Node::EventFd(_)
            | Node::TimerFd(_)
            | Node::Epoll(_) => Ans::Now(-e::EBADF),
            Node::Gpu => Ans::Now(-e::EINVAL),
            Node::Tty => {
                self.printed(p, src);
                Ans::Now(len as i64)
            }
            Node::Null => Ans::Now(len as i64),
            Node::PipeRead(_) | Node::File { .. } | Node::Dir(_) => Ans::Now(-e::EBADF),
            Node::PtyMaster(id) | Node::PtySlave(id) => {
                let (id, master, nb) = (*id, matches!(f.node, Node::PtyMaster(_)), f.nonblock);
                self.pty_write(p, id, master, nb, src)
            }
            Node::PipeWrite(id) | Node::Pair { tx: id, .. } => {
                let (id, nonblock) = (*id, f.nonblock);
                self.pipe_write(p, id, nonblock, src)
            }
        }
    }

    /// Read from pipe `id` into `dst` (a pipe's reading end, or a socket
    /// pair's).
    pub fn pipe_read(&mut self, p: usize, id: u64, nonblock: bool, dst: &mut [u8]) -> Ans {
        let pipe = self.files.pipes.get_mut(&id).unwrap();
        if dst.is_empty() {
            return Ans::Now(0);
        }
        if pipe.buf.is_empty() {
            return if pipe.writers == 0 {
                Ans::Now(0)
            } else if nonblock {
                Ans::Now(-e::EAGAIN)
            } else {
                Ans::Wait(Block::Retry)
            };
        }
        let n = pipe.buf.len().min(dst.len());
        for (d, s) in dst.iter_mut().zip(pipe.buf.drain(..n)) {
            *d = s;
        }
        let got: Vec<String> = pipe.sources.iter().cloned().collect();
        self.proc_mut(p).sources.extend(got);
        Ans::Now(n as i64)
    }

    /// Write `src` to pipe `id` (a pipe's writing end, or a socket
    /// pair's).
    pub fn pipe_write(&mut self, p: usize, id: u64, nonblock: bool, src: &[u8]) -> Ans {
        let pipe = self.files.pipes.get_mut(&id).unwrap();
        if pipe.readers == 0 {
            self.post(p, crate::signals::SIGPIPE);
            return Ans::Now(-e::EPIPE);
        }
        if src.is_empty() {
            return Ans::Now(0);
        }
        let room = PIPE_SIZE - pipe.buf.len();
        if room == 0 {
            return if nonblock {
                Ans::Now(-e::EAGAIN)
            } else {
                Ans::Wait(Block::Retry)
            };
        }
        let n = room.min(src.len());
        pipe.buf.extend(&src[..n]);
        let sources: Vec<String> = self.proc(p).sources.iter().cloned().collect();
        self.files
            .pipes
            .get_mut(&id)
            .unwrap()
            .sources
            .extend(sources);
        Ans::Now(n as i64)
    }

    /// readv and writev: one buffer after another; only the first may
    /// wait.
    pub fn vector(&mut self, p: usize, fd: u64, iov: u64, n: u64, write: bool) -> Ans {
        let mut total = 0i64;
        for k in 0..n.min(1024) {
            let (Some(base), Some(len)) = (
                self.get_u64(p, iov + 16 * k),
                self.get_u64(p, iov + 16 * k + 8),
            ) else {
                return Ans::Now(if total > 0 { total } else { -e::EFAULT });
            };
            if len == 0 {
                continue;
            }
            let r = if write {
                self.write(p, fd, base, len)
            } else {
                self.read(p, fd, base, len)
            };
            match r {
                Ans::Now(x) if x < 0 => return Ans::Now(if total > 0 { total } else { x }),
                Ans::Now(x) => {
                    total += x;
                    if (x as u64) < len {
                        break;
                    }
                }
                Ans::Wait(b) if total == 0 => return Ans::Wait(b),
                _ => break,
            }
        }
        Ans::Now(total)
    }

    /// socketpair (step 5h): two connected local sockets, each end
    /// reading what the other writes (two pipes). Unix sockets only;
    /// every kind behaves as a stream.
    pub fn socketpair(&mut self, p: usize, domain: u64, kind: u64, fds: u64) -> i64 {
        const AF_UNIX: u64 = 1;
        const SOCK_NONBLOCK: u64 = 0o4000;
        const SOCK_CLOEXEC: u64 = 0o2000000;
        if domain != AF_UNIX {
            return -crate::net::EAFNOSUPPORT;
        }
        if self.bytes(p, fds, 8).is_none() {
            return -e::EFAULT;
        }
        let (one, two) = (self.files.new_pipe(), self.files.new_pipe());
        let nb = kind & SOCK_NONBLOCK != 0;
        let ce = kind & SOCK_CLOEXEC != 0;
        let x = self.files.open_node(Node::Pair { rx: one, tx: two }, nb);
        let y = self.files.open_node(Node::Pair { rx: two, tx: one }, nb);
        let a = self.add_fd(p, 0, Fd::new(x, ce));
        let b = if a >= 0 {
            self.add_fd(p, 0, Fd::new(y, ce))
        } else {
            a
        };
        if b < 0 {
            if a >= 0 {
                self.close_fd(p, a as u64);
            } else {
                self.files.close(x);
            }
            self.files.close(y);
            return b;
        }
        let mut out = [0u8; 8];
        out[..4].copy_from_slice(&(a as u32).to_le_bytes());
        out[4..].copy_from_slice(&(b as u32).to_le_bytes());
        self.put(p, fds, &out);
        0
    }

    pub fn pipe(&mut self, p: usize, fds: u64, flags: u64) -> i64 {
        if self.bytes(p, fds, 8).is_none() {
            return -e::EFAULT;
        }
        let id = self.files.new_pipe();
        let nb = flags & O_NONBLOCK != 0;
        let ce = flags & O_CLOEXEC != 0;
        let r = self.files.open_node(Node::PipeRead(id), nb);
        let w = self.files.open_node(Node::PipeWrite(id), nb);
        let a = self.add_fd(p, 0, Fd::new(r, ce));
        let b = if a >= 0 {
            self.add_fd(p, 0, Fd::new(w, ce))
        } else {
            a
        };
        if b < 0 {
            if a >= 0 {
                self.close_fd(p, a as u64);
            } else {
                self.files.close(r);
            }
            self.files.close(w);
            return b;
        }
        let mut v = [0u8; 8];
        v[..4].copy_from_slice(&(a as u32).to_le_bytes());
        v[4..].copy_from_slice(&(b as u32).to_le_bytes());
        self.put(p, fds, &v);
        0
    }

    /// dup, dup2, dup3 and fcntl's F_DUPFD: `to` is the wanted number
    /// (exact when `exact`).
    pub fn dup(&mut self, p: usize, fd: u64, to: u64, exact: bool, cloexec: bool) -> i64 {
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        if exact {
            if to >= 1024 {
                return -e::EBADF;
            }
            if to == fd {
                return to as i64;
            }
            self.files.share(o, 1);
            self.set_fd(p, to, Fd::new(o, cloexec));
            return to as i64;
        }
        self.files.share(o, 1);
        let r = self.add_fd(p, to, Fd::new(o, cloexec));
        if r < 0 {
            self.files.close(o);
        }
        r
    }

    pub fn fcntl(&mut self, p: usize, fd: u64, cmd: u64, arg: u64) -> i64 {
        const F_DUPFD: u64 = 0;
        const F_GETFD: u64 = 1;
        const F_SETFD: u64 = 2;
        const F_GETFL: u64 = 3;
        const F_SETFL: u64 = 4;
        const F_DUPFD_CLOEXEC: u64 = 1030;
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        match cmd {
            F_DUPFD => self.dup(p, fd, arg, false, false),
            F_DUPFD_CLOEXEC => self.dup(p, fd, arg, false, true),
            F_GETFD => i64::from(self.proc(p).fds[fd as usize].unwrap().cloexec),
            F_SETFD => {
                self.proc_mut(p).fds[fd as usize].as_mut().unwrap().cloexec = arg & 1 != 0;
                0
            }
            F_GETFL => {
                let f = &self.files.open[&o];
                let mode = match f.node {
                    Node::PipeWrite(_) => 1,
                    Node::Tty | Node::PtyMaster(_) | Node::PtySlave(_) => 2,
                    _ => 0,
                };
                mode | if f.nonblock { O_NONBLOCK as i64 } else { 0 }
            }
            F_SETFL => {
                self.files.open.get_mut(&o).unwrap().nonblock = arg & O_NONBLOCK != 0;
                0
            }
            _ => -e::EINVAL,
        }
    }

    pub fn lseek(&mut self, p: usize, fd: u64, off: i64, whence: u64) -> i64 {
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        let f = self.files.open.get_mut(&o).unwrap();
        let end = match &f.node {
            Node::File { bytes, .. } => bytes.get().len() as i64,
            Node::Home { id, .. } => match self.home.as_ref().map(|h| h.size_of(*id)) {
                Some(Ok(s)) => s as i64,
                Some(Err(x)) => return x,
                None => return -e::EIO,
            },
            Node::Dir(_) if off == 0 && whence == 0 => {
                f.pos = 0;
                return 0;
            }
            _ => return -e::ESPIPE,
        };
        let base = match whence {
            0 => 0,
            1 => f.pos as i64,
            2 => end,
            // SEEK_DATA and SEEK_HOLE: files here have no holes, so data
            // is wherever the file is, and its end is the only hole.
            3 | 4 if off < 0 || off >= end => return -e::ENXIO,
            3 => 0,
            4 => end - off,
            _ => return -e::EINVAL,
        };
        let new = base.saturating_add(off);
        if new < 0 {
            return -e::EINVAL;
        }
        f.pos = new as u64;
        new
    }

    /// `struct stat` for a node, written at `buf`.
    fn stat_node(&self, p: usize, node: &Node, buf: u64) -> i64 {
        let (mode, len, links) = match node {
            Node::Tty => (S_IFCHR | 0o620, 0, 1),
            Node::PtyMaster(_) | Node::PtySlave(_) => (S_IFCHR | 0o620, 0, 1),
            Node::Null => (S_IFCHR | 0o666, 0, 1),
            Node::Gpu => (S_IFCHR | 0o666, 0, 1),
            Node::Dir(_) => (S_IFDIR | 0o755, 4096, 2),
            Node::Home { id, .. } => (
                S_IFREG | 0o644,
                self.home
                    .as_ref()
                    .and_then(|h| h.size_of(*id).ok())
                    .unwrap_or(0),
                1,
            ),
            Node::PipeRead(_) | Node::PipeWrite(_) => (S_IFIFO | 0o600, 0, 1),
            Node::Socket(_) | Node::Pair { .. } => (0o140000 | 0o777, 0, 1),
            // Linux shows these as files of no kind ("anon_inode").
            Node::EventFd(_) | Node::TimerFd(_) | Node::Epoll(_) => (0o600, 0, 1),
            Node::File { bytes, path } => (
                S_IFREG
                    | if path.starts_with("/bin/") || path.starts_with("/lib/") {
                        0o755
                    } else {
                        0o444
                    },
                bytes.get().len() as u64,
                1,
            ),
        };
        // Each file its own number (st_ino): a loader of shared
        // libraries tells libraries apart by it.
        let ino = match node {
            Node::File { path, .. } | Node::Home { path, .. } | Node::Dir(path) => {
                crate::fnv(0xcbf2_9ce4_8422_2325, path.as_bytes()) | 1
            }
            Node::PipeRead(id) | Node::PipeWrite(id) | Node::PtyMaster(id) | Node::PtySlave(id) => {
                *id + 2
            }
            _ => 1,
        };
        let mine = matches!(node, Node::Home { .. })
            || matches!(node, Node::Dir(d) if d == "/home" || d.starts_with("/home/"));
        let when = match node {
            Node::Home { id, .. } => self.home.as_ref().map_or(0, |h| h.time(*id)),
            Node::Dir(d) => self.home_time(d),
            _ => self.home.as_ref().map_or(0, |h| h.born()),
        };
        let r = self.stat_raw(p, mode, len, links, ino, mine, when, buf);
        // A device's number (st_rdev): the 3D library Mesa finds the
        // screen card by it (milestone 9, step 3b).
        if r == 0 && matches!(node, Node::Gpu) {
            let dev = u64::from(sysfs::RENDER_MAJOR << 8 | sysfs::RENDER_MINOR);
            if !self.put(p, buf + crate::calls::STAT_RDEV as u64, &dev.to_le_bytes()) {
                return -e::EFAULT;
            }
        }
        r
    }

    /// When the file or folder at `path` changed (step 5h): a Linux home
    /// one's time, or the world's start for everything else.
    fn home_time(&self, path: &str) -> u64 {
        let Some(h) = self.home.as_ref() else {
            return 0;
        };
        if (path == "/home" || path.starts_with("/home/"))
            && let Ok((id, _)) = h.find(path)
        {
            return h.time(id);
        }
        h.born()
    }

    /// `struct stat` with these fields, written at `buf`.
    /// `mine`: owned by the Linux user (Linux home), not by the system.
    #[allow(clippy::too_many_arguments)]
    fn stat_raw(
        &self,
        p: usize,
        mode: u32,
        len: u64,
        links: u64,
        ino: u64,
        mine: bool,
        when: u64,
        buf: u64,
    ) -> i64 {
        let (size, o_mode, o_size, o_blksize) = crate::calls::STAT;
        let mut st = alloc::vec![0u8; size];
        // Last read, changed and status changed: the same time (seconds
        // and nanoseconds at 72, 88 and 104 on both processors).
        for at in [72, 88, 104] {
            st[at..at + 8].copy_from_slice(&(when / 1_000_000_000).to_le_bytes());
            st[at + 8..at + 16].copy_from_slice(&(when % 1_000_000_000).to_le_bytes());
        }
        st[64..72].copy_from_slice(&len.div_ceil(512).to_le_bytes());
        st[0..8].copy_from_slice(&1u64.to_le_bytes());
        st[8..16].copy_from_slice(&ino.to_le_bytes());
        st[o_mode..o_mode + 4].copy_from_slice(&mode.to_le_bytes());
        st[o_size..o_size + 8].copy_from_slice(&len.to_le_bytes());
        st[o_blksize..o_blksize + 4].copy_from_slice(&4096u32.to_le_bytes());
        let (o_nlink, _) = crate::calls::STAT_NLINK;
        st[o_nlink..o_nlink + 4].copy_from_slice(&(links as u32).to_le_bytes());
        if mine {
            let u = crate::calls::STAT_UID;
            st[u..u + 4].copy_from_slice(&1000u32.to_le_bytes());
            st[u + 4..u + 8].copy_from_slice(&1000u32.to_le_bytes());
        }
        if self.put(p, buf, &st) { 0 } else { -e::EFAULT }
    }

    pub fn fstat(&self, p: usize, fd: u64, buf: u64) -> i64 {
        let Some(o) = self.ofd(p, fd) else {
            return -e::EBADF;
        };
        self.stat_node(p, &self.files.open[&o].node, buf)
    }

    pub fn stat_path(&self, p: usize, dirfd: u64, path: u64, buf: u64, flags: u64) -> i64 {
        const AT_EMPTY_PATH: u64 = 0x1000;
        let Some(text) = self.cstr(p, path) else {
            return -e::EFAULT;
        };
        if text.is_empty() && flags & AT_EMPTY_PATH != 0 {
            return self.fstat(p, dirfd, buf);
        }
        let full = match self.at_path(p, dirfd, path) {
            Ok(f) => f,
            Err(x) => return x,
        };
        if full == "/home" || full.starts_with("/home/") {
            let Some(home) = self.home.as_ref() else {
                return -e::ENOENT;
            };
            let ino = crate::fnv(0xcbf2_9ce4_8422_2325, full.as_bytes()) | 1;
            let when = self.home_time(&full);
            return match home.stat(&full) {
                Ok((len, true)) => self.stat_raw(p, S_IFDIR | 0o755, len, 2, ino, true, when, buf),
                Ok((len, false)) => self.stat_raw(p, S_IFREG | 0o644, len, 1, ino, true, when, buf),
                Err(x) => x,
            };
        }
        if matches!(
            full.as_str(),
            "/" | "/bin" | "/lib" | "/proc" | "/dev" | "/dev/pts"
        ) {
            let mut st = alloc::vec![0u8; crate::calls::STAT.0];
            let o = crate::calls::STAT.1;
            st[o..o + 4].copy_from_slice(&(S_IFDIR | 0o755).to_le_bytes());
            return if self.put(p, buf, &st) { 0 } else { -e::EFAULT };
        }
        match self.lookup(p, &full) {
            Ok(n) => self.stat_node(p, &n, buf),
            Err(x) => x,
        }
    }

    /// statx (step 5h; Claude Code's engine asks it first): what
    /// [`Self::stat_path`] finds, in `struct statx`'s layout (the same on
    /// both processors).
    pub fn statx(&mut self, p: usize, dirfd: u64, path: u64, flags: u64, buf: u64) -> i64 {
        let size = crate::calls::STAT.0;
        let Some(out) = self.bytes(p, buf, 256) else {
            return -e::EFAULT;
        };
        let saved: Vec<u8> = out[..size].to_vec();
        let r = self.stat_path(p, dirfd, path, buf, flags);
        let st: Vec<u8> = out[..size].to_vec();
        out[..size].copy_from_slice(&saved);
        if r != 0 {
            return r;
        }
        let u32_at = |o: usize| u32::from_le_bytes(st[o..o + 4].try_into().unwrap());
        let u64_at = |o: usize| u64::from_le_bytes(st[o..o + 8].try_into().unwrap());
        let (_, o_mode, o_size, _) = crate::calls::STAT;
        let (o_nlink, wide) = crate::calls::STAT_NLINK;
        let nlink = if wide {
            u64_at(o_nlink) as u32
        } else {
            u32_at(o_nlink)
        };
        let uid = crate::calls::STAT_UID;
        let len = u64_at(o_size);
        let mut x = [0u8; 256];
        // STATX_BASIC_STATS: type, mode, links, owner, times, inode,
        // size, blocks.
        x[0..4].copy_from_slice(&0x7ffu32.to_le_bytes());
        x[4..8].copy_from_slice(&4096u32.to_le_bytes());
        x[16..20].copy_from_slice(&nlink.to_le_bytes());
        x[20..24].copy_from_slice(&u32_at(uid).to_le_bytes());
        x[24..28].copy_from_slice(&u32_at(uid + 4).to_le_bytes());
        x[28..30].copy_from_slice(&(u32_at(o_mode) as u16).to_le_bytes());
        x[32..40].copy_from_slice(&u64_at(8).to_le_bytes());
        x[40..48].copy_from_slice(&len.to_le_bytes());
        x[48..56].copy_from_slice(&len.div_ceil(512).to_le_bytes());
        // Times (struct statx_timestamp: i64 seconds, u32 nanoseconds,
        // padding): last read, made, status changed, changed, all as
        // `struct stat` has them.
        for (from, to) in [(72, 64), (88, 80), (104, 96), (88, 112)] {
            x[to..to + 8].copy_from_slice(&st[from..from + 8]);
            x[to + 8..to + 12].copy_from_slice(&st[from + 8..from + 12]);
        }
        // A device's own number, major and minor.
        let dev = u64_at(crate::calls::STAT_RDEV) as u32;
        x[128..132].copy_from_slice(&(dev >> 8).to_le_bytes());
        x[132..136].copy_from_slice(&(dev & 0xff).to_le_bytes());
        // Device 0:1, as st_dev.
        x[140..144].copy_from_slice(&1u32.to_le_bytes());
        out.copy_from_slice(&x);
        0
    }

    /// getrusage (step 5h; Claude Code asks how much processor time it
    /// used): no time counted yet, the memory it was given.
    pub fn rusage(&self, p: usize, buf: u64) -> i64 {
        let mut r = [0u8; 144];
        // ru_maxrss in KiB, after the two times.
        let kib = (self.proc(p).pages.len() as u64) * (crate::PAGE / 1024);
        r[32..40].copy_from_slice(&kib.to_le_bytes());
        if self.put(p, buf, &r) { 0 } else { -e::EFAULT }
    }

    /// statfs and fstatfs: one file system in memory, as tmpfs answers
    /// (the same layout on both processors).
    pub fn statfs(&self, p: usize, buf: u64) -> i64 {
        let mut s = [0u8; 120];
        let words: [u64; 7] = [
            0x0102_1994, // TMPFS_MAGIC
            4096,
            1 << 20,
            1 << 19,
            1 << 19,
            1 << 20,
            1 << 19,
        ];
        for (k, w) in words.iter().enumerate() {
            s[8 * k..8 * k + 8].copy_from_slice(&w.to_le_bytes());
        }
        // f_fsid at 56, then f_namelen and f_frsize.
        s[64..72].copy_from_slice(&255u64.to_le_bytes());
        s[72..80].copy_from_slice(&4096u64.to_le_bytes());
        if self.put(p, buf, &s) { 0 } else { -e::EFAULT }
    }

    /// The name Linux shows for an open file in `/proc/<pid>/fd/<n>`.
    fn node_name(&self, node: &Node) -> String {
        match node {
            Node::File { path, .. } | Node::Home { path, .. } | Node::Dir(path) => path.clone(),
            Node::Tty => String::from("/dev/tty"),
            Node::Null => String::from("/dev/null"),
            Node::Gpu => String::from("/dev/dri/renderD128"),
            Node::PtyMaster(_) => String::from("/dev/ptmx"),
            Node::PtySlave(id) => {
                let index = self.files.ptys.get(id).map_or(*id, |x| u64::from(x.index));
                alloc::format!("/dev/pts/{index}")
            }
            Node::PipeRead(id) | Node::PipeWrite(id) => alloc::format!("pipe:[{id}]"),
            Node::Socket(id) => alloc::format!("socket:[{id}]"),
            Node::Pair { rx, .. } => alloc::format!("socket:[{rx}]"),
            Node::EventFd(_) => String::from("anon_inode:[eventfd]"),
            Node::TimerFd(_) => String::from("anon_inode:[timerfd]"),
            Node::Epoll(_) => String::from("anon_inode:[eventpoll]"),
        }
    }

    /// access and faccessat: whether `path` (from folder `dirfd`) is
    /// there.
    pub fn access(&self, p: usize, dirfd: u64, path: u64) -> i64 {
        let full = match self.at_path(p, dirfd, path) {
            Ok(f) => f,
            Err(x) => return x,
        };
        match self.lookup(p, &full) {
            Ok(_) => 0,
            Err(x) if x == -e::EACCES => 0,
            Err(x) => x,
        }
    }

    /// readlink and readlinkat (`path` from folder `dirfd`).
    pub fn readlink(&self, p: usize, dirfd: u64, path: u64, buf: u64, len: u64) -> i64 {
        let full = match self.at_path(p, dirfd, path) {
            Ok(f) => f,
            Err(x) => return x,
        };
        let target = full
            .strip_prefix("/proc/")
            .and_then(|r| r.strip_suffix("/exe"))
            .and_then(|who| self.proc_named(p, who))
            .map(|q| self.proc(q).exe.clone())
            .or_else(|| {
                // An open file's name (programs find a folder's whole
                // path this way, as realpath does).
                let rest = full.strip_prefix("/proc/")?;
                let (who, n) = rest.split_once("/fd/")?;
                let q = self.proc_named(p, who)?;
                let o = self.ofd(q, n.parse().ok()?)?;
                Some(self.node_name(&self.files.open[&o].node))
            })
            .or_else(|| {
                let to = self.has_gpu().then(|| sysfs::link(&full)).flatten()?;
                Some(String::from(to))
            });
        let Some(t) = target else {
            return if self.lookup(p, &full).is_ok() {
                -e::EINVAL
            } else {
                -e::ENOENT
            };
        };
        let n = t.len().min(len as usize);
        if self.put(p, buf, &t.as_bytes()[..n]) {
            n as i64
        } else {
            -e::EFAULT
        }
    }

    pub fn getcwd(&self, p: usize, buf: u64, len: u64) -> i64 {
        let cwd = self.proc(p).cwd.clone();
        if cwd.len() as u64 + 1 > len {
            return -e::ERANGE;
        }
        if self.put(p, buf, cwd.as_bytes()) && self.put(p, buf + cwd.len() as u64, &[0]) {
            cwd.len() as i64 + 1
        } else {
            -e::EFAULT
        }
    }

    pub fn chdir(&mut self, p: usize, path: u64) -> i64 {
        let Some(path) = self.cstr(p, path) else {
            return -e::EFAULT;
        };
        let full = self.full_path(p, &path);
        let home_dir = |w: &World| match w.home.as_ref().map(|h| h.find(&full)) {
            Some(Ok((_, true))) => Ok(()),
            Some(Ok((_, false))) => Err(-e::ENOTDIR),
            Some(Err(x)) => Err(x),
            None => Err(-e::ENOENT),
        };
        if full == "/home" || full.starts_with("/home/") {
            if let Err(x) = home_dir(self) {
                return x;
            }
        } else if !matches!(full.as_str(), "/" | "/bin" | "/proc" | "/dev") {
            return -e::ENOENT;
        }
        self.proc_mut(p).cwd = full;
        0
    }

    /// Descriptors marked close-on-exec close (execve).
    pub fn close_on_exec(&mut self, p: usize) {
        let n = self.proc(p).fds.len();
        for fd in 0..n {
            if self.proc(p).fds[fd].is_some_and(|f| f.cloexec) {
                self.close_fd(p, fd as u64);
            }
        }
    }

    /// A copy of process `p`'s descriptors (fork).
    pub fn copy_fds(&mut self, p: usize) -> Vec<Option<Fd>> {
        let fds = self.proc(p).fds.clone();
        for f in fds.iter().flatten() {
            self.files.share(f.ofd, 1);
        }
        fds
    }
}
