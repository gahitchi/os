// SPDX-License-Identifier: GPL-3.0-only
//! Milestone 8b, step 5: Claude Code inside Alaya. Its checks start with
//! what such a big program needs from the Linux world.

use core::sync::atomic::Ordering::SeqCst;

use alaya_programs::desktop::{self as dk, role};
use alaya_programs::files as fs;
use alaya_programs::linux as lx;
use alaya_sys::{Caps, Msg, say};

use crate::m6b::{Session, ask};
use crate::m8d::{log_ends, log_has};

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
touching unmapped memory: stopped (segmentation fault)\n\
cage: 20 tries of 32 GiB, given back each time; a free address named is given: yes\n\
cage: a piece on a 32 GiB boundary, opened and written: yes\n\
cage: asking for a taken place without replacing: EEXIST\n\
lowest pages: madvise ENOMEM, msync ENOMEM, mincore ENOMEM\n\
touched pages: 0 1 0 (ok)\n";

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

pub(crate) fn run(x: &mut Session<'_>, pass: &mut dyn FnMut(&str)) {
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

    // ---- 148. Claude Code's rules screen (step 5f). (Claude Code itself,
    // on GitHub's test machine only, is 151.)
    rules_screen(x, pass);

    // ---- 149. A place not on its list waits for the person (step 5g).
    held_connection(x, pass);

    // ---- 150. A private file is handed over one at a time (step 5i).
    private_handed(x, pass);
}

/// Check 151 (148 before step 5f, 149 before step 5g, 150 before step
/// 5i; decision 189), on GitHub's test machine
/// only (boot flag `claude-code`): the Linux world downloads Claude Code
/// from Anthropic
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

/// What Claude Code prints at the end of its scripted session when the
/// test internet's stand-in for Anthropic's service saw every step
/// work (keep in sync with `xtask/src/model.rs`).
const SESSION_SAYS: &str =
    "Alaya session: ran a command, read, edited and committed; every step checked.\n";

/// Check 152 (151 before step 5i; milestone 8b, step 5h; decision 192),
/// on GitHub's test machine only, after 151: a real working session. Claude Code gets one
/// task and does it with its own tools in Linux home: a shell command
/// that makes a folder, a file and a git history, reading the file,
/// editing it, and keeping the change in git. Its answers come from the
/// test internet's stand-in for Anthropic's service, which checks what
/// each tool gave back before it takes the next step.
pub(crate) fn claude_session(pass: &mut dyn FnMut(&str)) {
    let ran = alaya_sys::ipc_call(
        crate::m8f::world_ep(),
        &Msg::new(lx::RUN_INSTALLED, &[lx::CLAUDE_CODE, lx::SESSION]),
        Caps::default(),
    )
    .expect("the Linux world");
    assert!(
        ran.label() == lx::DONE,
        "the Linux world answered {}",
        ran.label()
    );
    say!(
        "claude session: ended with {} after printing {} bytes, {} requests ({} unknown)",
        ran.words[0],
        ran.words[1],
        ran.words[3],
        ran.words[4]
    );
    assert!(
        ran.words[0] == 0
            && ran.words[1] == SESSION_SAYS.len() as u64
            && ran.words[2] == fnv(SESSION_SAYS.as_bytes()),
        "Claude Code's session ended with {} after printing {} bytes (see its lines above)",
        ran.words[0],
        ran.words[1]
    );
    pass(
        "Claude Code works a whole task inside Alaya: runs a command, reads, edits and commits with git, every step checked",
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

/// Check 148 (milestone 8b, step 5f; decision 190): a program Alaya
/// downloads starts only after the person approved its rules on Alaya's
/// own screen. On a side copy its work reaches Linux home only if the
/// person keeps it; directly, it is there at once; "no" starts nothing.
/// The test publisher's program stands in for Claude Code (same command
/// name, same way in), so this runs on every machine with the test
/// internet.
fn rules_screen(x: &mut Session<'_>, pass: &mut dyn FnMut(&str)) {
    if !crate::m8n::TEST_INTERNET.load(SeqCst) {
        pass("Claude Code's rules screen (skipped: no test internet here)");
        return;
    }
    let slow = 30_000;
    let ep = x.ep;
    let person = x.session()[2];
    let term = x.files_as(person, fs::app_id(role::TERMINAL));
    let w = x.wait_window(role::TERMINAL);
    ask(ep, dk::RAISE, &[w]);
    let screen = || (ask(ep, dk::STATE, &[])[5] >> 48) & 0xf;
    let me = x.files();
    let written = || {
        let docs = me.root(fs::DOCS);
        let f = me
            .lookup(docs, "Linux home")
            .and_then(|h| me.lookup(h, "from-the-side.txt"));
        let mut b = [0u8; 64];
        let n = f.and_then(|f| me.read_at(f, 0, &mut b)).unwrap_or(0);
        &b[..n] == b"written by the test program\n"
    };
    assert!(!written(), "Linux home had the test file before the check");
    // The rules come first, on Alaya's screen; nothing runs yet.
    assert!(
        x.keys("claude write{enter}", || screen() == 6, slow),
        "the rules did not show"
    );
    assert!(
        log_ends(&term, "[exit 0]\n"),
        "something ran before the rules were approved"
    );
    // A side copy (the first choice): it runs, and Alaya's checks show
    // (the terminal writes its record a moment after the program ended).
    assert!(
        x.keys(
            "{enter}",
            || screen() == 3 && log_has(&term, "home: wrote a file\ngoodbye\n[exit 0]\n"),
            slow
        ),
        "the program did not run on the side copy, or its result did not show"
    );
    assert!(
        !written(),
        "the side copy's work reached Linux home before it was kept"
    );
    // Thrown away: Linux home stays as it was.
    assert!(
        x.keys("t", || screen() == 0, slow),
        "throwing the work away did not close the result"
    );
    assert!(!written(), "work thrown away reached Linux home");
    // Again, and kept this time.
    assert!(
        x.keys("claude write{enter}", || screen() == 6, slow),
        "the rules did not show a second time"
    );
    assert!(
        x.keys("{enter}", || screen() == 3, slow) && x.keys("{enter}", || screen() == 0, slow),
        "the second side copy's work was not kept"
    );
    assert!(written(), "kept work is not in Linux home");
    // "No" starts nothing.
    assert!(
        x.keys("claude{enter}", || screen() == 6, slow)
            && x.keys(
                "{escape}",
                || log_ends(&term, "You said no: it did not start.\n[exit 126]\n"),
                slow
            ),
        "saying no did not stop it"
    );
    // Directly: no side copy, no result to settle.
    assert!(
        x.keys("claude write{enter}", || screen() == 6, slow)
            && x.keys(
                "{down}{enter}",
                || log_ends(&term, "home: wrote a file\ngoodbye\n[exit 0]\n"),
                slow
            ),
        "the program did not run directly"
    );
    assert!(screen() == 0, "a direct run left a result to settle");
    pass(
        "a program Alaya downloads (as Claude Code) starts only after you approve its rules on Alaya's own screen: on a side copy its work reaches Linux home only when you keep it, thrown away it never does, directly it is there at once, and \"no\" starts nothing",
    );
}

/// Check 149 (milestone 8b, step 5g; decisions 173 and 191): a program
/// whose rules the person approved reaches only the places its maker
/// names. Anywhere else, its connection waits while Alaya asks the
/// person: yes lets it through for that run, no answers "not permitted",
/// and the next run asks again. The test publisher's program names no
/// places, so its connection to the test internet is held.
fn held_connection(x: &mut Session<'_>, pass: &mut dyn FnMut(&str)) {
    if !crate::m8n::TEST_INTERNET.load(SeqCst) {
        pass("a held connection (skipped: no test internet here)");
        return;
    }
    let slow = 30_000;
    let ep = x.ep;
    let person = x.session()[2];
    let term = x.files_as(person, fs::app_id(role::TERMINAL));
    let w = x.wait_window(role::TERMINAL);
    ask(ep, dk::RAISE, &[w]);
    let screen = || (ask(ep, dk::STATE, &[])[5] >> 48) & 0xf;
    // Approved (directly), it tries a place not on its list: held.
    assert!(
        x.keys("claude connect{enter}", || screen() == 6, slow)
            && x.keys("{down}{enter}", || screen() == 7, slow),
        "a connection to a place not on its list was not held and asked about"
    );
    assert!(
        !log_has(&term, "network: connected"),
        "the held connection went through before you answered"
    );
    // Allowed: it goes through.
    assert!(
        x.keys(
            "{enter}",
            || log_ends(
                &term,
                "network: connected, it answered\ngoodbye\n[exit 0]\n"
            ),
            slow
        ),
        "an allowed connection did not go through"
    );
    assert!(screen() == 0, "the question stayed on the screen");
    // The next run asks again; no is "not permitted".
    assert!(
        x.keys("claude connect{enter}", || screen() == 6, slow)
            && x.keys("{down}{enter}", || screen() == 7, slow),
        "the next run was not asked again"
    );
    assert!(
        x.keys(
            "{escape}",
            || log_ends(&term, "network: not permitted\ngoodbye\n[exit 0]\n"),
            slow
        ),
        "a connection you said no to was not refused"
    );
    pass(
        "a program whose rules you approved reaches only the places its maker names: anywhere else its connection waits while Alaya asks you, yes lets it through for that run, no is \"not permitted\", and the next run asks again",
    );
}

/// Check 150 (milestone 8b, step 5i; decision 64): on a side copy, the
/// person's private files in Linux home are invisible to a program Alaya
/// downloads. When it asks for one by name, it waits while Alaya asks the
/// person: "hand over" lets it read that one file (and the history says
/// it was given to it, so it may have been sent online); "keep back"
/// answers "no such file". The test publisher's program stands in for
/// Claude Code.
fn private_handed(x: &mut Session<'_>, pass: &mut dyn FnMut(&str)) {
    if !crate::m8n::TEST_INTERNET.load(SeqCst) {
        pass("a private file handed over (skipped: no test internet here)");
        return;
    }
    let slow = 30_000;
    let ep = x.ep;
    let person = x.session()[2];
    let term = x.files_as(person, fs::app_id(role::TERMINAL));
    let w = x.wait_window(role::TERMINAL);
    ask(ep, dk::RAISE, &[w]);
    let screen = || (ask(ep, dk::STATE, &[])[5] >> 48) & 0xf;
    let me = x.files();
    // The person's private file in Linux home.
    let docs = me.root(fs::DOCS);
    let home = me.lookup(docs, "Linux home").expect("Linux home");
    let name = b"passport.txt";
    me.buf()[..name.len()].copy_from_slice(name);
    let r = me.call(fs::CREATE, &[home, 0, name.len() as u64]);
    assert!(r[0] == fs::st::OK, "could not make passport.txt");
    let passport = r[1];
    me.buf()[..8].copy_from_slice(b"AB123456");
    assert!(me.call(fs::WRITE, &[passport, 0, 8])[0] == fs::st::OK);
    assert!(me.call(fs::PRIVATE, &[passport, 1])[0] == fs::st::OK);
    me.call(fs::SAVE, &[]);
    // On a side copy it asks for it: held, and the person is asked.
    assert!(
        x.keys("claude private{enter}", || screen() == 6, slow)
            && x.keys("{enter}", || screen() == 7, slow),
        "asking for a private file by name did not wait for the person"
    );
    assert!(
        // "private: not listed" comes before the program asks, and may
        // be in the log already; what it got may not.
        !log_has(&term, "private: handed")
            && !log_has(&term, "private: kept")
            && !log_has(&term, "private: failed"),
        "the program went on before you answered"
    );
    // Handed over: it reads it.
    assert!(
        x.keys(
            "{enter}",
            || screen() == 3
                && log_has(
                    &term,
                    "private: not listed\nprivate: handed over: AB123456\ngoodbye\n[exit 0]\n"
                ),
            slow
        ),
        "the private file handed over could not be read"
    );
    assert!(
        x.keys("t", || screen() == 0, slow),
        "throwing the work away did nothing"
    );
    // In the history: given to the Linux world, so it may have been sent
    // online. (Newest first: (moment, time) pairs; the newest moment, and
    // whether one after `since` says so.)
    let handed_after = |since: u64| -> (u64, bool) {
        let h = me.call(fs::HISTORY, &[]);
        assert!(h[0] == fs::st::OK && h[1] > 0);
        let mut moments = [0u64; 8];
        let n = (h[1] as usize).min(8);
        for (i, m) in moments.iter_mut().take(n).enumerate() {
            *m = u64::from_le_bytes(me.buf()[16 * i..16 * i + 8].try_into().unwrap());
        }
        let handed = moments[..n].iter().filter(|&&cn| cn > since).any(|&cn| {
            let r = me.call(fs::CHANGES, &[cn]);
            let b = me.buf();
            r[0] == fs::st::OK
                && (0..r[1] as usize).any(|i| {
                    let w = |k: usize| {
                        u64::from_le_bytes(
                            b[24 * i + 8 * k..24 * i + 8 * k + 8].try_into().unwrap(),
                        )
                    };
                    w(0) == fs::app_id(role::LINUX)
                        && w(1) == passport
                        && w(2) & fs::what::HANDED != 0
                })
        });
        (moments[0], handed)
    };
    let (newest, handed) = handed_after(0);
    assert!(
        handed,
        "the history does not say the private file was handed over"
    );
    // The next run asks again; kept back, it is "no such file".
    assert!(
        x.keys("claude private{enter}", || screen() == 6, slow)
            && x.keys("{enter}", || screen() == 7, slow),
        "the next run did not ask again"
    );
    assert!(
        x.keys(
            "{escape}",
            || screen() == 3
                && log_has(
                    &term,
                    "private: not listed\nprivate: kept back\ngoodbye\n[exit 0]\n"
                ),
            slow
        ),
        "a private file kept back was not hidden"
    );
    assert!(
        x.keys("t", || screen() == 0, slow),
        "throwing the work away did nothing"
    );
    // Directly in Linux home (step 5l): hidden all the same, by the Linux
    // world itself; asked for by name, Alaya asks you. (Outside a side
    // copy the Linux world sees only files it made or was given: here
    // the file is given to it, as by Alaya's Open window.)
    let linux = fs::app_id(role::LINUX);
    assert!(
        me.call(fs::GRANT, &[linux, passport, 1, 0, 0])[0] == fs::st::OK,
        "could not give passport.txt to the Linux world"
    );
    assert!(
        x.keys("claude private kept{enter}", || screen() == 6, slow)
            && x.keys("{down}{enter}", || screen() == 7, slow),
        "working directly, asking for a private file did not wait for the person"
    );
    assert!(
        x.keys(
            "{escape}",
            || log_ends(
                &term,
                "private: run kept\nprivate: not listed\nprivate: kept back\ngoodbye\n[exit 0]\n"
            ),
            slow
        ),
        "working directly, a private file kept back was not hidden"
    );
    assert!(screen() == 0, "a direct run left a result to settle");
    assert!(
        x.keys("claude private handed{enter}", || screen() == 6, slow)
            && x.keys("{down}{enter}", || screen() == 7, slow)
            && x.keys(
                "{enter}",
                || log_ends(
                    &term,
                    "private: run handed\nprivate: not listed\nprivate: handed over: AB123456\ngoodbye\n[exit 0]\n"
                ),
                slow
            ),
        "working directly, the private file handed over could not be read"
    );
    assert!(
        handed_after(newest).1,
        "working directly, the history does not say the private file was handed over"
    );
    me.call(fs::REVOKE, &[linux, passport]);
    me.call(fs::PRIVATE, &[passport, 0]);
    pass(
        "your private files are invisible to a program Alaya downloads, on a side copy and when it works directly: when it asks for one, it waits while Alaya asks you; handed over, it reads that one file and your history says so; kept back, it is \"no such file\"",
    );
}
