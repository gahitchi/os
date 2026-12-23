// SPDX-License-Identifier: GPL-3.0-only
//! The render node (milestone 9, step 2; decision 202): Linux programs
//! reach the screen card's 3D part as on Linux, through
//! `/dev/dri/renderD128` and the requests of Linux's virtio GPU driver
//! (`virtgpu_drm.h`), which Mesa uses.
//!
//! The world answers them through the screen driver's 3D window
//! ([`alaya_programs::seat::g3d`]). Each open render node gets its own
//! context on the card, so a program can only draw into its own
//! pictures; the screen driver checks that again.
//!
//! A picture's memory (its "buffer object") is a part of the 3D memory,
//! which the card reaches and the world maps. A program that maps a
//! buffer object gets its own pages with a copy, kept in step at the
//! points Linux's programs already mark: the copy goes to the 3D memory
//! before each transfer to the card, and comes back after each transfer
//! from it. Drawing commands may name such transfers too (Mesa sends its
//! uploads that way, step 3b): the world looks for them before it hands
//! the commands on. Every request waits for the card, so waiting is free,
//! and a fence is a file that is always ready.
//! Memory the program and the card truly share comes with Vulkan (step
//! 9-4).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use alaya_programs::linux as lx;
use alaya_programs::seat::g3d;
use alaya_sys::{Caps, Msg};

use crate::files::Node;
use crate::{PAGE, World, e};

/// The first part of the 3D memory carries drawing commands and the
/// card's descriptions, one request at a time; pictures get the rest.
const SCRATCH: u64 = 1 << 20;
/// A mapping's offset names its buffer object: handle << 32.
const MAP_SHIFT: u32 = 32;

/// Linux's DRM requests: ('d', number), and the virtio GPU's own from
/// 0x40.
const DRM_VERSION: u64 = 0x00;
const DRM_GEM_CLOSE: u64 = 0x09;
const DRM_GET_CAP: u64 = 0x0c;
const VIRTGPU_MAP: u64 = 0x41;
const VIRTGPU_EXECBUFFER: u64 = 0x42;
const VIRTGPU_GETPARAM: u64 = 0x43;
const VIRTGPU_RESOURCE_CREATE: u64 = 0x44;
const VIRTGPU_RESOURCE_INFO: u64 = 0x45;
const VIRTGPU_TRANSFER_FROM_HOST: u64 = 0x46;
const VIRTGPU_TRANSFER_TO_HOST: u64 = 0x47;
const VIRTGPU_WAIT: u64 = 0x48;
const VIRTGPU_GET_CAPS: u64 = 0x49;
const VIRTGPU_CONTEXT_INIT: u64 = 0x4b;

/// VIRTGPU_GETPARAM's questions.
const PARAM_3D_FEATURES: u64 = 1;
const PARAM_CAPSET_QUERY_FIX: u64 = 2;
const PARAM_CONTEXT_INIT: u64 = 6;
const PARAM_SUPPORTED_CAPSET_IDS: u64 = 7;
/// CONTEXT_INIT's settings.
const CONTEXT_PARAM_CAPSET_ID: u64 = 1;
/// EXECBUFFER: the program wants a fence file back.
const EXECBUF_FENCE_FD_OUT: u32 = 2;
const O_CLOEXEC: u64 = 0o2000000;

/// virgl's drawing commands that copy between a picture and its memory:
/// each is a word (number | kind << 8 | words after it << 16), then its
/// words. [`TRANSFER3D`] names the picture in its first word;
/// [`COPY_TRANSFER3D`] names the one whose memory is used in its
/// twelfth, and says in its fourteenth whether it copies from the card.
const TRANSFER3D: u32 = 43;
const TRANSFER3D_WORDS: usize = 13;
const COPY_TRANSFER3D: u32 = 45;
const COPY_TRANSFER3D_WORDS: usize = 14;
const COPY_FROM_CARD: u32 = 2;

/// The pictures whose memory the drawing commands `cmds` use: (number on
/// the card, whether the card writes to it).
fn transfers(cmds: &[u8]) -> Vec<(u32, bool)> {
    let word = |i: usize| u32_at(cmds, i * 4);
    let words = cmds.len() / 4;
    let mut found = Vec::new();
    let mut at = 0;
    while at < words {
        let head = word(at);
        let len = (head >> 16) as usize;
        if at + len >= words {
            break;
        }
        let one = match head & 0xff {
            TRANSFER3D if len >= TRANSFER3D_WORDS => Some((word(at + 1), word(at + 13) == 2)),
            COPY_TRANSFER3D if len >= COPY_TRANSFER3D_WORDS => {
                Some((word(at + 12), word(at + 14) & COPY_FROM_CARD != 0))
            }
            _ => None,
        };
        if let Some(x) = one
            && !found.contains(&x)
        {
            found.push(x);
        }
        at += len + 1;
    }
    found
}

/// One open render node: its context on the card (0: not made yet) and
/// its buffer objects by handle.
#[derive(Default)]
struct Dri {
    ctx: u64,
    bos: BTreeMap<u32, Bo>,
    next: u32,
}

#[derive(Clone, Copy)]
struct Bo {
    /// The picture's number on the card.
    res: u64,
    /// Its memory: offset in the 3D memory, and size.
    off: u64,
    size: u64,
}

/// A program's mapping of a buffer object.
struct View {
    p: usize,
    addr: u64,
    len: u64,
    ofd: u64,
    handle: u32,
}

pub struct Gpu {
    ep: u64,
    /// Kinds of 3D work the card offers (bit per kind), and whether it
    /// takes contexts of other kinds.
    kinds: u64,
    context_init: bool,
    /// Free parts of the 3D memory after the scratch part: start -> end.
    free: BTreeMap<u64, u64>,
    opens: BTreeMap<u64, Dri>,
    /// Context numbers in use (bit per number).
    used: u64,
    views: Vec<View>,
}

/// The 3D memory, as the world sees it.
fn pool() -> &'static mut [u8] {
    // SAFETY: Alaya maps the 3D memory at GPU_POOL, writable, when it
    // gives the 3D window (checked in `Gpu::new`); only the world's one
    // thread touches it.
    unsafe { core::slice::from_raw_parts_mut(lx::GPU_POOL as *mut u8, g3d::POOL_BYTES as usize) }
}

impl Gpu {
    /// Open the 3D window given at `ep`: None when the card has no 3D
    /// part (or nothing was given).
    pub fn new(ep: u64) -> Option<Gpu> {
        let m = alaya_sys::ipc_call(ep, &Msg::new(g3d::OPEN, &[]), Caps::default()).ok()?;
        if m.label() != g3d::OK || m.words[2] != g3d::POOL_BYTES {
            return None;
        }
        let mut free = BTreeMap::new();
        free.insert(SCRATCH, g3d::POOL_BYTES);
        Some(Gpu {
            ep,
            kinds: m.words[0],
            context_init: m.words[1] != 0,
            free,
            opens: BTreeMap::new(),
            used: 0,
            views: Vec::new(),
        })
    }

    fn call(&self, label: u64, words: &[u64]) -> Result<[u64; 6], i64> {
        match alaya_sys::ipc_call(self.ep, &Msg::new(label, words), Caps::default()) {
            Ok(m) if m.label() == g3d::OK => Ok(m.words),
            Ok(m) if m.label() == g3d::FULL => Err(-e::ENOSPC),
            Ok(m) if m.label() == g3d::BAD => Err(-e::EINVAL),
            _ => Err(-e::EIO),
        }
    }

    /// `len` bytes of the 3D memory (whole pages), or None.
    fn alloc(&mut self, len: u64) -> Option<u64> {
        let len = len.max(1).next_multiple_of(PAGE);
        let (&start, &end) = self.free.iter().find(|(s, e)| *e - *s >= len)?;
        self.free.remove(&start);
        if end - start > len {
            self.free.insert(start + len, end);
        }
        Some(start)
    }

    fn release(&mut self, off: u64, len: u64) {
        let mut start = off;
        let mut end = off + len.max(1).next_multiple_of(PAGE);
        if let Some((&s, &e2)) = self.free.range(..start).next_back()
            && e2 == start
        {
            self.free.remove(&s);
            start = s;
        }
        if let Some(e2) = self.free.remove(&end) {
            end = e2;
        }
        self.free.insert(start, end);
    }

    /// Open file `o`'s context, made on first use as Linux does (for the
    /// card's first kind of work).
    fn ctx(&mut self, o: u64, kind: u64) -> Result<u64, i64> {
        let have = self.opens.entry(o).or_default().ctx;
        if have != 0 {
            return Ok(have);
        }
        let n = (1..=g3d::MAX_CONTEXTS)
            .find(|n| self.used & 1 << n == 0)
            .ok_or(-e::ENOSPC)?;
        self.call(g3d::CTX_NEW, &[n, kind])?;
        self.used |= 1 << n;
        self.opens.get_mut(&o).unwrap().ctx = n;
        Ok(n)
    }

    fn bo(&self, o: u64, handle: u32) -> Result<Bo, i64> {
        self.opens
            .get(&o)
            .and_then(|d| d.bos.get(&handle))
            .copied()
            .ok_or(-e::ENOENT)
    }
}

/// Read a little-endian u32 / u64 at `at` of `b`.
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

impl World {
    /// Whether the card's 3D part can be reached (the render node
    /// exists).
    pub fn has_gpu(&self) -> bool {
        self.gpu.is_some()
    }

    /// The open file of `fd` if it is a render node.
    pub fn gpu_ofd(&self, p: usize, fd: u64) -> Option<u64> {
        let o = self.ofd(p, fd)?;
        matches!(self.files.open.get(&o)?.node, Node::Gpu).then_some(o)
    }

    /// A request (ioctl) on render node `o`.
    pub fn gpu_ioctl(&mut self, p: usize, o: u64, request: u64, arg: u64) -> i64 {
        if (request >> 8) & 0xff != u64::from(b'd') {
            return -e::ENOTTY;
        }
        let size = ((request >> 16) & 0x3fff) as usize;
        let nr = request & 0xff;
        let Some(b) = self.bytes(p, arg, size as u64) else {
            return -e::EFAULT;
        };
        // The request's struct, copied (answers are written back to `b`).
        let a: Vec<u8> = b.to_vec();
        let need = |n: usize| if size < n { Err(-e::EINVAL) } else { Ok(()) };
        let r: Result<i64, i64> = (|| match nr {
            DRM_VERSION => {
                need(64)?;
                b[0..12].fill(0);
                b[4..8].copy_from_slice(&1u32.to_le_bytes()); // 0.1.0
                for (i, text) in [&b"virtio_gpu"[..], b"0", b"virtio GPU"].iter().enumerate() {
                    let (len_at, ptr_at) = (16 + i * 16, 24 + i * 16);
                    let room = u64_at(&a, len_at);
                    let ptr = u64_at(&a, ptr_at);
                    let n = (text.len() as u64).min(room);
                    if n > 0 && !self.put(p, ptr, &text[..n as usize]) {
                        return Err(-e::EFAULT);
                    }
                    let b = self.bytes(p, arg, 64).ok_or(-e::EFAULT)?;
                    b[len_at..len_at + 8].copy_from_slice(&(text.len() as u64).to_le_bytes());
                }
                Ok(0)
            }
            DRM_GET_CAP => {
                need(16)?;
                // Nothing extra: no shared buffers between devices yet.
                b[8..16].fill(0);
                Ok(0)
            }
            DRM_GEM_CLOSE => {
                need(4)?;
                self.gpu_close_bo(o, u32_at(&a, 0))?;
                Ok(0)
            }
            VIRTGPU_GETPARAM => {
                need(16)?;
                let gpu = self.gpu.as_ref().unwrap();
                let value: u32 = match u64_at(&a, 0) {
                    PARAM_3D_FEATURES | PARAM_CAPSET_QUERY_FIX => 1,
                    PARAM_CONTEXT_INIT => u32::from(gpu.context_init),
                    PARAM_SUPPORTED_CAPSET_IDS => gpu.kinds as u32,
                    // Blobs, host-visible memory, cross-device buffers and
                    // debug names: not yet.
                    3..=5 | 8 => 0,
                    _ => return Err(-e::EINVAL),
                };
                if !self.put(p, u64_at(&a, 8), &value.to_le_bytes()) {
                    return Err(-e::EFAULT);
                }
                Ok(0)
            }
            VIRTGPU_GET_CAPS => {
                need(24)?;
                let (id, version) = (u64::from(u32_at(&a, 0)), u64::from(u32_at(&a, 4)));
                let (addr, room) = (u64_at(&a, 8), u64::from(u32_at(&a, 16)));
                let gpu = self.gpu.as_ref().unwrap();
                let w = gpu.call(g3d::CAPSET, &[id, version, 0, SCRATCH])?;
                let n = w[0].min(room) as usize;
                let data = &pool()[24..24 + n];
                if !self.put(p, addr, data) {
                    return Err(-e::EFAULT);
                }
                Ok(0)
            }
            VIRTGPU_CONTEXT_INIT => {
                need(16)?;
                let (count, list) = (u64::from(u32_at(&a, 0)), u64_at(&a, 8));
                if count > 16 {
                    return Err(-e::EINVAL);
                }
                let mut kind = 0;
                for i in 0..count {
                    let one = self.bytes(p, list + i * 16, 16).ok_or(-e::EFAULT)?;
                    if u64_at(one, 0) == CONTEXT_PARAM_CAPSET_ID {
                        kind = u64_at(one, 8);
                    }
                }
                let gpu = self.gpu.as_mut().unwrap();
                if gpu.opens.get(&o).is_some_and(|d| d.ctx != 0) {
                    return Err(-e::EEXIST);
                }
                gpu.ctx(o, kind)?;
                Ok(0)
            }
            VIRTGPU_RESOURCE_CREATE => {
                need(56)?;
                let f: [u32; 14] = core::array::from_fn(|i| u32_at(&a, i * 4));
                let size = u64::from(f[12]).max(PAGE).next_multiple_of(PAGE);
                let gpu = self.gpu.as_mut().unwrap();
                let n = gpu.ctx(o, 0)?;
                let off = gpu.alloc(size).ok_or(-e::ENOMEM)?;
                pool()[off as usize..(off + size) as usize].fill(0);
                let w = [
                    n,
                    u64::from(f[0]) | u64::from(f[1]) << 32,
                    u64::from(f[2]) | u64::from(f[9]) << 32,
                    u64::from(f[3]) | u64::from(f[4]) << 32,
                    u64::from(f[5]) | u64::from(f[6]) << 32,
                    u64::from(f[7] & 0xff)
                        | u64::from(f[8] & 0xff) << 8
                        | (off / PAGE) << 16
                        | (size / PAGE) << 40,
                ];
                let res = match gpu.call(g3d::RES_NEW, &w) {
                    Ok(r) => r[0],
                    Err(x) => {
                        gpu.release(off, size);
                        return Err(x);
                    }
                };
                let d = gpu.opens.get_mut(&o).unwrap();
                d.next += 1;
                let handle = d.next;
                d.bos.insert(handle, Bo { res, off, size });
                let b = self.bytes(p, arg, 56).ok_or(-e::EFAULT)?;
                b[40..44].copy_from_slice(&handle.to_le_bytes());
                b[44..48].copy_from_slice(&(res as u32).to_le_bytes());
                b[48..52].copy_from_slice(&(size as u32).to_le_bytes());
                Ok(0)
            }
            VIRTGPU_RESOURCE_INFO => {
                need(16)?;
                let bo = self.gpu.as_ref().unwrap().bo(o, u32_at(&a, 0))?;
                b[4..8].copy_from_slice(&(bo.res as u32).to_le_bytes());
                b[8..12].copy_from_slice(&(bo.size as u32).to_le_bytes());
                b[12..16].fill(0);
                Ok(0)
            }
            VIRTGPU_MAP => {
                need(16)?;
                let handle = u32_at(&a, 8);
                self.gpu.as_ref().unwrap().bo(o, handle)?;
                b[0..8].copy_from_slice(&(u64::from(handle) << MAP_SHIFT).to_le_bytes());
                Ok(0)
            }
            VIRTGPU_EXECBUFFER => {
                need(32)?;
                let flags = u32_at(&a, 0);
                let (len, cmds) = (u64::from(u32_at(&a, 4)), u64_at(&a, 8));
                if len > SCRATCH || !len.is_multiple_of(4) {
                    return Err(-e::EINVAL);
                }
                let src = self.bytes(p, cmds, len).ok_or(-e::EFAULT)?;
                let used = transfers(src);
                pool()[..len as usize].copy_from_slice(src);
                let used: Vec<(u32, Bo, bool)> = used
                    .into_iter()
                    .filter_map(|(res, from_card)| {
                        let d = self.gpu.as_ref()?.opens.get(&o)?;
                        let (h, bo) = d.bos.iter().find(|(_, b)| b.res == u64::from(res))?;
                        Some((*h, *bo, from_card))
                    })
                    .collect();
                for &(h, bo, _) in used.iter().filter(|x| !x.2) {
                    self.gpu_views_out(o, h, bo);
                }
                let gpu = self.gpu.as_mut().unwrap();
                let n = gpu.ctx(o, 0)?;
                if len > 0 {
                    gpu.call(g3d::SUBMIT, &[n, 0, len])?;
                }
                for &(h, bo, _) in used.iter().filter(|x| x.2) {
                    self.gpu_views_in(o, h, bo);
                }
                // The work is done already: a program asking for a fence
                // file gets one that is ready (an event file that has
                // happened; poll says so at once).
                if flags & EXECBUF_FENCE_FD_OUT != 0 {
                    let fd = self.eventfd(p, 1, O_CLOEXEC);
                    if fd < 0 {
                        return Err(fd);
                    }
                    let b = self.bytes(p, arg, 32).ok_or(-e::EFAULT)?;
                    b[28..32].copy_from_slice(&(fd as i32).to_le_bytes());
                }
                Ok(0)
            }
            VIRTGPU_TRANSFER_TO_HOST | VIRTGPU_TRANSFER_FROM_HOST => {
                need(44)?;
                let to_card = nr == VIRTGPU_TRANSFER_TO_HOST;
                let handle = u32_at(&a, 0);
                let bo = self.gpu.as_ref().unwrap().bo(o, handle)?;
                let f: [u32; 10] = core::array::from_fn(|i| u32_at(&a, 4 + i * 4));
                if to_card {
                    self.gpu_views_out(o, handle, bo);
                }
                let gpu = self.gpu.as_mut().unwrap();
                let n = gpu.ctx(o, 0)?;
                let w = [
                    n | u64::from(to_card) << 8 | u64::from(f[6] & 0xffff) << 16 | bo.res << 32,
                    u64::from(f[0]) | u64::from(f[1]) << 32,
                    u64::from(f[2]) | u64::from(f[3]) << 32,
                    u64::from(f[4]) | u64::from(f[5]) << 32,
                    u64::from(f[7]),
                    u64::from(f[8]) | u64::from(f[9]) << 32,
                ];
                gpu.call(g3d::TRANSFER, &w)?;
                if !to_card {
                    self.gpu_views_in(o, handle, bo);
                }
                Ok(0)
            }
            VIRTGPU_WAIT => {
                need(8)?;
                self.gpu.as_ref().unwrap().bo(o, u32_at(&a, 0))?;
                Ok(0)
            }
            _ => Err(-e::EINVAL),
        })();
        r.unwrap_or_else(|x| x)
    }

    fn gpu_close_bo(&mut self, o: u64, handle: u32) -> Result<(), i64> {
        let gpu = self.gpu.as_mut().unwrap();
        let d = gpu.opens.get_mut(&o).ok_or(-e::EINVAL)?;
        let bo = d.bos.remove(&handle).ok_or(-e::EINVAL)?;
        let n = d.ctx;
        let _ = gpu.call(g3d::RES_END, &[n, bo.res]);
        gpu.release(bo.off, bo.size);
        gpu.views.retain(|v| !(v.ofd == o && v.handle == handle));
        Ok(())
    }

    /// Program copies of buffer object `handle` go to its memory.
    fn gpu_views_out(&mut self, o: u64, handle: u32, bo: Bo) {
        let gpu = self.gpu.as_ref().unwrap();
        for v in gpu
            .views
            .iter()
            .filter(|v| v.ofd == o && v.handle == handle)
        {
            let n = v.len.min(bo.size);
            if let Some(src) = self.bytes(v.p, v.addr, n) {
                pool()[bo.off as usize..(bo.off + n) as usize].copy_from_slice(src);
            }
        }
    }

    /// Its memory comes back to the program copies.
    fn gpu_views_in(&mut self, o: u64, handle: u32, bo: Bo) {
        let gpu = self.gpu.as_ref().unwrap();
        for v in gpu
            .views
            .iter()
            .filter(|v| v.ofd == o && v.handle == handle)
        {
            let n = v.len.min(bo.size);
            if let Some(dst) = self.bytes(v.p, v.addr, n) {
                dst.copy_from_slice(&pool()[bo.off as usize..(bo.off + n) as usize]);
            }
        }
    }

    /// mmap of render node `o` at `base` (pages already there, fresh):
    /// the buffer object the offset names is copied in and kept in step.
    pub fn gpu_map(&mut self, p: usize, o: u64, base: u64, len: u64, off: u64) -> Result<(), i64> {
        let handle = u32::try_from(off >> MAP_SHIFT).map_err(|_| -e::EINVAL)?;
        let bo = self.gpu.as_ref().ok_or(-e::ENODEV)?.bo(o, handle)?;
        if off & ((1 << MAP_SHIFT) - 1) != 0 || len > bo.size.next_multiple_of(PAGE) {
            return Err(-e::EINVAL);
        }
        self.gpu.as_mut().unwrap().views.push(View {
            p,
            addr: base,
            len,
            ofd: o,
            handle,
        });
        self.gpu_views_in(o, handle, bo);
        Ok(())
    }

    /// Process `p` gave back its memory from `start` to `end`.
    pub fn gpu_unmapped(&mut self, p: usize, start: u64, end: u64) {
        if let Some(gpu) = self.gpu.as_mut() {
            gpu.views
                .retain(|v| v.p != p || v.addr + v.len <= start || v.addr >= end);
        }
    }

    /// Render nodes whose last descriptor closed: their pictures and
    /// context end.
    pub fn gpu_closed(&mut self) {
        let gone = core::mem::take(&mut self.files.gpu_closed);
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };
        for o in gone {
            let Some(d) = gpu.opens.remove(&o) else {
                continue;
            };
            for bo in d.bos.values() {
                gpu.release(bo.off, bo.size);
            }
            if d.ctx != 0 {
                let _ = gpu.call(g3d::CTX_END, &[d.ctx]);
                gpu.used &= !(1 << d.ctx);
            }
            gpu.views.retain(|v| v.ofd != o);
        }
    }
}
