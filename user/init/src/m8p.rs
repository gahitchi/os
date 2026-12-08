// SPDX-License-Identifier: GPL-3.0-only
//! Milestone 8b, step 5: Claude Code inside Alaya. Its checks start with
//! what such a big program needs from the Linux world.

use core::sync::atomic::Ordering::SeqCst;

use alaya_programs::linux as lx;
use alaya_sys::{Caps, Msg, say};

/// What the Linux test program `mem` prints (`user/linux/tests/mem.c`),
/// on Linux and in Alaya alike.
const MEM_SAYS: &str = "reserved 8 GiB\n\
three parts opened and written: 96\n\
touching the rest: stopped (segmentation fault)\n\
23 bytes: read into fresh memory\n\
untouched pages read as zeros: yes\n\
after giving it back: zeros\n\
400 pages 2 MiB apart: all kept\n\
closing a part again: stopped (segmentation fault)\n\
touching unmapped memory: stopped (segmentation fault)\n";

/// What the Linux test program `events` prints (`user/linux/tests/events.c`).
const EVENTS_SAYS: &str = "eventfd adds up: 7\n\
semaphore: 1 1, then would wait\n\
poll on an empty eventfd: 0\n\
timer fired: yes\n\
after 100 ms, several more: yes\n\
its interval was 20 ms\n\
adding twice: refused\n\
nothing yet: 0 ready\n\
the pipe: 1 ready 2\n\
the pipe and the eventfd: 2 ready 1 2\n\
after reading both, 50 ms: 0 ready\n\
another thread wakes us: 1 ready 1\n\
the timer: 1 ready 3\n\
one shot: 1 ready 4\n\
one shot again: 0 ready\n\
removing twice: refused\n\
thread name: event-loop\n\
sysinfo: memory known\n\
close_range: closed\n";

/// What the Linux test program `bigfile` prints (`user/linux/tests/bigfile.c`).
const BIGFILE_SAYS: &str = "wrote 12 MiB, its size: 12 MiB\n\
read back: same, 12 MiB\n\
read at five places: same\n\
mapped: same\n\
cut and grown: kept, then zeros: yes, size 11534339\n\
a program started from a copy in the folder: yes\n\
it ended with 0\n\
removed: yes\n";

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3)
    })
}

pub(crate) fn run(pass: &mut dyn FnMut(&str)) {
    // ---- 144. Memory as big programs use it (step 5a).
    let w = crate::m8f::run_linux_words(lx::MEM);
    assert!(
        w[0] == 0 && w[1] == MEM_SAYS.len() as u64 && w[2] == fnv(MEM_SAYS.as_bytes()),
        "the Linux program mem ended with {} after printing {} bytes (see its lines above)",
        w[0],
        w[1]
    );
    pass(
        "a Linux program reserves 8 GiB and opens parts of it, gets pages only when it touches them (even through a read), and finds untouchable and unmapped memory really untouchable",
    );

    // ---- 145. Event tools (step 5b).
    let w = crate::m8f::run_linux_words(lx::EVENTS);
    assert!(
        w[0] == 0 && w[1] == EVENTS_SAYS.len() as u64 && w[2] == fnv(EVENTS_SAYS.as_bytes()),
        "the Linux program events ended with {} after printing {} bytes (see its lines above)",
        w[0],
        w[1]
    );
    pass(
        "a Linux program's event loop: eventfd, timerfd and epoll wait together, another thread wakes it, a one-shot watch reports once, a thread has a name",
    );

    // ---- 146. Very big files in Linux home (step 5c).
    let w = crate::m8f::run_linux_words(lx::BIGFILE);
    assert!(
        w[0] == 0 && w[1] == BIGFILE_SAYS.len() as u64 && w[2] == fnv(BIGFILE_SAYS.as_bytes()),
        "the Linux program bigfile ended with {} after printing {} bytes (see its lines above)",
        w[0],
        w[1]
    );
    pass(
        "a Linux program writes a 12 MiB file in Linux home and reads it back whole, at places and through a mapping, cuts and grows it, and starts a program from a copy there: the world holds only small pieces at once",
    );

    // ---- 147. Alaya's own secure downloader (step 5d).
    downloads(pass);
}

/// Check 148 (decision 189), on GitHub's test machine only (boot flag
/// `claude-code`): the Linux world downloads Claude Code from Anthropic
/// over the real internet, the way the person chose (decision 185), and
/// starts it: `claude --version`.
pub(crate) fn claude_code(pass: &mut dyn FnMut(&str)) {
    let w = install(lx::CLAUDE_CODE);
    assert!(
        w[0] == 0,
        "Claude Code was not downloaded ({}) after {} bytes",
        w[0],
        w[1]
    );
    say!("claude code: {} bytes in {} s", w[1], w[3]);
    let ran = alaya_sys::ipc_call(
        crate::m8f::world_ep(),
        &Msg::new(lx::RUN_INSTALLED, &[lx::CLAUDE_CODE]),
        Caps::default(),
    )
    .expect("the Linux world");
    assert!(
        ran.label() == lx::DONE,
        "the Linux world answered {}",
        ran.label()
    );
    say!(
        "claude code: ended with {} after printing {} bytes, {} requests ({} unknown)",
        ran.words[0],
        ran.words[1],
        ran.words[3],
        ran.words[4]
    );
    assert!(
        ran.words[0] == 0 && ran.words[1] > 0,
        "Claude Code ended with {} (see its lines above)",
        ran.words[0]
    );
    pass(
        "Claude Code, downloaded from Anthropic by Alaya and checked, starts in the Linux world and tells its version",
    );
}

/// Ask the Linux world for a download: its [`lx::DONE`] words.
fn install(which: u64) -> [u64; 6] {
    let m = alaya_sys::ipc_call(
        crate::m8f::world_ep(),
        &Msg::new(lx::INSTALL, &[which]),
        Caps::default(),
    )
    .expect("the Linux world");
    assert!(
        m.label() == lx::DONE,
        "the Linux world answered {}",
        m.label()
    );
    m.words
}

/// Check 147 (decision 188): the Linux world downloads a program over
/// Alaya's own HTTPS from the test internet's publisher, laid out like
/// Claude Code's, checks its fingerprint, keeps it in Linux home and runs
/// it; a release whose fingerprint does not match is refused and not
/// kept.
fn downloads(pass: &mut dyn FnMut(&str)) {
    if !crate::m8n::TEST_INTERNET.load(SeqCst) {
        say!("downloads: no test internet on this machine; skipped");
        pass("downloads over Alaya's own HTTPS (skipped: no test internet here)");
        return;
    }
    let w = install(lx::TEST_DOWNLOAD);
    assert!(
        w[0] == 0 && w[1] > 0,
        "the test download failed ({}) after {} bytes",
        w[0],
        w[1]
    );
    say!(
        "downloads: {} bytes in {} s, fingerprint {:016x}...",
        w[1],
        w[3],
        u64::from_be_bytes(w[2].to_le_bytes())
    );
    // What it prints is what the same program prints from /bin.
    let ran = alaya_sys::ipc_call(
        crate::m8f::world_ep(),
        &Msg::new(lx::RUN_INSTALLED, &[lx::TEST_DOWNLOAD]),
        Caps::default(),
    )
    .expect("the Linux world");
    assert!(
        ran.label() == lx::DONE,
        "the Linux world answered {}",
        ran.label()
    );
    let hello = crate::m8f::run_linux_words(lx::HELLO);
    assert!(
        ran.words[0] == 0 && ran.words[1] == hello[1] && ran.words[2] == hello[2],
        "the downloaded program ended with {} after printing {} bytes (hello: {})",
        ran.words[0],
        ran.words[1],
        hello[1]
    );
    let bad = install(lx::TEST_BROKEN);
    assert!(
        bad[0] == 8,
        "a release with a wrong fingerprint was not refused as such ({})",
        bad[0]
    );
    pass(
        "the Linux world downloads a program over Alaya's own HTTPS (TLS 1.3, certificate checked, through a redirect), checks its fingerprint, keeps it in Linux home and runs it; a release with a wrong fingerprint is refused",
    );
}
