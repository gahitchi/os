// SPDX-License-Identifier: GPL-3.0-only
//! The 3D library for Linux programs (milestone 9, step 3b): Mesa, which
//! Linux programs and games draw with (OpenGL ES through EGL), built from
//! its source for each processor family on our musl and LLVM's C++
//! library, at one fixed version checked by its fingerprint (SHA-256).
//!
//! Of Mesa's many card drivers only `virgl` is built: it hands the
//! drawing to the screen card's 3D part, which Alaya's Linux world offers
//! as a render node (step 9-2). No software drawing, no window systems
//! yet (programs draw into pictures; windows come with step 9-5).
//!
//! Three shared libraries come out, which the Linux world shows in
//! `/lib`: `libEGL.so.1`, `libGLESv2.so.2` and the driver both use,
//! `libgallium-<version>.so`. The kernel-request helper library libdrm is
//! inside them.
//!
//! Mesa is built with Meson, a build tool written in Python, and parts of
//! its source are written by Python scripts of its own: that is Mesa's
//! choice, nothing of Alaya's is in Python here. Meson comes from its own
//! release, checked in the same way.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{Arch, cxx, musl, ports, root, sh};

/// Mesa release. Bump deliberately, never float.
pub const VERSION: &str = "26.3.2";
const MESA: Source = Source {
    name: "mesa",
    version: VERSION,
    file: "mesa_26.3.2.orig.tar.xz",
    sha256: "a517285df253e605b5f5cb3ed600c2b2d44540e32ce46aa118d244bec89b103d",
    from: &[
        "http://archive.ubuntu.com/ubuntu/pool/main/m/mesa/mesa_26.3.2.orig.tar.xz",
        "https://launchpad.net/ubuntu/+archive/primary/+files/mesa_26.3.2.orig.tar.xz",
        "https://archive.mesa3d.org/mesa-26.3.2.tar.xz",
    ],
};
const LIBDRM: Source = Source {
    name: "libdrm",
    version: "2.4.134",
    file: "libdrm_2.4.134.orig.tar.xz",
    sha256: "ac5e74d157830eb8bee44c6a6bf3ad49774ef0dd2a72bdad74a8f20308b52a95",
    from: &[
        "http://archive.ubuntu.com/ubuntu/pool/main/libd/libdrm/libdrm_2.4.134.orig.tar.xz",
        "https://launchpad.net/ubuntu/+archive/primary/+files/libdrm_2.4.134.orig.tar.xz",
        "https://dri.freedesktop.org/libdrm/libdrm-2.4.134.tar.xz",
    ],
};
const MESON: Source = Source {
    name: "meson",
    version: "1.13.1",
    file: "meson-1.13.1-py3-none-any.whl",
    sha256: "a00d772ab99f1388b360f9641563927261b27856f61d0f34e3efee791967acf7",
    from: &[
        "https://files.pythonhosted.org/packages/03/61/c3c6dffe016ccdbb39811912124207cbc184720c37db79fc16536c738038/meson-1.13.1-py3-none-any.whl",
    ],
};

struct Source {
    name: &'static str,
    version: &'static str,
    file: &'static str,
    sha256: &'static str,
    from: &'static [&'static str],
}

impl Source {
    fn fetch(&self) -> Result<PathBuf, String> {
        ports::fetch(self.name, self.version, self.file, self.sha256, self.from)
    }
}

/// The libraries programs get, by the names they ask for.
pub const LIBS: [&str; 3] = ["libEGL.so.1", "libGLESv2.so.2", "libgallium.so"];

/// Mesa's parts: the virgl driver, EGL and OpenGL ES, and nothing else.
const OPTIONS: [&str; 27] = [
    "--buildtype=release",
    "-Db_ndebug=true",
    "-Dplatforms=",
    "-Degl-native-platform=surfaceless",
    "-Dgallium-drivers=virgl",
    "-Dvulkan-drivers=",
    "-Degl=enabled",
    "-Dgles1=disabled",
    "-Dgles2=enabled",
    "-Dopengl=true",
    "-Dglx=disabled",
    "-Dgbm=disabled",
    "-Dglvnd=disabled",
    "-Dllvm=disabled",
    "-Dshader-cache=disabled",
    "-Dzlib=disabled",
    "-Dzstd=disabled",
    "-Dexpat=disabled",
    "-Dxmlconfig=disabled",
    "-Dlibunwind=disabled",
    "-Dvalgrind=disabled",
    "-Dlmsensors=disabled",
    "-Dgallium-va=disabled",
    "-Dvideo-codecs=",
    "-Dtools=",
    "-Dbuild-tests=false",
    "-Dhtml-docs=disabled",
];

/// libdrm without its helpers for particular cards.
const DRM_OPTIONS: [&str; 15] = [
    "--buildtype=release",
    "--default-library=static",
    "-Dintel=disabled",
    "-Dradeon=disabled",
    "-Damdgpu=disabled",
    "-Dnouveau=disabled",
    "-Dvmwgfx=disabled",
    "-Domap=disabled",
    "-Dfreedreno=disabled",
    "-Dtegra=disabled",
    "-Detnaviv=disabled",
    "-Dcairo-tests=disabled",
    "-Dman-pages=disabled",
    "-Dvalgrind=disabled",
    "-Dtests=false",
];

/// What a finished build says about itself; a build that says anything
/// else is redone.
fn stamp() -> String {
    format!(
        "mesa {VERSION} virgl egl gles2, libdrm {}, libc++ {}, musl {} (2)",
        LIBDRM.version,
        cxx::VERSION,
        musl::VERSION
    )
}

/// Mesa for `arch`, built if missing: `<dir>/lib/` holds [`LIBS`],
/// `<dir>/include/` their headers.
pub fn ensure(arch: Arch, musl_dir: &Path, cxx_dir: &Path) -> Result<PathBuf, String> {
    let base = root().join("build").join("mesa");
    let out = base.join(format!("{VERSION}-{}", arch.name()));
    let stamp_file = out.join("built");
    if fs::read_to_string(&stamp_file).is_ok_and(|s| s == stamp()) {
        return Ok(out);
    }
    let work = base.join(format!("work-{}", arch.name()));
    let _ = fs::remove_dir_all(&work);
    let _ = fs::remove_dir_all(&out);
    let staged = work.join("staged");
    fs::create_dir_all(&staged).map_err(|e| e.to_string())?;
    // Meson, as its release ships it (a zip of Python files).
    let tool = work.join("meson");
    sh(Command::new("python3")
        .args(["-I", "-m", "zipfile", "-e"])
        .arg(MESON.fetch()?)
        .arg(&tool))?;
    let cross = work.join("cross.ini");
    fs::write(&cross, cross_file(arch, musl_dir, cxx_dir, &staged)?).map_err(|e| e.to_string())?;
    let build = |source: &Source, options: &[&str]| -> Result<(), String> {
        let src = work.join(source.name);
        fs::create_dir_all(&src).map_err(|e| e.to_string())?;
        sh(Command::new("tar")
            .arg("xJf")
            .arg(source.fetch()?)
            .arg("--strip-components=1")
            .arg("-C")
            .arg(&src))?;
        println!(
            "{}: building {} {} for {} (a few minutes)",
            source.name,
            source.name,
            source.version,
            arch.name()
        );
        let dir = work.join(format!("{}-build", source.name));
        let meson = || {
            let mut c = Command::new("python3");
            c.args(["-m", "mesonbuild.mesonmain"])
                .env("PYTHONPATH", &tool)
                // The compilers are the cross file's; these would be
                // taken for the machine that builds.
                .env_remove("CC")
                .env_remove("CXX")
                .env_remove("CFLAGS")
                .env_remove("CXXFLAGS")
                .env_remove("LDFLAGS");
            c
        };
        sh(meson()
            .arg("setup")
            .arg("--cross-file")
            .arg(&cross)
            .arg("--prefix")
            .arg(&staged)
            .args(["--libdir", "lib", "--wrap-mode", "nodownload"])
            .args(options)
            .arg(&dir)
            .arg(&src))?;
        sh(Command::new("ninja")
            .arg("-C")
            .arg(&dir)
            .arg("--quiet")
            .env("PYTHONPATH", &tool))?;
        sh(meson()
            .args(["install", "--quiet", "--no-rebuild", "-C"])
            .arg(&dir))
    };
    build(&LIBDRM, &DRM_OPTIONS)?;
    build(&MESA, &OPTIONS)?;
    let lib = out.join("lib");
    fs::create_dir_all(&lib).map_err(|e| e.to_string())?;
    // Without the names only a debugger needs.
    for name in LIBS {
        sh(Command::new(musl::llvm_tool("strip"))
            .arg("--strip-all")
            .arg("-o")
            .arg(lib.join(name))
            .arg(staged.join("lib").join(built_name(name))))?;
    }
    sh(Command::new("cp")
        .arg("-r")
        .arg(staged.join("include"))
        .arg(out.join("include")))?;
    fs::write(out.join("version"), VERSION).map_err(|e| e.to_string())?;
    fs::write(&stamp_file, stamp()).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(&work);
    println!("mesa: ready in {}", out.display());
    Ok(out)
}

/// The file Mesa's build leaves for one of [`LIBS`]: the driver's name
/// has the version in it.
pub fn built_name(name: &str) -> String {
    if name == "libgallium.so" {
        format!("libgallium-{VERSION}.so")
    } else {
        name.to_string()
    }
}

/// Meson's description of the machine the libraries are for: clang for
/// `arch` with our musl and C++ library, and nothing of this machine's.
fn cross_file(
    arch: Arch,
    musl_dir: &Path,
    cxx_dir: &Path,
    staged: &Path,
) -> Result<String, String> {
    let cc = std::env::var("CC").unwrap_or_else(|_| "clang".into());
    let cxx = std::env::var("CXX").unwrap_or_else(|_| "clang++".into());
    let list = |v: &[String]| {
        let quoted: Vec<String> = v.iter().map(|s| format!("'{s}'")).collect();
        format!("[{}]", quoted.join(", "))
    };
    let include = |p: PathBuf| ["-isystem".to_string(), p.display().to_string()];
    // Named with the compiler itself, so that compiling, linking and
    // Meson's own tries all mean the same machine.
    let target = format!("--target={}-linux-musl", arch.name());
    // musl's headers, and clang's own for the processor.
    let mut c = vec!["-nostdlibinc".to_string()];
    if arch == Arch::Aarch64 {
        c.push("-mno-outline-atomics".into());
    }
    let mut cpp = c.clone();
    cpp.push("-nostdinc++".into());
    cpp.extend(include(cxx_dir.join("include").join("c++").join("v1")));
    for flags in [&mut c, &mut cpp] {
        flags.extend(include(musl_dir.join("include")));
        // The few Linux kernel names musl does not carry.
        flags.extend(include(root().join("user/linux/include")));
    }
    let mut link: Vec<String> = [
        "-nostdlib",
        "-fuse-ld=lld",
        // Mesa tells its builds apart by the fingerprint the linker leaves.
        "-Wl,--build-id=sha1",
        "-Wl,-z,max-page-size=4096",
        "-Wl,--exclude-libs,libc++.a:libdrm.a",
    ]
    .map(String::from)
    .to_vec();
    link.push(format!("-L{}", musl_dir.join("lib").display()));
    let end = ["-lc".to_string(), cxx::helpers(arch)?.display().to_string()];
    let mut cpp_link = link.clone();
    cpp_link.push(cxx_dir.join("lib").join("libc++.a").display().to_string());
    link.extend(end.clone());
    cpp_link.extend(end);
    let family = arch.name();
    Ok(format!(
        "[binaries]\n\
         c = ['{cc}', '{target}']\n\
         cpp = ['{cxx}', '{target}']\n\
         ar = '{ar}'\n\
         strip = '{strip}'\n\
         pkg-config = 'pkg-config'\n\
         [built-in options]\n\
         c_args = {c}\n\
         cpp_args = {cpp}\n\
         c_link_args = {link}\n\
         cpp_link_args = {cpp_link}\n\
         [properties]\n\
         needs_exe_wrapper = true\n\
         pkg_config_libdir = '{staged}/lib/pkgconfig'\n\
         [host_machine]\n\
         system = 'linux'\n\
         cpu_family = '{family}'\n\
         cpu = '{family}'\n\
         endian = 'little'\n",
        ar = musl::llvm_tool("ar"),
        strip = musl::llvm_tool("strip"),
        c = list(&c),
        cpp = list(&cpp),
        link = list(&link),
        cpp_link = list(&cpp_link),
        staged = staged.display(),
    ))
}
