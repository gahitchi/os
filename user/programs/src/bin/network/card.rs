// SPDX-License-Identifier: GPL-3.0-only
//! The network card: virtio-net (modern PCI), two queues (frames in,
//! frames out), each frame in its own 2 KiB buffer behind the device
//! memory guard.

use alaya_programs::driver as d;
use alaya_programs::virtio::{D_WRITE, Queue, Regs, r8};
use alaya_sys::abi::{iomap, map, start};
use alaya_sys::rights;
use alaya_sys::rt::Mem;

/// The card's own address, from its configuration.
const MAC_FEATURE: u64 = 1 << 5;
/// Every frame starts with this header (version 1: 12 bytes).
pub const HEADER: usize = 12;
/// Buffers each way, 2 KiB each.
const BUFS: u16 = 32;
const BUF: u64 = 2048;
/// The largest frame on an Ethernet: 1514 bytes without its checksum.
pub const MAX_FRAME: usize = 1514;

pub struct Card {
    pub mac: [u8; 6],
    rx: Queue,
    tx: Queue,
    rx_va: u64,
    tx_va: u64,
    free_tx: [bool; BUFS as usize],
}

impl Card {
    /// Find the card's registers, reset it and offer every receive
    /// buffer. `io` is the card's I/O space; `msi` its interrupt.
    pub fn start(mem: &mut Mem, io: u64, msi: (u64, u64)) -> Result<Card, u64> {
        let regs = Regs::find().ok_or(alaya_programs::virtio::why::NO_REGS)?;
        Regs::enable_pci();
        regs.reset(MAC_FEATURE)?;
        regs.msix(msi);
        // Pages the card may reach: two ring pages, then the buffers.
        let mut dma = |n: u64, iova: u64| -> u64 {
            let va = mem.window(n);
            for i in 0..n {
                let p = mem.make(alaya_sys::Kind::Page, 12).expect("page");
                alaya_sys::page_map(p, start::SPACE, va + i * 4096, map::WRITE).expect("map");
                let c = mem.slot().expect("slot");
                alaya_sys::copy(mem.at(c), mem.at(p), rights::ALL).expect("copy");
                alaya_sys::page_iomap(c, io, iova + i * 4096, iomap::WRITE).expect("iomap");
            }
            va
        };
        let ring_va = dma(2, d::IOVA_RING);
        let pages = u64::from(BUFS) * BUF / 4096;
        let rx_va = dma(pages, d::IOVA_DATA);
        let tx_va = dma(pages, d::IOVA_DATA + pages * 4096);
        let mut rx = regs.queue(0, ring_va, d::IOVA_RING)?;
        let tx = regs.queue(1, ring_va + 4096, d::IOVA_RING + 4096)?;
        for i in 0..BUFS {
            rx.desc(i, d::IOVA_DATA + u64::from(i) * BUF, BUF as u32, D_WRITE, 0);
            rx.offer(i);
        }
        let mut mac = [0u8; 6];
        for (i, b) in mac.iter_mut().enumerate() {
            *b = r8(regs.device + i as u64);
        }
        regs.ready();
        rx.kick();
        Ok(Card {
            mac,
            rx,
            tx,
            rx_va,
            tx_va,
            free_tx: [true; BUFS as usize],
        })
    }

    /// Hand every frame that arrived to `each`, then give the buffers
    /// back to the card.
    pub fn receive(&mut self, mut each: impl FnMut(&[u8])) {
        let mut any = false;
        while let Some((head, len)) = self.rx.take_used() {
            let i = head % BUFS;
            let len = (len as usize).min(BUF as usize);
            if len > HEADER {
                // SAFETY: buffer `i` is mapped and the card is done with it.
                let b = unsafe {
                    core::slice::from_raw_parts((self.rx_va + u64::from(i) * BUF) as *const u8, len)
                };
                each(&b[HEADER..]);
            }
            self.rx.offer(i);
            any = true;
        }
        if any {
            self.rx.kick();
        }
    }

    /// Take back the send buffers the card is done with.
    pub fn reclaim(&mut self) {
        while let Some((head, _)) = self.tx.take_used() {
            self.free_tx[usize::from(head % BUFS)] = true;
        }
    }

    /// Send one frame; false when every send buffer is busy (the frame is
    /// dropped; TCP sends it again).
    pub fn send(&mut self, frame: &[u8]) -> bool {
        self.reclaim();
        let Some(i) = self.free_tx.iter().position(|&f| f) else {
            return false;
        };
        let n = frame.len().min(MAX_FRAME);
        let va = self.tx_va + i as u64 * BUF;
        // SAFETY: buffer `i` is mapped and free (the card gave it back).
        let b = unsafe { core::slice::from_raw_parts_mut(va as *mut u8, HEADER + n) };
        b[..HEADER].fill(0);
        b[HEADER..].copy_from_slice(&frame[..n]);
        self.free_tx[i] = false;
        let pages = u64::from(BUFS) * BUF / 4096;
        let iova = d::IOVA_DATA + pages * 4096 + i as u64 * BUF;
        self.tx.desc(i as u16, iova, (HEADER + n) as u32, 0, 0);
        self.tx.offer(i as u16);
        self.tx.kick();
        true
    }
}
