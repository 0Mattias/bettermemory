//! What a plausible wrong episode prune gets wrong, each held by a test of
//! its own: the cutoff compared as an instant rather than as TEXT (Linear
//! ENG-404, the `+02:00` and `-02:00` spellings), the candidates trusted
//! where the reference reads each session's newest episode again under its
//! chunk's lock, the ids of the chunks that committed returned when a later
//! chunk fails, a clock read or a lock taken where nothing is past the TTL,
//! `keep_session_id` pruned, the wall clock read once rather than twice,
//! and the log rows' kind and session.

mod common;

use std::path::{Path, PathBuf};

use bettermemory_core::datetime::DateTime;
use bettermemory_core::store::create;
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use common::bulk::{self, Replay};
use common::created::{fixed, fixture};
use common::opened;
use common::stores::{scratch, Scratch};
use common::written::{instant, ulid};
use serde_json::{json, Value};

const SETUP: &str = "2001-02-03T04:00:00.500000+00:00";
const NOW: &str = "2001-03-10T00:00:00+00:00";

fn fresh(name: &str) -> (Scratch, PathBuf, WritableStore) {
    let dir = scratch(&format!("prune-kills-{name}"));
    let c = dir.0.join("c");
    create::create(&c, &c.join("keys"), &mut fixed(&fixture())).expect("create");
    let file = c.join("memory.sqlite");
    let store = open_for_writing(&file, &c.join("keys"), &opened::engine_provider()).expect("open");
    (dir, file, store)
}

fn episode(n: u64, sid: &str, created: &str) -> Value {
    json!({"id": ulid(n, "01E"), "session_id": sid, "created": created,
           "body": format!("episode {n} of {sid}")})
}

fn put(store: &mut WritableStore, episodes: Vec<Value>) {
    bulk::setup(
        &json!({"edit": "episodes", "records": episodes}),
        store,
        instant(SETUP),
    );
}

/// Nine sessions, one episode each, a day apart in January 2001.
fn nine(store: &mut WritableStore) {
    put(
        store,
        (1..=9)
            .map(|n| {
                episode(
                    n,
                    &format!("s{n:02}"),
                    &format!("2001-01-{n:02}T00:00:00+00:00"),
                )
            })
            .collect(),
    );
}

/// The setup's provider with a monotonic clock that steps 1/32 s per read:
/// four sessions to a chunk.
fn replay() -> Replay {
    let mut p = Replay::setup(instant(SETUP));
    p.mono = (0..100_000).map(|i| 100.0 + f64::from(i) / 32.0).collect();
    p
}

fn left(file: &Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(file).expect("open");
    let mut st = conn
        .prepare("SELECT session_id FROM episodes ORDER BY session_id")
        .expect("select");
    st.query_map([], |r| r.get(0))
        .expect("rows")
        .map(|r| r.expect("row"))
        .collect()
}

fn log_count(file: &Path) -> i64 {
    let conn = rusqlite::Connection::open(file).expect("open");
    conn.query_row("SELECT count(*) FROM log", [], |r| r.get(0))
        .expect("count")
}

fn now() -> Option<DateTime> {
    Some(instant(NOW))
}

/// ENG-404: `str(newest) >= cutoff` and `HAVING newest < ?` compare TEXT.
/// The cutoff is `2001-02-08T00:00:00+00:00`; `-02:00`'s episode is newer
/// as an instant and older as TEXT (pruned), `+02:00`'s the reverse (kept).
#[test]
fn the_cutoff_is_compared_as_text() {
    let (_d, file, mut store) = fresh("offsets");
    put(
        &mut store,
        vec![
            episode(1, "sM1", "2001-02-07T23:00:00-02:00"),
            episode(2, "sM2", "2001-02-08T01:00:00+02:00"),
            episode(3, "sU", "2001-02-07T23:00:00+00:00"),
        ],
    );
    let got = store
        .prune_episode_sessions(&mut replay(), 30, None, now(), Some("s1"))
        .expect("prune");
    assert_eq!(got.value, ["sU", "sM1"]);
    assert_eq!(left(&file), ["sM2"]);
}

/// The candidates are read before any lock; each session's newest episode
/// is read again inside its chunk, so one that gained a recent episode
/// after the candidates were read is kept.
#[test]
fn a_session_that_gained_an_episode_within_its_chunk_is_kept() {
    let (_d, file, mut store) = fresh("gained");
    nine(&mut store);
    let mut p = replay();
    p.at_pause = Some((
        file.clone(),
        "INSERT INTO episodes(id, session_id, created, body) \
         VALUES ('01E0000000000000000000000X', 's06', '2001-03-09T00:00:00+00:00', 'late')"
            .to_owned(),
    ));
    let got = store
        .prune_episode_sessions(&mut p, 1, None, now(), Some("s1"))
        .expect("prune");
    assert!(got.chunks.len() > 1, "one chunk: no pause between them");
    assert_eq!(
        got.value,
        ["s01", "s02", "s03", "s04", "s05", "s07", "s08", "s09"]
    );
    assert_eq!(left(&file), ["s06", "s06"]);
}

/// A chunk that fails (the write lock held elsewhere, no busy timeout)
/// fails the call: no ids are returned, the chunks before it stay
/// committed, and a second call prunes the rest.
#[test]
fn a_failure_part_way_returns_no_ids_and_keeps_the_committed_chunks() {
    let (_d, file, mut store) = fresh("lock");
    nine(&mut store);
    store
        .connection()
        .execute_batch("PRAGMA busy_timeout = 0")
        .expect("busy timeout");
    let mut p = replay();
    p.lock = Some((file.clone(), "write".to_owned()));
    let got = store.prune_episode_sessions(&mut p, 1, None, now(), Some("s1"));
    if let Some(other) = p.held.take() {
        other.execute_batch("ROLLBACK").expect("release");
    }
    let e = got.expect_err("the second chunk is refused");
    let refusal = bulk::Failed::Write(e).refusal();
    assert_eq!(refusal["class"], "OperationalError", "{refusal}");
    assert_eq!(left(&file), ["s05", "s06", "s07", "s08", "s09"]);
    let got = store
        .prune_episode_sessions(&mut replay(), 1, None, now(), Some("s1"))
        .expect("the rest");
    assert_eq!(got.value, ["s05", "s06", "s07", "s08", "s09"]);
    assert!(left(&file).is_empty());
}

/// A TTL of zero or less reads no clock and takes no lock; a TTL with no
/// session past it reads the clock and writes nothing.
#[test]
fn nothing_past_the_ttl_writes_nothing() {
    let (_d, file, mut store) = fresh("none");
    nine(&mut store);
    let before = log_count(&file);
    for ttl in [0, -1, i64::MIN] {
        let mut p = replay();
        p.wall.clear();
        p.mono.clear();
        let got = store
            .prune_episode_sessions(&mut p, ttl, None, None, Some("s1"))
            .expect("no prune");
        assert!(got.value.is_empty() && got.chunks.is_empty(), "{ttl}");
        assert!(p.order.borrow().is_empty(), "{ttl}: {:?}", p.order.borrow());
    }
    let mut p = replay();
    let got = store
        .prune_episode_sessions(
            &mut p,
            1,
            None,
            Some(instant("2001-01-01T00:00:00+00:00")),
            None,
        )
        .expect("none past");
    assert!(got.value.is_empty());
    assert_eq!(log_count(&file), before);
    assert_eq!(left(&file).len(), 9);
}

/// `keep_session_id` is never pruned, however old.
#[test]
fn the_kept_session_is_kept() {
    let (_d, file, mut store) = fresh("keep");
    nine(&mut store);
    let got = store
        .prune_episode_sessions(&mut replay(), 1, Some("s02"), now(), None)
        .expect("prune");
    assert!(!got.value.iter().any(|s| s == "s02"));
    assert_eq!(left(&file), ["s02"]);
}

/// Without `now` the wall clock is read twice (the cutoff, then the
/// candidates), as the reference reads `utcnow`; the later reading picks
/// the candidates.
#[test]
fn without_now_the_wall_clock_is_read_twice() {
    let (_d, file, mut store) = fresh("wall");
    nine(&mut store);
    let mut p = replay();
    p.wall = [instant("2001-01-03T12:00:00+00:00"), instant(NOW)].into();
    let got = store
        .prune_episode_sessions(&mut p, 1, None, None, None)
        .expect("prune");
    let walls = p.order.borrow().iter().filter(|r| *r == "wall").count();
    assert_eq!(walls, 2);
    // The cutoff is the first reading's (2001-01-02T12:00): only s01 and
    // s02 are older, of the nine candidates the second reading gave.
    assert_eq!(got.value, ["s01", "s02"]);
    assert_eq!(left(&file).len(), 7);
}

/// Each episode deleted is one `episode_delete` row under `session`, in
/// rowid order, with the episode's id as its whole (compact) payload.
#[test]
fn each_episode_is_one_episode_delete_row() {
    let (_d, file, mut store) = fresh("rows");
    put(
        &mut store,
        vec![
            episode(3, "sA", "2001-01-02T00:00:00+00:00"),
            episode(1, "sA", "2001-01-03T00:00:00+00:00"),
            episode(2, "sB", "2001-01-01T00:00:00+00:00"),
        ],
    );
    let before = log_count(&file);
    store
        .prune_episode_sessions(&mut replay(), 1, None, now(), Some("s9"))
        .expect("prune");
    let conn = rusqlite::Connection::open(&file).expect("open");
    let mut st = conn
        .prepare("SELECT kind, session, payload FROM log WHERE seq > ? ORDER BY seq")
        .expect("select");
    let rows: Vec<(String, Option<String>, String)> = st
        .query_map([before], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .expect("rows")
        .map(|r| r.expect("row"))
        .collect();
    // sB is the older session (by its newest episode), then sA's two by
    // rowid: 3 was put before 1.
    let want: Vec<(String, Option<String>, String)> = [2, 3, 1]
        .iter()
        .map(|&n| {
            (
                "episode_delete".to_owned(),
                Some("s9".to_owned()),
                format!("{{\"id\":\"{}\"}}", ulid(n, "01E")),
            )
        })
        .collect();
    assert_eq!(rows, want);
}

/// With no session past the TTL the prune takes no lock: it begins and
/// commits nothing, so it returns while another connection holds the
/// write lock and the store's connection waits for none.
#[test]
fn no_session_past_the_ttl_takes_no_lock() {
    let (_d, file, mut store) = fresh("no-lock");
    nine(&mut store);
    store
        .connection()
        .busy_timeout(std::time::Duration::ZERO)
        .expect("no wait");
    let other = rusqlite::Connection::open(&file).expect("another writer");
    other
        .execute_batch("BEGIN IMMEDIATE")
        .expect("the write lock");
    let mut p = replay();
    let got = store.prune_episode_sessions(
        &mut p,
        1,
        None,
        Some(instant("2001-01-01T00:00:00+00:00")),
        None,
    );
    other.execute_batch("ROLLBACK").expect("release");
    let got = got.expect("no lock taken");
    assert!(got.value.is_empty() && got.chunks.is_empty());
    assert!(p.order.borrow().is_empty(), "{:?}", p.order.borrow());
    assert_eq!(left(&file).len(), 9);
}

/// The cutoff's OverflowError carries CPython's text: `timedelta` refuses
/// days past a C int, then days past 999,999,999; within those, a cutoff
/// before the year 1 is out of the date's range.
#[test]
fn an_overflowing_cutoff_says_what_cpython_says() {
    use bettermemory_core::store::write::WriteError;
    use bettermemory_core::store::writers::RecordWriteError;
    let (_d, file, mut store) = fresh("overflow");
    nine(&mut store);
    for (ttl, now, want) in [
        (
            999_999_999,
            "0001-01-01T00:00:00+00:00",
            "date value out of range",
        ),
        (1, "0001-01-01T00:00:00+00:00", "date value out of range"),
        (
            1_000_000_000,
            NOW,
            "days=1000000000; must have magnitude <= 999999999",
        ),
        (
            2_147_483_647,
            NOW,
            "days=2147483647; must have magnitude <= 999999999",
        ),
        (
            2_147_483_648,
            NOW,
            "Python int too large to convert to C int",
        ),
        (i64::MAX, NOW, "Python int too large to convert to C int"),
    ] {
        let got = store.prune_episode_sessions(&mut replay(), ttl, None, Some(instant(now)), None);
        match got {
            Err(RecordWriteError::Write(WriteError::Refused { class, text })) => {
                assert_eq!(class, "OverflowError", "{ttl}");
                assert_eq!(text.as_deref(), Some(want), "{ttl}");
            }
            other => panic!("{ttl}: {other:?}"),
        }
    }
    assert_eq!(left(&file).len(), 9);
}
