//! What a clearing that trusts `PRAGMA secure_delete` gets wrong, on every
//! platform: a word of a forgotten memory in the unused part of a page
//! SQLite moved rows out of; one left for good where another connection
//! kept the store busy, or was at a checkpoint of its own; a rewrite of the
//! file for each message of an exchange; a digest that names other
//! tombstones than before.
//!
//! The words are random, from a fixed seed, and the first test holds that
//! it is a seed that leaves some.

mod common;

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use bettermemory_core::store::forget::{
    Forgotten, Residue, RESIDUE_CUT_KEY, RESIDUE_REWRITTEN_KEY,
};
use bettermemory_core::store::open::open_for_writing;
use bettermemory_core::store::reads::set_busy_timeout;
use bettermemory_core::store::write::WriteBoundary;
use bettermemory_core::store::writers::Relink;
use common::opened;
use common::owner::{in_batches, owner, sync, two};
use common::paired::{m, provider, unpaired, Paired};
use rusqlite::Connection;

const SEED: u64 = 7919;

/// After how many rounds the first word is left where the file is rewritten
/// only once. Seven of eight seeds left one within 40.
const LEAVES: u64 = 19;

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

/// The memories a word of which is in the bytes of a file of the store.
fn said(c: &Path) -> BTreeSet<u64> {
    let mut found = BTreeSet::new();
    for entry in std::fs::read_dir(c).expect("the store's folder") {
        let path = entry.expect("an entry").path();
        if !path.is_file() {
            continue;
        }
        let bytes = std::fs::read(&path).expect("read");
        for at in 0..bytes.len().saturating_sub(4) {
            if bytes[at..].starts_with(b"gnu") {
                let digits = bytes[at + 3..].iter().take_while(|b| b.is_ascii_digit());
                let n = String::from_utf8(digits.copied().collect()).expect("digits");
                if bytes.get(at + 3 + n.len()) == Some(&b'x') {
                    found.extend(n.parse::<u64>());
                }
            }
        }
    }
    found
}

fn forget(p: &mut Paired, n: u64, hook: &mut dyn FnMut(WriteBoundary)) -> Forgotten {
    let (ids, reads) = ([m(n)], Relink::default());
    p.store
        .forget_hooked(&mut provider(), &ids, reads, None, Some(hook))
        .expect("forgotten")
        .0
}

/// Write some memories and forget one, `rounds` times. `forgets` is given
/// the store and the memory to forget. The ones forgotten.
fn rounds(
    p: &mut Paired,
    rounds: u64,
    mut forgets: impl FnMut(&mut Paired, u64, &BTreeSet<u64>),
) -> BTreeSet<u64> {
    let mut random = Random(SEED);
    let (mut held, mut gone) = (Vec::new(), BTreeSet::new());
    for round in 0..rounds {
        for n in 1..=4 {
            let n = round * 4 + n;
            p.write(n, &body(n, &mut random));
            held.push(n);
        }
        // As a search does, or the next open.
        p.store.digest_mark(true).expect("a digest");
        let n = held.swap_remove(random.below(held.len() as u64) as usize);
        gone.insert(n);
        forgets(p, n, &gone);
    }
    gone
}

/// Every VACUUM adds one, and so does each table made or dropped: the first
/// forget in a store builds the digest again.
fn rewrites(p: &Paired) -> i64 {
    let conn = p.store.connection();
    conn.query_row("PRAGMA schema_version", [], |r| r.get(0))
        .expect("a number")
}

/// Another connection takes the write lock as each forget but the first
/// commits, so the file is not rewritten, and words are left in it: SQLite
/// moved them between pages. The next open has the store to itself, and
/// leaves none.
#[test]
fn what_a_busy_store_kept_goes_at_the_next_open() {
    let mut p = unpaired("residue-busy");
    let other = Connection::open(&p.file).expect("open");
    let gone = rounds(&mut p, LEAVES, |p, n, gone| {
        if gone.len() == 1 {
            assert_eq!(forget(p, n, &mut |_| ()).residue, Residue::Cleared);
            return;
        }
        set_busy_timeout(p.store.connection(), 0.0).expect("set");
        let done = forget(p, n, &mut |at| {
            if at == WriteBoundary::HeadMoved {
                other.execute_batch("BEGIN IMMEDIATE").expect("the lock");
            }
        });
        assert_eq!(done.residue, Residue::Held);
        other.execute_batch("ROLLBACK").expect("let go");
        set_busy_timeout(p.store.connection(), 5.0).expect("set");
    });
    // Not in the write-ahead log, which goes by itself.
    other
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .expect("cut");
    drop(other);
    assert!(!said(&p.c).is_disjoint(&gone), "this seed leaves nothing");
    let open = || {
        let keys = p.c.join("keys");
        open_for_writing(&p.file, &keys, &opened::engine_provider()).expect("open")
    };
    let store = open();
    assert!(said(&p.c).is_disjoint(&gone));
    let waits: i64 = store
        .connection()
        .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
        .expect("a number");
    assert_eq!(waits, 5000);
    p.sound();
    // Once: the open after that has nothing left to do.
    let before = rewrites(&p);
    open();
    assert_eq!(rewrites(&p), before);
}

/// A reader keeps the pages from before a forget, so nothing is rewritten:
/// that would stay in the write-ahead log, once for each forget. It goes
/// while it is still connected, at the next open.
#[test]
fn what_a_reader_kept_goes_while_it_is_connected() {
    let mut p = unpaired("residue-reader");
    let mut random = Random(SEED);
    for n in 1..=9 {
        p.write(n, &body(n, &mut random));
    }
    forget(&mut p, 9, &mut |_| ());
    let reader = Connection::open(&p.file).expect("open");
    reader.execute_batch("BEGIN").expect("begun");
    let count = "SELECT count(*) FROM memories";
    reader.query_row(count, [], |_| Ok(())).expect("read");
    set_busy_timeout(p.store.connection(), 0.0).expect("set");
    let before = rewrites(&p);
    for n in 1..=4 {
        assert_eq!(forget(&mut p, n, &mut |_| ()).residue, Residue::Held);
    }
    assert_eq!(rewrites(&p), before);
    reader.execute_batch("COMMIT").expect("done");
    assert!(!said(&p.c).is_disjoint(&(1..=4).collect()));
    let keys = p.c.join("keys");
    open_for_writing(&p.file, &keys, &opened::engine_provider()).expect("open");
    assert_eq!(said(&p.c), (5..=8).collect());
    p.sound();
}

/// One that is done in a moment is waited for.
#[test]
fn a_reader_that_ends_soon_is_waited_for() {
    let mut p = unpaired("residue-short-reader");
    let mut random = Random(SEED);
    for n in 1..=9 {
        p.write(n, &body(n, &mut random));
    }
    forget(&mut p, 9, &mut |_| ());
    let reader = Connection::open(&p.file).expect("open");
    reader.execute_batch("BEGIN").expect("begun");
    let count = "SELECT count(*) FROM memories";
    reader.query_row(count, [], |_| Ok(())).expect("read");
    std::thread::scope(|scope| {
        let ends = scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            reader.execute_batch("COMMIT")
        });
        assert_eq!(forget(&mut p, 1, &mut |_| ()).residue, Residue::Cleared);
        ends.join().expect("it ends").expect("done");
    });
    assert_eq!(said(&p.c), (2..=8).collect());
}

/// One that stays keeps the words in the write-ahead log, but no writer waits
/// for it with the forget.
#[test]
fn a_reader_that_stays_keeps_no_writer_out() {
    let mut p = unpaired("residue-stays");
    let mut random = Random(SEED);
    for n in 1..=9 {
        p.write(n, &body(n, &mut random));
    }
    forget(&mut p, 9, &mut |_| ());
    let reader = Connection::open(&p.file).expect("open");
    reader.execute_batch("BEGIN").expect("begun");
    let count = "SELECT count(*) FROM memories";
    reader.query_row(count, [], |_| Ok(())).expect("read");
    let file = p.file.clone();
    let writer = std::thread::spawn(move || {
        let writer = Connection::open(&file).expect("open");
        writer.busy_timeout(Duration::from_secs(1)).expect("set");
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(100));
            writer
                .execute_batch("BEGIN IMMEDIATE; ROLLBACK")
                .expect("lets it in");
        }
    });
    assert_eq!(forget(&mut p, 1, &mut |_| ()).residue, Residue::Held);
    writer.join().expect("it wrote");
    drop(reader);
    assert_eq!(p.store.clear_residue(), Residue::Cleared);
    assert_eq!(said(&p.c), (2..=8).collect());
}

/// The first rewrite takes the digest's state away and builds it again. A
/// stop between the two leaves what the digest held, under no state.
#[test]
fn a_digest_without_its_state_keeps_no_word() {
    let mut p = unpaired("residue-digest");
    let mut random = Random(SEED);
    for n in 1..=9 {
        p.write(n, &body(n, &mut random));
    }
    forget(&mut p, 9, &mut |_| ());
    p.store.digest_mark(true).expect("built");
    let other = Connection::open(&p.file).expect("open");
    other
        .execute_batch("DROP TABLE digest_state")
        .expect("dropped");
    drop(other);
    assert_eq!(forget(&mut p, 1, &mut |_| ()).residue, Residue::Cleared);
    assert_eq!(said(&p.c), (2..=8).collect());
    p.store.digest_mark(true).expect("built again");
    assert_eq!(said(&p.c), (2..=8).collect());
}

/// What the reference forgets, or this build did before it rewrote the file
/// each time: only the log says so. The next open clears it.
#[test]
fn what_another_build_forgot_goes_at_the_next_open() {
    let mut p = unpaired("residue-other");
    let gone = rounds(&mut p, LEAVES, |p, n, gone| {
        // As if the file were rewritten already.
        if gone.len() > 1 {
            let last = "SELECT max(seq) + 1000 FROM log";
            let keys = [RESIDUE_REWRITTEN_KEY, RESIDUE_CUT_KEY].map(|key| format!("'{key}'"));
            let keys = keys.join(", ");
            let sql = format!("UPDATE meta SET value = ({last}) WHERE key IN ({keys})");
            let conn = Connection::open(&p.file).expect("open");
            conn.execute_batch(&sql).expect("set");
        }
        assert_eq!(forget(p, n, &mut |_| ()).residue, Residue::Cleared);
    });
    assert!(!said(&p.c).is_disjoint(&gone), "this seed leaves nothing");
    Connection::open(&p.file)
        .and_then(|conn| conn.execute("DELETE FROM meta WHERE key LIKE 'forgotten_%'", []))
        .expect("as it leaves it");
    let keys = p.c.join("keys");
    open_for_writing(&p.file, &keys, &opened::engine_provider()).expect("open");
    assert!(said(&p.c).is_disjoint(&gone));
    p.sound();
}

/// The search index says of each word of a deleted row that it is gone. In a
/// small store what is deleted is as large as what is left, and these marks
/// stay when it is merged. The words are in the rows of a table then, and no
/// rewrite of the file takes them out.
#[test]
fn the_search_index_keeps_no_word() {
    let mut p = unpaired("residue-index");
    let mut random = Random(SEED);
    for n in 1..=9 {
        p.write(n, &body(n, &mut random));
    }
    let mut held: BTreeSet<u64> = (1..=9).collect();
    for n in [9, 1, 2, 3] {
        forget(&mut p, n, &mut |_| ());
        held.remove(&n);
        assert_eq!(said(&p.c), held);
    }
    // As the reference deletes one and merges.
    let conn = Connection::open(&p.file).expect("open");
    let row = "(99, 'e8a11gnu99x b0b55gnu99x', 'global')";
    conn.execute_batch(&format!(
        "INSERT INTO memories_fts(rowid, body_fts, scopes_fts) VALUES {row};
         INSERT INTO memories_fts(memories_fts, rowid, body_fts, scopes_fts)
         SELECT 'delete', * FROM (VALUES {row});
         INSERT INTO memories_fts(memories_fts) VALUES ('optimize');
         DELETE FROM meta WHERE key LIKE 'forgotten_%';"
    ))
    .expect("deleted");
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
        .expect("cut");
    drop(conn);
    assert!(said(&p.c).contains(&99), "nothing is left of it");
    let keys = p.c.join("keys");
    open_for_writing(&p.file, &keys, &opened::engine_provider()).expect("open");
    assert_eq!(said(&p.c), held);
    p.sound();
}

/// The same with nobody in the way: after no forget is a word left.
#[test]
fn no_forget_leaves_a_word_in_an_unused_part_of_a_page() {
    let mut p = unpaired("residue-loop");
    rounds(&mut p, 2 * LEAVES, |p, n, gone| {
        assert_eq!(forget(p, n, &mut |_| ()).residue, Residue::Cleared);
        let left: Vec<u64> = said(&p.c).intersection(gone).copied().collect();
        assert!(left.is_empty(), "forgetting {n} left words of {left:?}");
    });
    p.sound();
}

/// SQLite does not wait for a checkpoint that another connection is at, and
/// answers at once that the write-ahead log was not cut.
#[test]
fn a_checkpoint_of_another_connection_is_waited_for() {
    let mut p = unpaired("residue-checkpoint");
    p.write(1, "a kettle");
    assert_eq!(p.store.clear_residue(), Residue::Cleared);
    let writer = Connection::open(&p.file).expect("open");
    writer.execute_batch("BEGIN IMMEDIATE").expect("the lock");
    let other = Connection::open(&p.file).expect("open");
    std::thread::scope(|scope| {
        // It is at its checkpoint for as long as it waits for the writer.
        let cut = scope.spawn(move || {
            other
                .busy_timeout(Duration::from_secs(20))
                .and_then(|()| other.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())))
        });
        std::thread::sleep(Duration::from_millis(300));
        let gone = scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            writer.execute_batch("ROLLBACK")
        });
        assert_eq!(p.store.clear_residue(), Residue::Cleared);
        cut.join().expect("it ends").expect("cut");
        gone.join().expect("it ends").expect("let go");
    });
}

/// An exchange brings its forgets in many messages. The files are cleared
/// at its end, once, and not at all by an exchange that brings none.
#[test]
fn an_exchange_rewrites_the_file_once() {
    let mut d = owner("residue-exchange", 2);
    let mut random = Random(SEED);
    for n in 1..=31 {
        d[0].write(n, &body(n, &mut random));
    }
    forget(&mut d[0], 31, &mut |_| ());
    sync(&mut d, 0, 1);
    for n in 1..=20 {
        forget(&mut d[0], n, &mut |_| ());
    }
    let before = rewrites(&d[1]);
    let (one, other) = two(&mut d, 0, 1);
    let [(caller, _), (answerer, wrote)] = in_batches(one, other, usize::MAX, 1000);
    let (caller, answerer) = (caller.expect("it ends"), answerer.expect("it ends"));
    assert!(caller.cleared && answerer.cleared && answerer.forgotten.len() == 20);
    assert!(!wrote.is_empty());
    assert_eq!(rewrites(&d[1]), before + 1);
    assert_eq!(said(&d[1].c), (21..=30).collect());
    sync(&mut d, 0, 1);
    assert_eq!(rewrites(&d[1]), before + 1);
}

/// The digest names a tombstone by its row number, which a VACUUM may
/// change by SQLite's word. It is not built again for each forget, so the
/// numbers have to be the ones it knows.
#[test]
fn the_digest_knows_the_tombstones_after_a_rewrite() {
    let mut p = unpaired("residue-digest");
    let mut random = Random(SEED);
    for n in 1..=9 {
        p.write(n, &body(n, &mut random));
    }
    for n in 1..=7 {
        p.store
            .tombstone(&mut provider(), &m(n), "old", None, None)
            .expect("removed");
    }
    // The first forget builds it again, as the reference does.
    forget(&mut p, 7, &mut |_| ());
    p.store.digest_mark(true).expect("a digest");
    let known = "SELECT t.id || ' ' || t.rowid || ' ' || d.doc FROM tombstones AS t \
                 JOIN digest_records AS d ON d.removed = 1 AND d.id = t.id AND d.rid = t.rowid \
                 ORDER BY t.rowid";
    let before = p.texts(known);
    assert_eq!(before.len(), 6);
    for n in [1, 4] {
        assert_eq!(forget(&mut p, n, &mut |_| ()).residue, Residue::Cleared);
    }
    let kept: Vec<&String> = [1, 2, 4, 5].iter().map(|at| &before[*at]).collect();
    assert_eq!(p.texts(known).iter().collect::<Vec<_>>(), kept);
}
