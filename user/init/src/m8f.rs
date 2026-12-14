// SPDX-License-Identifier: GPL-3.0-only
//! Milestone 8b checks: Linux programs in the Linux world (step one,
//! decisions 163 to 166) and Linux processes, threads and signals (step
//! two, decisions 167 to 169).

use core::sync::atomic::{AtomicU64, Ordering::SeqCst};

use alaya_programs::desktop::{self as dk, role};
use alaya_programs::files as fs;
use alaya_programs::linux as lx;
use alaya_sys::abi::rights;
use alaya_sys::{Caps, Kind, Msg, say};

use crate::m3::Kit;
use crate::m6::sc;
use crate::m6b::{Session, ask};
use crate::m8d::{log_ends, log_has};

static WORLD_EP: AtomicU64 = AtomicU64::new(0);
static WORLD_SCS: [AtomicU64; lx::SCS as usize] = [const { AtomicU64::new(0) }; lx::SCS as usize];

/// The Linux world's endpoint and its programs' scheduling contexts, made
/// once. The first program keeps the endpoint (badge 0: Alaya asking).
pub(crate) fn world_handles(k: &mut Kit) -> (u64, [u64; lx::SCS as usize]) {
    if WORLD_EP.load(SeqCst) == 0 {
        let ep = k.make(Kind::Endpoint, 0);
        let mine = k.slot();
        alaya_sys::copy(k.at(mine), k.at(ep), rights::ALL).unwrap();
        WORLD_EP.store(mine, SeqCst);
        // Its programs share one core's worth of time at most each.
        for s in &WORLD_SCS {
            s.store(sc(k, 1000, 1000), SeqCst);
        }
        // The copy given to the world.
        WORLD_SCS_EP.store(ep, SeqCst);
    }
    let mut scs = [0; lx::SCS as usize];
    for (d, s) in scs.iter_mut().zip(&WORLD_SCS) {
        *d = s.load(SeqCst);
    }
    (WORLD_SCS_EP.load(SeqCst), scs)
}

static WORLD_SCS_EP: AtomicU64 = AtomicU64::new(0);
static TERMINAL_EP: AtomicU64 = AtomicU64::new(0);

/// The terminal app's way into the Linux world (milestone 8b, step 3b):
/// the world's endpoint with the terminal's badge, made once.
pub(crate) fn terminal_handle(k: &mut Kit) -> u64 {
    if TERMINAL_EP.load(SeqCst) == 0 {
        let (ep, _) = world_handles(k);
        let t = k.slot();
        alaya_sys::mint(k.at(t), k.at(ep), rights::ALL, lx::TERMINAL_BADGE).unwrap();
        TERMINAL_EP.store(t, SeqCst);
    }
    TERMINAL_EP.load(SeqCst)
}

/// Ask the Linux world to run test program `which`; wait for it to end.
/// Returns (exit code, bytes printed, requests, unknown requests).
fn run_linux(which: u64) -> (u64, u64, u64, u64) {
    let (code, printed, requests, unknown, _, _) = run_linux_all(which);
    (code, printed, requests, unknown)
}

/// Run Linux test program `which`: the world's whole answer (exit code,
/// bytes printed, their FNV-1a hash, requests, unknown requests, the
/// rest).
/// The Linux world's endpoint, for Alaya's own requests.
pub(crate) fn world_ep() -> u64 {
    WORLD_EP.load(SeqCst)
}

pub(crate) fn run_linux_words(which: u64) -> [u64; 6] {
    let m = alaya_sys::ipc_call(
        WORLD_EP.load(SeqCst),
        &Msg::new(lx::RUN, &[which]),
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

/// As [`run_linux`], also with the processes that ended with the first
/// one and how many sources its output came from.
fn run_linux_all(which: u64) -> (u64, u64, u64, u64, u64, u64) {
    let m = alaya_sys::ipc_call(
        WORLD_EP.load(SeqCst),
        &Msg::new(lx::RUN, &[which]),
        Caps::default(),
    )
    .expect("the Linux world");
    assert!(
        m.label() == lx::DONE,
        "the Linux world answered {}",
        m.label()
    );
    let w = m.words;
    (w[0], w[1], w[3], w[4], w[5] & 0xffff, w[5] >> 16)
}

pub(crate) fn run(x: &mut Session<'_>, pass: &mut dyn FnMut(&str)) {
    // The network first: the Linux world gets its channel when it starts.
    crate::m8n::start_network(x);
    x.start_app(role::LINUX);

    // ---- 127. A Linux program runs unchanged.
    let (code, printed, requests, unknown) = run_linux(lx::HELLO);
    say!("hello: exit {code}, {printed} bytes, {requests} requests, {unknown} unknown");
    assert!(code == 0, "hello ended with {code}");
    assert!(printed > 150, "hello printed only {printed} bytes");
    assert!(
        unknown == 0,
        "hello asked for {unknown} things the world does not know"
    );
    pass(
        "a Linux program runs unchanged in the Linux world: its memory, clock, thread pointer and output answered as Linux would",
    );

    // ---- 128. Only Linux answers reach a Linux program.
    let (code, _, requests, unknown) = run_linux(lx::SANDBOX);
    assert!(code == 3, "sandbox ended with {code}");
    // Three of its six unknown calls are numbers Linux could have; the
    // other three are beyond any Linux call and the kernel refuses them
    // without asking anyone.
    assert!(
        unknown == 3,
        "sandbox: {unknown} unknown requests reached the world"
    );
    assert!(requests >= 6, "sandbox: only {requests} requests");
    pass(
        "a Linux program reaches nothing of Alaya's: every call it makes is a Linux request, and unknown ones get Linux's own answer",
    );

    // ---- 129. A crash is told in plain words, and nothing else minds.
    let (code, printed, _, _) = run_linux(lx::CRASH);
    assert!(code == 128 + 11, "crash ended with {code}");
    assert!(printed > 0, "crash printed nothing before it crashed");
    let (code, _, _, _) = run_linux(lx::HELLO);
    assert!(code == 0, "the Linux world did not go on after a crash");
    pass(
        "a Linux program that crashes leaves a flight record in plain words, and the Linux world goes on",
    );

    // ---- 130. Processes: fork, wait, pipes, execve, /proc/self.
    let (code, printed, requests, unknown, left, sources) = run_linux_all(lx::PROCS);
    say!(
        "procs: exit {code}, {printed} bytes, {requests} requests, {unknown} unknown, {left} left running, {sources} sources"
    );
    assert!(code == 0, "procs ended with {code}");
    assert!(unknown == 0, "procs asked for {unknown} unknown things");
    assert!(printed > 300, "procs printed only {printed} bytes");
    pass(
        "a Linux program copies itself, waits for its children, starts another program in a child and reads its output through a pipe",
    );

    // ---- 131. What a program read travels with what it passes on, and
    // nothing it started outlives it.
    assert!(
        sources == 1,
        "procs' output came from {sources} sources, not the one file its child read"
    );
    assert!(
        left == 1,
        "{left} helpers outlived procs, not the one it left"
    );
    pass(
        "what a child read travels through a pipe to its parent, and a helper left behind ends with the program that started it",
    );

    // ---- 132. Threads.
    let (code, _, _, unknown) = run_linux(lx::THREADS);
    assert!(code == 0, "threads ended with {code}");
    assert!(unknown == 0, "threads asked for {unknown} unknown things");
    pass("a Linux program runs three threads in one memory that count together under a futex lock");

    // ---- 133. Signals.
    let (code, _, _, unknown) = run_linux(lx::SIGNALS);
    assert!(code == 0, "signals ended with {code}");
    assert!(unknown == 0, "signals asked for {unknown} unknown things");
    pass(
        "Linux signals: handlers that give every register back, blocked signals, a parent told of its child, signals that end programs and interrupt a wait",
    );

    // ---- 134. A program built on a real C library (musl).
    let (code, printed, requests, unknown) = run_linux(lx::LIBC);
    say!("libc: exit {code}, {printed} bytes, {requests} requests, {unknown} unknown");
    assert!(code == 0, "libc ended with {code}");
    assert!(unknown == 0, "libc asked for {unknown} unknown things");
    assert!(printed > 500, "libc printed only {printed} bytes");
    pass(
        "a Linux program built on a real C library (musl) runs: formatted printing, memory, sorting, files, threads, the clock and exit handlers",
    );

    // ---- 135. A program that shares its libraries.
    let (code, printed, requests, unknown, _, sources) = run_linux_all(lx::SHARED);
    say!("shared: exit {code}, {printed} bytes, {requests} requests, {unknown} unknown");
    assert!(code == 0, "shared ended with {code}");
    assert!(unknown == 0, "shared asked for {unknown} unknown things");
    assert!(printed > 400, "shared printed only {printed} bytes");
    // Libraries are the system's code, not data its output came from.
    assert!(sources == 0, "shared's output came from {sources} sources");
    pass(
        "a Linux program that shares its libraries starts: musl's loader places it anywhere, loads the C library and a second library from /lib, links them, runs their start code, and finds them again when asked",
    );

    // ---- 136. Terminals (milestone 8b, step 3a).
    let (code, printed, requests, unknown, left, _) = run_linux_all(lx::PTY);
    say!("pty: exit {code}, {printed} bytes, {requests} requests, {unknown} unknown");
    assert!(code == 0, "pty ended with {code}");
    assert!(unknown == 0, "pty asked for {unknown} unknown things");
    assert!(printed > 1500, "pty printed only {printed} bytes");
    assert!(left == 0, "{left} processes outlived pty");
    pass(
        "a Linux program drives a terminal pair: line editing, echo, Ctrl+D, Ctrl+C reaching only the program in front, raw mode, window size, waiting on typing, a closed window",
    );
    // ---- 137. The terminal runs Linux programs (milestone 8b, step 3b).
    let slow = 30_000;
    let person = x.session()[2];
    let term = x.files_as(person, fs::app_id(role::TERMINAL));
    x.start_app(role::TERMINAL);
    let w = x.wait_window(role::TERMINAL);
    ask(x.ep, dk::RAISE, &[w]);
    assert!(
        x.keys(
            "linux ask{enter}",
            || log_ends(&term, "What is your name? "),
            slow
        ),
        "the terminal did not show ask's question"
    );
    assert!(
        log_has(&term, "This is a terminal, ") && !log_has(&term, " 0 columns"),
        "ask did not find itself in a terminal with a size"
    );
    // Typing goes through the line editor: Backspace takes back a letter.
    assert!(
        x.keys(
            "Alayx{backspace}a{enter}",
            || log_has(&term, "Hello, Alaya.\n"),
            slow
        ),
        "ask did not greet Alaya"
    );
    // Ctrl+C reaches the program in front, and only it.
    assert!(
        x.keys("{ctrl+c}", || log_ends(&term, "[exit 130]\n"), slow),
        "Ctrl+C did not stop ask"
    );
    // The terminal is the terminal's again; a name that is no tool runs
    // the Linux program of that name.
    assert!(
        x.keys(
            "ask{enter}",
            || log_ends(&term, "What is your name? "),
            slow
        ),
        "ask did not start a second time"
    );
    assert!(
        x.keys(
            "Sam{enter}four{enter}",
            || log_ends(&term, "You wrote 4 letters. Goodbye.\n[exit 0]\n"),
            slow
        ),
        "ask did not finish its second run"
    );
    pass(
        "the terminal runs Linux programs in a terminal pair: they see its size, typing goes through the line editor, Ctrl+C stops only the program, and the terminal is its own again after",
    );

    // ---- 138. Real bash (milestone 8b, step 3c).
    assert!(
        x.keys("bash{enter}", || log_ends(&term, "$ "), slow),
        "bash did not show its prompt"
    );
    assert!(
        x.keys(
            "echo $((6*7)) $BASH_VERSION{enter}",
            || log_has(&term, "\n42 5.3"),
            slow
        ),
        "bash did not answer"
    );
    // It starts other Linux programs, with their input from elsewhere.
    assert!(
        x.keys(
            "ask < /dev/null; echo ask said $?{enter}",
            || log_has(&term, "ask said 0\n"),
            slow
        ),
        "bash did not run ask"
    );
    assert!(
        log_has(&term, "This is not a terminal.\n"),
        "ask's input did not come from /dev/null"
    );
    // It reads a folder (its * finds what /bin holds, in order).
    assert!(
        x.keys(
            "echo /bin/*{enter}",
            || log_has(
                &term,
                "/bin/[ /bin/arch /bin/ask /bin/b2sum /bin/base32 /bin/base64 /bin/basename /bin/basenc /bin/bash /bin/bigfile"
            ),
            slow
        ),
        "bash did not list /bin"
    );
    // git and ripgrep, built from their source too.
    assert!(
        x.keys(
            "git --version{enter}",
            || log_has(&term, "\ngit version 2.51.0\n"),
            slow
        ),
        "git did not run"
    );
    assert!(
        x.keys(
            "rg --version | rg -o 'ripgrep [0-9.]+'; rg --files /lib | rg greet{enter}",
            || log_has(&term, "\nripgrep 16.0.0\n/lib/libgreet.so\n"),
            slow
        ),
        "ripgrep did not run"
    );
    // The everyday commands (step 5j): one Rust program, many names. In
    // short steps, each safe to type again (a slow machine may need it).
    for (line, says) in [
        (
            "mkdir -p /tmp/cu && cd /tmp/cu && printf 'b\\na\\nb\\n' > f && sort f | uniq | wc -l{enter}",
            "\n2\n",
        ),
        ("cp f g && mv g h && ls && head -n1 h{enter}", "\nf  h\nb\n"),
        (
            "cd /tmp && rm -r cu; ls cu; ls --version{enter}",
            "No such file or directory\nls (uutils coreutils) 0.13.0\n",
        ),
    ] {
        assert!(
            x.keys(line, || log_has(&term, says), slow),
            "the everyday commands did not run"
        );
    }
    assert!(
        x.keys("exit{enter}", || log_ends(&term, "[exit 0]\n"), slow),
        "bash did not end"
    );
    pass(
        "real bash 5.3, git 2.51, ripgrep 16 and the everyday commands (uutils coreutils 0.13), built from source at fixed versions, run in the terminal and work together",
    );

    // ---- 139. Linux home (milestone 8b, step 3d).
    assert!(
        x.keys("bash{enter}", || log_ends(&term, "$ "), slow),
        "bash did not start again"
    );
    assert!(
        x.keys(
            "cd /home && git init -q proj && cd proj && printf 'hello from Linux\\n' > notes.txt && echo \"read: $(< notes.txt)\"{enter}",
            || log_has(&term, "\nread: hello from Linux\n"),
            slow
        ),
        "a file written in Linux home did not read back"
    );
    // git keeps its objects under names longer than Alaya's store keeps.
    assert!(
        x.keys(
            "git add notes.txt && git -c user.name=Ana -c user.email=ana@example.org commit -q -m first && git log --oneline | rg -c first{enter}",
            || log_has(&term, "\n1\n"),
            slow
        ),
        "git did not commit in Linux home"
    );
    assert!(
        x.keys("exit{enter}", || log_ends(&term, "[exit 0]\n"), slow),
        "bash did not end"
    );
    // The file is one of the person's documents.
    let me = x.files();
    let docs = me.root(fs::DOCS);
    let note = me
        .lookup(docs, "Linux home")
        .and_then(|h| me.lookup(h, "proj"))
        .and_then(|d| me.lookup(d, "notes.txt"));
    let mut b = [0u8; 64];
    let n = note.and_then(|f| me.read_at(f, 0, &mut b)).unwrap_or(0);
    assert!(
        &b[..n] == b"hello from Linux\n",
        "notes.txt is not in the documents' Linux home"
    );
    pass(
        "Linux home is a folder in your documents: bash writes a file there, git makes a repository and commits it (long names kept), and the file is a document of yours",
    );
}
