// SPDX-License-Identifier: GPL-3.0-only
//! Milestone 8b, step 4d: connections in the person's history.

use alaya_store::connections::{Connection, TCP, UDP};
use alaya_store::disk::MemDisk;
use alaya_store::{Options, Store};

const MACHINE: [u8; 32] = [7; 32];
const ALICE: [u8; 32] = [1; 32];
const BOB: [u8; 32] = [2; 32];
const LINUX: u64 = 0x10a;

fn fresh() -> Store<MemDisk> {
    let mut s = Store::format(MemDisk::new(4096), &MACHINE, Options::default()).unwrap();
    s.stir(b"test seed");
    s.add_person(1, &ALICE).unwrap();
    s.add_person(2, &BOB).unwrap();
    s.commit(10).unwrap();
    s
}

fn text<const N: usize>(t: &str) -> [u8; N] {
    let mut b = [0u8; N];
    b[..t.len()].copy_from_slice(t.as_bytes());
    b
}

fn conn(ip: u32, port: u16, kind: u8, sent: u64, got: u64, who: &str, name: &str) -> Connection {
    Connection {
        app: 0,
        ip,
        port,
        kind,
        sent,
        got,
        who: text(who),
        name: text(name),
    }
}

#[test]
fn connections_are_kept_in_history_newest_first() {
    let mut s = fresh();
    let git = conn(0x8c52_7004, 443, TCP, 2_048, 340_000, "git", "github.com");
    let names = conn(0x0a00_0203, 53, UDP, 30, 46, "git", "");
    s.record_connection(1, LINUX, git).unwrap();
    s.record_connection(1, LINUX, names).unwrap();
    // Not in the list before the moment is kept.
    assert!(s.connections(1, 0, 10).unwrap().is_empty());
    s.commit(20).unwrap();
    let rg = conn(0x0a00_0202, 47_001, TCP, 17, 30, "net", "alaya.test");
    // The app is the one that recorded it, whatever it says.
    s.record_connection(1, LINUX, Connection { app: 99, ..rg })
        .unwrap();
    s.commit(30).unwrap();

    let l = s.connections(1, 0, 10).unwrap();
    assert_eq!(l.len(), 3);
    let (cn, time, c) = l[0];
    assert_eq!((time, c), (30, Connection { app: LINUX, ..rg }));
    assert_eq!(
        l[1].2,
        Connection {
            app: LINUX,
            ..names
        }
    );
    assert_eq!(l[2].2, Connection { app: LINUX, ..git });
    assert_eq!(l[1].1, 20);
    // Older than a moment, and at most so many.
    assert_eq!(s.connections(1, cn, 10).unwrap().len(), 2);
    assert_eq!(s.connections(1, 0, 1).unwrap().len(), 1);
    // Another person's history has none.
    assert!(s.connections(2, 0, 10).unwrap().is_empty());
}

#[test]
fn connections_survive_reopening() {
    let mut s = fresh();
    let c = conn(0x0102_0304, 80, TCP, 1, 2, "curl", "example.org");
    s.record_connection(1, LINUX, c).unwrap();
    s.commit(20).unwrap();
    let disk = s.into_disk();
    let mut s = Store::open(disk, &MACHINE).unwrap();
    s.unlock(1, &ALICE).unwrap();
    let l = s.connections(1, 0, 10).unwrap();
    assert_eq!(l.len(), 1);
    assert_eq!(l[0].2, Connection { app: LINUX, ..c });
}
