// SPDX-License-Identifier: GPL-3.0-only
//! Milestone 8b, step 5: Claude Code inside Alaya. Its checks start with
//! what such a big program needs from the Linux world.

use alaya_programs::linux as lx;

/// What the Linux test program `mem` prints (`user/linux/tests/mem.c`),
/// on Linux and in Alaya alike.
const MEM_SAYS: &str = "reserved 8 GiB\n\
three parts opened and written: 96\n\
touching the rest: stopped (segmentation fault)\n\
23 bytes: read into fresh memory\n\
untouched pages read as zeros: yes\n\
after giving it back: zeros\n\
closing a part again: stopped (segmentation fault)\n\
touching unmapped memory: stopped (segmentation fault)\n";

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3)
    })
}

pub(crate) fn run(pass: &mut dyn FnMut(&str)) {
    // ---- 144. Memory as big programs use it (step 5a).
    let w = crate::m8f::run_linux_words(lx::MEM);
    assert!(
        w[0] == 0 && w[1] == MEM_SAYS.len() as u64 && w[2] == fnv(MEM_SAYS.as_bytes()),
        "the Linux program mem ended with {} after printing {} bytes (see its lines above)",
        w[0],
        w[1]
    );
    pass(
        "a Linux program reserves 8 GiB and opens parts of it, gets pages only when it touches them (even through a read), and finds untouchable and unmapped memory really untouchable",
    );
}
