// SPDX-License-Identifier: GPL-3.0-only
//! The C++ library for Linux programs (milestone 9, step 3a): LLVM's
//! libc++, with its exception support (libc++abi) and the unwinder that
//! walks back through calls when an exception is thrown (libunwind),
//! built from LLVM's source for each processor family on our musl, at
//! one fixed version checked by its fingerprint (SHA-256).
//!
//! Big Linux programs are written in C++: the 3D library Mesa (step 3b)
//! is one. The three libraries are joined into one `libc++.a`, built so
//! that it can also go inside a shared library (position independent),
//! as Mesa's drivers are.
//!
//! The source is Ubuntu's copy of the LLVM 18.1.8 release (the same
//! version as the C compiler on GitHub's machines); only the parts the
//! three libraries need are unpacked. A copy placed by hand in
//! `build/downloads/` is used as is (after the same check).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use crate::{Arch, musl, ports, root, sh};

/// LLVM release the C++ library comes from. Bump deliberately, never
/// float.
pub const VERSION: &str = "18.1.8";
const FILE: &str = "llvm-toolchain-18_18.1.8.orig.tar.xz";
const SHA256: &str = "260836e9aefe43fa0f3065c5cc5d502a52e1c4cf03396c1982ddc886f912cbc7";
const SOURCES: [&str; 1] = [
    "http://archive.ubuntu.com/ubuntu/pool/main/l/llvm-toolchain-18/llvm-toolchain-18_18.1.8.orig.tar.xz",
];
/// The folder the archive unpacks into.
const DIR: &str = "llvm-toolchain-18_18.1.8";
/// The parts of LLVM's source the three libraries are built from.
const PARTS: [&str; 7] = [
    "*/runtimes/*",
    "*/libcxx/*",
    "*/libcxxabi/*",
    "*/libunwind/*",
    "*/cmake/*",
    "*/llvm/utils/llvm-lit/*",
    "*/llvm/utils/lit/*",
];

/// What a finished build says about itself; a build that says anything
/// else is redone.
fn stamp() -> String {
    format!("libc++ {VERSION} static pic musl {} (2)", musl::VERSION)
}

/// How the three libraries are built. Only static libraries, joined into
/// one; no tests or benchmarks. musl has no helper for per-thread
/// objects' clean-up (`__cxa_thread_atexit_impl`), so libc++abi uses its
/// own. The compiler's helpers are not asked for by name (no libgcc on
/// musl): programs link Rust's copy of them.
const OPTIONS: [&str; 30] = [
    "-DCMAKE_BUILD_TYPE=Release",
    "-DCMAKE_INSTALL_MESSAGE=NEVER",
    "-DCMAKE_SYSTEM_NAME=Linux",
    "-DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY",
    "-DCMAKE_POSITION_INDEPENDENT_CODE=ON",
    "-DLLVM_ENABLE_RUNTIMES=libunwind;libcxxabi;libcxx",
    "-DLLVM_INCLUDE_TESTS=OFF",
    "-DLIBCXX_HAS_MUSL_LIBC=ON",
    "-DLIBCXX_ENABLE_SHARED=OFF",
    "-DLIBCXXABI_ENABLE_SHARED=OFF",
    "-DLIBUNWIND_ENABLE_SHARED=OFF",
    "-DLIBCXXABI_USE_LLVM_UNWINDER=ON",
    "-DLIBCXXABI_ENABLE_STATIC_UNWINDER=ON",
    "-DLIBCXXABI_STATICALLY_LINK_UNWINDER_IN_STATIC_LIBRARY=ON",
    "-DLIBCXX_ENABLE_STATIC_ABI_LIBRARY=ON",
    "-DLIBCXX_STATICALLY_LINK_ABI_IN_STATIC_LIBRARY=ON",
    "-DLIBCXXABI_HAS_CXA_THREAD_ATEXIT_IMPL=OFF",
    "-DLIBCXX_USE_COMPILER_RT=ON",
    "-DLIBCXXABI_USE_COMPILER_RT=ON",
    "-DLIBUNWIND_USE_COMPILER_RT=ON",
    "-DLIBCXX_INCLUDE_BENCHMARKS=OFF",
    "-DLIBCXX_INCLUDE_TESTS=OFF",
    "-DLIBCXXABI_INCLUDE_TESTS=OFF",
    // musl has threads, clocks and the loader's calls in its one libc:
    // no extra libraries named inside the objects (lld would look for
    // libpthread.a, librt.a and libdl.a).
    "-DLIBCXX_HAS_PTHREAD_LIB=OFF",
    "-DLIBCXX_HAS_RT_LIB=OFF",
    "-DLIBCXX_HAS_ATOMIC_LIB=OFF",
    "-DLIBCXXABI_HAS_PTHREAD_LIB=OFF",
    "-DLIBCXXABI_HAS_DL_LIB=OFF",
    "-DLIBUNWIND_HAS_PTHREAD_LIB=OFF",
    "-DLIBUNWIND_HAS_DL_LIB=OFF",
];

/// The C++ library for `arch`, built if missing: `<dir>/include/c++/v1`
/// and `<dir>/lib/libc++.a` (libc++, libc++abi and libunwind in one).
pub fn ensure(arch: Arch, musl_dir: &std::path::Path) -> Result<PathBuf, String> {
    let base = root().join("build").join("cxx");
    let out = base.join(format!("{VERSION}-{}", arch.name()));
    let stamp_file = out.join("built");
    if fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp()) {
        return Ok(out);
    }
    let tar = ports::fetch("libc++", VERSION, FILE, SHA256, &SOURCES)?;
    let src = base.join(DIR);
    if !src.join("runtimes").join("CMakeLists.txt").exists() {
        fs::create_dir_all(&base).map_err(|e| e.to_string())?;
        println!("libc++: unpacking LLVM's source (the C++ library's parts only)");
        sh(Command::new("tar")
            .arg("xJf")
            .arg(&tar)
            .arg("-C")
            .arg(&base)
            .arg("--wildcards")
            .args(PARTS))?;
    }
    let work = base.join(format!("work-{}", arch.name()));
    let _ = fs::remove_dir_all(&work);
    let _ = fs::remove_dir_all(&out);
    println!(
        "libc++: building the C++ library {VERSION} for {} (a minute or two)",
        arch.name()
    );
    let target = format!("{}-linux-musl", arch.name());
    let cc = std::env::var("CC").unwrap_or_else(|_| "clang".into());
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "clang++".into());
    // The few Linux kernel names musl does not carry (futexes).
    let extra = format!("-isystem {}", root().join("user/linux/include").display());
    let flags = if arch == Arch::Aarch64 {
        format!("{extra} -mno-outline-atomics")
    } else {
        extra
    };
    sh(Command::new("cmake")
        .arg("-G")
        .arg("Ninja")
        .arg("-S")
        .arg(src.join("runtimes"))
        .arg("-B")
        .arg(&work)
        .arg(format!("-DCMAKE_INSTALL_PREFIX={}", out.display()))
        .arg(format!("-DCMAKE_C_COMPILER={cc}"))
        .arg(format!("-DCMAKE_CXX_COMPILER={cxx}"))
        .arg(format!("-DCMAKE_ASM_COMPILER={cc}"))
        .arg(format!("-DCMAKE_C_COMPILER_TARGET={target}"))
        .arg(format!("-DCMAKE_CXX_COMPILER_TARGET={target}"))
        .arg(format!("-DCMAKE_ASM_COMPILER_TARGET={target}"))
        .arg(format!("-DCMAKE_SYSROOT={}", musl_dir.display()))
        .arg(format!("-DCMAKE_AR={}", which(&musl::llvm_tool("ar"))))
        .arg(format!(
            "-DCMAKE_RANLIB={}",
            which(&musl::llvm_tool("ranlib"))
        ))
        .arg(format!("-DCMAKE_C_FLAGS={flags}"))
        .arg(format!("-DCMAKE_CXX_FLAGS={flags}"))
        .args(OPTIONS)
        .arg("--log-level=WARNING"))?;
    sh(Command::new("ninja")
        .arg("-C")
        .arg(&work)
        .arg("--quiet")
        .arg("install"))?;
    if !out.join("lib").join("libc++.a").exists() {
        return Err(format!("libc++: no libc++.a in {}", out.display()));
    }
    fs::write(&stamp_file, stamp()).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&work);
    println!("libc++: ready in {}", out.display());
    Ok(out)
}

/// The full path of the program `name` (cmake wants one for its tools).
fn which(name: &str) -> String {
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {name}"))
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| name.to_string())
}

/// The compiler's helpers C++ code calls (128-bit numbers, ARM's
/// software long double), from Rust's own copy: on ARM the one C programs
/// use, on the PC Rust's copy for Linux on musl (the bare one does
/// floating point in software).
pub fn helpers(arch: Arch) -> Result<PathBuf, String> {
    match musl::rust_builtins(arch)? {
        Some(rlib) => Ok(rlib),
        None => musl::builtins_of("x86_64-unknown-linux-musl"),
    }
}
