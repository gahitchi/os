// SPDX-License-Identifier: GPL-3.0-only
//! Real Linux programs for the Linux world (milestone 8b, step 3c): each
//! built from its source, at one fixed version checked by its fingerprint
//! (SHA-256), as an ordinary static Linux program on musl. Alaya carries
//! them in `/bin`, beside its own test programs.
//!
//! The first is GNU bash. Sources come from Ubuntu's archive, which keeps
//! each upstream release unchanged as its "orig" file; a copy placed by
//! hand in `build/downloads/` is used as is (after the same check), for
//! machines that cannot download.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Arch, musl, root, sh};

/// A program built from someone else's source.
struct Port {
    name: &'static str,
    version: &'static str,
    /// The archive's file name, its SHA-256, and where it may come from.
    file: &'static str,
    sha256: &'static str,
    sources: &'static [&'static str],
    /// The folder the archive unpacks into.
    dir: &'static str,
    how: How,
}

/// How a port is built.
enum How {
    /// `configure` with these options, then `make <name>`.
    Configure(&'static [&'static str]),
    /// `make <name>` with these settings (no `configure`).
    Make(&'static [&'static str]),
    /// A Rust program from crates.io, built by cargo with the versions
    /// of everything it uses fixed by its own `Cargo.lock` (each checked
    /// by its fingerprint there). Each (file, text, replacement) edit is
    /// made to its source first; then the parts (cargo "features") it is
    /// built with, all of its own when empty.
    Cargo(
        &'static [(&'static str, &'static str, &'static str)],
        &'static [&'static str],
    ),
    /// A library for the ports after it: these C files of its folder
    /// become `lib<name>.a`, its headers go to `include/`.
    Library(&'static [&'static str], &'static [&'static str]),
}

/// The programs. Bump a version deliberately, with its new fingerprint;
/// never float.
const PORTS: [Port; 5] = [
    Port {
        name: "bash",
        version: "5.3",
        file: "bash-5.3.orig.tar.xz",
        sha256: "a70de6bb41f5e192534a5a1836b1d7fad9a8d4818a6e1506d70f38441552c17a",
        sources: &["http://archive.ubuntu.com/ubuntu/pool/main/b/bash/bash_5.3.orig.tar.xz"],
        dir: "bash-5.3",
        // Its own memory manager assumes things about sbrk a small C library
        // need not promise; musl's is used instead. No translations, and its
        // own small terminal library instead of curses.
        how: How::Configure(&[
            "--without-bash-malloc",
            "--disable-nls",
            "--enable-static-link",
            "--without-curses",
        ]),
    },
    // git keeps its objects compressed with zlib (Debian's copy of the
    // release, without the parts that are not free software).
    Port {
        name: "z",
        version: "1.3",
        file: "zlib-1.3.dfsg.orig.tar.xz",
        sha256: "5eea0322c1c21c75cad3b607ac1c43ff5c71e014b8ac4a34300b5e2b80d02e70",
        sources: &["http://archive.ubuntu.com/ubuntu/pool/main/z/zlib/zlib_1.3.dfsg.orig.tar.xz"],
        dir: "zlib-1.3.dfsg",
        how: How::Library(
            &[
                "adler32", "crc32", "deflate", "infback", "inffast", "inflate", "inftrees",
                "trees", "zutil", "compress", "uncompr", "gzclose", "gzlib", "gzread", "gzwrite",
            ],
            &["zlib.h", "zconf.h"],
        ),
    },
    // git without the parts that reach the network or need other
    // languages (for now): its own commands, built into one program.
    Port {
        name: "git",
        version: "2.51.0",
        file: "git-2.51.0.orig.tar.xz",
        sha256: "60a7c2251cc2e588d5cd87bae567260617c6de0c22dca9cdbfc4c7d2b8990b62",
        sources: &["http://archive.ubuntu.com/ubuntu/pool/main/g/git/git_2.51.0.orig.tar.xz"],
        dir: "git-2.51.0",
        how: How::Make(&[
            "NO_OPENSSL=1",
            "NO_CURL=1",
            "NO_EXPAT=1",
            "NO_GETTEXT=1",
            "NO_TCLTK=1",
            "NO_PERL=1",
            "NO_PYTHON=1",
            "NO_ICONV=1",
            "NO_REGEX=NeedsStartEnd",
            "uname_S=Linux",
            "prefix=/",
            "gitexecdir=/bin",
        ]),
    },
    // ripgrep, the fast search tool, in Rust.
    Port {
        name: "rg",
        version: "16.0.0",
        file: "ripgrep-16.0.0.crate",
        sha256: "bc0622e53bb9c097500ebbd2db7f00e4ec332cd1a2432cad3f127ee21655f41b",
        sources: &["https://static.crates.io/crates/ripgrep/ripgrep-16.0.0.crate"],
        dir: "ripgrep-16.0.0",
        // On musl it would bring its own memory manager (jemalloc), built
        // from C with a configure that cannot cross processors; musl's
        // own is used, as on any other system.
        how: How::Cargo(
            &[
                (
                    "Cargo.toml",
                    "all(target_env = \"musl\", target_pointer_width = \"64\")",
                    "any()",
                ),
                (
                    "crates/core/main.rs",
                    "all(target_env = \"musl\", target_pointer_width = \"64\")",
                    "any()",
                ),
            ],
            &[],
        ),
    },
    // The everyday commands (ls, cp, mv, cat, sort, ...), from the uutils
    // project: GNU's coreutils written again in Rust (MIT licence), in one
    // program that acts as the command it is started as (step 5j,
    // decision 195). Its first tier: the commands every system has, and
    // a few more (env, kill, timeout, ...).
    Port {
        name: "coreutils",
        version: "0.13.0",
        file: "coreutils-0.13.0.crate",
        sha256: "0c36f1cd46a6a46d40ccfa4fdcabd0beb3097c5abc1c4357d4bbb5a92bb6224e",
        sources: &["https://static.crates.io/crates/coreutils/coreutils-0.13.0.crate"],
        dir: "coreutils-0.13.0",
        how: How::Cargo(&[], &["feat_Tier1"]),
    },
];

/// Answers for what `configure` would have to run a program to find out
/// (it cannot when building for another machine): how musl on Linux
/// behaves. Without them bash guesses wrong, e.g. it would bring its own
/// getcwd.
const MUSL_ANSWERS: [(&str, &str); 16] = [
    ("bash_cv_getcwd_malloc", "yes"),
    ("bash_cv_wexitstatus_offset", "8"),
    ("bash_cv_func_snprintf", "yes"),
    ("bash_cv_func_vsnprintf", "yes"),
    ("bash_cv_printf_a_format", "yes"),
    ("bash_cv_sys_named_pipes", "present"),
    ("bash_cv_unusable_rtsigs", "no"),
    ("bash_cv_dup2_broken", "no"),
    ("bash_cv_opendir_not_robust", "no"),
    ("bash_cv_ulimit_maxfds", "yes"),
    ("bash_cv_must_reinstall_sighandlers", "no"),
    ("bash_cv_func_sigsetjmp", "present"),
    ("bash_cv_job_control_missing", "present"),
    ("bash_cv_wcontinued_broken", "no"),
    ("bash_cv_func_strcoll_broken", "no"),
    ("bash_cv_getenv_redef", "yes"),
];

/// What a finished build says about itself: anything else is redone.
fn stamp(p: &Port) -> String {
    format!("{} {} static musl {} (2)", p.name, p.version, musl::VERSION)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The source archive of `p`, downloaded once and checked every time.
fn tarball(p: &Port) -> Result<PathBuf, String> {
    fetch(p.name, p.version, p.file, p.sha256, p.sources)
}

/// `file` (part of `name` at `version`), downloaded once into
/// `build/downloads/` from the first of `sources` that gives a copy with
/// SHA-256 `sha256`, and checked every time.
pub fn fetch(
    name: &str,
    version: &str,
    file: &str,
    sha256: &str,
    sources: &[&str],
) -> Result<PathBuf, String> {
    let dir = root().join("build").join("downloads");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(file);
    let checked =
        |path: &Path| fs::read(path).is_ok_and(|d| hex(&alaya_crypto::sha256(&d)) == sha256);
    if checked(&path) {
        return Ok(path);
    }
    for url in sources {
        println!("{name}: downloading {url}");
        let part = path.with_extension("part");
        let ok = Command::new("curl")
            .args(["-fsSL", "--retry", "3", "--max-time", "600", "-o"])
            .arg(&part)
            .arg(url)
            .status()
            .is_ok_and(|s| s.success());
        if ok && checked(&part) {
            fs::rename(&part, &path).map_err(|e| e.to_string())?;
            return Ok(path);
        }
        let _ = fs::remove_file(&part);
        println!("{name}: no good copy from {url}");
    }
    Err(format!(
        "could not get {name} {version} with SHA-256 {sha256}; place {file} in {}",
        dir.display()
    ))
}

/// Build `p` for `arch` into `out/<name>`, unless already there.
fn build(p: &Port, arch: Arch, musl_dir: &Path, out: &Path) -> Result<(), String> {
    let stamp_file = out.join(format!("{}.built", p.name));
    let program = out.join(p.name);
    if fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp(p)) {
        return Ok(());
    }
    let tar = tarball(p)?;
    let work = root()
        .join("build")
        .join("ports")
        .join(format!("work-{}-{}", p.name, arch.name()));
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    sh(Command::new("tar").arg("xf").arg(&tar).arg("-C").arg(&work))?;
    let src = work.join(p.dir);
    println!(
        "{}: building {} {} for {} (a minute or two)",
        p.name,
        p.name,
        p.version,
        arch.name()
    );
    let target = format!("{}-linux-musl", arch.name());
    let lib = musl_dir.join("lib");
    let cc = std::env::var("CC").unwrap_or_else(|_| "clang".into());
    // A plain static Linux program on our musl: its headers only, and
    // at the link its start files, the library and (on ARM) Rust's
    // software long double helpers.
    let mut libs = format!(
        "{} {}",
        lib.join("libc.a").display(),
        lib.join("crtn.o").display()
    );
    if let Some(rlib) = musl::rust_builtins(arch)? {
        libs = format!(
            "{} {} {}",
            lib.join("libc.a").display(),
            rlib.display(),
            lib.join("crtn.o").display()
        );
    }
    let ar = musl::llvm_tool("ar");
    let cc = format!(
        "{cc} --target={target} -nostdinc -isystem {} -isystem {}",
        musl_dir.join("include").display(),
        out.join("include").display()
    );
    let ldflags = format!(
        "-nostdlib -static -fuse-ld=lld -Wl,--build-id=none {} {} -L{}",
        lib.join("crt1.o").display(),
        lib.join("crti.o").display(),
        out.join("lib").display()
    );
    let jobs = std::thread::available_parallelism().map_or(2, |n| n.get());
    match p.how {
        How::Configure(options) => {
            sh(Command::new(src.join("configure"))
                .current_dir(&src)
                .arg(format!("--host={target}"))
                .arg(format!("--build={}-pc-linux-gnu", std::env::consts::ARCH))
                .args(options)
                .env("CC", &cc)
                .env("CFLAGS", "-O2 -w")
                .env("LDFLAGS", &ldflags)
                .env("LIBS", &libs)
                .env("AR", &ar)
                .env("RANLIB", musl::llvm_tool("ranlib"))
                // Its helpers that run while it builds are for this machine.
                .env("CC_FOR_BUILD", "cc")
                // What configure cannot try out on another machine, as
                // musl on Linux does it.
                .envs(MUSL_ANSWERS.iter().copied())
                .env_remove("CROSS_COMPILE"))?;
            sh(Command::new("make")
                .current_dir(&src)
                .arg(format!("-j{jobs}"))
                .arg("-s")
                .arg(p.name))?;
        }
        How::Make(settings) => {
            sh(Command::new("make")
                .current_dir(&src)
                .arg(format!("-j{jobs}"))
                .arg("-s")
                .arg(p.name)
                .arg(format!("CC={cc}"))
                .arg(format!("AR={ar}"))
                .arg("CFLAGS=-O2 -w")
                .arg(format!("LDFLAGS={ldflags}"))
                .arg(format!("EXTLIBS=-lz {libs}"))
                .args(settings)
                .env_remove("CROSS_COMPILE"))?;
        }
        How::Cargo(edits, features) => {
            for (file, from, to) in edits {
                let f = src.join(file);
                let text = fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?;
                if !text.contains(from) {
                    return Err(format!("{}: {} no longer says {from}", p.name, f.display()));
                }
                fs::write(&f, text.replace(from, to)).map_err(|e| e.to_string())?;
            }
            // Its own workspace, not Alaya's (it is built inside Alaya's
            // folder).
            let manifest = src.join("Cargo.toml");
            let mut text = fs::read_to_string(&manifest).map_err(|e| e.to_string())?;
            text.push_str("\n[workspace]\n");
            fs::write(&manifest, text).map_err(|e| e.to_string())?;
            let rust_target = format!("{}-unknown-linux-musl", arch.name());
            let mut cmd = Command::new("cargo");
            for (k, _) in std::env::vars() {
                if k.starts_with("CARGO") || k.starts_with("RUST") {
                    cmd.env_remove(k);
                }
            }
            cmd.args(["build", "--release", "--locked", "--quiet", "--target"])
                .arg(&rust_target);
            if !features.is_empty() {
                cmd.arg("--no-default-features")
                    .arg("--features")
                    .arg(features.join(","));
            }
            // A few of the crates it uses bring small C parts (fast
            // fingerprints): built by clang against our musl, keeping
            // clang's own processor headers (`-nostdlibinc`).
            let under = rust_target.replace('-', "_");
            cmd.env(format!("CC_{under}"), "clang")
                .env(format!("AR_{under}"), &ar)
                .env(
                    format!("CFLAGS_{under}"),
                    format!(
                        "--target={target} -nostdlibinc -isystem {}",
                        musl_dir.join("include").display()
                    ),
                );
            sh(cmd
                .current_dir(&src)
                .arg("--target-dir")
                .arg(work.join("target"))
                // Fixed addresses, no names, Rust's own linker: a plain
                // static Linux program like the others.
                .env(
                    "RUSTFLAGS",
                    "-C relocation-model=static -C strip=symbols -C linker=rust-lld",
                )
                .env("CARGO_PROFILE_RELEASE_DEBUG", "0"))?;
            fs::create_dir_all(out).map_err(|e| e.to_string())?;
            fs::copy(
                work.join("target")
                    .join(&rust_target)
                    .join("release")
                    .join(p.name),
                &program,
            )
            .map_err(|e| e.to_string())?;
            fs::write(&stamp_file, stamp(p)).map_err(|e| e.to_string())?;
            let _ = fs::remove_dir_all(&work);
            println!("{}: ready in {}", p.name, program.display());
            return Ok(());
        }
        How::Library(files, headers) => {
            let mut objects = Vec::new();
            for f in files {
                let o = src.join(format!("{f}.o"));
                sh(Command::new("sh")
                    .arg("-c")
                    .arg(format!(
                        "{cc} -O2 -w -DHAVE_UNISTD_H -c {f}.c -o {}",
                        o.display()
                    ))
                    .current_dir(&src))?;
                objects.push(o);
            }
            for d in ["include", "lib"] {
                fs::create_dir_all(out.join(d)).map_err(|e| e.to_string())?;
            }
            let a = out.join("lib").join(format!("lib{}.a", p.name));
            let _ = fs::remove_file(&a);
            sh(Command::new(&ar).arg("rcs").arg(&a).args(&objects))?;
            for h in headers {
                fs::copy(src.join(h), out.join("include").join(h)).map_err(|e| e.to_string())?;
            }
            fs::write(&stamp_file, stamp(p)).map_err(|e| e.to_string())?;
            let _ = fs::remove_dir_all(&work);
            println!("{}: library ready", p.name);
            return Ok(());
        }
    }
    fs::create_dir_all(out).map_err(|e| e.to_string())?;
    sh(Command::new(musl::llvm_tool("strip"))
        .arg("--strip-all")
        .arg("-o")
        .arg(&program)
        .arg(src.join(p.name)))?;
    fs::write(&stamp_file, stamp(p)).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&work);
    println!("{}: ready in {}", p.name, program.display());
    Ok(())
}

/// Every port for `arch`, built if missing: the folder that holds them.
pub fn ensure(arch: Arch, musl_dir: &Path) -> Result<PathBuf, String> {
    let out = root().join("build").join("ports").join(arch.name());
    for p in &PORTS {
        build(p, arch, musl_dir, &out)?;
    }
    Ok(out)
}
