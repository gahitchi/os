// SPDX-License-Identifier: GPL-3.0-only
//! Milestone 6 checks, part two: the desktop, first setup and login, and
//! the first apps; then the first program's lasting job, looking after
//! the drivers and the apps (`Session::serve`).
//!
//! The host (`cargo xtask test`) types and drags through QEMU when the
//! checks ask it to ("keys: ...", "drag from ..."). Without a host (the
//! phone script), the first program sends the same keys and mouse moves
//! to the desktop itself, through the same path the drivers' events take.

use core::sync::atomic::Ordering::SeqCst;

use alaya_crypto::Sha256;
use alaya_programs::desktop::{self as dk, parts, role, stage};
use alaya_programs::files::{self as fs, APPS, DOCS, st};
use alaya_programs::linux as lx;
use alaya_programs::load;
use alaya_programs::seat::ev;
use alaya_sys::abi::{BootInfo, FAULT_LABEL, map};
use alaya_sys::program::{self, Parent, Slots, Spec};
use alaya_sys::{Caps, Kind, Msg, MsgInfo, rights};

use crate::m3::sleep_until;
use crate::m4b::module;
use crate::m5::{STORE_EP, XFER_AT_PUB, XFER_PAGES};
use crate::m6::{
    BAR, FONTS_AT, HOST, SCRATCH, Seat, alloc_free, carve, input_page, sc, screen_page,
    screen_pixels,
};
use crate::say;

const DESKTOP_PRIORITY: u64 = 150;
const APP_PRIORITY: u64 = 100;
const DESKTOP_SLOTS: u64 = 512;
const APP_SLOTS: u64 = 256;
/// Fault reports of apps come with this badge plus the app's role.
const APP_FAULT: u64 = 0x100;

/// The key of the machine's own files (who can log in, the login parts).
/// The TPM keeps it from milestone 13; until then it is in the image.
const MACHINE_FILES_KEY: [u8; 32] = *b"alaya machine files key, m6 only";
/// The memory of the slow PIN step: 2^16 entries of 32 bytes (2 MiB).
const PIN_WORK: u64 = 1 << 16;
// The checks set up the PIN 2468 and try the wrong PIN 1357.

/// Ask the desktop something, as the first program (badge 0).
pub(crate) fn ask(ep: u64, label: u64, words: &[u64]) -> [u64; 6] {
    alaya_sys::ipc_call(ep, &Msg::new(label, words), Caps::default())
        .map(|m| m.words)
        .unwrap_or([u64::MAX; 6])
}

#[derive(Clone, Copy, Default)]
struct App {
    ut: u64,
    slots: u64,
    ntfn: u64,
    desktop: u64,
    store: u64,
    fault: u64,
    starts: u64,
    /// Its main thread, to freeze it while its task is paused.
    thread: u64,
}

/// Everything the first program keeps running after its checks.
pub(crate) struct Session<'a> {
    pub s: Seat<'a>,
    pub(crate) ep: u64,
    session_ntfn: u64,
    sizes: [u64; 4],
    apps: [App; role::LAST as usize + 1],
    pub(crate) person: u64,
    /// The machine's own files (installed apps' records), once asked for.
    machine: Option<Files>,
    /// Whether the area bundles are read into is mapped.
    load_mapped: bool,
    /// Whether the last installed app started had a store handle.
    pub(crate) store_given: Option<bool>,
    /// Apps the desktop asked to start, seen while waiting.
    asked: core::cell::Cell<u64>,
    gpu: usize,
    keyboard: usize,
    pointer: usize,
}

/// The first program's own way into the store, as person `person`.
pub(crate) struct Files {
    pub(crate) ep: u64,
}

impl Files {
    pub(crate) fn buf(&self) -> &'static mut [u8] {
        let base = XFER_AT_PUB;
        // SAFETY: channel 0's transfer pages are mapped here; one request
        // at a time.
        unsafe { core::slice::from_raw_parts_mut(base as *mut u8, fs::XFER_BYTES) }
    }

    pub(crate) fn call(&self, label: u64, words: &[u64]) -> [u64; 6] {
        alaya_sys::ipc_call(self.ep, &Msg::new(label, words), Caps::default())
            .map(|m| m.words)
            .unwrap_or([u64::MAX; 6])
    }

    pub(crate) fn lookup(&self, dir: u64, name: &str) -> Option<u64> {
        self.buf()[..name.len()].copy_from_slice(name.as_bytes());
        let r = self.call(fs::LOOKUP, &[dir, name.len() as u64]);
        (r[0] == st::OK).then_some(r[1])
    }

    /// The first `out.len()` bytes of a file, and its size.
    pub(crate) fn read(&self, f: u64, out: &mut [u8]) -> Option<u64> {
        let size = self.call(fs::STAT, &[f]);
        if size[0] != st::OK {
            return None;
        }
        let n = out.len().min(fs::XFER_BYTES);
        let r = self.call(fs::READ, &[f, 0, n as u64]);
        if r[0] != st::OK {
            return None;
        }
        out[..r[1] as usize].copy_from_slice(&self.buf()[..r[1] as usize]);
        Some(size[1])
    }

    pub(crate) fn root(&self, class: u64) -> u64 {
        self.call(fs::ROOT, &[class])[1]
    }

    /// Up to `out.len()` bytes (at most one transfer) from `off`.
    pub(crate) fn read_at(&self, f: u64, off: u64, out: &mut [u8]) -> Option<usize> {
        let n = out.len().min(fs::XFER_BYTES);
        let r = self.call(fs::READ, &[f, off, n as u64]);
        if r[0] != st::OK {
            return None;
        }
        let got = (r[1] as usize).min(n);
        out[..got].copy_from_slice(&self.buf()[..got]);
        Some(got)
    }

    pub(crate) fn size(&self, f: u64) -> Option<u64> {
        let r = self.call(fs::STAT, &[f]);
        (r[0] == st::OK).then_some(r[1])
    }

    /// Where `name` is among the documents (not folders) in `dir`, in
    /// name order: its row in Alaya's Open window.
    pub(crate) fn place_in_docs(&self, dir: u64, name: &[u8]) -> usize {
        let r = self.call(fs::LIST, &[dir]);
        if r[0] != st::OK {
            return 0;
        }
        let mut names = [[0u8; 32]; 64];
        let mut lens = [0usize; 64];
        let mut files = [0u64; 64];
        let n = (r[1] as usize).min(64);
        for i in 0..n {
            let o = 48 * i;
            let b = self.buf();
            let w = |k: usize| u64::from_le_bytes(b[o + 8 * k..o + 8 * k + 8].try_into().unwrap());
            files[i] = w(0);
            lens[i] = (w(1) as usize).min(32);
            names[i][..lens[i]].copy_from_slice(&b[o + 16..o + 16 + lens[i]]);
        }
        (0..n)
            .filter(|&i| {
                let st = self.call(fs::STAT, &[files[i]]);
                st[0] == st::OK && st[3] == 0 && names[i][..lens[i]] < *name
            })
            .count()
    }
}

/// "{home}", `downs` times "{down}", then "{enter}": a row of Alaya's
/// Open window, picked.
pub(crate) fn key_list(buf: &mut [u8; 256], downs: usize) -> &str {
    let mut n = 0;
    let mut add = |s: &[u8]| {
        buf[n..n + s.len()].copy_from_slice(s);
        n += s.len();
    };
    add(b"{home}");
    for _ in 0..downs {
        add(b"{down}");
    }
    add(b"{enter}");
    core::str::from_utf8(&buf[..n]).unwrap_or("")
}

/// The editor's return point as the store has it: cursor and the text's
/// length.
pub(crate) fn return_point(f: &Files, buf: &mut [u8]) -> Option<(u64, usize)> {
    return_point_of(f, buf).map(|r| (r.0, r.1))
}

/// The editor's return point: cursor, the text's length, whether it is
/// saved, and the file's name (in `buf`, from `name_at` on).
pub(crate) fn return_point_of(f: &Files, buf: &mut [u8]) -> Option<(u64, usize, bool, usize)> {
    let apps = f.root(APPS);
    let r = f.lookup(apps, "editor-return")?;
    let size = f.read(r, buf)? as usize;
    let w = |i: usize| u64::from_le_bytes(buf[8 * i..8 * i + 8].try_into().unwrap());
    if size < 48 || size > buf.len() {
        return None;
    }
    let len = w(4) as usize;
    let name = w(5) as usize;
    (48 + name + len == size).then(|| (w(1), len, w(3) == 0, name))
}

impl<'a> Session<'a> {
    /// Type `spec` (see `alaya_programs::desktop::keys`): the host types it
    /// if there is one, else the first program sends the key events.
    pub(crate) fn keys(&self, spec: &str, done: impl Fn() -> bool, ms: u64) -> bool {
        say!("keys: {spec}");
        if HOST.load(SeqCst) {
            if sleep_until(ms, &done) {
                return true;
            }
            say!("the typed keys did not arrive; sending them myself");
        }
        dk::keys(spec, |code, mods| {
            let press = |c: u16, v: u32| {
                ask(
                    self.ep,
                    dk::INJECT,
                    &[u64::from(ev::KEY), u64::from(c), u64::from(v)],
                );
            };
            if mods & 1 != 0 {
                press(42, 1);
            }
            if mods & 2 != 0 {
                press(29, 1);
            }
            if mods & 4 != 0 {
                press(125, 1);
            }
            press(code, 1);
            press(code, 0);
            if mods & 4 != 0 {
                press(125, 0);
            }
            if mods & 2 != 0 {
                press(29, 0);
            }
            if mods & 1 != 0 {
                press(42, 0);
            }
        });
        sleep_until(ms, done)
    }

    /// Drag with the left button from one place to another.
    pub(crate) fn drag(&self, from: (u64, u64), to: (u64, u64), done: impl Fn() -> bool) -> bool {
        say!(
            "desktop: drag from {} {} to {} {}",
            from.0,
            from.1,
            to.0,
            to.1
        );
        // Long: a second click is not always harmless (an undo button).
        if HOST.load(SeqCst) && sleep_until(30_000, &done) {
            return true;
        }
        let (w, h) = self.size();
        let at = |x: u64, y: u64| {
            let ax = x * (u64::from(ev::ABS_MAX) + 1) / w;
            let ay = y * (u64::from(ev::ABS_MAX) + 1) / h;
            ask(
                self.ep,
                dk::INJECT,
                &[u64::from(ev::ABS), u64::from(ev::ABS_X), ax],
            );
            ask(
                self.ep,
                dk::INJECT,
                &[u64::from(ev::ABS), u64::from(ev::ABS_Y), ay],
            );
            ask(self.ep, dk::INJECT, &[u64::from(ev::SYN), 0, 0]);
        };
        let button = |down: u64| {
            ask(
                self.ep,
                dk::INJECT,
                &[u64::from(ev::KEY), u64::from(ev::BTN_LEFT), down],
            );
        };
        at(from.0, from.1);
        button(1);
        for i in 1..=10 {
            let x = (from.0 as i64 + (to.0 as i64 - from.0 as i64) * i / 10) as u64;
            let y = (from.1 as i64 + (to.1 as i64 - from.1 as i64) * i / 10) as u64;
            at(x, y);
        }
        button(0);
        sleep_until(5000, done)
    }

    /// The size the pointer's absolute position is scaled to: the main
    /// screen, as the desktop does (the whole picture when the driver
    /// lists no screens).
    fn size(&self) -> (u64, u64) {
        let sp = screen_page(&self.s.dev[self.gpu].unwrap());
        if load(&sp.screens) > 0 {
            (load(&sp.rects[0][2]), load(&sp.rects[0][3]))
        } else {
            (load(&sp.width), load(&sp.height))
        }
    }

    /// Start the apps the desktop asked for meanwhile (the dock, an undo
    /// that opens a window again); `serve` does this after the checks.
    pub(crate) fn start_asked(&mut self) -> u64 {
        let bits = self.asked_bits();
        self.asked.set(0);
        for r in 1..=role::LAST {
            if bits & (1 << r) != 0 {
                self.start_app(r);
            }
        }
        bits
    }

    /// What the desktop asked for so far (kept for `start_asked`).
    pub(crate) fn asked_bits(&self) -> u64 {
        let bits = self.asked.get() | alaya_sys::poll(self.session_ntfn).unwrap_or(0);
        self.asked.set(bits);
        bits
    }

    pub(crate) fn session(&self) -> [u64; 6] {
        ask(self.ep, dk::SESSION, &[])
    }

    /// The window of the app with role `r`, if it has one open.
    pub(crate) fn window_of(&self, r: u64) -> Option<u64> {
        let a = ask(self.ep, dk::WINDOW_OF, &[r]);
        (a[0] == dk::OK).then_some(a[1])
    }

    /// Start (or start again) the app with role `r` for the person logged
    /// in. A copy still running is ended first and its windows closed.
    pub fn start_app(&mut self, r: u64) {
        let i = r as usize;
        let info = self.s.k.info;
        // An installed app: its record and bundle, checked again.
        let ready = if role::installed(r) {
            match self.installed_ready(r - role::INSTALLED) {
                Ok(x) => Some(x),
                Err(e) => {
                    say!("installed app {} not started: {e}", r - role::INSTALLED);
                    // A copy still running ends too: it may not run.
                    self.end_app(r);
                    return;
                }
            }
        } else {
            None
        };
        let files = ready.as_ref().is_none_or(|x| x.files());
        if self.apps[i].ut == 0 {
            let big = info.untyped[..info.untyped_count as usize]
                .iter()
                .max_by_key(|b| b.size_bits)
                .unwrap()
                .handle;
            let k = &mut self.s.k;
            let mut a = App {
                // The Linux world holds whole Linux processes (bash, git,
                // ripgrep and their children): 128 MiB, or 1 GiB on a
                // machine with room for Claude Code (step 5e).
                ut: if r == role::LINUX {
                    let (bits, _, _) = linux_bits(info);
                    carve(k, big, bits, "memory for the Linux world")
                } else {
                    carve(k, big, 24, "16 MiB for an app")
                },
                ..App::default()
            };
            a.slots = k.next;
            k.next += APP_SLOTS;
            a.ntfn = k.make(Kind::Notification, 0);
            a.desktop = k.slot();
            alaya_sys::mint(k.at(a.desktop), k.at(self.ep), rights::ALL, r).unwrap();
            a.store = k.slot();
            alaya_sys::mint(
                k.at(a.store),
                k.at(STORE_EP.load(SeqCst)),
                rights::ALL,
                fs::badge(self.person, fs::app_id(r), fs::app_channel(r)),
            )
            .unwrap();
            a.fault = k.slot();
            alaya_sys::mint(
                k.at(a.fault),
                k.at(self.s.fault_ep),
                rights::ALL,
                APP_FAULT + r,
            )
            .unwrap();
            self.apps[i] = a;
        }
        let a = self.apps[i];
        // End a copy still running, and close its windows.
        let k = &mut self.s.k;
        let _ = alaya_sys::revoke(k.at(a.ut));
        for x in a.slots..a.slots + APP_SLOTS {
            let _ = alaya_sys::delete(k.at(x));
        }
        ask(self.ep, dk::FORGET, &[r]);
        let _ = alaya_sys::poll(a.ntfn);
        let shared = alloc_free::take(2);
        for &p in alloc_free::take_ro(0).as_slice() {
            shared.push(p);
        }
        let ch = fs::app_channel(r);
        // Without the files line, no way to the store at all.
        for p in 0..fs::XFER_PAGES * u64::from(files) {
            let h = XFER_PAGES[(ch * fs::XFER_PAGES + p) as usize].load(SeqCst);
            shared.push((h, dk::XFER + p * 4096, map::WRITE));
        }
        let mut args = [0u64; 9];
        args[dk::ARG_ROLE] = r;
        args[dk::ARG_CHANNEL] = ch;
        args[dk::ARG_FONTS..dk::ARG_FONTS + 4].copy_from_slice(&self.sizes);
        if let Some(x) = &ready {
            args[dk::ARG_VERSION] = u64::from(x.version);
            args[dk::ARG_MAY] = u64::from(x.granted);
            args[dk::ARG_STARTED] = alaya_sys::clock();
            // The desktop times it, for the Experience Guardian.
            ask(self.ep, dk::STARTING, &[r, u64::from(x.version)]);
        }
        let app_sc = sc(k, 1000, 1000);
        let clock = sc(k, 50, 10_000);
        let mut parent = Parent {
            space: info.space,
            scratch: SCRATCH,
            slots: Slots {
                table: info.table,
                next: a.slots,
                end: a.slots + APP_SLOTS,
            },
        };
        let name = match r {
            role::EDITOR => "editor",
            role::FILES => "files",
            role::CHART => "chart",
            role::BACK => "back",
            role::HELPER => "helper",
            role::HOSTILE => "hostile",
            role::TERMINAL => "terminal",
            role::GAME => "glowroot",
            role::LINUX => "linux",
            _ if ready.is_some() => "installed",
            _ => "settings",
        };
        let image = match &ready {
            Some(x) => x.program(),
            None if r == role::LINUX => module(info, "linux"),
            None => module(info, "apps"),
        };
        // The Linux world also gets its endpoint and a scheduling context
        // for each Linux program it may run at once (milestone 8b).
        let mut given = [0; 6 + lx::SCS as usize];
        given[..3].copy_from_slice(&[a.desktop, a.ntfn, program::NOTHING]);
        let mut n_given = 3;
        if r == role::LINUX {
            let (ep, scs) = crate::m8f::world_handles(&mut self.s.k);
            given[3] = ep;
            given[4..4 + scs.len()].copy_from_slice(&scs);
            // Its channel to the network (milestone 8b, step 4).
            given[lx::G_NET as usize] = program::NOTHING;
            if let Some((net, pages)) = crate::m8n::linux_handles(&mut self.s.k) {
                given[lx::G_NET as usize] = net;
                for (i, &p) in pages.iter().enumerate() {
                    let at = alaya_programs::net::CLIENT_XFER + i as u64 * 4096;
                    shared.push((p, at, map::WRITE));
                }
            }
            // Its way to the card's 3D part (milestone 9, step 2).
            given[lx::G_GPU as usize] = program::NOTHING;
            if let Some((ep, pages)) = self.s.linux_3d() {
                given[lx::G_GPU as usize] = ep;
                for (i, &p) in pages.iter().enumerate() {
                    shared.push((p, lx::GPU_POOL + i as u64 * (2 << 20), map::WRITE));
                }
            }
            n_given = given.len();
        }
        // The terminal may ask the Linux world to run Linux programs in
        // its window (milestone 8b, step 3b).
        if r == role::TERMINAL {
            given[3] = crate::m8f::terminal_handle(&mut self.s.k);
            n_given = 4;
        }
        given[2] = if files { a.store } else { program::NOTHING };
        if let Some(x) = &ready {
            let n = x.name.iter().position(|&c| c == 0).unwrap_or(32);
            say!(
                "starting {} {} (place {}), files {}",
                core::str::from_utf8(&x.name[..n]).unwrap_or("?"),
                x.version,
                r - role::INSTALLED,
                if files { "allowed" } else { "not allowed" }
            );
        }
        let started = program::start(
            &mut parent,
            &Spec {
                name,
                image,
                untyped: a.ut,
                table_bits: if r == role::LINUX {
                    linux_bits(info).2
                } else {
                    10
                },
                own_bits: if r == role::LINUX {
                    linux_bits(info).1
                } else {
                    23
                },
                priority: APP_PRIORITY,
                sc: app_sc,
                clock_sc: clock,
                fault: a.fault,
                given: &given[..n_given],
                shared: shared.as_slice(),
                args: &args,
                clock_hz: info.clock_hz,
                cores: info.cores,
            },
        )
        .expect("start an app");
        if ready.is_some() {
            // Its store slot really is empty when files were unticked.
            let given = alaya_sys::inspect(alaya_sys::At {
                table: started.table,
                index: alaya_sys::abi::start::FIRST_GIVEN + dk::APP_G_STORE,
            })
            .is_ok_and(|i| !i.is(Kind::Empty));
            say!(
                "installed app {}: store handle {}",
                r - role::INSTALLED,
                if given { "given" } else { "absent" }
            );
            self.store_given = Some(given);
        }
        self.apps[i].starts += 1;
        self.apps[i].thread = started.thread;
    }

    /// The installed app in `slot`, read and checked for the person.
    fn installed_ready(&mut self, slot: u64) -> Result<crate::installed::Ready, &'static str> {
        if self.person == 0 {
            return Err("nobody is logged in");
        }
        let space = self.s.k.info.space;
        crate::installed::map_area(&mut self.s.k, space, &mut self.load_mapped);
        if self.machine.is_none() {
            self.machine = Some(self.files_of(fs::MACHINE_PERSON));
        }
        let m = self.machine.as_ref().unwrap();
        crate::installed::load(m, self.person, slot)
    }

    /// Whether a copy of the app of role `r` is running.
    pub(crate) fn app_running(&self, r: u64) -> bool {
        self.apps[r as usize].thread != 0
    }

    /// End the running copy of the app of role `r`, if any: all it has
    /// is taken back, and nothing of it runs.
    pub(crate) fn end_app(&mut self, r: u64) {
        let a = self.apps[r as usize];
        if a.ut == 0 || a.thread == 0 {
            return;
        }
        let k = &mut self.s.k;
        let _ = alaya_sys::revoke(k.at(a.ut));
        for x in a.slots..a.slots + APP_SLOTS {
            let _ = alaya_sys::delete(k.at(x));
        }
        self.apps[r as usize].thread = 0;
        say!("app {r} ended");
    }

    /// A paused task's app is frozen, not closed (rule B3): its thread
    /// stops where it is, and starts again when the task goes on.
    pub(crate) fn pause_bits(&mut self, bits: u64, r: u64) {
        let t = self.apps[r as usize].thread;
        if t == 0 {
            return;
        }
        if bits & (1 << (dk::PAUSE_SHIFT + r)) != 0 {
            while alaya_sys::thread_stop(t).is_err() {}
            say!("app {r} is frozen with its task");
        }
        if bits & (1 << (dk::GO_ON_SHIFT + r)) != 0 {
            let _ = alaya_sys::thread_start(t);
            say!("app {r} goes on");
        }
        if bits & (1 << (dk::END_SHIFT + r)) != 0 {
            self.end_app(r);
        }
    }

    /// The checks run before [`Session::serve`]: act on the desktop's
    /// pause bits now, and leave every other bit for later.
    pub(crate) fn pause_now(&mut self) {
        let bits = self.asked_bits();
        for r in 1..=role::LAST {
            self.pause_bits(bits, r);
        }
        self.asked.set(
            bits & !(0xffff << dk::PAUSE_SHIFT)
                & !(0xffff << dk::GO_ON_SHIFT)
                & !(0x7fff << dk::END_SHIFT),
        );
    }

    /// Role `r`'s app is frozen (its thread stopped).
    pub(crate) fn frozen(&self, r: u64) -> bool {
        let t = self.apps[r as usize].thread;
        t != 0 && alaya_sys::thread_read(t).is_ok_and(|s| s[3] == alaya_sys::abi::state::STOPPED)
    }

    pub(crate) fn wait_window(&self, r: u64) -> u64 {
        let id = core::cell::Cell::new(None);
        let found = sleep_until(60_000, || {
            id.set(self.window_of(r));
            id.get().is_some()
        });
        assert!(found, "app {r} never opened its window");
        id.get().unwrap()
    }

    /// The first program's lasting job, after its checks: start the apps
    /// the desktop asks for, and start again any driver or app that
    /// crashes. It never returns.
    pub fn serve(mut self) -> ! {
        let info = self.s.k.info;
        alaya_sys::thread_bind(info.thread, self.session_ntfn).expect("bind");
        say!("looking after the drivers and the apps");
        loop {
            let Ok(m) = alaya_sys::recv(self.s.fault_ep, self.s.reply) else {
                continue;
            };
            if m.info.has(MsgInfo::SIGNAL) {
                if m.badge & dk::LOGGED_IN_BIT != 0 && self.person == 0 {
                    self.person = self.session()[2];
                    say!("person {} logged in; starting the text editor", self.person);
                    self.start_app(role::EDITOR);
                }
                if self.person == 0 {
                    continue;
                }
                for r in 1..=role::LAST {
                    if m.badge & (1 << r) != 0 {
                        self.start_app(r);
                    }
                    self.pause_bits(m.badge, r);
                }
                continue;
            }
            if m.label() != FAULT_LABEL {
                continue;
            }
            match m.badge {
                b if (1..=4).contains(&b) && self.s.dev[b as usize - 1].is_some() => {
                    say!("a driver stopped; starting it again");
                    self.s.start(b as usize - 1);
                }
                b if b > APP_FAULT && b <= APP_FAULT + role::LAST => {
                    say!("app {} stopped; starting it again", b - APP_FAULT);
                    self.start_app(b - APP_FAULT);
                }
                _ => {}
            }
        }
    }
}

/// Start the desktop, then the checks of first setup, login and the apps.
pub(crate) fn run<'a>(
    mut s: Seat<'a>,
    gpu: usize,
    [keyboard, pointer]: [usize; 2],
    pass: &mut dyn FnMut(&str),
) -> Session<'a> {
    let info: &'a BootInfo = s.k.info;
    let big = info.untyped[..info.untyped_count as usize]
        .iter()
        .max_by_key(|b| b.size_bits)
        .unwrap()
        .handle;
    let desk_ut = carve(&mut s.k, big, 26, "64 MiB for the desktop");
    // Window pictures get a block of their own: each window place keeps
    // 4 MiB, and with installed apps (milestone 8) 32 MiB ran out.
    let pictures_ut = carve(&mut s.k, big, 26, "64 MiB for window pictures");

    // The fonts, copied once into pages every app shares read only.
    let names = [
        "Figtree-Regular.ttf",
        "Figtree-SemiBold.ttf",
        "IBMPlexMono-Regular.ttf",
        "NotoSans-Alaya.ttf",
    ];
    let font_pages = alloc_free::take_ro(0);
    let mut sizes = [0u64; 4];
    for (i, name) in names.iter().enumerate() {
        let data = module(info, name);
        sizes[i] = data.len() as u64;
        let at = FONTS_AT + i as u64 * dk::FONT_STEP;
        for p in 0..(data.len() as u64).div_ceil(4096) {
            let h = s.k.page_at(info.space, at + p * 4096, map::WRITE);
            let from = (p * 4096) as usize;
            let to = (from + 4096).min(data.len());
            // SAFETY: just mapped, writable.
            let dst =
                unsafe { core::slice::from_raw_parts_mut((at + p * 4096) as *mut u8, to - from) };
            dst.copy_from_slice(&data[from..to]);
            font_pages.push((h, dk::FONTS + i as u64 * dk::FONT_STEP + p * 4096, 0));
        }
    }

    // The login parts: the desktop (which draws the login screen) and the
    // store (which holds the keys). Their fingerprint goes to the desktop,
    // which compares it with the last login's (decision 74).
    let mut h = Sha256::new();
    h.update(module(info, "desktop"));
    h.update(module(info, "store"));
    let fingerprint = h.finish();

    // The desktop: the screen's shared page, the input pages, the screen
    // memory, the fonts and the store's transfer pages (channel 1).
    let g = s.dev[gpu].unwrap();
    let shared = alloc_free::take(1);
    shared.push((g.shared, dk::SCREEN_PAGE, map::WRITE));
    for (n, &i) in [keyboard, pointer].iter().enumerate() {
        shared.push((
            s.dev[i].unwrap().shared,
            dk::INPUT_PAGES + n as u64 * 4096,
            map::WRITE,
        ));
    }
    for i in 0..s.screen_pages as usize {
        shared.push((s.screen[i], dk::SCREEN + i as u64 * (2 << 20), map::WRITE));
    }
    for &p in font_pages.as_slice() {
        shared.push(p);
    }
    for p in 0..fs::XFER_PAGES {
        let h = XFER_PAGES[(fs::XFER_PAGES + p) as usize].load(SeqCst);
        shared.push((h, dk::XFER + p * 4096, map::WRITE));
    }
    let ep = s.k.make(Kind::Endpoint, 0);
    let session_ntfn = s.k.make(Kind::Notification, 0);
    let store_ep = STORE_EP.load(SeqCst);
    let mut given = [0u64; dk::G_PICTURES as usize + 1];
    given[dk::G_EP as usize] = ep;
    given[dk::G_SCREEN as usize] = g.ntfn;
    given[dk::G_SEAT as usize] = s.client;
    given[dk::G_SESSION as usize] = session_ntfn;
    given[dk::G_PICTURES as usize] = pictures_ut | program::GIVE;
    for (i, person) in core::iter::once(fs::MACHINE_PERSON)
        .chain(1..=fs::MAX_PEOPLE)
        .enumerate()
    {
        let h = s.k.slot();
        alaya_sys::mint(
            s.k.at(h),
            s.k.at(store_ep),
            rights::ALL,
            fs::badge(person, fs::DESKTOP_APP, 1),
        )
        .unwrap();
        given[dk::G_STORE_MACHINE as usize + i] = h;
    }
    let mut args = [0u64; 16];
    args[dk::ARG_SCREEN_PAGES] = s.screen_pages;
    args[dk::ARG_INPUTS] = 2;
    args[dk::ARG_FONTS..dk::ARG_FONTS + 4].copy_from_slice(&sizes);
    for i in 0..4 {
        args[dk::ARG_PARTS + i] =
            u64::from_le_bytes(fingerprint[8 * i..8 * i + 8].try_into().unwrap());
        args[dk::ARG_MACHINE_KEY + i] =
            u64::from_le_bytes(MACHINE_FILES_KEY[8 * i..8 * i + 8].try_into().unwrap());
    }
    args[dk::ARG_PIN_WORK] = PIN_WORK;
    let desk_sc = sc(&mut s.k, 2000, 2000);
    let desk_clock = sc(&mut s.k, 50, 10_000);
    let base = s.k.next;
    s.k.next += DESKTOP_SLOTS;
    let mut parent = Parent {
        space: info.space,
        scratch: SCRATCH,
        slots: Slots {
            table: info.table,
            next: base,
            end: base + DESKTOP_SLOTS,
        },
    };
    program::start(
        &mut parent,
        &Spec {
            name: "desktop",
            image: module(info, "desktop"),
            untyped: desk_ut,
            table_bits: 11,
            own_bits: 25,
            priority: DESKTOP_PRIORITY,
            sc: desk_sc,
            clock_sc: desk_clock,
            fault: 0,
            given: &given,
            shared: shared.as_slice(),
            args: &args,
            clock_hz: info.clock_hz,
            cores: info.cores,
        },
    )
    .expect("start the desktop");
    let sp = screen_page(&g);
    let posted = load(&sp.posted);
    assert!(
        sleep_until(10_000, || load(&sp.posted) > posted
            && load(&sp.shown) == load(&sp.posted)),
        "the desktop never drew"
    );
    let (w, h) = (load(&sp.width), load(&sp.height));
    let px = screen_pixels(w, h);
    // The middle of the main screen's strip. With several screens side by
    // side, the middle of the whole picture is the seam between two of
    // them (a viewer window can turn on every output of the card).
    let (mx, mw) = if load(&sp.screens) > 0 {
        (load(&sp.rects[0][0]), load(&sp.rects[0][2]))
    } else {
        (0, w)
    };
    let strip = |px: &[u32]| px[(4 * w + mx + mw / 2) as usize];
    assert!(strip(px) == BAR, "the top strip is {:06x}", strip(px));
    let mut x = Session {
        s,
        ep,
        session_ntfn,
        sizes,
        apps: [App::default(); role::LAST as usize + 1],
        machine: None,
        load_mapped: false,
        store_given: None,
        person: 0,
        asked: core::cell::Cell::new(0),
        gpu,
        keyboard,
        pointer,
    };
    say!("screenshot setup");
    let first = x.session();
    assert!(
        first[1] == stage::SETUP,
        "the desktop did not start with first setup"
    );
    assert!(
        first[5] == parts::FIRST,
        "a fresh machine has no earlier login parts"
    );
    pass("the desktop starts and asks for first setup; the login parts are remembered");
    if info.flags & alaya_sys::abi::boot_flags::DESK != 0 {
        // `cargo xtask run`: the person at the keyboard sets up and logs
        // in; the first program starts the editor once they have.
        say!("desktop: it is yours now: set up a person, then use the dock");
        return x;
    }

    // ---- First setup: a name, the PIN twice, picture 3, everything on.
    let open = || ask(ep, dk::SESSION, &[])[1] == stage::OPEN;
    let setup = "Robin{tab}2468{tab}2468{tab}{right}{right}{tab}{right}{enter}";
    assert!(x.keys(setup, open, 30_000), "first setup did not finish");
    let ss = x.session();
    x.person = ss[2];
    assert!(
        x.person == 1 && ss[3] == 1,
        "setup made person {} with look {}",
        ss[2],
        ss[3]
    );
    // The desktop says it is open; the first program starts the apps.
    assert!(
        alaya_sys::poll(session_ntfn).unwrap_or(0) & dk::LOGGED_IN_BIT != 0,
        "the desktop did not say who logged in"
    );
    pass("first setup makes a person with a PIN, a picture and a look, and opens the desktop");

    // ---- The editor, as the first app.
    x.start_app(role::EDITOR);
    let id = x.wait_window(role::EDITOR);
    let win = ask(ep, dk::WINDOW, &[id]);
    say!(
        "desktop: the editor's window is at {}, {}, {} by {}",
        win[1],
        win[2],
        win[3],
        win[4]
    );
    pass("an app opens a window and draws in it with Alaya's letters");

    // The editor's title bar to the left edge.
    let (tx, ty) = (win[1] + win[3] / 2 - 40, win[2] + 14);
    let snapped = x.drag((tx, ty), (0, ty + 200), || {
        ask(ep, dk::WINDOW, &[id])[5] == dk::place::LEFT
    });
    assert!(snapped, "the window did not snap to the left half");
    pass("dragging a window to the left edge snaps it to the left half");

    // Typing reaches the editor (the host reads the editor's report).
    let mut buf = [0u8; 512];
    let me = x.files();
    let typed = |b: &mut [u8]| return_point(&me, b).is_some_and(|(_, n)| n == 30);
    x.keys("hi", || typed(&mut [0u8; 512]), 30_000);
    assert!(typed(&mut buf), "the typed keys never reached the editor");

    // Tiling on and off.
    ask(ep, dk::TILING, &[1]);
    assert!(
        sleep_until(5000, || ask(ep, dk::WINDOW, &[id])[5] == dk::place::TILED),
        "tiling did not tile"
    );
    ask(ep, dk::TILING, &[0]);
    pass("typing reaches the window in front; tiling shares the screen, and goes back");

    // The screen driver crashes under the desktop; frames carry on.
    x.s.crash_and_restart(gpu);
    let before = ask(ep, dk::STATE, &[])[4];
    ask(ep, dk::TILING, &[1]);
    ask(ep, dk::TILING, &[0]);
    assert!(
        sleep_until(5000, || ask(ep, dk::STATE, &[])[4] > before
            && load(&sp.shown) == load(&sp.posted)),
        "the desktop stopped drawing after the screen driver crashed"
    );
    say!("desktop: drawn after a screen driver crash");
    pass("the screen driver crashes under the desktop and the desktop carries on");

    // ---- The lock screen: the picture in the strip, a wrong PIN, the
    // right one.
    ask(ep, dk::LOCK, &[]);
    assert!(x.session()[1] == stage::LOGIN, "the desktop did not lock");
    // The middle of the picture, right of "ALAYA" in the strip.
    let picture_px = (17 * w + 91) as usize;
    let shown = || {
        let p = screen_pixels(w, h)[picture_px];
        p != BAR && p != 0
    };
    assert!(
        sleep_until(3000, shown),
        "the person's picture is not in the strip"
    );
    say!("screenshot login");
    let wrong = x.session()[4];
    let refused = || ask(ep, dk::SESSION, &[])[4] > wrong;
    assert!(
        x.keys("1357{enter}", refused, 30_000),
        "a wrong PIN was not refused"
    );
    assert!(
        x.session()[1] == stage::LOGIN,
        "a wrong PIN opened the desktop"
    );
    assert!(
        x.keys("2468{enter}", open, 30_000),
        "the right PIN did not open the desktop"
    );
    assert!(
        sleep_until(3000, || screen_pixels(w, h)[picture_px] == BAR),
        "the picture stayed in the strip after login"
    );
    say!("login: the picture showed only with the real PIN box; a wrong PIN was refused");
    pass("the real PIN box shows your picture in the strip; a wrong PIN opens nothing");

    // ---- The editor saves, is stopped in the middle of typing, and comes
    // back where it was.
    ask(ep, dk::RAISE, &[id]);
    let saved = |b: &mut [u8]| {
        let docs = me.root(DOCS);
        me.lookup(docs, "Notes.txt")
            .and_then(|f| me.read(f, b))
            .is_some_and(|n| n == 30)
    };
    assert!(
        x.keys("{ctrl+s}", || saved(&mut [0u8; 64]), 8000),
        "Ctrl+S did not save the notes"
    );
    let grew = |b: &mut [u8]| return_point(&me, b).is_some_and(|(_, n)| n == 36);
    assert!(
        x.keys("{left}{left} more ", || grew(&mut [0u8; 512]), 30_000),
        "the editor did not keep its return point"
    );
    let (cursor, len) = return_point(&me, &mut buf).unwrap();
    let starts = x.apps[role::EDITOR as usize].starts;
    // Stopped dead, as a crash would.
    x.start_app(role::EDITOR);
    assert!(x.apps[role::EDITOR as usize].starts == starts + 1);
    let id = x.wait_window(role::EDITOR);
    ask(ep, dk::RAISE, &[id]);
    // One more letter: it lands at the cursor the editor had.
    let more = |b: &mut [u8]| return_point(&me, b).is_some_and(|(_, n)| n == len + 1);
    assert!(
        x.keys("!", || more(&mut [0u8; 512]), 30_000),
        "the editor did not come back"
    );
    let (c2, _) = return_point(&me, &mut buf).unwrap();
    assert!(
        c2 == cursor + 1,
        "the cursor came back at {c2}, not {}",
        cursor + 1
    );
    // After the header and the file's name ("Notes.txt").
    let at = 48 + 9;
    let text = core::str::from_utf8(&buf[at..at + len + 1]).unwrap_or("?");
    say!(
        "editor: back with \"{}\"",
        text.rsplit('\n').next().unwrap_or("")
    );
    assert!(
        text.ends_with("Type here. more !hi"),
        "the text came back as {text}"
    );
    pass("the editor saves, and comes back after being stopped with its text and cursor");

    // ---- The file browser and the chart maker.
    x.start_app(role::FILES);
    x.wait_window(role::FILES);
    x.start_app(role::CHART);
    let chart = x.wait_window(role::CHART);
    ask(ep, dk::RAISE, &[chart]);
    let picture = || {
        let docs = me.root(DOCS);
        me.lookup(docs, "chart.ppm")
            .and_then(|f| me.read(f, &mut [0u8; 16]))
            .is_some_and(|n| n == 15 + 480 * 300 * 3)
    };
    // The chart maker reads its numbers about a second after it starts.
    sleep_until(1500, || false);
    assert!(
        x.keys("{enter}", picture, 30_000),
        "the chart maker saved no picture"
    );
    let mut head = [0u8; 16];
    let docs = me.root(DOCS);
    me.read(me.lookup(docs, "chart.ppm").unwrap(), &mut head);
    assert!(
        head.starts_with(b"P6\n480 300\n255\n"),
        "chart.ppm is not a picture"
    );
    assert!(me.lookup(docs, "numbers.txt").is_some(), "no numbers.txt");
    pass("the file browser and the chart maker open; a chart is saved as a picture");

    // ---- Loose groups: drag the editor onto the "Work" label.
    let chip = ask(ep, dk::PLACES, &[dk::places::CHIP]);
    assert!(
        chip[0] == dk::OK,
        "no group labels in the everything-on look"
    );
    let e = ask(ep, dk::WINDOW, &[id]);
    let grouped = x.drag(
        (e[1] + e[3] / 2 - 40, e[2] + 14),
        (chip[1] + chip[3] / 2, chip[2] + chip[4] / 2),
        || ask(ep, dk::GROUP, &[id])[1] == 1,
    );
    assert!(grouped, "the window is not in the group");
    assert!(
        ask(ep, dk::WINDOW, &[id])[2] == e[2],
        "a grouped window did not go back to its place"
    );
    pass("dropping a window on a group label puts it in that loose group");

    // ---- What an app cannot do: draw on the strip, or use the first
    // program's calls.
    let fake = x.s.k.slot();
    alaya_sys::mint(x.s.k.at(fake), x.s.k.at(ep), rights::ALL, role::CHART).unwrap();
    for label in [
        dk::LOCK,
        dk::INJECT,
        dk::SESSION,
        dk::STATE,
        dk::TILING,
        dk::FORGET,
    ] {
        assert!(
            ask(fake, label, &[0, 0, 0])[0] == dk::BAD_REQUEST,
            "an app could make the call {label}"
        );
    }
    for i in 1..64 {
        let r = ask(ep, dk::WINDOW, &[i]);
        assert!(
            r[0] != dk::OK || r[2] >= alaya_ui_strip(),
            "window {i} covers the strip"
        );
    }
    assert!(
        strip(screen_pixels(w, h)) == BAR,
        "something drew on the strip"
    );
    pass("apps cannot draw on the strip or use the desktop's own calls");

    say!("screenshot apps");
    // ---- Settings changes the look, and the dock follows.
    x.start_app(role::SETTINGS);
    let set = x.wait_window(role::SETTINGS);
    ask(ep, dk::RAISE, &[set]);
    let basics = || ask(ep, dk::SESSION, &[])[3] == 0;
    assert!(
        x.keys("{enter}", basics, 30_000),
        "Settings did not change the look"
    );
    assert!(
        ask(ep, dk::PLACES, &[dk::places::CHIP])[0] != dk::OK,
        "the group labels stayed in the plain look"
    );
    pass("Settings changes the look, and the desktop follows at once");

    // ---- The keyboard driver crashes while people type: it comes back.
    ask(ep, dk::RAISE, &[id]);
    x.s.crash_and_restart(keyboard);
    let ip = input_page(&x.s.dev[keyboard].unwrap());
    assert!(
        sleep_until(5000, || load(&ip.state) == alaya_programs::run::RUNNING),
        "the keyboard driver did not come back"
    );
    let n = return_point(&me, &mut buf).unwrap().1;
    let after = |b: &mut [u8]| return_point(&me, b).is_some_and(|(_, m)| m == n + 1);
    assert!(
        x.keys("?", || after(&mut [0u8; 512]), 30_000),
        "keys stopped after the keyboard driver came back"
    );
    pass("the keyboard driver crashes under the desktop; typing carries on");
    let _ = (x.pointer, x.keyboard);
    crate::m6c::run(&mut x, pass);
    crate::m7::run(&mut x, pass);
    crate::m7b::run(&mut x, pass);
    crate::m7c::run(&mut x, pass);
    crate::m7d::run(&mut x, pass);
    crate::m7e::run(&mut x, pass);
    crate::m7f::run(&mut x, pass);
    crate::m7g::run(&mut x, pass);
    crate::m7h::run(&mut x, pass);
    crate::m8a::run(&mut x, pass);
    crate::m8b::run(&mut x, pass);
    crate::m8c::run(&mut x, pass);
    crate::m8d::run(&mut x, pass);
    crate::m8e::run(&mut x, pass);
    crate::m8f::run(&mut x, pass);
    crate::m8n::run(&mut x, pass);
    crate::m8n::what_it_sends(pass);
    crate::m8p::run(&mut x, pass);
    if x.s.k.info.flags & alaya_sys::abi::boot_flags::CLAUDE_CODE != 0 {
        crate::m8p::claude_code(pass);
        crate::m8p::claude_session(pass);
    }
    x
}

/// The top of the area windows may use (the strip's height).
fn alaya_ui_strip() -> u64 {
    34
}

impl Session<'_> {
    /// The first program's own badge on the store, as the person logged
    /// in, on channel 0 (the checks of milestone 5 are over).
    pub(crate) fn files(&mut self) -> Files {
        let p = self.person;
        self.files_of(p)
    }

    /// The same, as person `p` (the checks of milestone 7 make another).
    pub(crate) fn files_of(&mut self, p: u64) -> Files {
        self.files_as(p, fs::INIT_APP)
    }

    /// The same, as app `app` (milestone 7's checks play a stranger app).
    pub(crate) fn files_as(&mut self, p: u64, app: u64) -> Files {
        let h = self.s.k.slot();
        alaya_sys::mint(
            self.s.k.at(h),
            self.s.k.at(STORE_EP.load(SeqCst)),
            rights::ALL,
            fs::badge(p, app, 0),
        )
        .unwrap();
        Files { ep: h }
    }
}

/// The Linux world's memory: (all of it, its own part, its handle table)
/// in bits. 128 MiB normally. On a machine whose biggest free block is 2
/// GiB (4 GiB of memory), 1 GiB with 512 MiB for its programs; with a 4
/// GiB block (8 GiB of memory), 2 GiB with 1 GiB for them, so a program
/// as big as Claude Code fits (milestone 8b, step 5e). Its programs live
/// in its own part only, and each of their pages takes two handles.
pub(crate) fn linux_bits(info: &BootInfo) -> (u8, u8, u8) {
    let biggest = info.untyped[..info.untyped_count as usize]
        .iter()
        .map(|b| b.size_bits)
        .max()
        .unwrap_or(0);
    // Its own part is where its Linux programs live (each page needs two
    // handles); the rest is its handle table and page tables.
    match biggest {
        32.. => (31, 30, 20),
        31 => (30, 29, 19),
        _ => (27, 26, 15),
    }
}
