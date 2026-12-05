use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

/// The Linux test programs (milestone 8b): ordinary static Linux
/// programs built from `user/linux`, carried by the Linux world. A copy
/// goes to `build/linux-tests/<arch>/`, so the same files can be run on a
/// real Linux machine and their output compared (decision 166).
const LINUX_TESTS: [&str; 6] = ["hello", "sandbox", "crash", "procs", "threads", "signals"];

fn linux_tests(dir: &str) {
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let linux = PathBuf::from(dir).join("..").join("linux");
    println!("cargo:rerun-if-changed={}", linux.display());
    let cc = env::var("CC").unwrap_or_else(|_| "clang".into());
    let copies = PathBuf::from(dir)
        .join("..")
        .join("..")
        .join("build")
        .join("linux-tests")
        .join(&arch);
    let _ = fs::create_dir_all(&copies);
    for name in LINUX_TESTS {
        let elf = out.join(format!("linux-{name}"));
        let status = Command::new(&cc)
            .arg(format!("--target={arch}-linux-gnu"))
            // No C library to call for atomics: on ARM, use the
            // instructions themselves (some clang versions call helpers).
            .args(if arch == "aarch64" {
                &["-mno-outline-atomics"][..]
            } else {
                &[][..]
            })
            .args([
                "-ffreestanding",
                "-nostdlib",
                "-static",
                "-fno-pie",
                "-fno-stack-protector",
                "-fno-builtin",
                "-O2",
                "-Wall",
                "-Werror",
                "-fuse-ld=lld",
                "-Wl,--build-id=none",
                "-o",
            ])
            .arg(&elf)
            .arg(linux.join("rt").join("rt.c"))
            .arg(linux.join("tests").join(format!("{name}.c")))
            .status()
            .unwrap_or_else(|e| panic!("{cc} (clang and lld build the Linux tests): {e}"));
        assert!(status.success(), "{cc} failed on the Linux test {name}");
        let _ = fs::copy(&elf, copies.join(name));
    }
    libc_tests(&cc, &arch, &linux, &out, &copies);
}

/// Linux test programs built on a real C library (milestone 8b, step
/// 2b): musl, which `cargo xtask` builds from source and names in
/// `ALAYA_MUSL`. Without it (a plain `cargo clippy`), each program is an
/// empty file, which the Linux world does not carry.
const LIBC_TESTS: [&str; 1] = ["libc"];

fn libc_tests(cc: &str, arch: &str, linux: &Path, out: &Path, copies: &Path) {
    println!("cargo:rerun-if-env-changed=ALAYA_MUSL");
    let musl = env::var_os("ALAYA_MUSL").map(PathBuf::from);
    for name in LIBC_TESTS {
        let elf = out.join(format!("linux-{name}"));
        let Some(musl) = &musl else {
            println!("cargo:warning=no ALAYA_MUSL: the Linux test {name} is left out");
            fs::write(&elf, []).unwrap();
            continue;
        };
        let lib = musl.join("lib");
        let mut cmd = Command::new(cc);
        cmd.arg(format!("--target={arch}-linux-musl"))
            .arg("-nostdinc")
            .arg("-isystem")
            .arg(musl.join("include"))
            .args([
                "-nostdlib",
                "-static",
                "-fno-pie",
                "-O2",
                "-Wall",
                "-Werror",
                "-fuse-ld=lld",
                "-Wl,--build-id=none",
                "-Wl,--gc-sections",
                "-Wl,--strip-all",
                "-o",
            ])
            .arg(&elf)
            .arg(lib.join("crt1.o"))
            .arg(lib.join("crti.o"))
            .arg(linux.join("tests").join(format!("{name}.c")))
            .arg(lib.join("libc.a"));
        // 128-bit floating point (C's long double on ARM) is done in
        // software by helpers a C compiler brings along. Rust brings the
        // same helpers for every processor it builds for.
        if let Some(helpers) = builtins(arch) {
            cmd.arg(helpers);
        }
        let status = cmd
            .arg(lib.join("crtn.o"))
            .status()
            .unwrap_or_else(|e| panic!("{cc} (clang and lld build the Linux tests): {e}"));
        assert!(status.success(), "{cc} failed on the Linux test {name}");
        let _ = fs::copy(&elf, copies.join(name));
    }
}

/// Rust's own copy of the compiler helpers for `arch`, where C programs
/// need them (ARM's software long double).
fn builtins(arch: &str) -> Option<PathBuf> {
    if arch != "aarch64" {
        return None;
    }
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let out = Command::new(rustc)
        .args(["--print", "sysroot"])
        .output()
        .expect("rustc --print sysroot");
    let sysroot = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    let dir = sysroot.join("lib/rustlib/aarch64-unknown-none/lib");
    let found = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("libcompiler_builtins-") && n.ends_with(".rlib"))
        });
    Some(found.expect("Rust's compiler helpers for aarch64-unknown-none"))
}

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        println!("cargo:rustc-link-arg=-T{dir}/link.ld");
        println!("cargo:rustc-link-arg=--no-dynamic-linker");
        println!("cargo:rustc-link-arg=-zmax-page-size=0x1000");
        linux_tests(&dir);
    }
    println!("cargo:rerun-if-changed=link.ld");
    println!("cargo:rerun-if-env-changed=CC");
}
