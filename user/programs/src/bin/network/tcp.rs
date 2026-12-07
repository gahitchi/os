// SPDX-License-Identifier: GPL-3.0-only
//! TCP (RFC 9293), kept small: one connection per socket, data taken in
//! order only (the other side sends again what came early), go-back-N
//! when a segment is lost, a timer that doubles up to eight tries.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use alaya_programs::net as n;

/// How much a socket keeps each way.
pub const BUFFER: usize = 64 * 1024;
const FIRST_RTO_MS: u64 = 300;
const MAX_RTO_MS: u64 = 8_000;
const TRIES: u32 = 8;
const TIME_WAIT_MS: u64 = 2_000;

pub const FIN: u8 = 0x01;
pub const SYN: u8 = 0x02;
pub const RST: u8 = 0x04;
pub const PSH: u8 = 0x08;
pub const ACK: u8 = 0x10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum St {
    SynSent,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    LastAck,
    Closing,
    TimeWait,
    Closed,
}

/// One segment to send: flags, sequence number, the bytes, and options
/// (the largest segment we take, on SYN).
pub struct Out {
    pub flags: u8,
    pub seq: u32,
    pub ack: u32,
    pub window: u16,
    pub data: Vec<u8>,
    pub mss: Option<u16>,
}

/// One segment that arrived.
#[derive(Clone, Copy)]
pub struct In<'a> {
    pub flags: u8,
    pub seq: u32,
    pub ack: u32,
    pub win: u16,
    pub data: &'a [u8],
    pub mss: Option<u16>,
}

pub struct Tcp {
    pub st: St,
    iss: u32,
    snd_una: u32,
    snd_nxt: u32,
    snd_max: u32,
    snd_wnd: u32,
    rcv_nxt: u32,
    /// Bytes from `snd_una` on: sent but not acknowledged, then unsent.
    tx: VecDeque<u8>,
    pub rx: VecDeque<u8>,
    /// The person's side finished sending: a FIN goes after the data.
    fin_wanted: bool,
    fin_sent: bool,
    mss: u16,
    rto: u64,
    retry_at: u64,
    tries: u32,
    until: u64,
    /// The error that ended it.
    pub err: u64,
    /// Send an acknowledgement at the next output.
    ack_due: bool,
    pub bytes_in: u64,
    pub bytes_out: u64,
}

fn after(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

impl Tcp {
    pub fn connect(iss: u32, now: u64) -> Tcp {
        Tcp {
            st: St::SynSent,
            iss,
            snd_una: iss,
            snd_nxt: iss,
            snd_max: iss,
            snd_wnd: 1,
            rcv_nxt: 0,
            tx: VecDeque::new(),
            rx: VecDeque::new(),
            fin_wanted: false,
            fin_sent: false,
            mss: 536,
            rto: FIRST_RTO_MS,
            retry_at: now,
            tries: 0,
            until: 0,
            err: 0,
            ack_due: false,
            bytes_in: 0,
            bytes_out: 0,
        }
    }

    /// The socket state as the network's callers see it.
    pub fn state(&self) -> u64 {
        match self.st {
            St::SynSent => n::CONNECTING,
            St::Established => n::OPEN_STATE,
            St::FinWait1 | St::FinWait2 => n::SENT_ALL,
            St::CloseWait => n::PEER_DONE,
            _ => n::CLOSED,
        }
    }

    pub fn room(&self) -> usize {
        match self.st {
            St::SynSent | St::Established | St::CloseWait if !self.fin_wanted => {
                BUFFER - self.tx.len()
            }
            _ => 0,
        }
    }

    /// Take bytes to send; how many fit.
    pub fn write(&mut self, b: &[u8]) -> usize {
        let k = b.len().min(self.room());
        self.tx.extend(&b[..k]);
        k
    }

    pub fn read(&mut self, out: &mut [u8]) -> usize {
        let k = out.len().min(self.rx.len());
        for (o, b) in out.iter_mut().zip(self.rx.drain(..k)) {
            *o = b;
        }
        if k > 0 {
            // The window opened: say so.
            self.ack_due = true;
        }
        k
    }

    /// No more sending from this side.
    pub fn finish(&mut self) {
        if matches!(self.st, St::SynSent | St::Established | St::CloseWait) {
            self.fin_wanted = true;
        }
    }

    /// Ended for good (for the caller and the other side).
    pub fn is_done(&self) -> bool {
        self.st == St::Closed
    }

    fn window(&self) -> u16 {
        (BUFFER - self.rx.len()).min(65535) as u16
    }

    fn end(&mut self, err: u64) {
        self.st = St::Closed;
        if self.err == 0 {
            self.err = err;
        }
    }

    /// A segment arrived for this connection.
    pub fn input(&mut self, seg: &In, now: u64) {
        let In {
            flags,
            seq,
            ack,
            win,
            data,
            mss,
        } = *seg;
        if flags & RST != 0 {
            let refused = self.st == St::SynSent;
            if refused && (flags & ACK == 0 || ack != self.iss.wrapping_add(1)) {
                return;
            }
            self.end(if refused { n::REFUSED } else { n::RESET });
            return;
        }
        if self.st == St::SynSent {
            if flags & SYN != 0 && flags & ACK != 0 && ack == self.iss.wrapping_add(1) {
                self.rcv_nxt = seq.wrapping_add(1);
                self.snd_una = ack;
                self.snd_nxt = ack;
                self.snd_max = ack;
                self.snd_wnd = u32::from(win);
                if let Some(m) = mss {
                    self.mss = m.clamp(64, 1460);
                }
                self.st = St::Established;
                self.tries = 0;
                self.rto = FIRST_RTO_MS;
                self.ack_due = true;
            }
            return;
        }
        if self.st == St::Closed {
            return;
        }
        if flags & ACK != 0 && after(ack, self.snd_una) && !after(ack, self.snd_max) {
            let mut acked = ack.wrapping_sub(self.snd_una) as usize;
            let data_acked = acked.min(self.tx.len());
            self.tx.drain(..data_acked);
            acked -= data_acked;
            self.snd_una = ack;
            if after(self.snd_una, self.snd_nxt) {
                self.snd_nxt = self.snd_una;
            }
            self.tries = 0;
            self.rto = FIRST_RTO_MS;
            self.retry_at = now + self.rto;
            if acked > 0 && self.fin_sent {
                // Our FIN arrived.
                self.st = match self.st {
                    St::FinWait1 => St::FinWait2,
                    St::Closing => {
                        self.until = now + TIME_WAIT_MS;
                        St::TimeWait
                    }
                    St::LastAck => St::Closed,
                    s => s,
                };
            }
        }
        if flags & ACK != 0 {
            self.snd_wnd = u32::from(win);
        }
        // Data and FIN, in order only.
        let fin = flags & FIN != 0;
        if !data.is_empty() || fin {
            self.ack_due = true;
            if seq != self.rcv_nxt {
                return;
            }
            let room = BUFFER - self.rx.len();
            let k = data.len().min(room);
            if self.st != St::CloseWait && self.st != St::LastAck {
                self.rx.extend(&data[..k]);
                self.bytes_in += k as u64;
                self.rcv_nxt = self.rcv_nxt.wrapping_add(k as u32);
            }
            if fin && k == data.len() {
                self.rcv_nxt = self.rcv_nxt.wrapping_add(1);
                self.st = match self.st {
                    St::Established => St::CloseWait,
                    St::FinWait1 => St::Closing,
                    St::FinWait2 => {
                        self.until = now + TIME_WAIT_MS;
                        St::TimeWait
                    }
                    s => s,
                };
            }
        }
    }

    /// What to send now.
    pub fn output(&mut self, now: u64, out: &mut Vec<Out>) {
        match self.st {
            St::Closed => return,
            St::TimeWait => {
                if now >= self.until {
                    self.st = St::Closed;
                } else if self.ack_due {
                    self.ack_due = false;
                    out.push(self.seg(ACK, self.snd_nxt, Vec::new()));
                }
                return;
            }
            _ => {}
        }
        // Waiting for an acknowledgement, or for a closed window to open.
        let waiting = self.snd_max != self.snd_una
            || self.st == St::SynSent
            || self.snd_wnd == 0 && !self.tx.is_empty();
        let timed_out = waiting && now >= self.retry_at;
        if timed_out {
            if self.tries >= TRIES {
                self.end(n::TIMED_OUT);
                out.push(self.seg(RST | ACK, self.snd_nxt, Vec::new()));
                return;
            }
            self.tries += 1;
            self.rto = (self.rto * 2).min(MAX_RTO_MS);
            self.retry_at = now + self.rto;
            // Go back to the first byte not acknowledged.
            self.snd_nxt = self.snd_una;
            if self.fin_sent && !matches!(self.st, St::FinWait2 | St::TimeWait) {
                self.fin_sent = false;
            }
        }
        if self.st == St::SynSent {
            if timed_out || self.tries == 0 && self.snd_max == self.iss {
                let mut s = self.seg(SYN, self.iss, Vec::new());
                s.ack = 0;
                s.mss = Some(1460);
                out.push(s);
                self.snd_max = self.iss.wrapping_add(1);
                if self.tries == 0 {
                    self.tries = 1;
                    self.retry_at = now + self.rto;
                }
            }
            return;
        }
        // New data, within the other side's window (at least one byte on
        // a retry, to probe a closed window).
        let wnd = if timed_out {
            self.snd_wnd.max(1)
        } else {
            self.snd_wnd
        } as usize;
        loop {
            let sent = self.snd_nxt.wrapping_sub(self.snd_una) as usize;
            let unsent = self.tx.len().saturating_sub(sent);
            let room = wnd.saturating_sub(sent);
            let k = unsent.min(room).min(usize::from(self.mss));
            if k == 0 {
                break;
            }
            let data: Vec<u8> = self.tx.range(sent..sent + k).copied().collect();
            let seq = self.snd_nxt;
            let more = sent + k < self.tx.len();
            out.push(self.seg(if more { ACK } else { ACK | PSH }, seq, data));
            self.bytes_out += k as u64;
            self.snd_nxt = self.snd_nxt.wrapping_add(k as u32);
            if after(self.snd_nxt, self.snd_max) {
                self.snd_max = self.snd_nxt;
            }
            self.ack_due = false;
            if self.retry_at <= now {
                self.retry_at = now + self.rto;
            }
        }
        // The FIN, once everything else went out.
        let all_sent = self.snd_nxt.wrapping_sub(self.snd_una) as usize >= self.tx.len();
        if self.fin_wanted && !self.fin_sent && all_sent {
            self.fin_sent = true;
            out.push(self.seg(FIN | ACK, self.snd_nxt, Vec::new()));
            self.snd_nxt = self.snd_nxt.wrapping_add(1);
            if after(self.snd_nxt, self.snd_max) {
                self.snd_max = self.snd_nxt;
            }
            self.retry_at = now + self.rto;
            self.ack_due = false;
            self.st = match self.st {
                St::Established => St::FinWait1,
                St::CloseWait => St::LastAck,
                s => s,
            };
        }
        if self.ack_due {
            self.ack_due = false;
            out.push(self.seg(ACK, self.snd_nxt, Vec::new()));
        }
    }

    fn seg(&self, flags: u8, seq: u32, data: Vec<u8>) -> Out {
        Out {
            flags,
            seq,
            ack: self.rcv_nxt,
            window: self.window(),
            data,
            mss: None,
        }
    }

    /// Abort: tell the other side (the caller closed with data unread).
    pub fn abort(&mut self, out: &mut Vec<Out>) {
        if !matches!(self.st, St::Closed | St::SynSent | St::TimeWait) {
            out.push(self.seg(RST | ACK, self.snd_nxt, Vec::new()));
        }
        self.end(n::RESET);
    }
}
