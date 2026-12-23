// SPDX-License-Identifier: GPL-3.0-only
//! Milestone 6 checks, part one: the screen, the keyboard and the mouse.
//!
//! The first program, as device manager, finds the virtual screen card and
//! the virtual keyboard and mouse on the PCI bus, locks each to its own
//! memory, and starts their drivers from the boot image. It lends the
//! screen driver the screen memory and draws a test picture into it; the
//! host (`cargo xtask test`) takes a screenshot through QEMU and checks the
//! picture, then types a key and clicks the mouse, which must arrive here.
//! Last, every driver is crashed on purpose and must come back by itself,
//! the picture with it.
//!
//! Without the host taking part (the phone script), the input check waits
//! a few seconds and says it was skipped.

use alaya_programs::driver::{self as d, ARG_BDF, ARG_DEV_CODES, ARG_DEV_PAGES};
use alaya_programs::seat::{self, InputPage, ScreenPage, ev, g3d, kind, pack, unpack};
use alaya_programs::{load, run, store};
use alaya_sys::abi::{BootInfo, FAULT_LABEL, boot_flags, iomap, map};
use alaya_sys::program::{self, Parent, Program, Slots, Spec};
use alaya_sys::{Kind, rights};

use crate::m3::{Kit, sleep_until};
use crate::m4b::{bar_address, cfg8, cfg16, map_config, module, unmap_config, virtio_pages};
use crate::say;

/// Where the first program sees the screen memory and the shared pages.
const SCREEN_AT: u64 = 0x2a00_0000_0000;
const SHARED_AT: u64 = 0x2b00_0000_0000;
pub(crate) const SCRATCH: u64 = 0x2c00_0000_0000;

const DRIVER_PRIORITY: u64 = 170;
/// Memory each driver instance is made from, and keeps for itself.
const DRIVER_BITS: u8 = 22;
const DRIVER_OWN_BITS: u8 = 20;
/// Parent slots set aside for building one driver instance.
const SPAN: u64 = 64;
const MAX_DEVICES: usize = 4;

/// The test picture: a background and four squares (x, y, colour). The
/// host checks the middle of each square in its screenshot; keep in sync
/// with `xtask` (`TEST_PICTURE`).
const BACKGROUND: u32 = 0x20_26_34;
const SQUARES: [(u32, u32, u32); 4] = [
    (100, 100, 0xe0_53_3d),
    (300, 100, 0x3f_b9_50),
    (500, 100, 0x38_8b_fd),
    (700, 100, 0xff_ff_ff),
];
const SQUARE: u32 = 100;

/// One device and its driver.
#[derive(Clone, Copy)]
pub(crate) struct Dev {
    bdf: u16,
    /// The driver's notification, the fault endpoint the kernel reports
    /// its crashes to, and its interrupt.
    pub(crate) ntfn: u64,
    fault: u64,
    irq: u64,
    cfg: u64,
    pages: [(u64, u64); 12],
    npages: usize,
    pub(crate) shared: u64,
    shared_va: u64,
    ring: u64,
    header: u64,
    ut: u64,
    slots: u64,
    prog: Option<Program>,
    image: &'static str,
    /// The screen driver's 3D window (step 9-2): its endpoint and the
    /// 3D memory (0 for other drivers).
    pub(crate) ep3d: u64,
    pub(crate) pool: [u64; g3d::POOL_PAGES as usize],
}

pub(crate) struct Seat<'a> {
    pub(crate) k: Kit<'a>,
    pub(crate) dev: [Option<Dev>; MAX_DEVICES],
    /// The first program's notification the drivers signal.
    pub(crate) client: u64,
    pub(crate) fault_ep: u64,
    pub(crate) reply: u64,
    pub(crate) screen: [u64; seat::SCREEN_PAGES as usize],
    pub(crate) screen_pages: u64,
}

/// Where the screen driver's shared page is in init, for [`gpu3d`].
static SCREEN_VA: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// The Linux world's 3D window handles, made once ([`Seat::linux_3d`]).
static LINUX_3D: [core::sync::atomic::AtomicU64; 1 + g3d::POOL_PAGES as usize] =
    [const { core::sync::atomic::AtomicU64::new(0) }; 1 + g3d::POOL_PAGES as usize];

/// The screen card's 3D part (milestone 9): the screen driver asked the
/// card to fill a picture with a colour and read it back when it first
/// started. A card without a 3D part passes (Alaya draws by itself); a
/// machine started for 3D (`gpu3d`) must draw.
pub fn gpu3d(info: &BootInfo, pass: &mut dyn FnMut(&str)) {
    let va = SCREEN_VA.load(core::sync::atomic::Ordering::Relaxed);
    if va == 0 {
        return; // a run without the desktop checks
    }
    // SAFETY: the shared page is mapped at `va` for good.
    let sp = unsafe { &*(va as *const ScreenPage) };
    let want3d = info.flags & boot_flags::GPU3D != 0;
    match load(&sp.gpu3d) {
        seat::gpu3d::DRAWS => {
            say!(
                "screen: the card's 3D part drew {:#08x} for Alaya in {} us (kinds of 3D work: {:#x})",
                load(&sp.gpu3d_pixel),
                load(&sp.gpu3d_us),
                load(&sp.gpu3d_kinds)
            );
            pass("the screen card's 3D part draws a picture and Alaya reads it back");
        }
        seat::gpu3d::NONE if !want3d => {
            say!("screen: this card has no 3D part (start with --gpu3d for one)");
            pass("the screen card's 3D part draws, or the card says it has none");
        }
        other => panic!(
            "the screen card's 3D part did not draw (state {other}, pixel {:#x}, error {:#x})",
            load(&sp.gpu3d_pixel),
            load(&sp.gpu3d_error)
        ),
    }
}

/// The screen driver's shared page, if the desktop checks ran.
pub(crate) fn the_screen_page() -> Option<&'static ScreenPage> {
    let va = SCREEN_VA.load(core::sync::atomic::Ordering::Relaxed);
    // SAFETY: the shared page is mapped at `va` for good.
    (va != 0).then(|| unsafe { &*(va as *const ScreenPage) })
}

pub(crate) fn screen_page(d: &Dev) -> &'static ScreenPage {
    // SAFETY: the shared page is mapped at `shared_va` for good.
    unsafe { &*(d.shared_va as *const ScreenPage) }
}

pub(crate) fn input_page(d: &Dev) -> &'static InputPage {
    // SAFETY: as above.
    unsafe { &*(d.shared_va as *const InputPage) }
}

impl Seat<'_> {
    /// Test only: show pretend screens on the outputs in `mask`, each
    /// `w` by `h` (none: `mask` 0), as if plugged in (milestone 7b).
    pub(crate) fn plug(&self, mask: u64, w: u64, h: u64) -> bool {
        let Some(d) = self.dev.iter().flatten().find(|d| d.image == "gpu") else {
            return false;
        };
        let page = screen_page(d);
        store(&page.pretend_size, w << 32 | h);
        store(&page.pretend, mask);
        alaya_sys::signal(d.ntfn, seat::PLUG_BIT).is_ok()
    }

    /// The Linux world's way to the card's 3D part (milestone 9, step 2):
    /// the 3D window's endpoint with the world's badge, and copies of the
    /// 3D memory's pages to map. None when the card does not draw.
    pub(crate) fn linux_3d(&mut self) -> Option<(u64, [u64; g3d::POOL_PAGES as usize])> {
        let d = self
            .dev
            .iter()
            .flatten()
            .find(|d| d.image == "gpu")
            .copied()?;
        if d.ep3d == 0 || load(&screen_page(&d).gpu3d) != seat::gpu3d::DRAWS {
            return None;
        }
        use core::sync::atomic::Ordering::Relaxed;
        // Made once: the world started again gets the same.
        if LINUX_3D[0].load(Relaxed) == 0 {
            let k = &mut self.k;
            let ep = k.slot();
            alaya_sys::mint(k.at(ep), k.at(d.ep3d), rights::ALL, g3d::BADGE_LINUX).unwrap();
            for (c, &p) in LINUX_3D[1..].iter().zip(&d.pool) {
                let h = k.slot();
                alaya_sys::copy(k.at(h), k.at(p), rights::ALL).unwrap();
                c.store(h, Relaxed);
            }
            LINUX_3D[0].store(ep, Relaxed);
        }
        let mut pages = [0; g3d::POOL_PAGES as usize];
        for (c, h) in pages.iter_mut().zip(&LINUX_3D[1..]) {
            *c = h.load(Relaxed);
        }
        Some((LINUX_3D[0].load(Relaxed), pages))
    }

    /// The screens the driver shows now, and its count of changes.
    pub(crate) fn screens(&self) -> (u64, u64) {
        match self.dev.iter().flatten().find(|d| d.image == "gpu") {
            Some(d) => {
                let page = screen_page(d);
                (load(&page.screens), load(&page.layout))
            }
            None => (0, 0),
        }
    }

    /// The main screen's size in pixels (the whole picture when the
    /// driver lists no screens).
    pub(crate) fn main_size(&self) -> (u64, u64) {
        match self.dev.iter().flatten().find(|d| d.image == "gpu") {
            Some(d) => {
                let page = screen_page(d);
                if load(&page.screens) > 0 {
                    (load(&page.rects[0][2]), load(&page.rects[0][3]))
                } else {
                    (load(&page.width), load(&page.height))
                }
            }
            None => (0, 0),
        }
    }

    /// Lock the device at `bdf` to its own memory and get it ready for a
    /// driver (not started yet).
    fn bind(&mut self, n: usize, bdf: u16, image: &'static str) {
        let k = &mut self.k;
        let info = k.info;
        let cfg = map_config(k, info.ecam_base, bdf);
        let mut codes = [0u64; 12];
        let ncodes = virtio_pages(&mut codes);
        let mut bars = [0u64; 6];
        for (i, b) in bars.iter_mut().enumerate() {
            *b = bar_address(i as u64);
        }
        alaya_sys::page_unmap(cfg).unwrap();
        let mut pages = [(0u64, 0u64); 12];
        for i in 0..ncodes {
            let (bar, page) = (codes[i] >> 16, codes[i] & 0xffff);
            assert!(bars[bar as usize] != 0, "BAR {bar} is not memory");
            let h = k.slot();
            alaya_sys::device_page(
                info.device_control,
                bars[bar as usize] + page * 4096,
                12,
                k.at(h),
            )
            .unwrap();
            pages[i] = (h, codes[i]);
        }
        let io = k.make(Kind::IoSpace, 13);
        let pool = k.make(Kind::Untyped, 16);
        alaya_sys::iospace_assign(io, pool).unwrap();
        alaya_sys::device_bind(info.device_control, io, bdf).unwrap();
        let irq = k.slot();
        alaya_sys::irq_get(info.irq_control, 0, k.at(irq)).unwrap();
        // Pages the device may reach: its queue and its buffers.
        let dma = |k: &mut Kit, iova: u64| {
            let p = k.make(Kind::Page, 12);
            let c = k.slot();
            alaya_sys::copy(k.at(c), k.at(p), rights::ALL).unwrap();
            alaya_sys::page_iomap(c, io, iova, iomap::WRITE).unwrap();
            p
        };
        let ring = dma(k, d::IOVA_RING);
        let header = dma(k, d::IOVA_HEADER);
        let shared_va = SHARED_AT + n as u64 * 0x10000;
        let shared = k.page_at(info.space, shared_va, map::WRITE);
        if image == "gpu" {
            // The screen memory, lent to the device only.
            for (i, &p) in self.screen[..self.screen_pages as usize].iter().enumerate() {
                let c = k.slot();
                alaya_sys::copy(k.at(c), k.at(p), rights::ALL).unwrap();
                alaya_sys::page_iomap(
                    c,
                    io,
                    seat::IOVA_SCREEN + i as u64 * (2 << 20),
                    iomap::WRITE,
                )
                .unwrap();
            }
        }
        // The 3D window (milestone 9, step 2): an endpoint for its
        // clients' calls, and the 3D memory the card reaches, which the
        // driver and its client (the Linux world) both map. Kept across
        // restarts of the driver, as the screen memory is.
        let mut pool = [0; g3d::POOL_PAGES as usize];
        let mut ep3d = 0;
        if image == "gpu" {
            ep3d = k.make(Kind::Endpoint, 0);
            for (i, p) in pool.iter_mut().enumerate() {
                *p = k.make(Kind::Page, 21);
                let c = k.slot();
                alaya_sys::copy(k.at(c), k.at(*p), rights::ALL).unwrap();
                alaya_sys::page_iomap(c, io, g3d::IOVA_POOL + i as u64 * (2 << 20), iomap::WRITE)
                    .unwrap();
            }
        }
        let ntfn = k.make(Kind::Notification, 0);
        let fault = k.slot();
        alaya_sys::mint(k.at(fault), k.at(self.fault_ep), rights::ALL, n as u64 + 1).unwrap();
        let ut = k.make(Kind::Untyped, DRIVER_BITS);
        let slots = k.next;
        k.next += SPAN;
        self.dev[n] = Some(Dev {
            bdf,
            ntfn,
            fault,
            irq,
            cfg,
            pages,
            npages: ncodes,
            shared,
            shared_va,
            ring,
            header,
            ut,
            slots,
            prog: None,
            image,
            ep3d,
            pool,
        });
    }

    /// Start (or start again) the driver of device `n`.
    pub(crate) fn start(&mut self, n: usize) {
        let x = self.dev[n].unwrap();
        let k = &mut self.k;
        let info = k.info;
        let _ = alaya_sys::revoke(k.at(x.ut));
        for i in x.slots..x.slots + SPAN {
            let _ = alaya_sys::delete(k.at(i));
        }
        let mut shared = [(0u64, 0u64, 0u64); 28];
        let fixed = [
            (x.shared, d::JOB_PAGE),
            (x.ring, d::RING_PAGE),
            (x.header, d::HEADER_PAGE),
            (x.cfg, d::CONFIG_PAGE),
        ];
        let mut ns = 0;
        for (h, at) in fixed {
            shared[ns] = (h, at, map::WRITE);
            ns += 1;
        }
        let mut args = [0u64; 16];
        args[ARG_DEV_PAGES] = x.npages as u64;
        args[ARG_BDF] = u64::from(x.bdf);
        for i in 0..x.npages {
            let (h, code) = x.pages[i];
            shared[ns] = (h, d::bar_page(code >> 16, code & 0xffff), map::WRITE);
            ns += 1;
            args[ARG_DEV_CODES + i] = code;
        }
        args[seat::ARG_SCREEN_PAGES] = self.screen_pages;
        if x.ep3d != 0 {
            for (i, &p) in x.pool.iter().enumerate() {
                shared[ns] = (p, g3d::DRIVER_POOL + i as u64 * (2 << 20), map::WRITE);
                ns += 1;
            }
        }
        let given = [x.ntfn, self.client, x.irq, x.ep3d];
        let sc = k.make(Kind::SchedContext, 8);
        alaya_sys::sc_configure(
            info.sched_control,
            sc,
            1000,
            1000,
            alaya_sys::abi::core_type::ANY,
            0,
        )
        .unwrap();
        let mut parent = Parent {
            space: info.space,
            scratch: SCRATCH,
            slots: Slots {
                table: info.table,
                next: x.slots,
                end: x.slots + SPAN,
            },
        };
        let p = program::start(
            &mut parent,
            &Spec {
                name: x.image,
                image: module(info, x.image),
                untyped: x.ut,
                table_bits: 8,
                own_bits: DRIVER_OWN_BITS,
                priority: DRIVER_PRIORITY,
                sc,
                clock_sc: 0,
                fault: x.fault,
                given: &given[..if x.ep3d != 0 { 4 } else { 3 }],
                shared: &shared[..ns],
                args: &args,
                clock_hz: info.clock_hz,
                cores: info.cores,
            },
        )
        .expect("start a driver");
        self.dev[n].as_mut().unwrap().prog = Some(p);
    }

    fn find(&self, image: &'static str) -> impl Iterator<Item = (usize, Dev)> + '_ {
        self.dev
            .iter()
            .enumerate()
            .filter_map(move |(i, d)| d.filter(|d| d.image == image).map(|d| (i, d)))
    }

    /// Crash the driver of device `n` on purpose, wait for the kernel's
    /// report of it, and start it again.
    pub(crate) fn crash_and_restart(&mut self, n: usize) {
        let x = self.dev[n].unwrap();
        alaya_sys::signal(x.ntfn, seat::CRASH_BIT).unwrap();
        let m = alaya_sys::recv(self.fault_ep, self.reply).expect("fault report");
        assert!(
            m.label() == FAULT_LABEL && m.badge == n as u64 + 1,
            "an unexpected message instead of the driver's crash"
        );
        self.start(n);
    }
}

pub(crate) fn screen_pixels(w: u64, h: u64) -> &'static mut [u32] {
    // SAFETY: the screen memory is mapped at SCREEN_AT, writable, and is
    // at least w * h words (the driver checks it fits).
    unsafe { core::slice::from_raw_parts_mut(SCREEN_AT as *mut u32, (w * h) as usize) }
}

fn draw_test_picture(w: u64, h: u64) {
    let px = screen_pixels(w, h);
    px.fill(BACKGROUND);
    for &(x, y, c) in &SQUARES {
        for row in y..(y + SQUARE).min(h as u32) {
            let start = (u64::from(row) * w + u64::from(x)) as usize;
            let end = start + SQUARE.min((w as u32).saturating_sub(x)) as usize;
            px[start..end].fill(c);
        }
    }
}

/// Post a frame covering the whole screen and wait until it is shown.
fn show_all(sp: &ScreenPage, ntfn: u64, w: u64, h: u64) -> bool {
    store(&sp.dirty[0], 0);
    store(&sp.dirty[1], 0);
    store(&sp.dirty[2], w);
    store(&sp.dirty[3], h);
    let n = load(&sp.posted) + 1;
    store(&sp.posted, n);
    let _ = alaya_sys::signal(ntfn, seat::FRAME_BIT);
    sleep_until(5000, || load(&sp.shown) >= n)
}

pub fn run<'a>(
    info: &'a BootInfo,
    big: u64,
    first_free: u64,
    pass: &mut dyn FnMut(&str),
) -> crate::m6b::Session<'a> {
    let mut k = Kit {
        info,
        ut: 0,
        next: first_free,
        stacks: 160,
    };
    // 64 MiB for the drivers and the screens (room for two, milestone
    // 7b), from a block the earlier checks left alone if there is one.
    let h = k.slot();
    let free = info.untyped[..info.untyped_count as usize].iter().any(|b| {
        b.handle != big
            && b.size_bits >= 26
            && alaya_sys::retype(b.handle, Kind::Untyped, 26, 1, k.at(h)).is_ok()
    });
    if !free {
        alaya_sys::retype(big, Kind::Untyped, 26, 1, k.at(h)).expect("64 MiB for the screens");
    }
    k.ut = h;

    // The screen memory first (big pages, aligned): 2 MiB pages mapped
    // into the first program, which draws the pictures for now.
    let mut screen = [0u64; seat::SCREEN_PAGES as usize];
    let screen_pages = seat::SCREEN_PAGES as usize;
    for (i, s) in screen.iter_mut().enumerate().take(screen_pages) {
        *s = k.make(Kind::Page, 21);
        alaya_sys::page_map(*s, info.space, SCREEN_AT + i as u64 * (2 << 20), map::WRITE).unwrap();
    }
    let client = k.make(Kind::Notification, 0);
    let fault_ep = k.make(Kind::Endpoint, 0);
    let reply = k.make(Kind::Reply, 0);
    let mut s = Seat {
        k,
        dev: [None; MAX_DEVICES],
        client,
        fault_ep,
        reply,
        screen,
        screen_pages: screen_pages as u64,
    };

    // Find the screen card and the input devices.
    let mut found = [(0u16, 0u16); MAX_DEVICES];
    let mut nfound = 0;
    let bus = info.ecam_bus_start as u16;
    for dev in 0..32u16 {
        for func in 0..8u16 {
            let bdf = bus << 8 | dev << 3 | func;
            let h = map_config(&mut s.k, info.ecam_base, bdf);
            let (vendor, device) = (cfg16(0), cfg16(2));
            let multi = cfg8(0x0e) & 0x80 != 0;
            unmap_config(&mut s.k, h);
            if vendor == seat::VIRTIO_VENDOR
                && (device == seat::GPU_DEVICE || device == seat::INPUT_DEVICE)
                && nfound < MAX_DEVICES
            {
                found[nfound] = (bdf, device);
                nfound += 1;
            }
            if vendor == 0xffff || (func == 0 && !multi) {
                break;
            }
        }
    }
    let gpu = found[..nfound]
        .iter()
        .position(|f| f.1 == seat::GPU_DEVICE)
        .expect("no virtual screen card (virtio GPU) on the PCI bus");
    for (n, &(bdf, device)) in found[..nfound].iter().enumerate() {
        s.bind(
            n,
            bdf,
            if device == seat::GPU_DEVICE {
                "gpu"
            } else {
                "input"
            },
        );
    }

    // The screen.
    s.start(gpu);
    let g = s.dev[gpu].unwrap();
    let sp = screen_page(&g);
    assert!(
        sleep_until(5000, || load(&sp.state) != run::STARTING),
        "the screen driver never started"
    );
    assert!(
        load(&sp.state) == run::RUNNING,
        "the screen driver failed (reason {})",
        load(&sp.error)
    );
    let (w, h) = (load(&sp.width), load(&sp.height));
    say!("screen: {w} by {h} pixels, locked to its own memory");
    pass("the screen driver starts, locked to its own memory, and finds the screen size");

    // The card's 3D part is checked last (milestone 9, [`gpu3d`]), so the
    // numbers of the checks before stay as they are.
    SCREEN_VA.store(g.shared_va, core::sync::atomic::Ordering::Relaxed);

    draw_test_picture(w, h);
    assert!(
        show_all(sp, g.ntfn, w, h),
        "the test picture was never shown"
    );
    say!(
        "screen: test picture shown ({} us in the driver)",
        load(&sp.flush_us)
    );
    pass("a picture drawn in Alaya's screen memory reaches the screen");

    // The keyboard and the mouse.
    let inputs: [Option<usize>; MAX_DEVICES] = {
        let mut a = [None; MAX_DEVICES];
        for (j, (i, _)) in s.find("input").enumerate() {
            a[j] = Some(i);
        }
        a
    };
    let mut keyboard = None;
    let mut pointer = None;
    for &i in inputs.iter().flatten() {
        s.start(i);
        let ip = input_page(&s.dev[i].unwrap());
        assert!(
            sleep_until(5000, || load(&ip.state) != run::STARTING),
            "an input driver never started"
        );
        assert!(
            load(&ip.state) == run::RUNNING,
            "an input driver failed (reason {})",
            load(&ip.error)
        );
        match load(&ip.kind) {
            kind::KEYBOARD => keyboard = Some(i),
            kind::POINTER => pointer = Some(i),
            _ => {}
        }
    }
    let keyboard = keyboard.expect("no virtual keyboard (virtio input) found");
    let pointer = pointer.expect("no virtual mouse (virtio tablet) found");
    pass("the keyboard and mouse drivers start and tell which is which");

    // The host types "a" and clicks in the middle of the screen.
    say!("input: waiting for a key and a click");
    let kp = input_page(&s.dev[keyboard].unwrap());
    let pp = input_page(&s.dev[pointer].unwrap());
    let (k0, p0) = (load(&kp.head), load(&pp.head));
    let seen = |p: &InputPage, from: u64, want: u64| {
        (from..load(&p.head)).any(|n| load(&p.events[n as usize % seat::EVENTS]) == want)
    };
    let key_down = pack(ev::KEY, 30, 1);
    let key_up = pack(ev::KEY, 30, 0);
    let click = pack(ev::KEY, ev::BTN_LEFT, 1);
    let desk = info.flags & alaya_sys::abi::boot_flags::DESK != 0;
    let got = !desk
        && sleep_until(10_000, || {
            seen(kp, k0, key_down) && seen(kp, k0, key_up) && seen(pp, p0, click)
        });
    if got {
        let mut x = None;
        for n in p0..load(&pp.head) {
            let (t, c, v) = unpack(load(&pp.events[n as usize % seat::EVENTS]));
            if t == ev::ABS && c == ev::ABS_X {
                x = Some(v);
            }
        }
        let px = x.map_or(u64::MAX, |x| {
            u64::from(x) * w / (u64::from(ev::ABS_MAX) + 1)
        });
        say!("input: key 'a' pressed and let go; click at x = {px}");
        if px.abs_diff(w / 2) <= 2 {
            // The host script clicks the middle of the screen.
            HOST.store(true, core::sync::atomic::Ordering::SeqCst);
            pass("a key press and a mouse click reach Alaya");
        } else {
            // A person at the keyboard (`cargo xtask run`): their click
            // can be anywhere. The checks then type for themselves.
            pass("a key press and a mouse click from a person reach Alaya");
        }
    } else {
        say!(
            "input: nobody pressed a key ({}); skipped",
            if desk {
                "a person drives the desktop"
            } else {
                "no host script"
            }
        );
        pass("keyboard and mouse wait for input (not scripted on this run)");
    }

    // Crash every driver once: each comes back by itself, and the picture
    // comes back without being drawn again.
    let starts = load(&sp.starts);
    s.crash_and_restart(gpu);
    assert!(
        sleep_until(5000, || load(&sp.state) == run::RUNNING
            && load(&sp.starts) == starts + 1),
        "the screen driver did not come back"
    );
    // The new driver shows the screen memory as it is when it starts.
    let g = s.dev[gpu].unwrap();
    assert!(show_all(sp, g.ntfn, w, h), "frames stopped after the crash");
    for i in [keyboard, pointer] {
        let ip = input_page(&s.dev[i].unwrap());
        let before = load(&ip.starts);
        s.crash_and_restart(i);
        assert!(
            sleep_until(5000, || load(&ip.state) == run::RUNNING
                && load(&ip.starts) == before + 1),
            "an input driver did not come back"
        );
    }
    say!("screen: back after a crash");
    pass("the screen, keyboard and mouse drivers crash and come back, picture intact");

    crate::m6b::run(s, gpu, [keyboard, pointer], pass)
}

/// Carve an untyped of `bits` from a block other than `big` if one has
/// room, else from `big`.
pub(crate) fn carve(k: &mut Kit, big: u64, bits: u8, what: &str) -> u64 {
    let info = k.info;
    let h = k.slot();
    let free = info.untyped[..info.untyped_count as usize].iter().any(|b| {
        b.handle != big
            && b.size_bits >= u64::from(bits)
            && alaya_sys::retype(b.handle, Kind::Untyped, bits, 1, k.at(h)).is_ok()
    });
    if !free {
        alaya_sys::retype(big, Kind::Untyped, bits, 1, k.at(h)).expect(what);
    }
    h
}

pub(crate) fn sc(k: &mut Kit, budget: u64, period: u64) -> u64 {
    let s = k.make(Kind::SchedContext, 8);
    alaya_sys::sc_configure(
        k.info.sched_control,
        s,
        budget,
        period,
        alaya_sys::abi::core_type::ANY,
        0,
    )
    .unwrap();
    s
}

/// The fonts sit here in the first program.
pub(crate) const FONTS_AT: u64 = 0x2d00_0000_0000;

/// The strip's colour (the mock-up's, as in `alaya_ui`).
pub(crate) const BAR: u32 = 0xf6_f9_f8;

/// Whether a host types and clicks for the checks (`cargo xtask test`);
/// found out by the first input check.
pub(crate) static HOST: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// A fixed-size list of shared pages (the first program has no heap,
/// and its stack is small).
pub(crate) mod alloc_free {
    static mut LISTS: [Pages; 3] = [Pages::new(), Pages::new(), Pages::new()];
    static mut KEPT: [Pages; 1] = [Pages::new()];

    /// A list that keeps what is in it (the fonts' pages), emptied once.
    pub fn take_ro(i: usize) -> &'static mut Pages {
        // SAFETY: one thread; handed out for reading after it is filled.
        unsafe { &mut (*core::ptr::addr_of_mut!(KEPT))[i] }
    }

    /// List `i`, emptied. Only the first program's main thread calls it.
    pub fn take(i: usize) -> &'static mut Pages {
        // SAFETY: one thread, and each list is handed out once per use.
        let l = unsafe { &mut (*core::ptr::addr_of_mut!(LISTS))[i] };
        l.n = 0;
        l
    }
    pub struct Pages {
        items: [(u64, u64, u64); 512],
        n: usize,
    }
    impl Pages {
        const fn new() -> Pages {
            Pages {
                items: [(0, 0, 0); 512],
                n: 0,
            }
        }
        pub fn push(&mut self, p: (u64, u64, u64)) {
            assert!(self.n < self.items.len(), "too many shared pages");
            self.items[self.n] = p;
            self.n += 1;
        }
        pub fn as_slice(&self) -> &[(u64, u64, u64)] {
            &self.items[..self.n]
        }
    }
}
