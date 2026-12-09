// SPDX-License-Identifier: GPL-3.0-only
//! The terminal (milestone 8, step 4): a command line whose tools are
//! small C programs built on Alaya's own C library (`user/libc`), run
//! inside this program like a toolbox.
//!
//! It sees all of the person's documents, like a terminal anywhere
//! (decision 40), and never another person's; reading a private one
//! still counts. Inside a protected task it sees only the task's files,
//! until "all" asks the person to open everything to it (decision 71).
//! "pick" hands it one document through Alaya's Open window. Each command
//! and what it printed is also kept in its own file `terminal.log`, so
//! you (and the checks) can read it back.
//!
//! Tools: hello, echo, cat, wc, ls, cp, selftest. Built in: help, pick,
//! all, clear.
//!
//! Linux programs (milestone 8b, step 3b; decision 177): `linux NAME
//! ARGS`, or any name that is not a tool, asks Alaya's Linux world to
//! start that program in a new terminal pair. While it runs, everything
//! typed goes to it (Enter, Backspace, Ctrl+C, the arrows, as a Linux
//! terminal sends them), and what it prints is shown here and kept in
//! the record, until it ends.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use alaya_apps::libc::OUT;
use alaya_apps::store::Store;
use alaya_apps::{self as app, Event, Window};
use alaya_programs::desktop as dk;
use alaya_programs::files::{APPS, DOCS};
use alaya_programs::linux as lx;
use alaya_sys::abi::{StartInfo, start};
use alaya_sys::rt::Mem;
use alaya_sys::{At, Caps, Kind, Msg, say};
use alaya_ui::Rect;
use alaya_ui::text::Face;
use alaya_ui::widgets::{Key, Ui, theme};

type Main = unsafe extern "C" fn(i32, *mut *mut u8) -> i32;

unsafe extern "C" {
    fn alaya_run_main(main: Main, argc: i32, argv: *mut *mut u8) -> i32;
    fn tool_hello(argc: i32, argv: *mut *mut u8) -> i32;
    fn tool_echo(argc: i32, argv: *mut *mut u8) -> i32;
    fn tool_cat(argc: i32, argv: *mut *mut u8) -> i32;
    fn tool_wc(argc: i32, argv: *mut *mut u8) -> i32;
    fn tool_ls(argc: i32, argv: *mut *mut u8) -> i32;
    fn tool_cp(argc: i32, argv: *mut *mut u8) -> i32;
    fn tool_selftest(argc: i32, argv: *mut *mut u8) -> i32;
}

const TOOLS: [(&str, Main); 7] = [
    ("hello", tool_hello),
    ("echo", tool_echo),
    ("cat", tool_cat),
    ("wc", tool_wc),
    ("ls", tool_ls),
    ("cp", tool_cp),
    ("selftest", tool_selftest),
];

const LOG: &str = "terminal.log";
const KEEP: usize = 300;

/// What the C program printed while it ran.
struct Printed(RefCell<Vec<u8>>);
// SAFETY: one thread.
unsafe impl Sync for Printed {}
static PRINTED: Printed = Printed(RefCell::new(Vec::new()));

fn sink(_fd: i32, b: &[u8]) {
    let mut p = PRINTED.0.borrow_mut();
    if p.len() < 256 * 1024 {
        p.extend_from_slice(b);
    }
}

/// Run a C tool with these words as its arguments: its exit status and
/// what it printed.
fn run_tool(main: Main, words: &[&str]) -> (i32, String) {
    // Each argument as its own zero-ended bytes, and the pointer array
    // (ending in null, as C expects).
    let mut bufs: Vec<Vec<u8>> = words
        .iter()
        .map(|w| {
            let mut b = w.as_bytes().to_vec();
            b.push(0);
            b
        })
        .collect();
    let mut argv: Vec<*mut u8> = bufs.iter_mut().map(|b| b.as_mut_ptr()).collect();
    argv.push(core::ptr::null_mut());
    PRINTED.0.borrow_mut().clear();
    // SAFETY: argv holds argc valid C strings and a null; the tools are
    // C code built against Alaya's C library.
    let code = unsafe { alaya_run_main(main, words.len() as i32, argv.as_mut_ptr()) };
    let out = String::from_utf8_lossy(&PRINTED.0.borrow()).into_owned();
    (code, out)
}

/// What asking the Linux world to start a line did.
enum Start {
    Session(u64),
    /// Alaya shows the program's rules first: this ticket comes back.
    Rules(u64),
}

/// The Linux world, as the terminal reaches it.
struct Linux {
    ep: u64,
    /// The world was told this terminal started (sessions it had before
    /// end).
    reset: bool,
}

impl Linux {
    fn call(&self, label: u64, words: &[u64]) -> Option<(u64, [u64; 6])> {
        alaya_sys::ipc_call(self.ep, &Msg::new(label, words), Caps::default())
            .ok()
            .map(|m| (m.label(), m.words))
    }

    /// Start `line` in a new terminal pair of `cols` by `rows`. A program
    /// Alaya downloads (Claude Code) answers with a ticket first: Alaya
    /// shows its rules, and once the person approved, the same line goes
    /// again with the ticket (step 5f).
    fn start(
        &mut self,
        line: &str,
        cols: u64,
        rows: u64,
        window: u64,
        ticket: u64,
    ) -> Result<Start, String> {
        if !self.reset {
            self.call(lx::T_RESET, &[])
                .ok_or("Alaya's Linux world is not there.")?;
            self.reset = true;
        }
        for chunk in line.as_bytes().chunks(lx::T_ADD_MAX) {
            let w: [u64; 5] = lx::pack(chunk);
            let mut words = [chunk.len() as u64, 0, 0, 0, 0, 0];
            words[1..].copy_from_slice(&w);
            match self.call(lx::T_ADD, &words) {
                Some((lx::T_OK, _)) => {}
                _ => return Err(String::from("That command line is too long.")),
            }
        }
        match self.call(lx::T_START, &[cols, rows, window, ticket]) {
            Some((lx::T_OK, w)) => Ok(Start::Session(w[0])),
            Some((lx::T_RULES, w)) => Ok(Start::Rules(w[0])),
            Some((lx::T_NOT_FOUND, _)) => Err(String::new()),
            Some((lx::BUSY, _)) => Err(String::from(
                "The Linux world runs as many programs as it can; try again soon.",
            )),
            Some(_) => Err(String::from("The Linux world could not start it.")),
            None => Err(String::from("Alaya's Linux world is not there.")),
        }
    }
}

/// What a Linux program printed, turned into lines: plain text, new
/// lines, carriage returns, Backspace and tabs; the control sequences of
/// full-screen terminals are skipped (a full terminal comes with the
/// programs that need it), except "clear the rest of the line".
#[derive(Default)]
struct Screen {
    /// The line being written, and where the next letter goes.
    cur: Vec<char>,
    col: usize,
    /// In a control sequence: 1 after ESC, 2 in ESC [ ..., 3 in ESC ] ...
    esc: u8,
    params: String,
    /// A letter of several bytes, so far.
    utf8: Vec<u8>,
}

impl Screen {
    /// Feed `bytes`; finished lines go to `done`.
    fn feed(&mut self, bytes: &[u8], done: &mut Vec<String>) {
        for &b in bytes {
            match self.esc {
                1 => {
                    self.esc = match b {
                        b'[' => 2,
                        b']' => 3,
                        _ => 0,
                    };
                    self.params.clear();
                    continue;
                }
                2 => {
                    if (0x40..=0x7e).contains(&b) {
                        self.esc = 0;
                        if b == b'K' && matches!(self.params.as_str(), "" | "0") {
                            self.cur.truncate(self.col);
                        }
                    } else if self.params.len() < 16 {
                        self.params.push(b as char);
                    }
                    continue;
                }
                3 => {
                    // Until BEL or ESC \.
                    if b == 7 || b == 0x1b {
                        self.esc = u8::from(b == 0x1b);
                    }
                    continue;
                }
                _ => {}
            }
            match b {
                0x1b => self.esc = 1,
                b'\r' => self.col = 0,
                b'\n' => {
                    done.push(self.cur.iter().collect());
                    self.cur.clear();
                    self.col = 0;
                }
                8 => self.col = self.col.saturating_sub(1),
                b'\t' => {
                    let to = (self.col / 8 + 1) * 8;
                    while self.col < to {
                        self.put(' ');
                    }
                }
                0..=0x1f | 0x7f => {}
                _ => {
                    self.utf8.push(b);
                    match core::str::from_utf8(&self.utf8) {
                        Ok(s) => {
                            let cs: Vec<char> = s.chars().collect();
                            self.utf8.clear();
                            for c in cs {
                                self.put(c);
                            }
                        }
                        Err(e) if e.error_len().is_some() || self.utf8.len() >= 4 => {
                            self.utf8.clear();
                            self.put('\u{fffd}');
                        }
                        Err(_) => {}
                    }
                }
            }
        }
    }

    fn put(&mut self, c: char) {
        if self.col < self.cur.len() {
            self.cur[self.col] = c;
        } else {
            while self.cur.len() < self.col {
                self.cur.push(' ');
            }
            self.cur.push(c);
        }
        self.col += 1;
    }

    fn line(&self) -> String {
        self.cur.iter().collect()
    }
}

/// A Linux program running in this window.
struct Running {
    id: u64,
    /// Typing not taken yet (its input was full).
    typed: Vec<u8>,
    screen: Screen,
    /// What it showed so far (finished lines), for the record.
    shown: String,
    /// The record before it started, and whether it changed since the
    /// record was last written.
    before: Vec<u8>,
    dirty: bool,
}

/// The bytes a Linux terminal sends for this event, if any.
fn key_bytes(e: &Event) -> Option<Vec<u8>> {
    let b: &[u8] = match e {
        Event::Key(Key::Char(c)) => {
            let mut buf = [0u8; 4];
            return Some(c.encode_utf8(&mut buf).as_bytes().to_vec());
        }
        Event::Key(Key::Enter) => b"\r",
        Event::Key(Key::Backspace) => b"\x7f",
        Event::Key(Key::Tab) => b"\t",
        Event::Key(Key::Escape) => b"\x1b",
        Event::Key(Key::Up) => b"\x1b[A",
        Event::Key(Key::Down) => b"\x1b[B",
        Event::Key(Key::Right) => b"\x1b[C",
        Event::Key(Key::Left) => b"\x1b[D",
        Event::Key(Key::Home) => b"\x1b[H",
        Event::Key(Key::End) => b"\x1b[F",
        Event::Key(Key::Delete) => b"\x1b[3~",
        // Ctrl with a letter: Ctrl+C is 3, Ctrl+D 4...
        Event::Shortcut(c) if c.is_ascii_lowercase() => return Some(alloc::vec![*c as u8 & 0x1f]),
        _ => return None,
    };
    Some(b.to_vec())
}

/// Write the record: what was there before, then `text`.
fn write_log(store: &Store, log: Option<u64>, before: &[u8], text: &str) {
    let Some(f) = log else {
        return;
    };
    let mut all = before.to_vec();
    all.extend_from_slice(text.as_bytes());
    let keep = all.len().saturating_sub(64 * 1024);
    let _ = store.write_all(f, &all[keep..]);
    let _ = store.save();
}

pub fn run(info: &'static StartInfo, mut mem: Mem, store: Store) -> ! {
    OUT.set(sink);
    let mut fonts = app::fonts(info);
    let mut win = Window::open(&mut mem, 640, 400, "Terminal").expect("open a window");
    let log = store.root(APPS).and_then(|a| store.open(a, LOG)).ok();
    let given = start::FIRST_GIVEN + dk::APP_G_LINUX;
    let has_linux = alaya_sys::inspect(At {
        table: start::TABLE,
        index: given,
    })
    .is_ok_and(|i| i.is(Kind::Endpoint));
    let mut linux = has_linux.then_some(Linux {
        ep: given,
        reset: false,
    });
    let mut lines: Vec<String> = alloc::vec![
        String::from("Alaya terminal. Tools: hello echo cat wc ls cp selftest."),
        String::from(
            "It sees your documents; inside a task only the task's (\"all\" asks for more)."
        ),
    ];
    if linux.is_some() {
        lines.push(String::from(
            "Linux programs too: \"linux NAME\" (or just NAME) runs one from the Linux world.",
        ));
    }
    let mut input = String::new();
    let mut running: Option<Running> = None;
    // A downloaded program whose rules Alaya shows: its ticket and the
    // command line (step 5f).
    let mut waiting: Option<(u64, String)> = None;
    let lh = 17;
    // Columns and rows a Linux program sees.
    let size = |win: &Window, fonts: &alaya_ui::text::Fonts| {
        let adv = fonts.advance(Face::Mono, 13, 'M').max(1);
        (
            ((win.width - 20) / adv).max(10) as u64,
            ((win.height - 16) / lh).max(3) as u64,
        )
    };
    let mut changed = true;
    loop {
        let mut run_line: Option<String> = None;
        // The ticket the person approved, for `run_line`.
        let mut ticket = 0;
        while let Some(e) = win.next_event() {
            changed = true;
            if let Some(r) = running.as_mut() {
                // A Linux program runs: typing is its.
                match e {
                    Event::Close => {
                        if let Some(l) = &linux {
                            l.call(lx::T_CLOSE, &[r.id]);
                        }
                        crate::closed(&win)
                    }
                    Event::Resized(..) => {
                        if let Some(l) = &linux {
                            let (c, rw) = size(&win, &fonts);
                            l.call(lx::T_SIZE, &[r.id, c, rw]);
                        }
                    }
                    e => {
                        if let Some(b) = key_bytes(&e) {
                            r.typed.extend_from_slice(&b);
                        }
                    }
                }
                continue;
            }
            match e {
                Event::Key(Key::Char(c)) if input.len() < 200 => input.push(c),
                Event::Key(Key::Backspace) => {
                    input.pop();
                }
                Event::Key(Key::Enter) => {
                    run_line = Some(core::mem::take(&mut input));
                    // What is typed after Enter may be for the program it
                    // starts: take no more events until it did.
                    break;
                }
                Event::Picked { file: Some(f), .. } => {
                    let name = store
                        .root(DOCS)
                        .ok()
                        .and_then(|d| store.list(d).ok())
                        .and_then(|l| l.into_iter().find(|e| e.file == f))
                        .map_or(String::from("a document"), |e| e.name);
                    lines.push(format!("{name} was handed to the terminal."));
                    say!("terminal: {name} handed over");
                }
                Event::Picked { file: None, .. } => {
                    lines.push(String::from("Nothing was handed over."))
                }
                // A downloaded program's rules (step 5f).
                Event::Job { what, arg } => match what {
                    dk::job_event::PROGRAM_OK if waiting.as_ref().is_some_and(|w| w.0 == arg) => {
                        if let Some((t, cmd)) = waiting.take() {
                            ticket = t;
                            run_line = Some(cmd);
                        }
                        // What is typed next is for the program.
                        break;
                    }
                    dk::job_event::PROGRAM_NO if waiting.as_ref().is_some_and(|w| w.0 == arg) => {
                        let cmd = waiting.take().map(|w| w.1).unwrap_or_default();
                        lines.push(String::from("You said no: it did not start."));
                        lines.push(String::from("[exit 126]"));
                        say!("terminal: {cmd}: rules refused -> exit 126");
                        if let Some(f) = log {
                            let mut text = store.read_all(f).unwrap_or_default();
                            text.extend_from_slice(
                                format!("$ {cmd}\nYou said no: it did not start.\n[exit 126]\n")
                                    .as_bytes(),
                            );
                            let keep = text.len().saturating_sub(64 * 1024);
                            let _ = store.write_all(f, &text[keep..]);
                            let _ = store.save();
                        }
                    }
                    dk::job_event::KEPT => {
                        lines.push(format!("Its work in Linux home was kept ({arg} files)."));
                        say!("terminal: side copy kept, {arg} files");
                    }
                    dk::job_event::THROWN => {
                        lines.push(String::from("Its work in Linux home was thrown away."));
                        say!("terminal: side copy thrown away");
                    }
                    _ => {}
                },
                Event::Close => crate::closed(&win),
                _ => {}
            }
        }
        if let Some(cmd) = run_line {
            let words: Vec<&str> = cmd.split_whitespace().collect();
            if ticket == 0 {
                lines.push(format!("$ {cmd}"));
            }
            let mut out = String::new();
            let mut code = 0;
            // A Linux program to start, instead of a tool.
            let mut linux_line: Option<String> = None;
            match words.first().copied() {
                None => {}
                Some("help") => {
                    out = String::from(
                        "hello, echo WORDS, cat FILES, wc FILES, ls, cp FROM TO, selftest; pick, all, clear; linux PROGRAM ARGS\n",
                    )
                }
                Some("clear") => lines.clear(),
                Some("all") => {
                    out = String::from(if win.ask_all_files() {
                        "Alaya asks you first: all your files, or only the task's.\n"
                    } else {
                        "The terminal already sees all your documents (it is in no task).\n"
                    })
                }
                Some("pick") => {
                    out = String::from(if win.pick(false, false) {
                        "Pick a document in Alaya's Open window.\n"
                    } else {
                        "Alaya did not show the Open window.\n"
                    })
                }
                Some("linux") if words.len() > 1 => linux_line = Some(words[1..].join(" ")),
                Some(name) => match TOOLS.iter().find(|t| t.0 == name) {
                    Some(&(_, main)) => (code, out) = run_tool(main, &words),
                    None if linux.is_some() => linux_line = Some(words.join(" ")),
                    None => {
                        code = 127;
                        out = format!("{name}: no such tool (try \"help\")\n");
                    }
                },
            }
            let mut started = false;
            if let (Some(l), Some(line)) = (linux.as_mut(), &linux_line) {
                let (c, rw) = size(&win, &fonts);
                match l.start(line, c, rw, win.id, ticket) {
                    Ok(Start::Rules(t)) => {
                        // Alaya, not the terminal, shows its rules; it
                        // starts once the person approved them.
                        waiting = Some((t, cmd.clone()));
                        lines.push(String::from(
                            "Alaya shows you its rules first; it starts once you approve them.",
                        ));
                        say!("terminal: {cmd} -> its rules first");
                        started = true;
                    }
                    Ok(Start::Session(id)) => {
                        say!("terminal: {cmd} -> Linux session {id}");
                        let mut before =
                            log.and_then(|f| store.read_all(f).ok()).unwrap_or_default();
                        before.extend_from_slice(format!("$ {cmd}\n").as_bytes());
                        running = Some(Running {
                            id,
                            typed: Vec::new(),
                            screen: Screen::default(),
                            shown: String::new(),
                            before,
                            dirty: false,
                        });
                        started = true;
                    }
                    Err(why) => {
                        code = 127;
                        let name = words.get(usize::from(words[0] == "linux")).unwrap_or(&"");
                        out = if why.is_empty() {
                            format!("{name}: no such tool or Linux program (try \"help\")\n")
                        } else {
                            format!("{why}\n")
                        };
                    }
                }
            }
            if !started {
                for l in out.lines() {
                    say!("terminal: {l}");
                    lines.push(String::from(l));
                }
                if code != 0 {
                    lines.push(format!("[exit {code}]"));
                }
                say!("terminal: {cmd} -> exit {code}");
                // Keep the record: the command, what it printed, its status.
                if let Some(f) = log {
                    let mut text = store.read_all(f).unwrap_or_default();
                    text.extend_from_slice(format!("$ {cmd}\n{out}[exit {code}]\n").as_bytes());
                    let keep = text.len().saturating_sub(64 * 1024);
                    let _ = store.write_all(f, &text[keep..]);
                    let _ = store.save();
                }
            }
        }
        // A Linux program: hand it what was typed, show what it printed.
        let mut ended: Option<u64> = None;
        if let (Some(r), Some(l)) = (running.as_mut(), linux.as_ref()) {
            while !r.typed.is_empty() {
                let n = r.typed.len().min(lx::T_TYPE_MAX);
                let w: [u64; 4] = lx::pack(&r.typed[..n]);
                let mut words = [r.id, n as u64, 0, 0, 0, 0];
                words[2..].copy_from_slice(&w);
                match l.call(lx::T_TYPE, &words) {
                    Some((lx::T_OK, a)) if a[0] > 0 => {
                        r.typed.drain(..(a[0] as usize).min(n));
                    }
                    // Its input is full: the rest waits.
                    _ => break,
                }
            }
            let mut got = false;
            for _ in 0..400 {
                let Some((lx::T_OK, a)) = l.call(lx::T_READ, &[r.id]) else {
                    // The world is gone (it started again): so is the program.
                    ended = Some(255);
                    break;
                };
                let n = (a[0] & 0xffff) as usize;
                if n > 0 {
                    let mut b = [0u8; lx::T_READ_MAX];
                    lx::unpack(&a[1..], &mut b[..n.min(lx::T_READ_MAX)]);
                    let mut done = Vec::new();
                    r.screen.feed(&b[..n.min(lx::T_READ_MAX)], &mut done);
                    for d in done {
                        say!("terminal: {d}");
                        r.shown.push_str(&d);
                        r.shown.push('\n');
                        lines.push(d);
                    }
                    got = true;
                }
                if a[0] & 1 << 16 != 0 {
                    ended = Some(a[0] >> 24);
                    break;
                }
                if n == 0 {
                    break;
                }
            }
            if got {
                r.dirty = true;
                changed = true;
            } else if r.dirty && ended.is_none() {
                // It went quiet (waiting for typing, say): the record
                // shows what is on the screen so far.
                let mut text = r.shown.clone();
                text.push_str(&r.screen.line());
                write_log(&store, log, &r.before, &text);
                r.dirty = false;
            }
        }
        if let Some(code) = ended
            && let Some(r) = running.take()
        {
            let mut text = r.shown;
            let rest = r.screen.line();
            if !rest.is_empty() {
                lines.push(rest.clone());
                text.push_str(&rest);
                text.push('\n');
            }
            lines.push(format!("[exit {code}]"));
            text.push_str(&format!("[exit {code}]\n"));
            say!("terminal: Linux session {} -> exit {code}", r.id);
            write_log(&store, log, &r.before, &text);
            changed = true;
        }
        if lines.len() > KEEP {
            lines.drain(..lines.len() - KEEP);
        }
        if changed {
            changed = false;
            let mut cv = win.canvas();
            let (w, h) = (win.width, win.height);
            cv.fill(Rect::new(0, 0, w, h), theme::INK);
            let mut ui = Ui::new(&mut cv, &mut fonts, win.pointer);
            // The last line: the prompt, or what the Linux program is
            // writing.
            let last = match &running {
                Some(r) => format!("{}_", r.screen.line()),
                None => format!("$ {input}_"),
            };
            let rows = ((h - 16) / lh).max(1) as usize;
            let first = (lines.len() + 1).saturating_sub(rows);
            let shown = lines[first.min(lines.len())..]
                .iter()
                .map(String::as_str)
                .chain(core::iter::once(last.as_str()));
            for (i, l) in shown.enumerate() {
                ui.text(10, 8 + i as i32 * lh, Face::Mono, 13, l, theme::WIN);
            }
            ui.finish();
            win.tell(&ui.tree);
            win.pointer.released = false;
            win.damage_all();
        }
        // Wait for the next event, or the clock (a running Linux program
        // is looked at about thirty times a second).
        win.wait();
    }
}
