// SPDX-License-Identifier: GPL-3.0-only
//! Milestone 9: fast graphics. Step 2: Linux programs reach the screen
//! card's 3D part through Linux's render node. Step 3a: C++ programs
//! (Mesa, the 3D library, is one) run on LLVM's C++ library.

use alaya_programs::desktop::role;
use alaya_programs::linux as lx;
use alaya_programs::load;
use alaya_programs::seat::gpu3d;
use alaya_sys::abi::{BootInfo, boot_flags};

use crate::m6b::Session;
use crate::say;

/// A Linux program draws on the card through `/dev/dri/renderD128`, and
/// a second program cannot draw into its picture; a card without a 3D
/// part has no render node. Runs after the 3D check, so the numbers of
/// the checks before stay as they are. The Linux world is started (again)
/// here: a machine started for 3D leaves the desktop to a person, so the
/// world was not running yet.
pub(crate) fn linux_3d(x: &mut Session<'_>, info: &BootInfo, pass: &mut dyn FnMut(&str)) {
    let Some(sp) = crate::m6::the_screen_page() else {
        return; // a run without the desktop checks
    };
    let draws = load(&sp.gpu3d) == gpu3d::DRAWS;
    x.start_app(role::LINUX);
    let w = crate::m8f::run_linux_words(lx::GPU);
    let code = w[0];
    say!("gpu: exit {code}, {} bytes printed", w[1]);
    if draws {
        assert!(
            code == 0,
            "a Linux program could not draw through the render node (exit {code})"
        );
        pass(
            "a Linux program draws on the screen card's 3D part through Linux's render node, and another program cannot draw into its picture",
        );
    } else {
        assert!(
            info.flags & boot_flags::GPU3D == 0,
            "a machine started for 3D has a card that does not draw"
        );
        assert!(
            code == 2,
            "without a 3D part, the render node must be missing (exit {code})"
        );
        pass("a card without a 3D part has no render node for Linux programs");
    }
    cxx(pass);
    cube(draws, pass);
}

/// A turning cube, drawn with OpenGL ES through the 3D library Mesa (step
/// 3b). Without a 3D part Mesa must still load and say there is no card.
fn cube(draws: bool, pass: &mut dyn FnMut(&str)) {
    let w = crate::m8f::run_linux_words(lx::CUBE);
    say!("cube: exit {}, {} bytes printed", w[0], w[1]);
    let want = if draws { 0 } else { 2 };
    assert!(
        w[0] == want,
        "the cube program ended with {} instead of {want} (see its lines above)",
        w[0]
    );
    pass(if draws {
        "a Linux program draws a turning cube with OpenGL ES: Mesa finds the screen card by itself, and every point looked at has the right colour"
    } else {
        "the 3D library Mesa loads in the Linux world and says politely that this screen card does not draw"
    });
}

/// What the C++ test program prints (the two-world check compares the
/// same with Linux).
const CXX_SAYS: &str = "made before main: first\n\
made before main: second\n\
cxx: 3 words: one two\n\
sorted: apple,banana,cherry,fig,pear\n\
longest: banana\n\
squares: 1000 sum 332833500\n\
1..100 adds to 5050\n\
0.1 + 0.2 = 0.30000000000000004\n\
read back: same\n\
2^100 = 1267650600228229401496703205376\n\
caught: too deep at depth 5, left alive 0\n\
caught: out of range\n\
caught: the number 42\n\
holders: 2, size 11\n\
after letting go: gone\n\
threads: total 5005000, turns 4, per-thread goodbyes 4\n\
slept at least 20 ms: yes\n\
done\n\
undone after main: second\n\
undone after main: first\n";

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3)
    })
}

/// A C++ program runs on LLVM's C++ library (step 3a): the library the
/// 3D library Mesa is written against.
fn cxx(pass: &mut dyn FnMut(&str)) {
    let w = crate::m8f::run_linux_words(lx::CXX);
    say!("cxx: exit {}, {} bytes printed", w[0], w[1]);
    assert!(
        w[0] == 0 && w[1] == CXX_SAYS.len() as u64 && w[2] == fnv(CXX_SAYS.as_bytes()),
        "the C++ program cxx ended with {} after printing {} bytes (see its lines above)",
        w[0],
        w[1]
    );
    pass(
        "a C++ program runs on LLVM's C++ library: containers, an exception through five calls with everything on the way undone, four threads taking turns, objects made before main and undone after it",
    );
}
