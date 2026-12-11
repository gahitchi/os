// SPDX-License-Identifier: GPL-3.0-only
//! Programs Alaya downloads for the Linux world (milestone 8b, step 5d;
//! decision 185): Claude Code, the way the person chose, and a test
//! program from the test internet. The world fetches the release named
//! by the publisher's "stable" file over Alaya's own HTTPS, checks it
//! against the manifest's fingerprint and size as it arrives, and keeps
//! it in Linux home where Claude Code's own installer would put it
//! (`~/.local/share/claude/versions/<version>`). Nothing is bundled with
//! Alaya.

use alloc::string::String;

use alaya_fetch::{Failed, Sockets};
use alaya_programs::linux as lx;
use alaya_programs::net as n;
use alaya_sys::say;

use crate::{Error, Image, World};

/// Where a program comes from and where it goes.
pub struct Source {
    pub name: &'static str,
    pub base: &'static str,
    /// Platform names in the manifest, PC then ARM.
    pub platforms: [&'static str; 2],
    pub file: &'static str,
    /// Its folder in Linux home (the version is the file's name).
    pub folder: &'static str,
    /// The test internet's root, or Alaya's own roots.
    pub test_root: bool,
    /// Its arguments and extra environment when Alaya runs it.
    pub args: &'static [&'static str],
    pub env: &'static [&'static str],
}

pub const SOURCES: [Source; 3] = [
    Source {
        name: "Claude Code",
        base: "https://storage.googleapis.com/claude-code-dist-86c565f3-f756-42ad-8dfa-d59b1c096819/claude-code-releases",
        platforms: ["linux-x64-musl", "linux-arm64-musl"],
        file: "claude",
        folder: "/home/.local/share/claude/versions",
        test_root: false,
        args: &["--version"],
        // No updates of its own and nothing it need not send: Alaya
        // fetches new versions (decision 185).
        env: &[
            "DISABLE_AUTOUPDATER=1",
            "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1",
            "TERM=dumb",
        ],
    },
    Source {
        name: "the test program",
        base: "https://alaya.test:47443/releases",
        platforms: ["linux-x64-musl", "linux-arm64-musl"],
        file: "claude",
        folder: "/home/.local/share/alaya-test/versions",
        test_root: true,
        args: &lx::ARGS,
        env: &[],
    },
    Source {
        name: "the broken test program",
        base: "https://alaya.test:47443/broken",
        platforms: ["linux-x64-musl", "linux-arm64-musl"],
        file: "claude",
        folder: "/home/.local/share/alaya-test/broken",
        test_root: true,
        args: &lx::ARGS,
        env: &[],
    },
];

/// Claude Code's scripted working session (milestone 8b, step 5h;
/// decision 192): one task given on its command line, worked with its
/// own tools (shell, read, edit) in Linux home, its answers coming from
/// the test internet's stand-in for Anthropic's service, so no account
/// or key is needed and nothing leaves the test machine.
pub const SESSION_ARGS: [&str; 7] = [
    "--debug",
    "-p",
    "Make the notes in /home/work final and keep the change in git.",
    "--allowedTools",
    "Bash,Read,Edit",
    "--output-format",
    "text",
];
pub const SESSION_ENV: [&str; 4] = [
    // Its scratch folder by its real name: it refuses one whose path
    // leads elsewhere (`/tmp` is Linux home's `.tmp`).
    "CLAUDE_CODE_TMPDIR=/home/.tmp",
    "ANTHROPIC_BASE_URL=http://10.0.2.2:47080",
    "ANTHROPIC_API_KEY=alaya-test-key-not-a-secret",
    "SHELL=/bin/bash",
];
/// Where the session works.
pub const SESSION_DIR: &str = "/home";

/// The test internet's root certificate (`tls/testdata`): trusted only
/// for the test program.
const TEST_ROOT: &[u8] = include_bytes!("../../../../../tls/testdata/test-root.der");

/// The world, as the downloader's network.
struct WorldNet<'w> {
    w: &'w mut World,
    waits: u64,
}

impl WorldNet<'_> {
    fn ask(&self, label: u64, words: &[u64]) -> (u64, [u64; 6]) {
        match self.w.net.as_ref() {
            Some(net) => net.ask(label, words),
            None => (n::BAD, [0; 6]),
        }
    }
}

impl Sockets for WorldNet<'_> {
    fn tcp(&mut self, addr: u64, port: u64) -> Option<u64> {
        let (r, w) = self.ask(n::OPEN, &[n::TCP, addr, port, 0]);
        if r != n::OK {
            return None;
        }
        let s = w[0];
        for _ in 0..1500 {
            let st = self.ask(n::STATUS, &[s]).1;
            if st[0] == n::OPEN_STATE {
                return Some(s);
            }
            if st[0] != n::CONNECTING {
                break;
            }
            self.wait();
        }
        self.close(s);
        None
    }

    fn udp(&mut self, addr: u64, port: u64) -> Option<u64> {
        let (r, w) = self.ask(n::OPEN, &[n::UDP, addr, port, 0]);
        (r == n::OK).then_some(w[0])
    }

    fn send(&mut self, sock: u64, data: &[u8]) -> Option<usize> {
        let buf = crate::net::xfer();
        let k = data.len().min(buf.len());
        buf[..k].copy_from_slice(&data[..k]);
        let (r, w) = self.ask(n::SEND, &[sock, k as u64]);
        (r == n::OK).then_some(w[0] as usize)
    }

    fn recv(&mut self, sock: u64, out: &mut [u8]) -> Option<usize> {
        let want = out.len().min(n::XFER_BYTES);
        let (r, w) = self.ask(n::RECV, &[sock, want as u64]);
        if r != n::OK {
            return None;
        }
        let k = (w[0] as usize).min(want);
        out[..k].copy_from_slice(&crate::net::xfer()[..k]);
        Some(k)
    }

    fn ended(&mut self, sock: u64) -> bool {
        let (r, st) = self.ask(n::STATUS, &[sock]);
        r != n::OK || (st[1] == 0 && (st[0] == n::CLOSED || st[0] == n::PEER_DONE))
    }

    fn close(&mut self, sock: u64) {
        self.ask(n::CLOSE, &[sock]);
    }

    fn wait(&mut self) {
        // The world's clock ticks every 10 ms.
        let _ = alaya_sys::wait(self.w.ntfn);
        self.waits += 1;
        if self.waits.is_multiple_of(1000) {
            say!(
                "download: still waiting for the network ({} waits)",
                self.waits
            );
        }
    }

    fn names_server(&mut self) -> Option<(u64, u64)> {
        let (a, p) = self.w.net.as_ref()?.names();
        (a != 0).then_some((u64::from(a), u64::from(p)))
    }

    fn random(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let r = self.w.random().to_le_bytes();
            chunk.copy_from_slice(&r[..chunk.len()]);
        }
    }

    fn now(&mut self) -> u64 {
        self.w.realtime_ns().map_or(0, |ns| ns / 1_000_000_000)
    }

    fn note(&mut self, what: core::fmt::Arguments) {
        say!("download: {what}");
    }
}

/// A failure as a number for Alaya's answer.
fn code(f: Failed) -> u64 {
    match f {
        Failed::NoAddress => 1,
        Failed::NoConnection => 2,
        Failed::Tls(alaya_tls::Error::Certificate(_)) => 3,
        Failed::Tls(_) => 4,
        Failed::Status(_) => 5,
        Failed::Manifest => 6,
        Failed::WrongSize => 7,
        Failed::WrongFingerprint => 8,
    }
}

impl World {
    /// Download and keep the newest release of source `which`: [result
    /// (0, or why not), its size, the first 8 bytes of its fingerprint,
    /// seconds it took, 0, 0]. The path is remembered for
    /// [`World::installed`].
    pub fn install(&mut self, which: usize) -> [u64; 6] {
        let Some(src) = SOURCES.get(which) else {
            return [9, 0, 0, 0, 0, 0];
        };
        if self.net.is_none() || self.home.is_none() {
            return [2, 0, 0, 0, 0, 0];
        }
        let platform = src.platforms[usize::from(cfg!(target_arch = "aarch64"))];
        let part = alloc::format!("{}/download.part", src.folder);
        let id = match self.home.as_mut().unwrap().fresh_file(&part) {
            Ok(id) => id,
            Err(_) => return [10, 0, 0, 0, 0, 0],
        };
        let home = self.home.take().unwrap();
        let _ = home.opened(id);
        let start = alaya_sys::clock();
        let roots: alloc::vec::Vec<&[u8]> = if src.test_root {
            alloc::vec![TEST_ROOT]
        } else {
            alaya_tls::ROOTS.to_vec()
        };
        let mut at = 0u64;
        let result = {
            let mut net = WorldNet { w: self, waits: 0 };
            alaya_fetch::release(&mut net, src.base, platform, src.file, &roots, &mut |d| {
                home.write_at(id, at, d).map_err(|_| alaya_tls::Error::Io)?;
                let before = at >> 24;
                at += d.len() as u64;
                if at >> 24 != before {
                    say!("download: {} MiB of {} so far", at >> 20, src.name);
                }
                Ok(())
            })
        };
        let _ = home.closed(id);
        self.home = Some(home);
        let secs = (alaya_sys::clock() - start) / self.clock_hz.max(1);
        let home = self.home.as_mut().unwrap();
        match result {
            Ok(r) => {
                // What Linux home kept must be what arrived (step 5h):
                // read it back and check its fingerprint again.
                let mut sum = alaya_crypto::Sha256::new();
                let mut buf = alloc::vec![0u8; 64 << 10];
                let mut off = 0u64;
                while off < r.size {
                    match home.read_at(id, off, &mut buf) {
                        Ok(n) if n > 0 => {
                            sum.update(&buf[..n]);
                            off += n as u64;
                        }
                        _ => break,
                    }
                }
                if off != r.size || sum.finish() != r.fingerprint {
                    say!(
                        "{}: the copy Linux home kept differs from what arrived (read back {off} of {} bytes)",
                        src.name,
                        r.size
                    );
                    let _ = home.remove(&part, false);
                    return [10, r.size, 0, secs, 0, 0];
                }
                let path = alloc::format!("{}/{}", src.folder, r.version);
                let _ = home.remove(&path, false);
                if home.rename(&part, &path) != 0 {
                    return [10, 0, 0, 0, 0, 0];
                }
                say!(
                    "installed {} {} ({} bytes, fingerprint checked) in {} s: {}",
                    src.name,
                    r.version,
                    r.size,
                    secs,
                    path
                );
                self.installed[which] = Some(path);
                let fp = u64::from_le_bytes(r.fingerprint[..8].try_into().unwrap());
                [0, r.size, fp, secs, 0, 0]
            }
            Err(f) => {
                let _ = home.remove(&part, false);
                say!("{} was not installed: {:?}", src.name, f);
                [code(f), at, 0, secs, 0, 0]
            }
        }
    }

    /// Run the program source `which` installed, as a job answered to
    /// `asker` when it ends (like a test program).
    pub fn start_installed(
        &mut self,
        which: usize,
        session: bool,
        asker: u64,
    ) -> Result<usize, Error> {
        if self.installed.get(which).is_none_or(Option::is_none)
            || (session && which != lx::CLAUDE_CODE as usize)
        {
            return Err(Error::InvalidArgument);
        }
        let (path, head, id, len) = self.installed_image(which)?;
        let name = SOURCES[which].file;
        let tty = self.files.open_node(crate::files::Node::Tty, false);
        self.files.share(tty, 2);
        let fds = alloc::vec![Some(crate::files::Fd::new(tty, false)); 3];
        let mut argv = alloc::vec![String::from(name)];
        let (args, more): (&[&str], &[&str]) = if session {
            (&SESSION_ARGS, &SESSION_ENV)
        } else {
            (SOURCES[which].args, &[])
        };
        argv.extend(args.iter().map(|s| String::from(*s)));
        let env: alloc::vec::Vec<String> = lx::ENV
            .iter()
            .chain(SOURCES[which].env)
            .chain(more)
            .map(|s| String::from(*s))
            .collect();
        let image = Image {
            bytes: &head,
            home: Some(id),
            len,
        };
        self.start_program(
            String::from(name),
            &path,
            image,
            &argv,
            &env,
            fds,
            Some(asker),
        )
        .map(|(j, p)| {
            if session {
                self.proc_mut(p).cwd = String::from(SESSION_DIR);
            }
            j
        })
    }
}
