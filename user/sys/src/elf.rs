// SPDX-License-Identifier: GPL-3.0-only WITH AdditionRef-Alaya-system-library-exception
//! Reading ELF executables, to start programs: Alaya's own (static, at
//! fixed addresses) and, for the Linux world, movable ones (position
//! independent programs and shared libraries) and the name of the
//! program that loads a program's shared libraries.

/// A loadable segment.
#[derive(Clone, Copy, Debug)]
pub struct Segment {
    pub vaddr: u64,
    pub mem_size: u64,
    /// Where its bytes are in the file, and how many.
    pub offset: usize,
    pub file_size: usize,
    pub write: bool,
    pub execute: bool,
}

/// A checked 64-bit x86 executable.
pub struct Elf<'a> {
    /// The file, or its first part ([`Elf::parse_movable_head`]).
    pub bytes: &'a [u8],
    /// The whole file's length.
    pub len: usize,
    pub entry: u64,
    phoff: usize,
    phentsize: usize,
    phnum: usize,
    /// It can be placed anywhere (`ET_DYN`): every address in it is
    /// relative to where it is put.
    pub movable: bool,
}

/// Highest address a program may use.
const USER_END: u64 = 0x0000_7fff_ffff_f000;

impl<'a> Elf<'a> {
    /// A static program at fixed addresses.
    pub fn parse(bytes: &'a [u8]) -> Option<Elf<'a>> {
        Self::parse_with(bytes, false, bytes.len())
    }

    /// A program or shared library that may also be movable (for the
    /// Linux world, which places it).
    pub fn parse_movable(bytes: &'a [u8]) -> Option<Elf<'a>> {
        Self::parse_with(bytes, true, bytes.len())
    }

    /// Like [`Elf::parse_movable`], from the first part of a file of
    /// `len` bytes (a very big program is read a piece at a time): the
    /// headers must be in that part.
    pub fn parse_movable_head(head: &'a [u8], len: usize) -> Option<Elf<'a>> {
        Self::parse_with(head, true, len.max(head.len()))
    }

    fn parse_with(bytes: &'a [u8], movable_ok: bool, len: usize) -> Option<Elf<'a>> {
        if bytes.len() < 64 || bytes[..4] != *b"\x7fELF" || bytes[4] != 2 || bytes[5] != 1 {
            return None;
        }
        let e = Elf {
            bytes,
            len,
            entry: u64_at(bytes, 24)?,
            phoff: u64_at(bytes, 32)? as usize,
            phentsize: u16_at(bytes, 54)? as usize,
            phnum: u16_at(bytes, 56)? as usize,
            movable: movable_ok && u16_at(bytes, 16)? == 3,
        };
        if u16_at(bytes, 18)? != crate::arch::ELF_MACHINE || e.phentsize < 56 {
            return None;
        }
        // Every segment must be sane before anything is loaded.
        for i in 0..e.phnum {
            e.segment(i)?;
        }
        Some(e)
    }

    /// Segment `i`, or None if it is not loadable (or broken).
    fn segment(&self, i: usize) -> Option<Option<Segment>> {
        let ph = self.phoff.checked_add(i.checked_mul(self.phentsize)?)?;
        let b = self.bytes;
        if u32_at(b, ph)? != 1 {
            return Some(None);
        }
        let flags = u32_at(b, ph + 4)?;
        let s = Segment {
            offset: u64_at(b, ph + 8)? as usize,
            vaddr: u64_at(b, ph + 16)?,
            file_size: u64_at(b, ph + 32)? as usize,
            mem_size: u64_at(b, ph + 40)?,
            write: flags & 2 != 0,
            execute: flags & 1 != 0,
        };
        let end = s.vaddr.checked_add(s.mem_size)?;
        if (s.vaddr < 4096 && !self.movable)
            || end > USER_END
            || s.file_size as u64 > s.mem_size
            || s.offset.checked_add(s.file_size)? > self.len
        {
            return None;
        }
        Some(Some(s))
    }

    /// Where the program headers are in the file, their size and number
    /// (a Linux program is told where they are in its memory).
    pub fn headers(&self) -> (usize, usize, usize) {
        (self.phoff, self.phentsize, self.phnum)
    }

    /// The program that loads this one's shared libraries (`PT_INTERP`),
    /// such as `/lib/ld-musl-x86_64.so.1`, if it names one.
    pub fn interpreter(&self) -> Option<&'a str> {
        let b = self.bytes;
        for i in 0..self.phnum {
            let ph = self.phoff.checked_add(i.checked_mul(self.phentsize)?)?;
            if u32_at(b, ph)? != 3 {
                continue;
            }
            let at = u64_at(b, ph + 8)? as usize;
            let len = u64_at(b, ph + 32)? as usize;
            let name = b.get(at..at.checked_add(len)?)?;
            let name = name.strip_suffix(&[0]).unwrap_or(name);
            return core::str::from_utf8(name).ok();
        }
        None
    }

    pub fn segments(&self) -> impl Iterator<Item = Segment> + '_ {
        (0..self.phnum).filter_map(|i| self.segment(i).flatten())
    }
}

fn u16_at(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(o..o + 8)?.try_into().ok()?))
}
