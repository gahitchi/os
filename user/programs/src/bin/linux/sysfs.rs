// SPDX-License-Identifier: GPL-3.0-only
//! The part of Linux's `/sys` that describes the screen card (milestone
//! 9, step 3b): the 3D library Mesa finds a card by its render node's
//! device number, and looks up here what the card is before it picks a
//! driver.
//!
//! Only the virtio screen card is described, always at the same made-up
//! place: a program learns that it can draw, nothing about the machine
//! (its other devices, or where the card really is). Without a 3D part
//! there is no `/sys` at all.

use alloc::string::String;
use alloc::vec::Vec;

/// The render node's device number, as in `/dev/dri/renderD128`.
pub const RENDER_MAJOR: u32 = 226;
pub const RENDER_MINOR: u32 = 128;

/// What is at a path of `/sys`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    Dir,
    File(&'static str),
    /// A link: the whole path it leads to.
    Link(&'static str),
}

use Entry::{Dir, File, Link};

const NODE: &str = "/sys/devices/pci0000:00/0000:00:02.0/virtio0/drm/renderD128";

/// Everything in `/sys`, folders before what they hold.
#[rustfmt::skip]
const TREE: [(&str, Entry); 27] = [
    ("/sys", Dir),
    ("/sys/bus", Dir),
    ("/sys/bus/pci", Dir),
    ("/sys/bus/virtio", Dir),
    ("/sys/class", Dir),
    ("/sys/class/drm", Dir),
    ("/sys/class/drm/renderD128", Link(NODE)),
    ("/sys/dev", Dir),
    ("/sys/dev/char", Dir),
    ("/sys/dev/char/226:128", Link(NODE)),
    ("/sys/devices", Dir),
    ("/sys/devices/pci0000:00", Dir),
    ("/sys/devices/pci0000:00/0000:00:02.0", Dir),
    ("/sys/devices/pci0000:00/0000:00:02.0/subsystem", Link("/sys/bus/pci")),
    ("/sys/devices/pci0000:00/0000:00:02.0/uevent",
        File("DRIVER=virtio-pci\nPCI_ID=1AF4:1050\nPCI_SUBSYS_ID=1AF4:1100\nPCI_SLOT_NAME=0000:00:02.0\n")),
    ("/sys/devices/pci0000:00/0000:00:02.0/vendor", File("0x1af4\n")),
    ("/sys/devices/pci0000:00/0000:00:02.0/device", File("0x1050\n")),
    ("/sys/devices/pci0000:00/0000:00:02.0/subsystem_vendor", File("0x1af4\n")),
    ("/sys/devices/pci0000:00/0000:00:02.0/subsystem_device", File("0x1100\n")),
    ("/sys/devices/pci0000:00/0000:00:02.0/revision", File("0x01\n")),
    ("/sys/devices/pci0000:00/0000:00:02.0/virtio0", Dir),
    ("/sys/devices/pci0000:00/0000:00:02.0/virtio0/subsystem", Link("/sys/bus/virtio")),
    ("/sys/devices/pci0000:00/0000:00:02.0/virtio0/uevent",
        File("DRIVER=virtio_gpu\nMODALIAS=virtio:d00000010v00001AF4\n")),
    ("/sys/devices/pci0000:00/0000:00:02.0/virtio0/drm", Dir),
    (NODE, Dir),
    ("/sys/devices/pci0000:00/0000:00:02.0/virtio0/drm/renderD128/device",
        Link("/sys/devices/pci0000:00/0000:00:02.0/virtio0")),
    ("/sys/devices/pci0000:00/0000:00:02.0/virtio0/drm/renderD128/dev", File("226:128\n")),
];

fn entry(path: &str) -> Option<Entry> {
    TREE.iter().find(|(p, _)| *p == path).map(|(_, e)| *e)
}

/// Links in the folders of `path` followed; the last part is kept as it
/// is (it may be a link itself). None: nothing is there.
fn walk(path: &str) -> Option<(String, Entry)> {
    let mut at = String::new();
    let mut last = Dir;
    for part in path.split('/').filter(|p| !p.is_empty()) {
        if let Link(to) = last {
            at = String::from(to);
        }
        at.push('/');
        at.push_str(part);
        last = entry(&at)?;
    }
    Some((at, last))
}

/// What `path` leads to, every link followed: its own path, and a folder
/// or a file.
pub fn find(path: &str) -> Option<(String, Entry)> {
    match walk(path)? {
        (_, Link(to)) => entry(to).map(|e| (String::from(to), e)),
        found => Some(found),
    }
}

/// Where the link at `path` leads, if it is one.
pub fn link(path: &str) -> Option<&'static str> {
    match walk(path)? {
        (_, Link(to)) => Some(to),
        _ => None,
    }
}

/// The names in folder `path` (its own path, as [`find`] gives it), and
/// the kind of each as getdents64 has it.
pub fn list(path: &str) -> Vec<(&'static str, u8)> {
    TREE.iter()
        .filter_map(|(p, e)| {
            let name = p.strip_prefix(path)?.strip_prefix('/')?;
            let kind = match e {
                Dir => 4,
                File(_) => 8,
                Link(_) => 10,
            };
            (!name.contains('/')).then_some((name, kind))
        })
        .collect()
}
