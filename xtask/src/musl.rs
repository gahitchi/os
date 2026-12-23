// SPDX-License-Identifier: GPL-3.0-only
//! The C library for Linux programs (milestone 8b, step 2b): musl, built
//! from its source for each processor family, at one fixed version
//! checked by its fingerprint (SHA-256). Linux test programs built with
//! it are ordinary Linux programs, as people's own programs are.
//!
//! The source comes from musl's own site; Ubuntu's archive keeps the
//! same file and is tried second. Either way the fingerprint must match,
//! so a changed file is never built. A copy placed by hand in
//! `build/downloads/` is used as is (after the same check), for machines
//! that cannot download.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Arch, root, sh};

/// musl release used for Linux programs. Bump deliberately, never float.
pub const VERSION: &str = "1.2.6";
/// SHA-256 of `musl-1.2.6.tar.gz`.
const SHA256: &str = "d585fd3b613c66151fc3249e8ed44f77020cb5e6c1e635a616d3f9f82460512a";
const SOURCES: [&str; 2] = [
    "https://musl.libc.org/releases/musl-1.2.6.tar.gz",
    "http://archive.ubuntu.com/ubuntu/pool/universe/m/musl/musl_1.2.6.orig.tar.gz",
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn checked(path: &Path) -> bool {
    fs::read(path).is_ok_and(|data| hex(&alaya_crypto::sha256(&data)) == SHA256)
}

/// The source archive, downloaded once and checked every time.
fn tarball() -> Result<PathBuf, String> {
    let dir = root().join("build").join("downloads");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let path = dir.join(format!("musl-{VERSION}.tar.gz"));
    if checked(&path) {
        return Ok(path);
    }
    for url in SOURCES {
        println!("musl: downloading {url}");
        let part = path.with_extension("part");
        let ok = Command::new("curl")
            .args(["-fsSL", "--retry", "3", "--max-time", "300", "-o"])
            .arg(&part)
            .arg(url)
            .status()
            .is_ok_and(|s| s.success());
        if ok && checked(&part) {
            fs::rename(&part, &path).map_err(|e| e.to_string())?;
            return Ok(path);
        }
        let _ = fs::remove_file(&part);
        println!("musl: no good copy from {url}");
    }
    Err(format!(
        "could not get musl {VERSION} with SHA-256 {SHA256}; place musl-{VERSION}.tar.gz in {}",
        dir.display()
    ))
}

/// The first archiver found: musl's objects are for the target processor,
/// which LLVM's archiver handles whatever the host is.
fn archiver() -> String {
    llvm_tool("ar")
}

/// LLVM's tool `name` (ar, strip...), under its plain name or a
/// versioned one.
pub fn llvm_tool(name: &str) -> String {
    let plain = format!("llvm-{name}");
    for name in [
        plain.clone(),
        format!("{plain}-20"),
        format!("{plain}-19"),
        format!("{plain}-18"),
    ] {
        if Command::new(&name)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return name;
        }
    }
    plain
}

/// What a finished build says about itself; a build that says anything
/// else is redone.
const STAMP: &str = "1.2.6 static+shared";

/// Rust's own copy of the compiler helpers for `arch`, where C code
/// needs them (ARM's 128-bit long double is done in software).
pub fn rust_builtins(arch: Arch) -> Result<Option<PathBuf>, String> {
    if arch != Arch::Aarch64 {
        return Ok(None);
    }
    builtins_of("aarch64-unknown-none").map(Some)
}

/// Rust's compiler helpers library for the Rust target `target`.
pub fn builtins_of(target: &str) -> Result<PathBuf, String> {
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let out = Command::new(rustc)
        .args(["--print", "sysroot"])
        .output()
        .map_err(|e| format!("rustc --print sysroot: {e}"))?;
    let sysroot = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let dir = sysroot.join("lib/rustlib").join(target).join("lib");
    let found = fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("libcompiler_builtins-") && n.ends_with(".rlib"))
        });
    found.ok_or_else(|| format!("no compiler helpers in {}", dir.display()))
}

/// musl's headers and libraries for `arch`, built if missing:
/// `<dir>/include`, `<dir>/lib/{crt1.o,Scrt1.o,crti.o,crtn.o,libc.a}`
/// for programs that carry the library inside them, and
/// `<dir>/lib/libc.so` for programs that share it (milestone 8b, step
/// 2c). musl's `libc.so` is also the program that loads them (the
/// "dynamic linker", `/lib/ld-musl-<arch>.so.1` on Linux).
pub fn ensure(arch: Arch) -> Result<PathBuf, String> {
    let base = root().join("build").join("musl");
    let out = base.join(format!("{VERSION}-{}", arch.name()));
    let stamp = out.join("built");
    if fs::read_to_string(&stamp).is_ok_and(|s| s == STAMP) {
        return Ok(out);
    }
    let tar = tarball()?;
    let src = base.join(format!("musl-{VERSION}"));
    if !src.join("configure").exists() {
        fs::create_dir_all(&base).map_err(|e| e.to_string())?;
        sh(Command::new("tar")
            .arg("xzf")
            .arg(&tar)
            .arg("-C")
            .arg(&base))?;
    }
    let work = base.join(format!("work-{}", arch.name()));
    let _ = fs::remove_dir_all(&work);
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    println!(
        "musl: building the C library {VERSION} for {} (about a minute)",
        arch.name()
    );
    let cc = env::var("CC").unwrap_or_else(|_| "clang".into());
    let target = format!("{}-linux-musl", arch.name());
    let ar = archiver();
    // The helpers a C compiler's own runtime library would bring: our
    // complex multiplication, and on ARM Rust's software long double.
    // musl's shared library needs them inside it (`LIBCC`).
    let helper = work.join("complex.o");
    sh(Command::new(&cc)
        .arg(format!("--target={target}"))
        .args([
            "-O2",
            "-fPIC",
            "-ffreestanding",
            "-fno-builtin",
            "-Wall",
            "-Werror",
            "-c",
        ])
        .arg(root().join("user/linux/musl/complex.c"))
        .arg("-o")
        .arg(&helper))?;
    let mut libcc = helper.display().to_string();
    if let Some(rlib) = rust_builtins(arch)? {
        libcc.push(' ');
        libcc.push_str(&rlib.display().to_string());
    }
    sh(Command::new(src.join("configure"))
        .current_dir(&work)
        .arg(format!("--target={target}"))
        .arg(format!("--prefix={}", out.display()))
        // The loader's link stays inside the build, not in /lib.
        .arg(format!("--syslibdir={}", out.join("lib").display()))
        .env("CC", format!("{cc} --target={target}"))
        .env("AR", &ar)
        .env("RANLIB", format!("{ar} s"))
        .env("CFLAGS", "-O2")
        .env("LDFLAGS", "-fuse-ld=lld")
        .env("LIBCC", &libcc)
        .env_remove("CROSS_COMPILE"))?;
    let jobs = std::thread::available_parallelism().map_or(2, |n| n.get());
    sh(Command::new("make")
        .current_dir(&work)
        .arg(format!("-j{jobs}"))
        .arg("-s")
        .arg("install"))?;
    // The shared library goes into every Linux world: without the names
    // only a debugger needs, it is a sixth smaller.
    sh(Command::new(llvm_tool("strip"))
        .arg("--strip-all")
        .arg(out.join("lib").join("libc.so")))?;
    fs::write(&stamp, STAMP).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&work);
    println!("musl: ready in {}", out.display());
    Ok(out)
}
