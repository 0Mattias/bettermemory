//! What a clearing that reads a large store's file before it rewrites it
//! gets wrong: a word of a forgotten memory in the unused part of a page; a
//! whole rewrite for a copy in the search index or the digest; a lock taken
//! from the store's own connections by the read; a forget that ends before the
//! file is cleared.
//!
//! Every store counts as a large one here. The words are random, from a
//! fixed seed.

mod common;

use std::path::Path;
use std::sync::atomic::Ordering;

use bettermemory_core::store::forget::{Residue, LOOK_FIRST};
use bettermemory_core::store::open::open_for_writing;
use bettermemory_core::store::reads::set_busy_timeout;
use bettermemory_core::store::writers::Relink;
use common::opened;
use common::paired::{m, provider, unpaired, Paired};
use rusqlite::Connection;

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }
}

/// Words that only the memory `n` has, all over the index.
fn body(n: u64, random: &mut Random) -> String {
    let words = 10 + random.below(50);
    let word = |_| format!("{:05x}gnu{n}x", random.below(1 << 20));
    (0..words).map(word).collect::<Vec<_>>().join(" ")
}

fn holds(dir: &Path, word: &str) -> bool {
    std::fs::read_dir(dir).expect("the folder").any(|entry| {
        let path = entry.expect("an entry").path();
        path.is_file()
            && std::fs::read(&path)
                .expect("read")
                .windows(word.len())
                .any(|part| part == word.as_bytes())
    })
}

/// Every VACUUM adds one, and so does each table made or dropped.
fn rewrites(p: &Paired) -> i64 {
    p.store
        .connection()
        .query_row("PRAGMA schema_version", [], |r| r.get(0))
        .expect("read")
}

#[test]
fn no_word_is_left_and_the_file_is_seldom_rewritten() {
    LOOK_FIRST.store(0, Ordering::Relaxed);
    let mut p = unpaired("residue-large");
    let mut random = Random(7919);
    for n in 1..=60 {
        p.write(n, &body(n, &mut random));
    }
    let before = rewrites(&p);
    for n in 1..=40 {
        p.write(60 + n, &body(60 + n, &mut random));
        let _ = p.store.digest_mark(true);
        let (done, _) = p
            .store
            .forget(&mut provider(), &[m(n)], Relink::default(), None)
            .expect("forgets");
        assert_eq!(done.residue, Residue::Cleared);
        assert!(!holds(&p.c, &format!("gnu{n}x")), "a word of {n} is left");
        assert!(holds(&p.c, &format!("gnu{}x", n + 1)));
    }
    let rewrites = rewrites(&p) - before;
    assert!(rewrites < 10, "{rewrites} of 40");
    p.sound();
}

/// The forget is through, and what clears the file was kept from it, as by an
/// end of the process.
#[test]
fn what_a_forget_left_goes_at_the_next_open() {
    LOOK_FIRST.store(0, Ordering::Relaxed);
    let mut p = unpaired("residue-large-ended");
    let mut random = Random(104_729);
    for n in 1..=30 {
        p.write(n, &body(n, &mut random));
    }
    let reader = Connection::open(&p.file).expect("open");
    reader
        .execute_batch("BEGIN; SELECT count(*) FROM memories")
        .expect("reads");
    set_busy_timeout(p.store.connection(), 0.0).expect("set");
    let (done, _) = p
        .store
        .forget(&mut provider(), &[m(7)], Relink::default(), None)
        .expect("forgets");
    assert_eq!(done.residue, Residue::Held);
    assert!(holds(&p.c, "gnu7x"));
    reader.execute_batch("ROLLBACK").expect("ends");
    drop(reader);
    let keys = p.c.join("keys");
    open_for_writing(&p.file, &keys, &opened::engine_provider()).expect("open");
    assert!(!holds(&p.c, "gnu7x"));
    p.sound();
}

/// A process that closes a file loses every lock it has on it, and another
/// that opens the store and leaves takes itself for the last one then: it
/// deletes the write-ahead log.
#[cfg(unix)]
#[test]
fn the_read_takes_no_lock_from_the_stores_connections() {
    LOOK_FIRST.store(0, Ordering::Relaxed);
    let mut p = unpaired("residue-large-locks");
    p.write(1, "a kettle");
    p.write(2, "a ladder");
    p.store
        .forget(&mut provider(), &[m(1)], Relink::default(), None)
        .expect("forgets");
    p.write(3, "a vault");
    let mut wal = p.file.clone().into_os_string();
    wal.push("-wal");
    assert!(std::fs::metadata(&wal).expect("there").len() > 0);
    let left = std::process::Command::new("python3")
        .args(["-c", "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); c.execute('SELECT count(*) FROM log').fetchone(); c.close()"])
        .arg(&p.file)
        .status();
    if left.is_ok_and(|status| status.success()) {
        assert!(std::fs::metadata(&wal).is_ok_and(|found| found.len() > 0));
    }
}
