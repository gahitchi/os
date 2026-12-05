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
const VERSION: &str = "1.2.6";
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
    for name in ["llvm-ar", "llvm-ar-20", "llvm-ar-19", "llvm-ar-18"] {
        if Command::new(name)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return name.into();
        }
    }
    "llvm-ar".into()
}

/// musl's headers and libraries for `arch`, built if missing:
/// `<dir>/include`, `<dir>/lib/{crt1.o,crti.o,crtn.o,libc.a}`.
pub fn ensure(arch: Arch) -> Result<PathBuf, String> {
    let base = root().join("build").join("musl");
    let out = base.join(format!("{VERSION}-{}", arch.name()));
    let stamp = out.join("built");
    if stamp.exists() {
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
    sh(Command::new(src.join("configure"))
        .current_dir(&work)
        .arg(format!("--target={target}"))
        .arg(format!("--prefix={}", out.display()))
        .arg("--disable-shared")
        .env("CC", format!("{cc} --target={target}"))
        .env("AR", &ar)
        .env("RANLIB", format!("{ar} s"))
        .env("CFLAGS", "-O2")
        .env_remove("CROSS_COMPILE"))?;
    let jobs = std::thread::available_parallelism().map_or(2, |n| n.get());
    sh(Command::new("make")
        .current_dir(&work)
        .arg(format!("-j{jobs}"))
        .arg("-s")
        .arg("install"))?;
    fs::write(&stamp, VERSION).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&work);
    println!("musl: ready in {}", out.display());
    Ok(out)
}
