//! Cases a plausible wrong binding of the standing reads fails: an
//! ordinary `tombstone_links` NotFound carried as the first error (every
//! later read empty, memory_show wrong for an ordinary record); a read
//! that asks a mark the binding does not have answering as if the digest
//! were current; a given mark's error not carried; and, on a writing
//! store, a store error followed by a digest mark or a log row the
//! reference never makes because it had raised.

mod common;

use bettermemory_core::digest_reads::{MarkError, MarkSource};
use bettermemory_core::in_force::LinkReader;
use bettermemory_core::standing::{ReadError, StandingStore};
use bettermemory_core::store_bind::{BindError, Marks, StandingReads};
use common::jsonl;
use common::store_record_reads::store;
use rusqlite::Connection;

const U1: &str = "01J00000000000000000000001";
const U2: &str = "01J00000000000000000000002";
const U5: &str = "01J00000000000000000000005";

fn golden_store() -> Connection {
    let lines = jsonl("store_bind_standing.jsonl");
    let conn = store(&lines[0], "main");
    for sql in lines[0]["base_sql"].as_array().unwrap() {
        conn.execute_batch(sql.as_str().unwrap()).unwrap();
    }
    conn
}

fn ids(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

fn raised(class: &str) -> BindError {
    BindError::Raised {
        class: class.to_owned(),
        text: None,
    }
}

#[test]
fn a_missing_tombstone_is_an_answer_and_the_reads_go_on() {
    let conn = golden_store();
    let mut reads = StandingReads::new(&conn, "/scratch/store.db", true, Marks::Absent);
    assert_eq!(
        reads.tombstone_links(U2),
        Err(ReadError::NotFound(U2.to_owned()))
    );
    assert_eq!(reads.failed(), None);
    let rows = reads.standing_rows(Some(&ids(&[U5])));
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, U5);
    let held = reads.held_ids(&ids(&[U1, U2, U5]));
    assert_eq!(held.len(), 3);
    assert_eq!(reads.failed(), None);
}

#[test]
fn without_a_mark_the_marked_reads_decline_and_stop_the_rest() {
    let conn = golden_store();
    let mut reads = StandingReads::new(&conn, "/scratch/store.db", true, Marks::Absent);
    assert!(reads.body_of(U1).is_some());
    assert_eq!(reads.digest_unanswered_ids(), Some(Vec::new()));
    assert!(matches!(reads.failed(), Some(BindError::NotPorted(_))));
    assert_eq!(reads.body_of(U1), None);
    assert!(reads.held_ids(&ids(&[U1])).is_empty());
    let mut reads = StandingReads::new(&conn, "/scratch/store.db", true, Marks::Absent);
    assert_eq!(reads.standing_candidate_ids(Some(0.3)), Some(Vec::new()));
    assert!(matches!(reads.failed(), Some(BindError::NotPorted(_))));
}

/// A reopened reader's mark, as given: each `build` asked kept.
struct Given {
    answer: Result<Option<String>, MarkError>,
    asked: Vec<bool>,
}

impl MarkSource for Given {
    fn digest_mark(&mut self, build: bool) -> Result<Option<String>, MarkError> {
        self.asked.push(build);
        self.answer.clone()
    }
}

#[test]
fn a_given_mark_is_asked_without_a_build_and_its_error_is_carried() {
    let conn = golden_store();
    let mut given = Given {
        answer: Ok(Some("m".into())),
        asked: Vec::new(),
    };
    let mut reads = StandingReads::new(&conn, "/scratch/store.db", true, Marks::Given(&mut given));
    let candidates = reads.standing_candidate_ids(None).expect("an answer");
    assert_eq!(candidates.len(), 3);
    assert!(reads.digest_unanswered_ids().is_some());
    assert_eq!(reads.failed(), None);
    drop(reads);
    assert_eq!(given.asked, vec![false, false]);
    let mut given = Given {
        answer: Err(MarkError::Overflow),
        asked: Vec::new(),
    };
    let mut reads = StandingReads::new(&conn, "/scratch/store.db", true, Marks::Given(&mut given));
    assert_eq!(reads.standing_candidate_ids(Some(0.3)), Some(Vec::new()));
    assert_eq!(reads.failed(), Some(&raised("OverflowError")));
    assert_eq!(reads.digest_unanswered_ids(), Some(Vec::new()));
    assert!(reads.standing_rows(None).is_empty());
    drop(reads);
    assert_eq!(given.asked, vec![false], "no mark after the raise");
}

#[cfg(unix)]
mod writing {
    use std::cell::Cell;

    use bettermemory_core::in_force::LinkReader;
    use bettermemory_core::standing::StandingStore;
    use bettermemory_core::store::digest_mark::DigestMarkError;
    use bettermemory_core::store::open::{open_for_writing, WritableStore};
    use bettermemory_core::store_bind::{Marks, NativeMark, StandingReads, StoreMarks};
    use rusqlite::Connection;

    use super::raised;
    use crate::common::opened;
    use crate::common::stores::scratch;

    /// The writing store's own mark, its calls counted.
    struct Counted<'a> {
        store: &'a WritableStore,
        calls: Cell<usize>,
    }

    impl NativeMark for Counted<'_> {
        fn digest_mark(&self, build: bool) -> Result<Option<String>, DigestMarkError> {
            self.calls.set(self.calls.get() + 1);
            self.store.digest_mark(build)
        }
    }

    /// The digest's state rows, its record count and the log's rows.
    fn state(conn: &Connection) -> (Vec<(String, String)>, i64, i64) {
        let rows = conn
            .prepare("SELECT key, CAST(value AS TEXT) FROM digest_state ORDER BY key")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let count = |sql: &str| conn.query_row(sql, [], |r| r.get(0)).unwrap();
        (
            rows,
            count("SELECT count(*) FROM digest_records"),
            count("SELECT count(*) FROM log"),
        )
    }

    #[test]
    fn a_store_error_stops_the_reads_before_any_digest_mark_or_log_row() {
        let dir = scratch("sbs");
        let c = dir.0.join("c");
        opened::made("created", &c);
        let store = open_for_writing(
            &c.join("memory.sqlite"),
            &c.join("keys"),
            &opened::engine_provider(),
        )
        .expect("open");
        let shared = &store;
        let path = shared.path().to_str().expect("a path").to_owned();
        // One shared borrow gives the connection and the marks.
        let mut reads = StandingReads::new(
            shared.connection(),
            &path,
            true,
            Marks::Store(StoreMarks::new(shared)),
        );
        assert!(reads.standing_candidate_ids(Some(0.3)).is_some());
        assert_eq!(reads.failed(), None);
        drop(reads);
        let counted = Counted {
            store: shared,
            calls: Cell::new(0),
        };
        let mut reads = StandingReads::new(
            shared.connection(),
            &path,
            true,
            Marks::Store(StoreMarks::new(&counted)),
        );
        assert!(reads.digest_unanswered_ids().is_some());
        assert_eq!(counted.calls.get(), 1);
        drop(reads);
        shared
            .connection()
            .execute_batch("DROP TABLE IF EXISTS returned; CREATE TABLE returned (record_id TEXT)")
            .unwrap();
        let before = state(shared.connection());
        let mut reads = StandingReads::new(
            shared.connection(),
            &path,
            true,
            Marks::Store(StoreMarks::new(&counted)),
        );
        assert!(reads.held_ids(&["x".to_owned()]).is_empty());
        assert_eq!(reads.failed(), Some(&raised("OperationalError")));
        assert_eq!(reads.standing_candidate_ids(Some(0.3)), Some(Vec::new()));
        assert_eq!(reads.digest_unanswered_ids(), Some(Vec::new()));
        assert!(reads.standing_rows(None).is_empty());
        drop(reads);
        assert_eq!(counted.calls.get(), 1, "no mark after the raise");
        assert_eq!(state(shared.connection()), before);
    }
}
