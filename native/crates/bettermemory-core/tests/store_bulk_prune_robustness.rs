//! Hostile states and arguments for the episode prune: typed errors or the
//! reference's answer, never a panic. Session ids and `created` texts of
//! any spelling are pruned exactly when their newest `created` sorts as
//! TEXT before the cutoff (SQLite's BINARY order, Python's `str` order); a
//! session id stored as a BLOB is declined before any lock; a TTL or a
//! `now` that puts the cutoff out of `datetime`'s range is the reference's
//! `OverflowError` with nothing written; thousands of sessions run in
//! chunks, in time linear in their number.

mod common;
mod timing;

use std::path::{Path, PathBuf};
use std::time::Duration;

use bettermemory_core::store::create;
use bettermemory_core::store::journal::cutoff;
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use common::bulk::{Failed, Replay};
use common::created::{fixed, fixture};
use common::opened;
use common::stores::{scratch, Scratch};
use common::written::instant;
use rusqlite::types::Value as Sql;

const NOW: &str = "2001-03-10T00:00:00+00:00";

fn fresh(name: &str) -> (Scratch, PathBuf, WritableStore) {
    let dir = scratch(&format!("prune-robust-{name}"));
    let c = dir.0.join("c");
    create::create(&c, &c.join("keys"), &mut fixed(&fixture())).expect("create");
    let file = c.join("memory.sqlite");
    let store = open_for_writing(&file, &c.join("keys"), &opened::engine_provider()).expect("open");
    (dir, file, store)
}

/// Rows put straight into `episodes`, as another writer could leave them.
fn insert(store: &WritableStore, rows: &[(Sql, Sql, Sql)]) {
    let conn = store.connection();
    conn.execute_batch("BEGIN").expect("begin");
    for (id, sid, created) in rows {
        conn.execute(
            "INSERT INTO episodes(id, session_id, created, body) VALUES (?, ?, ?, 'b')",
            rusqlite::params![id, sid, created],
        )
        .expect("insert");
    }
    conn.execute_batch("COMMIT").expect("commit");
}

fn replay() -> Replay {
    let mut p = Replay::setup(instant(NOW));
    p.mono = (0..400_000).map(|i| 100.0 + f64::from(i) / 32.0).collect();
    p
}

fn sessions(file: &Path) -> Vec<Sql> {
    let conn = rusqlite::Connection::open(file).expect("open");
    let mut st = conn
        .prepare("SELECT DISTINCT session_id FROM episodes ORDER BY session_id")
        .expect("select");
    st.query_map([], |r| r.get(0))
        .expect("rows")
        .map(|r| r.expect("row"))
        .collect()
}

fn text(s: &str) -> Sql {
    Sql::Text(s.to_owned())
}

#[test]
fn hostile_session_ids_and_created_texts_are_pruned_by_text_order() {
    let long = "s".repeat(100_000);
    let ids = [
        "",
        "'",
        "\"",
        "\u{0}",
        "a\u{0}b",
        "\u{1f600}",
        "\u{fffd}",
        "\u{10ffff}",
        "s1; DROP TABLE log",
        &long,
        "S1",
        "s1",
        "s1 ",
    ];
    let createds = [
        "",
        "0",
        "zzz",
        "2001-01-01",
        "2001-02-07T23:59:59.999999+00:00",
        "2001-02-08T00:00:00+00:00",
        "2001-02-08T00:00:00+00:00\u{0}",
        "2001-02-08",
        "\u{0}",
        "\u{10ffff}",
        "2001-02-08T00:00:00Z",
        "\u{fffd}\u{fffd}",
    ];
    let (_d, file, mut store) = fresh("hostile");
    let mut rows = Vec::new();
    for (n, sid) in ids.iter().enumerate() {
        for (j, created) in createds.iter().enumerate() {
            // Each session gets a run of `created` texts starting at its
            // own place, so their newest differ.
            if (j + n) % 3 == 0 {
                rows.push((text(&format!("e{n}-{j}")), text(sid), text(created)));
            }
        }
    }
    // An integer `created` and session id: the TEXT affinity stores text.
    rows.push((text("e-int"), Sql::Integer(7), Sql::Integer(5)));
    insert(&store, &rows);
    let cut = cutoff(30, instant(NOW)).expect("cutoff");
    assert_eq!(cut, "2001-02-08T00:00:00+00:00");
    let mut want: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    for sid in ids.iter().map(|s| (*s).to_owned()).chain(["7".to_owned()]) {
        let newest = rows
            .iter()
            .filter(|(_, s, _)| *s == text(&sid) || (sid == "7" && *s == Sql::Integer(7)))
            .map(|(_, _, c)| match c {
                Sql::Text(t) => t.clone(),
                Sql::Integer(i) => i.to_string(),
                _ => unreachable!(),
            })
            .max();
        match newest {
            Some(t) if t < cut => want.push(sid),
            Some(_) => kept.push(sid),
            None => {}
        }
    }
    let got = store
        .prune_episode_sessions(&mut replay(), 30, None, Some(instant(NOW)), Some("s"))
        .expect("prune");
    let mut pruned = got.value.clone();
    pruned.sort();
    want.sort();
    assert_eq!(pruned, want);
    let mut left: Vec<Sql> = kept.iter().map(|s| text(s)).collect();
    left.sort_by(|a, b| match (a, b) {
        (Sql::Text(a), Sql::Text(b)) => a.cmp(b),
        _ => std::cmp::Ordering::Equal,
    });
    assert_eq!(sessions(&file), left);
}

#[test]
fn a_blob_session_id_or_created_never_panics() {
    for (name, sid, created) in [
        (
            "blob-sid",
            Sql::Blob(b"s\xff".to_vec()),
            text("2001-01-01T00:00:00+00:00"),
        ),
        ("blob-created", text("sB"), Sql::Blob(b"\x00".to_vec())),
        ("real-created", text("sR"), Sql::Real(5.5)),
        ("empty-blob", Sql::Blob(Vec::new()), Sql::Blob(Vec::new())),
    ] {
        let (_d, file, mut store) = fresh(name);
        insert(&store, &[(text("e1"), sid, created)]);
        let before = sessions(&file);
        match store.prune_episode_sessions(&mut replay(), 1, None, Some(instant(NOW)), None) {
            Ok(got) => assert!(got.value.len() <= 1, "{name}"),
            Err(e) => {
                assert!(!e.class().is_empty(), "{name}");
                assert_eq!(sessions(&file), before, "{name}: a refusal wrote");
            }
        }
    }
}

#[test]
fn a_cutoff_out_of_range_is_an_overflow_error_and_writes_nothing() {
    let (_d, file, mut store) = fresh("overflow");
    insert(
        &store,
        &[(text("e1"), text("s1"), text("2001-01-01T00:00:00+00:00"))],
    );
    for (ttl, now) in [
        (i64::MAX, NOW),
        (1_000_000_000, NOW),
        (999_999_999, NOW),
        (731_000, NOW),
        (1, "0001-01-01T00:00:00+00:00"),
        (1, "0001-01-01T23:59:59.999999+00:00"),
    ] {
        let got = store.prune_episode_sessions(&mut replay(), ttl, None, Some(instant(now)), None);
        let e = got.expect_err("out of range");
        let refusal = Failed::Write(e).refusal();
        assert_eq!(refusal["class"], "OverflowError", "{ttl} {now}: {refusal}");
        assert_eq!(sessions(&file).len(), 1);
    }
    for ttl in [i64::MIN, -999_999_999, 0] {
        let got = store
            .prune_episode_sessions(&mut replay(), ttl, None, None, None)
            .expect("nothing");
        assert!(got.value.is_empty());
    }
    let got = store
        .prune_episode_sessions(
            &mut replay(),
            1,
            None,
            Some(instant("9999-12-31T23:59:59.999999+00:00")),
            None,
        )
        .expect("the latest instant");
    assert_eq!(got.value, ["s1"]);
}

fn many(n: usize) -> (Scratch, PathBuf, WritableStore) {
    let (d, file, store) = fresh(&format!("many-{n}"));
    let rows: Vec<(Sql, Sql, Sql)> = (0..n)
        .map(|i| {
            (
                text(&format!("e{i:06}")),
                text(&format!("s{i:06}")),
                text(&format!(
                    "2000-{:02}-{:02}T00:00:00+00:00",
                    i % 12 + 1,
                    i % 28 + 1
                )),
            )
        })
        .collect();
    insert(&store, &rows);
    (d, file, store)
}

#[test]
fn thousands_of_sessions_are_pruned_in_chunks() {
    let (_d, file, mut store) = many(3_000);
    let got = store
        .prune_episode_sessions(&mut replay(), 1, None, Some(instant(NOW)), None)
        .expect("prune");
    assert_eq!(got.value.len(), 3_000);
    assert!(got.chunks.len() > 1);
    assert!(sessions(&file).is_empty());
}

/// Ten times the sessions takes about ten times as long: each session's
/// recheck and delete is one indexed read and its rows, and the chunks
/// add a constant each.
#[test]
fn the_prune_grows_linearly_in_the_sessions() {
    let size = |n: usize| -> Duration {
        let (_d, _file, mut store) = many(n);
        let mut p = replay();
        timing::once(|| {
            store
                .prune_episode_sessions(&mut p, 1, None, Some(instant(NOW)), None)
                .expect("prune")
        })
    };
    let mut small = || size(150);
    let mut large = || size(1_500);
    timing::grows_within("the episode prune", timing::TENFOLD, &mut small, &mut large);
}
