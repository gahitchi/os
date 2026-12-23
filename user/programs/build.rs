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
    shared_tests(&cc, &arch, &linux, &out, &copies);
    cxx_tests(&arch, &linux, &out, &copies);
    mesa_tests(&cc, &arch, &linux, &out);
}

/// The 3D library Mesa (milestone 9, step 3b; `ALAYA_MESA`, built by
/// `cargo xtask` from source), which the Linux world shows in `/lib`, and
/// the test program `cube` that draws with it. Without it or musl all are
/// empty files, which the world does not carry.
fn mesa_tests(cc: &str, arch: &str, linux: &Path, out: &Path) {
    println!("cargo:rerun-if-env-changed=ALAYA_MESA");
    let libs = ["libEGL.so.1", "libGLESv2.so.2", "libgallium.so"];
    let prog = out.join("linux-cube");
    let musl = env::var_os("ALAYA_MUSL").map(PathBuf::from);
    let mesa = env::var_os("ALAYA_MESA").map(PathBuf::from);
    let (Some(musl), Some(mesa)) = (musl, mesa) else {
        println!("cargo:warning=no ALAYA_MUSL or ALAYA_MESA: the 3D library is left out");
        println!("cargo:rustc-env=ALAYA_MESA_VERSION=none");
        for f in libs {
            fs::write(out.join(format!("linux-lib-{f}")), []).unwrap();
        }
        fs::write(&prog, []).unwrap();
        return;
    };
    // Its version is part of its driver's name.
    let version = fs::read_to_string(mesa.join("version")).expect("Mesa's version");
    println!("cargo:rustc-env=ALAYA_MESA_VERSION={version}");
    let from = mesa.join("lib");
    println!("cargo:rerun-if-changed={}", from.display());
    for f in libs {
        fs::copy(from.join(f), out.join(format!("linux-lib-{f}"))).expect("Mesa's libraries");
    }
    let lib = musl.join("lib");
    let status = Command::new(cc)
        .arg(format!("--target={arch}-linux-musl"))
        .args(["-nostdinc", "-isystem"])
        .arg(musl.join("include"))
        .arg("-isystem")
        .arg(mesa.join("include"))
        .args([
            "-nostdlib",
            "-O2",
            "-Wall",
            "-Werror",
            "-fPIE",
            "-pie",
            "-fuse-ld=lld",
            "-Wl,--build-id=none",
            "-Wl,--strip-all",
            "-Wl,-z,max-page-size=4096",
            // What Mesa's libraries need of each other is found when the
            // program starts.
            "-Wl,--allow-shlib-undefined",
        ])
        .arg(format!("-Wl,--dynamic-linker=/lib/ld-musl-{arch}.so.1"))
        .arg("-o")
        .arg(&prog)
        .arg(lib.join("Scrt1.o"))
        .arg(lib.join("crti.o"))
        .arg(linux.join("tests").join("cube.c"))
        .arg(from.join("libEGL.so.1"))
        .arg(from.join("libGLESv2.so.2"))
        .arg("-L")
        .arg(&lib)
        .arg("-lc")
        .arg(lib.join("crtn.o"))
        .status()
        .unwrap_or_else(|e| panic!("{cc} (clang and lld build the Linux tests): {e}"));
    assert!(status.success(), "{cc} failed on the Linux test cube");
}

/// Linux test programs in C++ (milestone 9, step 3a), on LLVM's C++
/// library (`ALAYA_CXX`, built by `cargo xtask` from source) and musl.
/// Without either, each is an empty file, which the world does not carry.
const CXX_TESTS: [&str; 1] = ["cxx"];

fn cxx_tests(arch: &str, linux: &Path, out: &Path, copies: &Path) {
    println!("cargo:rerun-if-env-changed=ALAYA_CXX");
    let cxx = env::var("CXX").unwrap_or_else(|_| "clang++".into());
    let musl = env::var_os("ALAYA_MUSL").map(PathBuf::from);
    let libcxx = env::var_os("ALAYA_CXX").map(PathBuf::from);
    for name in CXX_TESTS {
        let elf = out.join(format!("linux-{name}"));
        let (Some(musl), Some(libcxx)) = (&musl, &libcxx) else {
            println!("cargo:warning=no ALAYA_MUSL or ALAYA_CXX: the Linux test {name} is left out");
            fs::write(&elf, []).unwrap();
            continue;
        };
        let lib = musl.join("lib");
        let status = Command::new(&cxx)
            .arg(format!("--target={arch}-linux-musl"))
            .args(["-nostdinc", "-nostdinc++", "-isystem"])
            .arg(libcxx.join("include").join("c++").join("v1"))
            .arg("-isystem")
            .arg(musl.join("include"))
            .args(if arch == "aarch64" {
                &["-mno-outline-atomics"][..]
            } else {
                &[][..]
            })
            .args([
                "-std=c++20",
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
            .arg(linux.join("tests").join(format!("{name}.cpp")))
            .arg(libcxx.join("lib").join("libc++.a"))
            .arg(lib.join("libc.a"))
            // The compiler's helpers (128-bit numbers, ARM's software long
            // double), from Rust's own copy: on ARM the one C programs use
            // (Rust's copy for Linux on ARM asks for Rust's unwinding), on
            // the PC Rust's copy for Linux on musl (the bare one does
            // floating point in software, which C++ code does not).
            .arg(if arch == "aarch64" {
                rust_helpers("aarch64-unknown-none")
            } else {
                rust_helpers("x86_64-unknown-linux-musl")
            })
            .arg(lib.join("crtn.o"))
            .status()
            .unwrap_or_else(|e| panic!("{cxx} (clang++ and lld build the C++ tests): {e}"));
        assert!(status.success(), "{cxx} failed on the Linux test {name}");
        let _ = fs::copy(&elf, copies.join(name));
    }
}

/// The shared libraries the Linux world shows in `/lib`, and the test
/// program `shared` that uses them (milestone 8b, step 2c): a movable
/// program that names musl's loader and needs `libgreet.so` and
/// `libc.so`. Without `ALAYA_MUSL` all are empty files.
fn shared_tests(cc: &str, arch: &str, linux: &Path, out: &Path, copies: &Path) {
    let libc = out.join("linux-lib-libc.so");
    let greet = out.join("linux-lib-libgreet.so");
    let prog = out.join("linux-shared");
    let Some(musl) = env::var_os("ALAYA_MUSL").map(PathBuf::from) else {
        for f in [&libc, &greet, &prog] {
            fs::write(f, []).unwrap();
        }
        return;
    };
    let lib = musl.join("lib");
    fs::copy(lib.join("libc.so"), &libc).expect("musl's libc.so");
    let tests = linux.join("tests");
    let common = |cmd: &mut Command| {
        cmd.arg(format!("--target={arch}-linux-musl"))
            .arg("-nostdinc")
            .arg("-isystem")
            .arg(musl.join("include"))
            .arg("-I")
            .arg(&tests)
            .args([
                "-nostdlib",
                "-O2",
                "-Wall",
                "-Werror",
                "-fuse-ld=lld",
                "-Wl,--build-id=none",
                "-Wl,--strip-all",
                "-Wl,-z,max-page-size=4096",
            ]);
    };
    let run = |cmd: &mut Command, what: &str| {
        let status = cmd
            .status()
            .unwrap_or_else(|e| panic!("{cc} (clang and lld build the Linux tests): {e}"));
        assert!(status.success(), "{cc} failed on {what}");
    };
    let mut c = Command::new(cc);
    common(&mut c);
    c.args(["-fPIC", "-shared", "-Wl,-soname,libgreet.so", "-o"])
        .arg(&greet)
        .arg(tests.join("greet.c"))
        .arg("-L")
        .arg(&lib)
        .arg("-lc");
    run(&mut c, "libgreet.so");
    let mut c = Command::new(cc);
    common(&mut c);
    c.args(["-fPIE", "-pie"])
        .arg(format!("-Wl,--dynamic-linker=/lib/ld-musl-{arch}.so.1"))
        .arg("-o")
        .arg(&prog)
        .arg(lib.join("Scrt1.o"))
        .arg(lib.join("crti.o"))
        .arg(tests.join("shared.c"))
        .arg(&greet)
        .arg("-L")
        .arg(&lib)
        .arg("-lc")
        .arg(lib.join("crtn.o"));
    run(&mut c, "the Linux test shared");
    let _ = fs::copy(&prog, copies.join("shared"));
    let _ = fs::copy(&greet, copies.join("libgreet.so"));
    let _ = fs::copy(&libc, copies.join(format!("ld-musl-{arch}.so.1")));
}

/// Linux test programs built on a real C library (milestone 8b, step
/// 2b): musl, which `cargo xtask` builds from source and names in
/// `ALAYA_MUSL`. Without it (a plain `cargo clippy`), each program is an
/// empty file, which the Linux world does not carry.
const LIBC_TESTS: [&str; 9] = [
    "libc", "pty", "ask", "net", "sends", "mem", "events", "bigfile", "gpu",
];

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
    Some(rust_helpers("aarch64-unknown-none"))
}

/// Rust's compiler helpers library for the Rust target `target`.
fn rust_helpers(target: &str) -> PathBuf {
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let out = Command::new(rustc)
        .args(["--print", "sysroot"])
        .output()
        .expect("rustc --print sysroot");
    let sysroot = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    let dir = sysroot.join("lib/rustlib").join(target).join("lib");
    let found = fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("libcompiler_builtins-") && n.ends_with(".rlib"))
        });
    found.unwrap_or_else(|| panic!("Rust's compiler helpers for {target}"))
}

/// Real Linux programs built from their source by `cargo xtask`
/// (milestone 8b, step 3c), from `ALAYA_PORTS`. Without it, each is an
/// empty file, which the Linux world does not offer.
const PORTS: [&str; 4] = ["bash", "git", "rg", "coreutils"];

fn ports() {
    println!("cargo:rerun-if-env-changed=ALAYA_PORTS");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let dir = env::var_os("ALAYA_PORTS").map(PathBuf::from);
    for name in PORTS {
        let to = out.join(format!("linux-{name}"));
        match &dir {
            Some(d) => {
                let from = d.join(name);
                println!("cargo:rerun-if-changed={}", from.display());
                fs::copy(&from, &to).unwrap_or_else(|e| panic!("{}: {e}", from.display()));
            }
            None => {
                println!("cargo:warning=no ALAYA_PORTS: the Linux program {name} is left out");
                fs::write(&to, []).unwrap();
            }
        }
    }
}

fn main() {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none") {
        println!("cargo:rustc-link-arg=-T{dir}/link.ld");
        println!("cargo:rustc-link-arg=--no-dynamic-linker");
        println!("cargo:rustc-link-arg=-zmax-page-size=0x1000");
        linux_tests(&dir);
        ports();
    }
    println!("cargo:rerun-if-changed=link.ld");
    println!("cargo:rerun-if-env-changed=CC");
}
