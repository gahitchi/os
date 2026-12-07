// SPDX-License-Identifier: GPL-3.0-only
//! The Linux calls the world knows, by meaning: the numbers differ
//! between processors, and so do a few argument orders and register
//! places.

/// A Linux call, by meaning.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(target_arch = "aarch64", allow(dead_code))] // some are PC only
pub enum Sys {
    Read,
    Pread,
    Write,
    Readv,
    Writev,
    Open,
    Openat,
    Close,
    Lseek,
    Fstat,
    Stat,
    Lstat,
    Newfstatat,
    Getdents64,
    Getresuid,
    Getgroups,
    Getrlimit,
    Setrlimit,
    Prlimit,
    Umask,
    Mkdir,
    Mkdirat,
    Unlink,
    Rmdir,
    Unlinkat,
    Rename,
    Renameat,
    Ftruncate,
    Truncate,
    Fsync,
    Pwrite,
    /// Mode, owner and time changes: accepted, nothing kept.
    Chmod,
    Fchmod,
    Fchmodat,
    Utimensat,
    Link,
    Access,
    Faccessat,
    Pipe,
    Pipe2,
    Dup,
    Dup2,
    Dup3,
    Fcntl,
    Readlink,
    Readlinkat,
    Getcwd,
    Chdir,
    Mmap,
    Munmap,
    Mprotect,
    Madvise,
    Brk,
    Ioctl,
    Getpid,
    Getppid,
    Gettid,
    Getuid,
    Getpgid,
    Getpgrp,
    Getsid,
    Setpgid,
    Setsid,
    Poll,
    Ppoll,
    Select,
    Pselect6,
    Uname,
    ArchPrctl,
    SetTidAddress,
    SetRobustList,
    ClockGettime,
    Nanosleep,
    ClockNanosleep,
    SchedYield,
    Getrandom,
    Membarrier,
    SigAction,
    SigProcMask,
    SigReturn,
    SigAltStack,
    Kill,
    Tkill,
    Tgkill,
    Futex,
    Clone,
    Fork,
    Vfork,
    Execve,
    Wait4,
    Exit,
    ExitGroup,
    /// Sockets (milestone 8b, step 4b).
    Socket,
    Connect,
    Accept,
    Sendto,
    Recvfrom,
    Sendmsg,
    Recvmsg,
    Shutdown,
    Bind,
    Listen,
    Getsockname,
    Getpeername,
    Socketpair,
    Setsockopt,
    Getsockopt,
    Unknown(u64),
}

#[cfg(target_arch = "x86_64")]
pub fn sys_of(nr: u64) -> Sys {
    match nr {
        41 => Sys::Socket,
        42 => Sys::Connect,
        43 | 288 => Sys::Accept,
        44 => Sys::Sendto,
        45 => Sys::Recvfrom,
        46 => Sys::Sendmsg,
        47 => Sys::Recvmsg,
        48 => Sys::Shutdown,
        49 => Sys::Bind,
        50 => Sys::Listen,
        51 => Sys::Getsockname,
        52 => Sys::Getpeername,
        53 => Sys::Socketpair,
        54 => Sys::Setsockopt,
        55 => Sys::Getsockopt,
        0 => Sys::Read,
        1 => Sys::Write,
        2 => Sys::Open,
        3 => Sys::Close,
        4 => Sys::Stat,
        5 => Sys::Fstat,
        6 => Sys::Lstat,
        217 => Sys::Getdents64,
        118 | 120 => Sys::Getresuid,
        115 => Sys::Getgroups,
        97 => Sys::Getrlimit,
        160 => Sys::Setrlimit,
        302 => Sys::Prlimit,
        95 => Sys::Umask,
        83 => Sys::Mkdir,
        258 => Sys::Mkdirat,
        87 => Sys::Unlink,
        84 => Sys::Rmdir,
        263 => Sys::Unlinkat,
        82 => Sys::Rename,
        264 | 316 => Sys::Renameat,
        77 => Sys::Ftruncate,
        76 => Sys::Truncate,
        74 | 75 => Sys::Fsync,
        18 => Sys::Pwrite,
        90 | 92 => Sys::Chmod,
        91 | 93 => Sys::Fchmod,
        268 | 260 => Sys::Fchmodat,
        280 => Sys::Utimensat,
        86 | 88 | 265 | 266 => Sys::Link,
        7 => Sys::Poll,
        8 => Sys::Lseek,
        9 => Sys::Mmap,
        10 => Sys::Mprotect,
        11 => Sys::Munmap,
        12 => Sys::Brk,
        13 => Sys::SigAction,
        14 => Sys::SigProcMask,
        15 => Sys::SigReturn,
        16 => Sys::Ioctl,
        17 => Sys::Pread,
        19 => Sys::Readv,
        20 => Sys::Writev,
        21 => Sys::Access,
        22 => Sys::Pipe,
        23 => Sys::Select,
        24 => Sys::SchedYield,
        28 => Sys::Madvise,
        32 => Sys::Dup,
        33 => Sys::Dup2,
        35 => Sys::Nanosleep,
        39 => Sys::Getpid,
        56 => Sys::Clone,
        57 => Sys::Fork,
        58 => Sys::Vfork,
        59 => Sys::Execve,
        60 => Sys::Exit,
        61 => Sys::Wait4,
        62 => Sys::Kill,
        63 => Sys::Uname,
        72 => Sys::Fcntl,
        79 => Sys::Getcwd,
        80 => Sys::Chdir,
        89 => Sys::Readlink,
        102 | 104 | 107 | 108 => Sys::Getuid,
        109 => Sys::Setpgid,
        110 => Sys::Getppid,
        111 => Sys::Getpgrp,
        121 => Sys::Getpgid,
        124 => Sys::Getsid,
        112 => Sys::Setsid,
        131 => Sys::SigAltStack,
        158 => Sys::ArchPrctl,
        186 => Sys::Gettid,
        200 => Sys::Tkill,
        202 => Sys::Futex,
        218 => Sys::SetTidAddress,
        228 => Sys::ClockGettime,
        230 => Sys::ClockNanosleep,
        231 => Sys::ExitGroup,
        234 => Sys::Tgkill,
        257 => Sys::Openat,
        262 => Sys::Newfstatat,
        267 => Sys::Readlinkat,
        269 | 439 => Sys::Faccessat,
        270 => Sys::Pselect6,
        271 => Sys::Ppoll,
        273 => Sys::SetRobustList,
        292 => Sys::Dup3,
        293 => Sys::Pipe2,
        318 => Sys::Getrandom,
        324 => Sys::Membarrier,
        n => Sys::Unknown(n),
    }
}

#[cfg(target_arch = "aarch64")]
pub fn sys_of(nr: u64) -> Sys {
    match nr {
        198 => Sys::Socket,
        203 => Sys::Connect,
        202 | 242 => Sys::Accept,
        206 => Sys::Sendto,
        207 => Sys::Recvfrom,
        211 => Sys::Sendmsg,
        212 => Sys::Recvmsg,
        210 => Sys::Shutdown,
        200 => Sys::Bind,
        201 => Sys::Listen,
        204 => Sys::Getsockname,
        205 => Sys::Getpeername,
        199 => Sys::Socketpair,
        208 => Sys::Setsockopt,
        209 => Sys::Getsockopt,
        17 => Sys::Getcwd,
        23 => Sys::Dup,
        24 => Sys::Dup3,
        25 => Sys::Fcntl,
        29 => Sys::Ioctl,
        48 | 439 => Sys::Faccessat,
        49 => Sys::Chdir,
        56 => Sys::Openat,
        57 => Sys::Close,
        59 => Sys::Pipe2,
        62 => Sys::Lseek,
        63 => Sys::Read,
        64 => Sys::Write,
        65 => Sys::Readv,
        66 => Sys::Writev,
        67 => Sys::Pread,
        72 => Sys::Pselect6,
        73 => Sys::Ppoll,
        78 => Sys::Readlinkat,
        79 => Sys::Newfstatat,
        80 => Sys::Fstat,
        61 => Sys::Getdents64,
        148 | 150 => Sys::Getresuid,
        158 => Sys::Getgroups,
        163 => Sys::Getrlimit,
        164 => Sys::Setrlimit,
        261 => Sys::Prlimit,
        166 => Sys::Umask,
        34 => Sys::Mkdirat,
        35 => Sys::Unlinkat,
        38 | 276 => Sys::Renameat,
        46 => Sys::Ftruncate,
        45 => Sys::Truncate,
        82 | 83 => Sys::Fsync,
        68 => Sys::Pwrite,
        52 | 55 => Sys::Fchmod,
        53 | 54 => Sys::Fchmodat,
        88 => Sys::Utimensat,
        36 | 37 => Sys::Link,
        93 => Sys::Exit,
        94 => Sys::ExitGroup,
        96 => Sys::SetTidAddress,
        98 => Sys::Futex,
        99 => Sys::SetRobustList,
        101 => Sys::Nanosleep,
        113 => Sys::ClockGettime,
        115 => Sys::ClockNanosleep,
        124 => Sys::SchedYield,
        129 => Sys::Kill,
        130 => Sys::Tkill,
        131 => Sys::Tgkill,
        132 => Sys::SigAltStack,
        134 => Sys::SigAction,
        135 => Sys::SigProcMask,
        139 => Sys::SigReturn,
        154 => Sys::Setpgid,
        155 => Sys::Getpgid,
        156 => Sys::Getsid,
        157 => Sys::Setsid,
        160 => Sys::Uname,
        172 => Sys::Getpid,
        173 => Sys::Getppid,
        174..=177 => Sys::Getuid,
        178 => Sys::Gettid,
        214 => Sys::Brk,
        215 => Sys::Munmap,
        220 => Sys::Clone,
        221 => Sys::Execve,
        222 => Sys::Mmap,
        226 => Sys::Mprotect,
        233 => Sys::Madvise,
        260 => Sys::Wait4,
        278 => Sys::Getrandom,
        283 => Sys::Membarrier,
        n => Sys::Unknown(n),
    }
}

#[cfg(target_arch = "x86_64")]
pub const MACHINE: &str = "x86_64";
#[cfg(target_arch = "aarch64")]
pub const MACHINE: &str = "aarch64";

/// clone's arguments: (flags, stack, parent tid, child tid, tls). The PC
/// passes the thread pointer last, ARM before the child tid.
#[cfg(target_arch = "x86_64")]
pub fn clone_args(a: [u64; 6]) -> (u64, u64, u64, u64, u64) {
    (a[0], a[1], a[2], a[3], a[4])
}
#[cfg(target_arch = "aarch64")]
pub fn clone_args(a: [u64; 6]) -> (u64, u64, u64, u64, u64) {
    (a[0], a[1], a[2], a[4], a[3])
}

/// Register places for the kernel's register calls (decision 167).
#[cfg(target_arch = "x86_64")]
pub mod reg {
    /// The call's result.
    pub const RESULT: u64 = 0;
    pub const SP: u64 = 7;
    pub const PC: u64 = 16;
    /// The first of three handler arguments, set with one call: rdx, rsi,
    /// rdi, so they go in backwards.
    pub const ARGS: u64 = 3;
    pub const ARGS_BACKWARDS: bool = true;
}
#[cfg(target_arch = "aarch64")]
pub mod reg {
    pub const RESULT: u64 = 0;
    pub const SP: u64 = 31;
    pub const PC: u64 = 32;
    pub const ARGS: u64 = 0;
    pub const ARGS_BACKWARDS: bool = false;
    /// The link register: where a handler returns to.
    pub const LR: u64 = 30;
}

/// `struct stat` as each processor's Linux lays it out: (size, offsets
/// of mode, size, blksize).
#[cfg(target_arch = "x86_64")]
pub const STAT: (usize, usize, usize, usize) = (144, 24, 48, 56);
#[cfg(target_arch = "aarch64")]
pub const STAT: (usize, usize, usize, usize) = (128, 16, 48, 56);
/// Where `st_uid` goes (`st_gid` follows).
#[cfg(target_arch = "x86_64")]
pub const STAT_UID: usize = 28;
#[cfg(target_arch = "aarch64")]
pub const STAT_UID: usize = 24;
/// Where `st_nlink` goes, and whether it is 8 bytes (PC) or 4 (ARM).
#[cfg(target_arch = "x86_64")]
pub const STAT_NLINK: (usize, bool) = (16, true);
#[cfg(target_arch = "aarch64")]
pub const STAT_NLINK: (usize, bool) = (20, false);
