// SPDX-License-Identifier: GPL-3.0-only
//! The screen driver (virtio GPU, two-dimensional part, modern PCI).
//!
//! It owns no memory the device reaches: the screen memory belongs to its
//! client and is only lent to it, so a crash loses no pixels. A new
//! instance resets the device, describes the screen memory to it again and
//! shows what is there (decisions 70, 78, 79).
//!
//! The client draws into the screen memory, notes the changed part in the
//! shared page and posts a frame; the driver copies that part to the
//! device's screen and tells it to show it, then reports the frame shown.

#![no_std]
#![no_main]

use core::sync::atomic::Ordering;

use alaya_programs::driver::{
    ARG_BDF, ARG_FLAGS, HEADER_PAGE, IOVA_HEADER, IOVA_RING, JOB_PAGE, RING_PAGE,
};
use alaya_programs::seat::*;
use alaya_programs::virtio::{D_NEXT, D_WRITE, Queue, Regs, r32, w8, w32, w64, why};
use alaya_programs::{load, run, store};
use alaya_sys::abi::{StartInfo, start};
use alaya_sys::{rt, say};

alaya_sys::entry!(main);

// Commands and answers.
const GET_DISPLAY_INFO: u32 = 0x0100;
const RESOURCE_CREATE_2D: u32 = 0x0101;
const SET_SCANOUT: u32 = 0x0103;
const RESOURCE_FLUSH: u32 = 0x0104;
const TRANSFER_TO_HOST_2D: u32 = 0x0105;
const ATTACH_BACKING: u32 = 0x0106;
const RESOURCE_UNREF: u32 = 0x0102;
const GET_CAPSET_INFO: u32 = 0x0108;
const OK_NODATA: u32 = 0x1100;
const OK_CAPSET_INFO: u32 = 0x1102;

// The 3D part (milestone 9): a drawing context on the card, pictures it
// draws into, and lists of drawing commands (virgl's command stream).
const CTX_CREATE: u32 = 0x0200;
const CTX_DESTROY: u32 = 0x0201;
const CTX_ATTACH_RESOURCE: u32 = 0x0202;
const CTX_DETACH_RESOURCE: u32 = 0x0203;
const RESOURCE_CREATE_3D: u32 = 0x0204;
const TRANSFER_FROM_HOST_3D: u32 = 0x0206;
const SUBMIT_3D: u32 = 0x0207;
/// Features: the card has a 3D part (virgl), and contexts of other kinds.
const F_VIRGL: u64 = 1 << 0;
const F_CONTEXT_INIT: u64 = 1 << 4;
/// In a command's header: answer only when the work is done.
const FLAG_FENCE: u32 = 1;
/// The test: one context, one 16 by 16 picture, kept in the last quarter
/// of the header page (1 KiB).
const CTX: u32 = 1;
const TEST_RESOURCE: u32 = 2;
const TEST_SIZE: u32 = 16;
const TEST_AT: u64 = HEADER_PAGE + 3072;
const IOVA_TEST: u64 = IOVA_HEADER + 3072;
/// Two-dimensional texture, usable as a drawing target (Gallium's words).
const PIPE_TEXTURE_2D: u32 = 2;
const BIND_RENDER_TARGET: u32 = 1 << 1;
/// virgl commands and object kinds.
const VIRGL_CREATE_OBJECT: u32 = 1;
const VIRGL_SET_FRAMEBUFFER_STATE: u32 = 5;
const VIRGL_CLEAR: u32 = 7;
const VIRGL_OBJECT_SURFACE: u32 = 8;
const PIPE_CLEAR_COLOR0: u32 = 1 << 2;
/// In the device's configuration: the displays changed.
const EVENT_DISPLAY: u32 = 1;
const OK_DISPLAY_INFO: u32 = 0x1101;

/// Pixels as 32-bit words 0x00RRGGBB, which in memory are B, G, R, X.
const FORMAT_B8G8R8X8: u32 = 2;
const RESOURCE: u32 = 1;

/// The command goes at the start of the header page, the answer after it.
const CMD: u64 = HEADER_PAGE;
const RESP: u64 = HEADER_PAGE + 2048;
const IOVA_CMD: u64 = IOVA_HEADER;
const IOVA_RESP: u64 = IOVA_HEADER + 2048;

/// The outputs shown, in order: (output, width, height).
#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Outs {
    n: usize,
    o: [(u32, u32, u32); MAX_SCREENS],
}

impl Outs {
    fn all(&self) -> &[(u32, u32, u32)] {
        &self.o[..self.n]
    }
}

struct Gpu {
    regs: Regs,
    q: Option<Queue>,
    ntfn: u64,
    page: &'static ScreenPage,
    width: u32,
    height: u32,
    screen_bytes: u64,
    pages: u64,
    outs: Outs,
    /// Bits that came while waiting for the card, for the main loop.
    later: u64,
    /// Features the card and the driver agreed on.
    features: u64,
}

impl Gpu {
    /// Write a command header of type `kind` and return where its body
    /// starts.
    fn header(kind: u32) -> u64 {
        // SAFETY: the header page is mapped writable here.
        unsafe { core::ptr::write_bytes(CMD as *mut u8, 0, 2048 + 512) };
        w32(CMD, kind);
        CMD + 24
    }

    /// Send the command of `len` bytes and wait for an answer of up to
    /// `resp` bytes; returns the answer type.
    fn send(&mut self, len: u32, resp: u32) -> u32 {
        let q = self.q.as_mut().expect("no queue");
        q.desc(0, IOVA_CMD, len, D_NEXT, 1);
        q.desc(1, IOVA_RESP, resp, D_WRITE, 0);
        q.offer(0);
        q.kick();
        loop {
            if q.take_used().is_some() {
                return r32(RESP);
            }
            let bits = alaya_sys::wait(self.ntfn).unwrap_or(0);
            if bits & CRASH_BIT != 0 {
                say!("crashing on purpose (test)");
                alaya_sys::crash();
            }
            // A new frame is seen again by the main loop through the
            // shared page; a plug it must be told of.
            self.later |= bits & PLUG_BIT;
        }
    }

    fn start(&mut self) -> Result<(), u64> {
        self.features = self.regs.reset(F_VIRGL | F_CONTEXT_INIT)?;
        self.regs.msix(self.msi());
        self.regs.config_interrupts();
        self.q = Some(self.regs.queue(0, RING_PAGE, IOVA_RING)?);
        self.regs.ready();

        // Which screens are there, and how big? Each output with a screen
        // (or a pretend one, in tests) gets its place in one picture,
        // side by side.
        let outs = self.outputs()?;
        if outs.n == 0 {
            return Err(why::DEVICE);
        }
        let w: u32 = outs.all().iter().map(|o| o.1).sum();
        let h: u32 = outs.all().iter().map(|o| o.2).max().unwrap_or(0);
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) * 4 > self.screen_bytes {
            say!("the screens are {w} by {h}, which does not fit the screen memory");
            return Err(why::DEVICE);
        }
        self.width = w;
        self.height = h;
        store(&self.page.width, u64::from(w));
        store(&self.page.height, u64::from(h));
        let mut x = 0;
        for (i, &(out, ow, oh)) in outs.all().iter().enumerate() {
            let r = &self.page.rects[i];
            store(&r[0], u64::from(x));
            store(&r[1], 0);
            store(&r[2], u64::from(ow));
            store(&r[3], u64::from(oh));
            store(&r[4], u64::from(out));
            x += ow;
        }
        store(&self.page.screens, outs.n as u64);
        self.outs = outs;

        // One picture of that size, kept in the client's screen memory.
        let b = Self::header(RESOURCE_CREATE_2D);
        w32(b, RESOURCE);
        w32(b + 4, FORMAT_B8G8R8X8);
        w32(b + 8, w);
        w32(b + 12, h);
        if self.send(24 + 16, 24) != OK_NODATA {
            return Err(why::DEVICE);
        }
        let b = Self::header(ATTACH_BACKING);
        w32(b, RESOURCE);
        w32(b + 4, self.pages as u32);
        for i in 0..self.pages {
            let e = b + 8 + i * 16;
            w64(e, IOVA_SCREEN + i * (2 << 20));
            w32(e + 8, 2 << 20);
        }
        if self.send(24 + 8 + 16 * self.pages as u32, 24) != OK_NODATA {
            return Err(why::DEVICE);
        }
        // Each output shows its own part of the picture.
        let mut x = 0;
        for &(out, ow, oh) in outs.all() {
            let b = Self::header(SET_SCANOUT);
            w32(b, x);
            w32(b + 4, 0);
            w32(b + 8, ow);
            w32(b + 12, oh);
            w32(b + 16, out);
            w32(b + 20, RESOURCE);
            if self.send(24 + 24, 24) != OK_NODATA {
                return Err(why::DEVICE);
            }
            x += ow;
        }
        Ok(())
    }

    /// The outputs to show, in order: (output, width, height). An output
    /// with a screen the card reports, or a pretend one (tests).
    fn outputs(&mut self) -> Result<Outs, u64> {
        Self::header(GET_DISPLAY_INFO);
        if self.send(24, 24 + 16 * 24) != OK_DISPLAY_INFO {
            return Err(why::DEVICE);
        }
        let pretend = load(&self.page.pretend);
        let size = load(&self.page.pretend_size);
        let mut outs = Outs::default();
        // Only outputs the card has (a pretend screen needs one too).
        let scanouts = if self.regs.device != 0 {
            r32(self.regs.device + 8).clamp(1, 16)
        } else {
            1
        };
        for i in 0..scanouts {
            let m = RESP + 24 + u64::from(i) * 24;
            let (w, h, on) = (r32(m + 8), r32(m + 12), r32(m + 16) != 0);
            let one = if on && w > 0 && h > 0 {
                (i, w, h)
            } else if pretend & 1 << i != 0 && size != 0 {
                (i, (size >> 32) as u32, size as u32)
            } else {
                continue;
            };
            outs.o[outs.n] = one;
            outs.n += 1;
            if outs.n == MAX_SCREENS {
                break;
            }
        }
        Ok(outs)
    }

    /// The screens changed: show the picture again on the new set, and
    /// tell the client.
    fn replug(&mut self) -> Result<(), u64> {
        self.start()?;
        self.page.layout.fetch_add(1, Ordering::AcqRel);
        say!(
            "the screens are now {} ({} by {} in all)",
            self.outs.n,
            self.width,
            self.height
        );
        Ok(())
    }

    fn msi(&self) -> (u64, u64) {
        alaya_sys::irq_msi(start::FIRST_GIVEN + G_IRQ, rt_bdf())
            .map(|(a, d, _)| (a, d))
            .unwrap_or((0, 0))
    }

    /// Copy the rectangle to the device's screen and show it.
    fn flush(&mut self, x: u32, y: u32, w: u32, h: u32) -> Result<(), u64> {
        let b = Self::header(TRANSFER_TO_HOST_2D);
        w32(b, x);
        w32(b + 4, y);
        w32(b + 8, w);
        w32(b + 12, h);
        w64(
            b + 16,
            (u64::from(y) * u64::from(self.width) + u64::from(x)) * 4,
        );
        w32(b + 24, RESOURCE);
        if self.send(24 + 32, 24) != OK_NODATA {
            return Err(why::DEVICE);
        }
        let b = Self::header(RESOURCE_FLUSH);
        w32(b, x);
        w32(b + 4, y);
        w32(b + 8, w);
        w32(b + 12, h);
        w32(b + 16, RESOURCE);
        if self.send(24 + 24, 24) != OK_NODATA {
            return Err(why::DEVICE);
        }
        Ok(())
    }

    /// Check the card's 3D part once (milestone 9): which kinds of 3D work
    /// it offers, then ask it to fill a small picture with a colour and
    /// read the picture back. The screen works either way.
    fn check_3d(&mut self) {
        let page = self.page;
        if self.features & F_VIRGL == 0 {
            store(&page.gpu3d, gpu3d::NONE);
            say!("the card has no 3D part: Alaya draws by itself");
            return;
        }
        let kinds = self.kinds();
        store(&page.gpu3d_kinds, kinds);
        let mut names = [""; 8];
        let mut n = 0;
        for b in 1..7 {
            if kinds & 1 << b != 0 && n < names.len() {
                names[n] = gpu3d::name(1 << b);
                n += 1;
            }
        }
        say!(
            "the card has a 3D part (contexts of other kinds: {}); kinds of 3D work: {:?}",
            if self.features & F_CONTEXT_INIT != 0 {
                "yes"
            } else {
                "no"
            },
            &names[..n]
        );
        let t0 = rt::now_us();
        match self.draw_test() {
            Ok(pixel) => {
                store(&page.gpu3d_us, rt::now_us() - t0);
                store(&page.gpu3d_pixel, pixel);
                if gpu3d::is_test_pixel(pixel) {
                    store(&page.gpu3d, gpu3d::DRAWS);
                    say!(
                        "3D works: the card filled a picture with {pixel:#08x} and Alaya read it back ({} us)",
                        load(&page.gpu3d_us)
                    );
                } else {
                    store(&page.gpu3d, gpu3d::FAILED);
                    say!("3D drew the wrong colour: {pixel:#08x}");
                }
            }
            Err((step, answer)) => {
                store(&page.gpu3d_error, u64::from(step) << 32 | u64::from(answer));
                store(&page.gpu3d, gpu3d::FAILED);
                say!("3D failed at step {step} (the card answered {answer:#x})");
            }
        }
        // Clean up whatever was made; errors here change nothing.
        let b = Self::header(CTX_DETACH_RESOURCE);
        w32(CMD + 16, CTX);
        w32(b, TEST_RESOURCE);
        self.send(24 + 8, 24);
        let b = Self::header(RESOURCE_UNREF);
        w32(b, TEST_RESOURCE);
        self.send(24 + 8, 24);
        Self::header(CTX_DESTROY);
        w32(CMD + 16, CTX);
        self.send(24, 24);
    }

    /// The kinds of 3D work the card offers, as [`gpu3d`] bits.
    fn kinds(&mut self) -> u64 {
        let count = if self.regs.device != 0 {
            r32(self.regs.device + 12).min(16)
        } else {
            0
        };
        let mut kinds = 0;
        for i in 0..count {
            let b = Self::header(GET_CAPSET_INFO);
            w32(b, i);
            if self.send(24 + 8, 24 + 16) == OK_CAPSET_INFO {
                let id = r32(RESP + 24);
                if (1..64).contains(&id) {
                    kinds |= 1 << id;
                }
            }
        }
        kinds
    }

    /// Send a command; `step` names it if the card says no.
    fn must(&mut self, step: u32, len: u32) -> Result<(), (u32, u32)> {
        match self.send(len, 24) {
            OK_NODATA => Ok(()),
            answer => Err((step, answer)),
        }
    }

    /// Make a context and a 16 by 16 picture, fill it with the test colour
    /// on the card, copy it back and return its first pixel.
    fn draw_test(&mut self) -> Result<u64, (u32, u32)> {
        let name = b"alaya";
        let b = Self::header(CTX_CREATE);
        w32(CMD + 16, CTX);
        w32(b, name.len() as u32);
        w32(b + 4, 0);
        for (i, &c) in name.iter().enumerate() {
            w8(b + 8 + i as u64, c);
        }
        self.must(1, 24 + 8 + 64)?;

        let b = Self::header(RESOURCE_CREATE_3D);
        for (i, v) in [
            TEST_RESOURCE,
            PIPE_TEXTURE_2D,
            FORMAT_B8G8R8X8,
            BIND_RENDER_TARGET,
            TEST_SIZE,
            TEST_SIZE,
            1, // depth
            1, // layers
            0, // last mipmap level
            0, // samples
            0, // flags
            0,
        ]
        .into_iter()
        .enumerate()
        {
            w32(b + i as u64 * 4, v);
        }
        self.must(2, 24 + 48)?;

        // The picture's memory: the last quarter of the header page,
        // cleared so a card that does nothing cannot pass.
        // SAFETY: the header page is mapped writable here.
        unsafe { core::ptr::write_bytes(TEST_AT as *mut u8, 0, 1024) };
        let b = Self::header(ATTACH_BACKING);
        w32(b, TEST_RESOURCE);
        w32(b + 4, 1);
        w64(b + 8, IOVA_TEST);
        w32(b + 16, TEST_SIZE * TEST_SIZE * 4);
        self.must(3, 24 + 8 + 16)?;

        let b = Self::header(CTX_ATTACH_RESOURCE);
        w32(CMD + 16, CTX);
        w32(b, TEST_RESOURCE);
        self.must(4, 24 + 8)?;

        // The drawing commands: a surface on the picture, draw into it,
        // fill it with the colour.
        let [r, g, bl] = gpu3d::TEST_COLOUR;
        let words: [u32; 18] = [
            VIRGL_CREATE_OBJECT | VIRGL_OBJECT_SURFACE << 8 | 5 << 16,
            1, // the surface's handle
            TEST_RESOURCE,
            FORMAT_B8G8R8X8,
            0, // mipmap level
            0, // first and last layer
            VIRGL_SET_FRAMEBUFFER_STATE | 3 << 16,
            1, // one colour target
            0, // no depth target
            1, // the surface
            VIRGL_CLEAR | 8 << 16,
            PIPE_CLEAR_COLOR0,
            r.to_bits(),
            g.to_bits(),
            bl.to_bits(),
            1.0f32.to_bits(),
            0, // depth (a double: two words) and stencil follow
            0,
        ];
        let b = Self::header(SUBMIT_3D);
        w32(CMD + 16, CTX);
        let total = words.len() as u32 + 1; // stencil
        w32(b, total * 4);
        for (i, &v) in words.iter().enumerate() {
            w32(b + 8 + i as u64 * 4, v);
        }
        w32(b + 8 + words.len() as u64 * 4, 0);
        self.must(5, 24 + 8 + total * 4)?;

        // Copy the picture back; the card answers when the drawing is done.
        let b = Self::header(TRANSFER_FROM_HOST_3D);
        w32(CMD + 4, FLAG_FENCE);
        w64(CMD + 8, 1);
        w32(CMD + 16, CTX);
        for (i, v) in [0, 0, 0, TEST_SIZE, TEST_SIZE, 1].into_iter().enumerate() {
            w32(b + i as u64 * 4, v);
        }
        w64(b + 24, 0); // offset in the picture's memory
        w32(b + 32, TEST_RESOURCE);
        w32(b + 36, 0); // mipmap level
        w32(b + 40, TEST_SIZE * 4); // bytes per row
        w32(b + 44, 0);
        self.must(6, 24 + 48)?;
        let mid = u64::from(TEST_SIZE / 2 * TEST_SIZE + TEST_SIZE / 2) * 4;
        Ok(u64::from(r32(TEST_AT + mid)))
    }

    /// Show the part the client marked as changed, clipped to the screen.
    fn show(&mut self) -> Result<(), u64> {
        let d = &self.page.dirty;
        let (sw, sh) = (u64::from(self.width), u64::from(self.height));
        let x = load(&d[0]).min(sw);
        let y = load(&d[1]).min(sh);
        let w = load(&d[2]).min(sw - x);
        let h = load(&d[3]).min(sh - y);
        if w > 0 && h > 0 {
            self.flush(x as u32, y as u32, w as u32, h as u32)?;
        }
        Ok(())
    }
}

static BDF: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
fn rt_bdf() -> u16 {
    BDF.load(Ordering::Relaxed) as u16
}

fn fail(page: &ScreenPage, e: u64) -> ! {
    store(&page.error, e);
    store(&page.state, run::FAILED);
    say!("cannot start the screen (reason {e})");
    alaya_sys::crash()
}

fn main(info: &'static StartInfo) -> ! {
    let g = start::FIRST_GIVEN;
    // SAFETY: the client maps the shared page here before starting us.
    let page = unsafe { &*(JOB_PAGE as *const ScreenPage) };
    let _ = info.args[ARG_FLAGS];
    BDF.store(info.args[ARG_BDF], Ordering::Relaxed);
    store(&page.state, run::STARTING);
    page.starts.fetch_add(1, Ordering::AcqRel);
    let regs = Regs::find().unwrap_or_else(|| fail(page, why::NO_REGS));
    let pages = info.args[ARG_SCREEN_PAGES].clamp(1, SCREEN_PAGES);
    let ntfn = g + G_NTFN;
    let _ = alaya_sys::irq_set(g + G_IRQ, ntfn, IRQ_BIT);
    Regs::enable_pci();
    let mut gpu = Gpu {
        regs,
        q: None,
        ntfn,
        page,
        width: 0,
        height: 0,
        screen_bytes: pages * (2 << 20),
        pages,
        outs: Outs::default(),
        later: 0,
        features: 0,
    };
    if let Err(e) = gpu.start() {
        fail(page, e);
    }
    // Whatever is in the screen memory now is the picture: show all of it
    // (after a crash this brings the screen back as it was).
    if let Err(e) = gpu.flush(0, 0, gpu.width, gpu.height) {
        fail(page, e);
    }
    // The 3D part, once (a driver started again after a crash keeps the
    // first answer).
    if load(&page.gpu3d) == gpu3d::NOT_YET {
        gpu.check_3d();
    }
    store(&page.state, run::RUNNING);
    say!("the screen is {} by {} pixels", gpu.width, gpu.height);
    let client = g + G_CLIENT;
    let _ = alaya_sys::signal(client, SHOWN_BIT);
    loop {
        let posted = load(&page.posted);
        if posted != load(&page.shown) {
            let t0 = rt::now_us();
            if let Err(e) = gpu.show() {
                fail(page, e);
            }
            store(&page.flush_us, rt::now_us() - t0);
            store(&page.shown, posted);
            let _ = alaya_sys::signal(client, SHOWN_BIT);
            continue;
        }
        let bits = if gpu.later != 0 {
            core::mem::take(&mut gpu.later)
        } else {
            alaya_sys::wait(ntfn).unwrap_or(0)
        };
        if bits & CRASH_BIT != 0 {
            say!("crashing on purpose (test)");
            alaya_sys::crash();
        }
        // A screen plugged in or out: the card sets its display event
        // (or a test asks).
        let event = gpu.regs.device != 0 && r32(gpu.regs.device) & EVENT_DISPLAY != 0;
        if event {
            w32(gpu.regs.device + 4, EVENT_DISPLAY);
        }
        if bits & PLUG_BIT != 0 || event {
            let now = gpu.outputs().unwrap_or_else(|e| fail(page, e));
            if bits & PLUG_BIT != 0 || now != gpu.outs {
                if let Err(e) = gpu.replug() {
                    fail(page, e);
                }
                if let Err(e) = gpu.flush(0, 0, gpu.width, gpu.height) {
                    fail(page, e);
                }
                let _ = alaya_sys::signal(client, SCREENS_BIT);
            }
        }
    }
}
