# The Linux world

Milestone 8b, steps 1 and 2 (decisions 66, 92 and 163 to 169).

Most programs people use today are made for Linux, Claude Code among them.
Alaya runs them **unchanged** in the Linux world: a program inside Alaya
that answers a Linux program's requests ("write this", "give me memory",
"what time is it") exactly as Linux would. The Linux program never knows it
is not on Linux.

## How a Linux program runs

- **Its threads speak Linux** (decision 163). The kernel has one switch per
  thread (`THREAD_LINUX`). When it is on, every system call the thread makes
  is a *Linux request*: the kernel sends it, with its number and six
  arguments, as a message to the thread's Linux world (label
  `LINUX_LABEL + number`), and the world's answer becomes the call's result.
  None of Alaya's own calls are reachable at all, and numbers beyond any
  Linux call are refused by the kernel itself with Linux's "not implemented".
- **It holds nothing** of Alaya's: no capabilities, no table. Everything it
  gets comes through the world's answers.
- **Its memory** is its own piece of the world's memory (decision 164). The
  world makes its address space, thread and pages from that piece, and every
  page is also mapped in a window of the world's own, so the world reads and
  writes the program's memory directly. Ending a program takes everything
  back with one revoke.
- **Start**: the world loads the static ELF file, sets up the stack as Linux
  does (argument count, arguments, environment, and the auxiliary vector with
  the program headers, page size, entry point, user and 16 random bytes),
  switches the thread to Linux and starts it. As on Linux, one argument or
  environment entry may be up to 128 KiB (a whole script for `bash -c`) and
  all of them together up to 2 MiB; more is `E2BIG`. The stack grows as the
  program touches it, a page at a time, up to 8 MiB (step 5k).

## What it answers today

- **Memory**: `brk`, `mmap` (anonymous), `munmap`, `mprotect`, `madvise` (see "Memory on first touch" below).
- **Processes** (step 2): `fork`, `vfork` and `clone` make a copy of the
  process with its memory copied (never shared, also for `vfork` and
  `CLONE_VM`; decision 167); `execve` runs another program in the same
  process, closing close-on-exec descriptors and resetting handlers;
  `wait4`, `exit`, `exit_group`, `getpid`, `getppid`, `gettid`, and the
  process-group calls (each process is its own group for now).
- **Threads**: `clone` with `CLONE_THREAD` starts a thread in the same
  memory, with its own stack and thread pointer, `CLONE_PARENT_SETTID`,
  `CLONE_CHILD_SETTID` and `CLONE_CHILD_CLEARTID` (the tid is cleared and
  a futex waiter woken when the thread ends, as C libraries expect);
  `futex` wait (with a timeout) and wake; `set_tid_address`,
  `set_robust_list`, `arch_prctl` (the thread pointer on a PC).
- **Files and descriptors**: `read`, `write`, `readv`, `writev`, `open`,
  `openat`, `close`, `lseek`, `fstat`, `newfstatat`, `access`,
  `faccessat`, `pipe`, `pipe2`, `dup`, `dup2`, `dup3`, `fcntl`,
  `readlink`, `readlinkat`, `getcwd`, `chdir`, `ioctl` ("not a
  terminal"). Standard input, output and error are the screen.
- **Time**: `clock_gettime`, `nanosleep`, `clock_nanosleep`,
  `sched_yield`; `getrandom`; `uname` ("Linux").
- **Signals**: `rt_sigaction`, `rt_sigprocmask`, `rt_sigreturn`, `kill`,
  `tkill`, `tgkill`, `sigaltstack`.

Anything else gets Linux's own "not implemented" and is counted, so the
missing pieces show up by name.

What a program prints appears line by line in Alaya's log as
`linux: <program>> <text>`, under the name of the program Alaya started,
whichever of its processes printed it.

## The files a Linux program sees

- `/bin`: the Linux programs the world carries (the test programs for
  now). A program's starting folder is `/bin`.
- `/proc/self` and `/proc/<pid>`: `stat`, `status`, `cmdline`, `comm` and
  `exe` (a link to its program file), as Linux writes them.
- `/dev/null` and `/dev/tty`.
- `/dev/dri/renderD128`, the render node, when the screen card can draw in
  3D (milestone 9, step 2; see [fast-graphics.md](fast-graphics.md)).

Linux home, a folder in the person's documents with history and undo,
comes next.

## Processes

Each process has its own address space, made from its own 2 MiB piece of
the world's memory; when it ends, one revoke takes everything back and the
piece is used again. Every page is also mapped in a window of the world's
own, so the world copies memory for `fork` and reads a program's pointers
directly. Up to eight processes and twelve threads run at once.

A request that has to wait (reading an empty pipe, `wait4`, a futex, a
sleep) keeps its reply object and the world goes on answering others;
whenever something changes, waiting requests are asked again. A clock
wakes the world every 10 ms for sleeps and timeouts.

**Helpers end with their program** (decision 168). Every process belongs
to the run Alaya started. A helper whose parent ends goes to the run's
first program, and when the first program ends, every helper still
running ends with it (the log says which). Nothing hidden keeps running.

**What a program read travels with what it passes on** (decision 169).
Each process keeps the list of files it read. A pipe carries the lists of
whoever wrote into it to whoever reads from it, and `fork` passes the list
on. When a process ends, the log says what it read:

```
linux: procs (process 104) read: /bin/hello
```

(In the test, a child read `hello`'s program file and passed its first
bytes through a pipe; its parent never opened the file itself.) This is
how the Linux world feeds living validity per process.

## Signals (decision 167)

A handler runs when its thread next gets an answer: the world keeps the
thread's registers, FPU and vector state included, in a spare thread
object, points the thread at the handler with Linux's arguments and return
address (`SA_RESTORER`), and on `rt_sigreturn` puts the kept registers
back. They never sit on the program's own stack, so a program cannot forge
them (sigreturn-oriented programming does not work in Alaya). A thread
that waits is interrupted with `EINTR` (unless what it waited for is
already there); blocked signals wait; `SIGCHLD` tells a parent its child
ended; signals whose default ends a process end it at once, even one that
never asks for anything. A program that never makes a request gets its
handler at its next one.

The kernel's part (decision 167) is one tool to copy a thread's whole
state into another (`THREAD_LINUX` `CLONE`, also used by `fork` and
threads, with the child's answer set to 0 and, for threads, its own stack
and thread pointer), and one to read and write registers (`REGS`,
`SET_REGS`). Both only work on a thread that is stopped or waiting for the
answer to a Linux request, and never on one running on a core.

## The flight recorder (decision 165)

The world keeps each program's last 64 requests. When a program crashes,
Alaya says in plain words what it was doing just before, for example:

> crash crashed. Just before, it wrote 15 bytes to the screen, asked for a
> page of memory, asked who it is; then it touched memory at 0x10 that it
> never asked for

## The two-world check (decision 166)

The Linux test programs (`user/linux`) are ordinary static Linux programs,
built from source with clang and lld for each processor; a copy of each is
put in `build/linux-tests/<processor>/`. Every boot test that runs them
also runs the very same files on the test machine itself when it is a
Linux machine with the same processor, with the same arguments and
environment, and what they print must match byte for byte:

```
xtask: two-world check: hello printed the same on Linux and in Alaya (254 bytes)
```

The test programs:

- `hello`: arguments, environment, `uname`, memory through `brk` and
  `mmap`, the clock, the process number and the thread pointer.
- `sandbox`: six calls Linux does not have, a bad pointer and an unknown
  descriptor; all get Linux's own answers.
- `crash`: prints, asks for memory, then touches memory it never asked for.
- `procs`: `fork` and `wait4` with exit codes, a pipe from a child, a
  child that runs `./hello` with its output through a pipe (`dup3`,
  `execve`), a child that runs it with a 100 000-byte argument and 301
  environment entries, one argument too big (`E2BIG`), a child
  that reads a file and passes it on, `/proc/self/stat`
  and `/proc/self/exe`, a missing program, no children left, and a helper
  left behind (it closes its output, so on Linux it does not hold up the
  check).
- `threads`: three threads count to 6000 under a futex lock; the program
  waits for each through its cleared child tid.
- `signals`: a handler that gives every register back, a blocked signal
  that waits, `SIGCHLD`, `SIGTERM` on a waiting child, `SIGKILL` on a busy
  one, `EINTR` for a waiting read, and an ignored `SIGPIPE`.

The check runs them from their own folder, as Alaya runs them from `/bin`,
because `procs` starts `./hello`.

## A real C library (step 2b, decision 174)

The test programs above talk to the kernel directly. `libc` is built the
way everyday Linux programs are: on a real C library, musl. `cargo xtask`
builds musl 1.2.6 from its source for each processor (once; it is kept in
`build/musl/`), after checking the source file's SHA-256 fingerprint. It
downloads the source from musl's own site, or Ubuntu's archive as a second
place; a copy put in `build/downloads/` by hand is used too, after the same
check. Building it needs `clang`, `lld`, `llvm-ar`, `make` and `curl`.

On ARM, C's `long double` is a 128-bit number done in software by small
helpers that C compilers bring along. Rust brings the same helpers for
every processor it builds for, so Alaya links Rust's copy (from the Rust
toolchain already installed) instead of fetching another compiler's.

`libc` prints with `printf` (numbers too), parses numbers, makes 300
memory blocks and a large one, sorts, splits strings, reads a file next to
it, runs three POSIX threads under a mutex, sleeps, reads the clock and
runs an exit handler. The two-world check compares it with real Linux like
the others.

## Shared libraries (step 2c, decision 175)

Most Linux programs do not carry their C library inside them. They name a
loader (their "interpreter", for musl `/lib/ld-musl-<arch>.so.1`) and the
libraries they need, and they are movable: they can be placed at any
address. `shared` is built that way, as a position-independent program
that needs `libc.so` and `libgreet.so`, a small library of Alaya's own
(`user/linux/tests/greet.c`).

- `cargo xtask` now builds musl's shared library too (`libc.so`, which is
  also musl's loader), stripped of its debugging names. musl's own
  complex-number multiplication needs four small helpers a C compiler's
  runtime usually brings; Alaya has its own
  (`user/linux/musl/complex.c`, the C standard's algorithm), and on ARM
  Rust's copy of the `long double` helpers again.
- The Linux world shows `/lib`: the loader, `libc.so` and `libgreet.so`.
- When it starts a program, it places a movable one at `0x55_5540_0000`;
  if the program names a loader, it places the loader at
  `0x7f_8000_0000` and starts that instead, telling it where the program
  is (`AT_PHDR`, `AT_ENTRY`) and where the loader itself is (`AT_BASE`).
  The loader then opens the libraries, maps them and links everything,
  as on Linux. `execve` refuses a program whose loader is missing with
  `ENOENT`, before the old program is let go.
- `mmap` of a file gives the process its own copy of that part of the
  file (a write never reaches the file). Mapping over pages a process
  already has reuses them, cleared, so a loader's reservations cost no
  memory twice. `pread64` reads at a position. Every file has its own
  number (`st_ino`): a loader tells libraries apart by it.
- `membarrier` is answered as a Linux built without it answers
  (`ENOSYS`); musl then reaches every thread with a signal instead.
- Libraries in `/lib` are the system's code, not data: reading or mapping
  them does not add to what a program's output came from (decision 169).

`shared` greets through the library, checks that the library's start code
ran before its own, shares a variable with it, finds it again with
`dlopen` and `dlsym`, is told "not found" for a missing library and a
missing name, keeps a per-thread number inside the library from two
threads, and has the shared C library call back into it (`qsort`). In the
two-world check, the machine's own Linux need not have musl: the loader
built with it is started directly (`ld-musl-<arch>.so.1 --library-path .
./shared one two`), which musl supports, and the output must again match
byte for byte.

## Terminals (step 3a, decision 176)

A shell, an editor or Claude Code expects a *terminal*: something that
passes typing on, echoes it, turns Ctrl+C into a signal and knows the
window size. Linux makes one with a terminal pair (a pseudo-terminal):
the window end (`/dev/ptmx`, the master) belongs to whatever shows the
terminal, the program end (`/dev/pts/N`, the slave) to the programs in
it. The Linux world now has them, in `user/programs/src/bin/linux/tty.rs`:

- Opening `/dev/ptmx` makes a new pair; `TIOCGPTN` names its number,
  `TIOCSPTLCK` unlocks it, and `/dev/pts/N` then opens its program end
  (musl's `posix_openpt`, `unlockpt` and `ptsname` work unchanged).
- Between the two ends sits Linux's line editor. In line mode it keeps
  the line being typed and hands it over at Enter: Backspace, Ctrl+U
  (the whole line), Ctrl+W (a word), Ctrl+V (the next key as it is),
  Ctrl+R (show the line again) and Ctrl+D (end of input on an empty
  line). It echoes typing, control keys as `^C`, erases with `\b \b`,
  and turns Enter into a new line. Ctrl+C, Ctrl+\ and Ctrl+Z become
  SIGINT, SIGQUIT and SIGTSTP for the process group in front, and
  throw away what was typed and not yet shown. In raw mode every key
  goes through as it is, with Linux's minimum count and time limit
  (`VMIN`, `VTIME`). Ctrl+S and Ctrl+Q stop and restart output.
- What a program prints goes to the window with new lines as Enter and
  new line (`\r\n`), as on Linux.
- Settings (`TCGETS`, `TCSETS*`, the 36-byte `struct termios` Linux's
  own requests use), the window size (`TIOCGWINSZ`, `TIOCSWINSZ`, which
  sends SIGWINCH to the group in front), bytes waiting (`FIONREAD`),
  flushing (`TCFLSH`).
- Process groups and sessions are real now: `setsid`, `setpgid`,
  `getpgid`, `getpgrp`, `getsid`, and `kill` of a group. A session
  leader takes a terminal with `TIOCSCTTY` (or by opening one without
  `O_NOCTTY`), sets the group in front with `TIOCSPGRP`, and `/dev/tty`
  is then that terminal (a program Alaya started has the screen). When
  the leader ends, the group in front hears SIGHUP; when the window end
  closes, the leader hears SIGHUP, the program end reads the end and its
  writes fail with `EIO`; when the program end closes, the window end
  reads what was left, then `EIO`.
- Waiting on many descriptors: `poll`, `ppoll`, `select` and `pselect6`,
  with time limits, for pipes, terminals and files. A wait with a time
  limit is asked again on every change, and answered "nothing" when the
  clock passes the limit.
- A terminal carries what went into it, like a pipe (decision 169).

Not yet: a background program that reads or writes its terminal is not
stopped (SIGTTIN, SIGTTOU); ppoll's and pselect6's own signal mask is
not applied; the window end shares the program end's settings.

The test program `pty` (built with musl) opens a pair and checks the
start settings, a printed line, typing with a mistake, two lines at
once, Ctrl+U, Ctrl+D, Ctrl+C reaching only a child that took the terminal
for its own session, the window size, raw mode with `poll`, `select` and
`FIONREAD`, a read with no minimum, a closed window and a closed program
end. It prints what each end saw, control bytes spelled out, and the
two-world check compares that byte for byte with real Linux (check 136).

## The terminal app runs Linux programs (step 3b, decision 177)

Alaya's Terminal starts a Linux program with `linux NAME ARGS`, or with
just a name that is not one of its own tools (`ask` runs `/bin/ask`). It
holds one handle to the Linux world, with its own badge, and asks
through it:

- `T_ADD` puts the command line together (40 bytes a message), and
  `T_START` starts it in a new terminal pair of the window's size, as the
  leader of its own session with the pair as its terminal
  (`TERM=dumb`, plus the usual environment).
- `T_TYPE` types into the window end: Enter is a carriage return, which
  the line editor turns into a new line; Backspace is DEL; Ctrl with a
  letter is its control byte; the arrows are the usual escape codes.
- `T_READ` takes what the window has to show, 40 bytes at a time; once
  the program and everything it started ended and all was shown, it says
  how it ended (exit code, or 128 + the signal) and the session is gone.
- `T_SIZE` gives a new window size (the program in front hears
  SIGWINCH); `T_CLOSE` ends a session's programs when the window closes;
  `T_RESET` ends every session of an earlier copy of the terminal.

While a program runs, every key goes to it, and the terminal looks at it
about thirty times a second. Its screen shows plain text, new lines,
carriage returns, Backspace and tabs, and skips other control codes. The
terminal's record (`terminal.log`) keeps the command, what was shown and
how it ended; while the program waits for typing, the record already
shows the screen so far.

The test program `ask` (musl) says whether it is in a terminal and how
big the window is, asks a name, greets it, then waits for one more line
or Ctrl+C. Check 137 types into it through the real keyboard: a mistake
taken back with Backspace, Ctrl+C that ends only the program, then a
second run that ends by itself.

## Real programs: bash, git and ripgrep (step 3c, decision 178)

`cargo xtask` builds three real Linux programs from their source, once
for each processor, into `build/ports/<arch>/` (`xtask/src/ports.rs`):

| Program | Version | From | Built |
|---|---|---|---|
| GNU bash | 5.3 | Ubuntu's archive (`bash_5.3.orig.tar.xz`) | `configure` + `make`, static on musl |
| zlib (for git) | 1.3 | Ubuntu's archive (`zlib_1.3.dfsg.orig.tar.xz`) | its C files into `libz.a` |
| git | 2.51.0 | Ubuntu's archive (`git_2.51.0.orig.tar.xz`) | `make git`, without network, Perl, Python, translations |
| ripgrep | 16.0.0 | crates.io (`ripgrep-16.0.0.crate`) | `cargo build --locked`, Rust's musl, without jemalloc |
| uutils coreutils | 0.13.0 | crates.io (`coreutils-0.13.0.crate`) | `cargo build --locked`, its first tier of commands (step 5j) |

Each archive's SHA-256 is written in the file and checked before
anything is built; a copy placed by hand in `build/downloads/` is used
the same way. When cross-building, bash's `configure` cannot try things
out, so it is told how musl on Linux behaves (else it brings its own
`getcwd`, for one). The programs go into the Linux world's `/bin`.

What they needed from the Linux world: `stat` and `lstat`, folders that
can be read (`getdents64`: `/`, `/bin`, `/lib`, `/dev`, `/dev/pts`,
`/proc` and each process), user and group ids (`getresuid`,
`getgroups`), limits (`getrlimit`, `prlimit64`; open files 1024, stack 8
MiB, the rest unlimited; lowering them is accepted and changes nothing),
and the file mask (`umask`). A process now starts with 2 MiB and grows by
2 MiB pieces as it maps memory, so a 4 MiB program fits.

Check 138 opens bash in the Terminal, asks it a sum, lets it run `ask`
with its input from `/dev/null`, lists `/bin` with `*`, runs
`git --version`, pipes ripgrep into ripgrep, and works in a folder with
the everyday commands (step 5j).

## The everyday commands (step 5j, decision 195)

`/bin` also holds the commands every Linux system has: `ls`, `cp`, `mv`,
`rm`, `mkdir`, `cat`, `head`, `tail`, `sort`, `uniq`, `wc`, `date`, `env`,
`sha256sum`, `timeout` and more, 91 in all (`files::COMMANDS`). They are
one program, the uutils project's coreutils (GNU's coreutils written
again in Rust, MIT licence), which acts as the command it is started as:
`/bin/ls` and `/bin/cp` are the same file. It is built like ripgrep,
with `--no-default-features --features feat_Tier1`; the few C parts of
the libraries it uses (fast fingerprints) are built by clang against
Alaya's musl.

For them the Linux world reads a folder descriptor as a 32-bit number, as
Linux does (Rust programs pass "the current folder", -100, that way),
answers `lseek` with `SEEK_DATA` and `SEEK_HOLE` (no holes: the end is
the only one), and takes `fadvise` advice. A Linux program that ends
with an error code now leaves its last ten requests and their answers in
the log ("cp ended with code 1; last requests: ...").

## Linux home (step 3d, decision 179)

`/home` in the Linux world is the folder **Linux home** in the person's
documents. The world reaches it through its own store channel, like an
app, so every change is a version in the person's history and can be
undone, and Alaya's own apps see the same files.

- Files and folders can be made, read, written (also at an offset and
  appended), truncated, renamed (within `/home`; elsewhere `EXDEV`) and
  removed. Folders list with `getdents64`.
- Written files are kept when closed and at most once a second while
  open, so a build or a commit does not make thousands of versions.
- The store's names are at most 32 bytes. A longer name is kept as its
  first 20 bytes, `~` and 11 hex digits of its fingerprint; the hidden
  file `~long names` in that folder gives the full name back, so git's
  40-letter object names work.
- Entries belong to user and group 1000 (git refuses a repository owned
  by someone else).
- Everything outside `/home` stays read-only.

Check 139 types into bash in the Terminal: it makes a git repository in
`/home`, writes `notes.txt`, reads it back, commits, and counts the
commit with ripgrep; then init reads `Linux home/proj/notes.txt` as an
ordinary document.

## The network (step 4, decisions 180 to 182)

Linux programs reach the internet through Alaya's network program: IPv4
sockets, names through `/etc/resolv.conf` (127.0.0.53, passed on by
Alaya) and the time of day. See [network.md](network.md).

Every connection a Linux program makes is written in the person's
history (decision 183), and a program can be tried on a fake internet
to see what it sends (decision 184).

## Memory on first touch (step 5a, decision 185)

Fresh memory from `mmap` gets its pages only when the program first
touches it: the process's lazy ranges (`Proc::lazy`) say what it asked
for, a fault there gives the page and the thread goes on. The world also
gives the pages a request's pointers lead to before it reads or writes
them for the program (`touch_args`: every pointer argument, and the
buffers of `read`, `write`, `readv`, `getrandom` and the like), and the
stack a signal frame goes on. `PROT_NONE` pages really are untouchable
(they stay in the world's window, not in the process's space);
`madvise(MADV_DONTNEED)` zeroes; `munmap` drops pages and ranges. Each
process has 64 page tables (a 256 KiB pool). The test program `mem`
(check 144, two-world) reserves 8 GiB, opens parts, reads into untouched
memory and checks that untouchable and unmapped memory fault.

Addresses (step 5k): each process keeps the ranges its `mmap` requests
hold (`Proc::areas`, plus where a movable program and the library loader
sit). `munmap` frees them, so they are used again; a search starts where
the last one ended, then from the start. A free address the program
names is given, as on Linux, and `MAP_FIXED_NOREPLACE` on a taken one is
`EEXIST`. `madvise`, `msync` and `mincore` on pages not mapped answer
`ENOMEM` as on Linux (`mincore` says which pages were touched). `EEXIST`. Claude Code 2.1.345's engine reserves its 32 GiB heap "cage"
that way: it tries addresses of its own choosing, gives back each one
that landed elsewhere, then reserves 32 GiB more than it needs and keeps
a piece on a 32 GiB boundary. Before, addresses were never reused and
the 512 GiB ran out. `mem` repeats this.

## Event tools (step 5b, decision 186)

`events.rs`: eventfd (`EFD_SEMAPHORE`, `EFD_NONBLOCK`), timerfd
(`timerfd_create`, `timerfd_settime` with `TFD_TIMER_ABSTIME`,
`timerfd_gettime`; expirations counted from the world's clock) and epoll
(`epoll_create`/`epoll_create1`, `epoll_ctl`, `epoll_wait`,
`epoll_pwait`, `epoll_pwait2`; level-triggered, `EPOLLONESHOT`; the
PC's packed 12-byte `epoll_event`, ARM's 16-byte one). They work with
poll and select too. Also `prctl` (`PR_SET_NAME`, `PR_GET_NAME`) and
`sched_getaffinity`. The test program `events` (check 145, two-world)
wakes an epoll wait from a second thread.

## Very big files (step 5c, decision 187)

Claude Code is one file of about 400 MB. Linux home no longer reads a
file whole when it is opened:

- An open file is read and written in 4 KiB pieces (`home.rs`, `Held`).
  The world holds at most 2 MiB of pieces of all files together; written
  pieces go to the store when 1 MiB of them wait, when the file's last
  open closes, and on `fsync`. Cutting a file (`ftruncate`) and growing
  it again reads zeros past the cut, as on Linux.
- The store saves by itself once 4 MiB of written data wait in its
  memory (`fs::AUTOSAVE_BLOCKS`), so writing a file far bigger than the
  store's memory works. The store now has 16 MiB of its own, with a 10 MiB heap.
- `execve` starts a program from Linux home: only its headers are read
  first; every page of it is read from the file when the program first
  touches it (`Proc.backed`). `mmap` of a Linux home file works the same
  way.
- The test disk is 512 MiB (a sparse file: only what is written takes
  room on the machine that runs the tests).

The test program `bigfile` (check 146, two-world) writes 12 MiB, reads
it back whole, at places and through a mapping, cuts and grows it, and
starts a copy of itself from Linux home.

## Downloaded programs (step 5d, decision 188)

Alaya asks the world for a program with `lx::INSTALL` (word 0 = which
source in `install.rs`: Claude Code, or the boot tests' test
publisher). The world fetches the publisher's stable release over
Alaya's own HTTPS (see `docs/network.md`), writes it piece by piece to
`download.part` in its folder in Linux home, checks its size and SHA-256
fingerprint against the release's list, and only then renames it to its
version (`~/.local/share/claude/versions/<version>` for Claude Code, as
Claude Code's own installer does). `lx::RUN_INSTALLED` runs it like a
test program, straight from Linux home (pages read on first touch). The
answer says why a download failed (no address, no connection, refused
certificate, the server said no, wrong size, wrong fingerprint...).


## Claude Code (step 5e, decision 189)

`cargo xtask test --claude-code` (GitHub's test machine; job "Claude Code
inside Alaya") boots with 8 GiB of memory, a 4 GiB disk and a 2 GiB
stick and the boot flag `claude-code`. After the other checks, check 151
asks the world for `lx::INSTALL` of Claude Code (the real internet: the
test names server then also answers real names) and runs it with
`--version`. Big programs need: page tables that grow (`SPACE_ASSIGN`
again adds a pool; the world's `map_growing`), the world's memory and handles (`m6b::linux_bits`: 1 GiB on machines
with 4 GiB, 2 GiB with 8 GiB; tables up to 2^20 slots), and
musl under Alpine's name. Claude Code is never put in an image.
After its first real start (787 requests, then a crash), the world
learned `sysinfo` (memory as the world has it; JavaScript engines size
their heaps from it) and `close_range`, names every request it does not
know, and prints a crashed thread's pc, its place in the program's file
and its registers (the kernel now lets the world read the registers of a
thread whose fault waits for an answer).

## Claude Code's rules screen (step 5f, decision 190)

`claude` typed in the terminal is not in `/bin`: it is a program Alaya
downloads (`lx::PROGRAMS`, the same order as `install::SOURCES`). The
world answers the terminal's `T_START` with `T_RULES` and a ticket, and
asks the desktop (`dk::PROGRAM_RULES`, `program_rules::ASK`; the world
is an app, role `LINUX`) to show the program's rules over the terminal's
window (`rules.rs`). The person picks how its work is kept:

- **On a side copy** (the first row, recommended): the world saves what
  it holds of Linux home, then asks `SIDE_START`, and the desktop starts
  the Linux world's job with Linux home as its folder (the same jobs as
  in `jobs-with-rules.md`). Everything Linux programs write there goes to
  the copy; private files in it are invisible. When the session ends the
  world says the job is done and asks `DONE`: Alaya's checks show over the
  terminal, and the person keeps the work (Enter) or throws it away (T).
  The world then reads Linux home again once the job is settled.
- **Directly**: as for any Linux program, every change is a version in
  the person's history, with undo.

The terminal hears `job_event::PROGRAM_OK` (or `PROGRAM_NO`) with the
ticket and sends the same line again with the ticket; the world starts
the program only after the desktop confirms (`TAKE`) that exactly this
ticket was approved, once. When it is not on the computer yet, the world
fetches it first (the newest version in Linux home is found again after
Alaya restarts). Check 148 runs the test publisher's program (it has
the same command name) through all of it: a side copy thrown away, one
kept, "no", and directly.

## Places it may reach (step 5g, decision 191)

Approving the rules also approves the places its maker names
(`lx::PROGRAMS[..].connects`, each line up to its first colon; Claude
Code: `api.anthropic.com`). Everything the program, and every program it
starts, tries to reach is checked against that list (`guard.rs`): a TCP
connection or a datagram to anywhere else is **held**. The thread that
asked waits, as for a slow network, and the world asks the desktop to
show the question over the terminal (`HOLD_NAME` parts, then `HOLD`;
the world looks at the answer every 100 ms with `HELD`). A place is the
name the program looked up for that address (every names answer passes
through the world), or the address itself. **Allow** lets that place
through until the program ends; **No** answers `EPERM` ("operation not
permitted"), as a firewall would, and that place is not asked about
again in the run. The next run asks again. Name lookups themselves go
through (only to Alaya's own names server). One question is up at a
time; another place waits its turn. When the program ends while its
question is up, the world takes it away (`HOLD_GONE`). For now even a
non-blocking connect waits for the answer.

Check 149 runs the test publisher's program with `connect` (it names no
places): held, allowed, then held again in the next run and refused.

## Claude Code's first working session (step 5h, decision 192)

On GitHub's test machine (`--claude-code`), check 152 follows check 151:
init asks the world for `lx::RUN_INSTALLED` with word 1 =
`lx::SESSION`. The world starts Claude Code in `/home` with
`install::SESSION_ARGS` (`--debug -p "<task>" --allowedTools Bash,Read,Edit
--output-format text`) and `SESSION_ENV`: `ANTHROPIC_BASE_URL` points at
the test internet's stand-in for Anthropic's service
(`xtask/src/model.rs`, plain HTTP on 10.0.2.2:47080), with a made-up
key, and `SHELL=/bin/bash`.

The stand-in speaks just enough of the Messages API (streamed and
whole answers, `count_tokens`; anything else is "not found" and logged)
to play a script. Each answer is chosen by how many tool results Claude
Code has sent back: a shell command (bash builtins and git only, the
commands Alaya's `/bin` has) makes `/home/work` a git folder with
`notes.txt`; read it; edit "draft" to "final"; commit and show the
result; then a closing sentence. Before each next step it checks the
newest tool result for what that step must have produced; a wrong one
ends the session with a sentence naming the step. Requests without
tools (Claude Code's side questions) are answered "ok" and logged with
their start. The check passes when Claude Code ends with 0 and prints
exactly the closing sentence (`m8p::SESSION_SAYS`).

What the session needed from the world, found run by run on GitHub's
test machine:

- **A page of a file is filled before the program sees it.** On first
  touch of a page holding bytes of the program's file, the world used to
  map the page and only then read the file into it; another thread on
  the other processor could read zeros meanwhile. That was the old,
  occasional start crash of Claude Code (a pointer read as zero in its
  engine's lock table, about half of the runs with two starts per boot).
  Two threads touching the same new page at once is no crash either: the
  second one tries again, once.
- `/tmp` is Linux home's `.tmp` folder, made with Linux home
  (`Files::full_path` rewrites the path, `/` lists `tmp`). Claude Code is
  given `CLAUDE_CODE_TMPDIR=/home/.tmp`: it refuses a scratch folder whose
  real path differs from its name.
- Paths through an open folder, `/proc/<pid>/fd/<n>/<rest>` (Claude Code
  makes and opens its folders this way so nothing can swap them under
  it), and `readlink` of `/proc/<pid>/fd/<n>` (an open file's name).
- `mkdir` of a folder already there is `EEXIST` anywhere (it said
  read-only for `/home`, so `mkdir -p` never got further).
- `statx`, `getrusage`, `statfs`/`fstatfs`, `renameat2` with
  `RENAME_NOREPLACE` and `RENAME_EXCHANGE` (three renames), and
  `socketpair` (an end is two pipes, one each way; `shutdown` changes
  nothing yet). `MADV_FREE` keeps pages as they are (a valid Linux
  answer); `MADV_DONTNEED` still zeroes.
- A piece of a Linux home file is read until whole, never cached with
  zeros; a download is read back and its fingerprint checked again
  before it is kept.
- The world's heap is 1/32 of its memory from 512 MiB (at most 64 MiB;
  4 MiB ran out in Claude Code's second run); the end-of-run line shows
  it. A panic of the Linux world ends the test run at once.

- **Files have times** (decision 193). `stat`, `fstat`, `newfstatat`
  and `statx` give a last-changed time (and the same last-read and
  status-changed times): the time of the change for a Linux home file or
  folder changed since the world started, else the world's start. Before
  this every file said 1970, and Claude Code, which clears away old
  files of its own when it starts, removed its first command's output
  file before reading it (`ENOENT`). A file removed from `/tmp` is told
  in the log ("... removed /home/.tmp/...").
- `faccessat` and `readlinkat` read their path from the folder
  descriptor they are given (they used the current folder).

Claude Code runs with `--debug`: after a wrong step the stand-in asks it
to read the end of its own notes (`~/.claude/debug/<session>.txt`) and
logs the telling lines.

**Where it stands (12 December 2026):** with files carrying times,
Claude Code's whole scripted session passes on GitHub's test machine
(check 152, 151 before step 5i): it runs a shell command inside Alaya, reads the file,
edits it and commits with git, every step checked by the stand-in. Its
shell snapshot still fails (the snapshot script needs commands `/bin`
does not have); the session works without it. The job still allows a
failure while the session settles.

## Private files, handed over one at a time (step 5i, decision 194)

On a side copy, the person's private files in Linux home are invisible
to the Linux world's job (the store's job guard answers "not found" for
them, and leaves them out of listings). When a program Alaya downloads
(one with a guard) names such a file (`open`, `openat`, `stat`,
`newfstatat`, `statx`, `access`, `faccessat`), the world asks the store
`fs::JOB_PRIVATE` (folder and name; the Linux world only, for its own
job) whether a private file of that name is in its folder. If so, the
request waits and the desktop shows a question over the terminal, the
same way as a held connection (`HOLD` with `program_rules::HOLD_FILE` in
the port word and the file's number in the address word). **Hand over**:
the desktop asks the store `fs::JOB_HAND` (Alaya's own programs only),
which adds the file to the job's handed files (kept with the job's
rules, at most 16) and records a change marked `what::HANDED` for the
Linux world in the person's history: that program may have sent it
online. From then on the job sees that one file; reading it marks the
Linux world as having read a private file (decision 27). **Keep back**:
the request is answered "no such file" and the run does not ask about
that file again. The next run asks again.

### Directly, too (step 5l, decision 196)

When the person lets the program work directly in Linux home (no side
copy), there is no store job to hide anything, so the Linux world hides
the private files itself. Each request of a process whose run has a
guard and works directly is answered with Linux home told which files
to hide (`Home::hide`): the person's private files the world may see,
asked from the store with `fs::PRIVATE_FILES` (the Linux world only) at
most once a second, minus those handed over in this run. Hidden files
and folders are "no such file" when named or walked through, left out
of listings, and their names stay taken without saying by what
(creating or renaming onto one is "permission denied"). Naming one asks
the person exactly as on a side copy; **hand over** goes to the store as
`fs::JOB_HAND` with no job, which only records the `what::HANDED` change
(`Store::hand_direct`), and the world keeps the file in the run's guard
from then on. Processes of the same world that the person runs
themselves still see everything; programs Claude Code starts (its shell,
git) belong to its run and see what it sees. (Outside a side copy the
Linux world sees only the Linux home files it made or was given, as any
app; the check gives it the file first, as Alaya's Open window would.)

Check 150 runs the test publisher's program with `private` on a side
copy (held, handed over and read, on record in the history; the next
run held again and kept back), then twice directly (kept back, then
handed over, read and on record). Each run first lists `/home`: the
private file is never listed. Claude Code itself is check 151 and its
working session check 152.

## Next

Claude Code (`/mnt/project-files/os-design/milestone-8b5-plan.md`): a
session with Anthropic's real service by hand; then milestone 9.
