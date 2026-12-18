// SPDX-License-Identifier: GPL-3.0-only
//! Milestone 9: fast graphics. Step 2: Linux programs reach the screen
//! card's 3D part through Linux's render node.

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
}
