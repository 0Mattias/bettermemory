//! Cases a plausible wrong `digest_reads` fails: ids not deduplicated, a
//! chunk boundary off by one, the tombstones' order, `str()` keys,
//! `list()` of a dict and of a text, the build flag each read asks with,
//! the mark's overflow left as an error, the warning's text for a column
//! that is not UTF-8, the field order of a light
//! record's raises, and a memo that keeps None or an error, or one memo
//! per caller instead of one shared by all three; stated difference D1, an
//! id that does not encode raising UnicodeEncodeError whatever error the
//! connection holds from an earlier statement.

use std::collections::BTreeSet;

use bettermemory_core::digest_reads::{
    bodies_of, digest_ambient_ids, digest_scope_groups, digest_tokens_of, digest_unanswered_ids,
    light_records, memo_mark, scopes_memo, similar_memo, supersession_memo, DigestAnswer,
    DigestMemoKey, MarkError, MarkSource, ReadError, StoreDigestMemo, IN_CHUNK,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::scope_match::detect::ScopeMemoKey;
use bettermemory_core::scope_match::ScopeError;
use bettermemory_core::search_dedup::{DedupError, MemoKey};
use bettermemory_core::supersession::{SupersessionMemoKey, SupersessionReport};
use bettermemory_core::unicode::cps;
use rusqlite::{params, Connection};

fn store() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE digest_records (doc INTEGER PRIMARY KEY, removed, id, rid, \
         category, sha, scopes, cwd, tokens);
         CREATE TABLE memories (id, scopes_json, confidence, body, created, updated);
         CREATE TABLE tombstones (id, scopes_json, confidence, body, created, updated, \
         removed, removed_reason);
         CREATE TABLE standing (record_id, body_sha256);",
    )
    .unwrap();
    conn
}

fn memory(conn: &Connection, rowid: i64, id: &str, created: &str) {
    conn.execute(
        "INSERT INTO memories (rowid, id, scopes_json, confidence, body, created, updated) \
         VALUES (?, ?, '[]', 'high', ?, ?, ?)",
        params![rowid, id, format!("body of {id}"), created, created],
    )
    .unwrap();
}

/// Answers every `digest_mark` with `answer` and records each `build`.
struct Marks {
    answer: Result<Option<String>, MarkError>,
    asked: Vec<bool>,
}

impl MarkSource for Marks {
    fn digest_mark(&mut self, build: bool) -> Result<Option<String>, MarkError> {
        self.asked.push(build);
        self.answer.clone()
    }
}

fn marks(answer: Result<Option<&str>, MarkError>) -> Marks {
    Marks {
        answer: answer.map(|m| m.map(str::to_owned)),
        asked: Vec::new(),
    }
}

fn ids(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("m{i:04}")).collect()
}

#[test]
fn ids_are_deduplicated_before_chunking() {
    let conn = store();
    for i in 0..600 {
        memory(&conn, i + 1, &format!("m{i:04}"), "2026-01-01T00:00:00Z");
    }
    // m0003 again past the first chunk: read twice without the dedup.
    let mut asked: Vec<PyStr> = ids(600).iter().map(|i| cps(i)).collect();
    asked.insert(550, cps("m0003"));
    let found = light_records(&conn, &asked, false).unwrap();
    assert_eq!(found.len(), 600);
    let distinct: BTreeSet<_> = found.iter().map(|r| r.id.clone()).collect();
    assert_eq!(distinct.len(), 600);
}

#[test]
fn every_chunk_boundary_is_read() {
    let conn = store();
    let all = ids(2 * IN_CHUNK + 1);
    for (i, id) in all.iter().enumerate() {
        memory(&conn, i as i64 + 1, id, "2026-01-01T00:00:00Z");
        conn.execute(
            "INSERT INTO digest_records (removed, id, tokens) VALUES (0, ?, ?)",
            params![id, format!("t{i}")],
        )
        .unwrap();
    }
    assert_eq!(IN_CHUNK, 500);
    let bodies = bodies_of(&conn, &all).unwrap();
    assert_eq!(bodies.len(), all.len());
    for edge in [0, 499, 500, 999, 1000] {
        assert!(bodies.contains_key(&all[edge]), "{edge}");
    }
    let tokens = digest_tokens_of(&conn, &all, false).unwrap();
    assert_eq!(tokens.len(), all.len());
    assert!(digest_tokens_of(&conn, &all, true).unwrap().is_empty());
    let light: Vec<PyStr> = all.iter().map(|i| cps(i)).collect();
    assert_eq!(
        light_records(&conn, &light, false).unwrap().len(),
        all.len()
    );
}

#[test]
fn tombstones_come_by_removed_text_then_rowid_descending() {
    let conn = store();
    let rows = [
        (1, "t1", "2026-03-01T00:00:00Z"),
        (2, "t2", "2026-03-01T00:00:00Z"),
        (3, "t3", "2026-03-01T00:00:00+05:00"),
        (4, "t4", "2026-02-01T00:00:00Z"),
    ];
    for (rowid, id, removed) in rows {
        conn.execute(
            "INSERT INTO tombstones (rowid, id, scopes_json, confidence, body, created, \
             updated, removed, removed_reason) VALUES (?, ?, '[]', 'low', 'b', ?, ?, ?, NULL)",
            params![rowid, id, removed, removed, removed],
        )
        .unwrap();
    }
    let asked: Vec<PyStr> = ["t4", "t3", "t1", "t2"].iter().map(|i| cps(i)).collect();
    let order: Vec<PyStr> = light_records(&conn, &asked, true)
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    // The text, not the instant: `Z` sorts after `+`, though t3 was
    // removed five hours earlier than t1.
    assert_eq!(order, vec![cps("t2"), cps("t1"), cps("t3"), cps("t4")]);
}

#[test]
fn keys_and_tokens_are_str_of_the_column() {
    let conn = store();
    conn.execute_batch(
        "INSERT INTO digest_records (removed, id, category, tokens) VALUES (0, 'a', 'x', X'7820792b');
         INSERT INTO digest_records (removed, id, category, tokens) VALUES (0, 'b', 'x', NULL);
         INSERT INTO digest_records (removed, id, category, tokens) VALUES (0, 'c', 'x', 2.5);
         INSERT INTO digest_records (removed, id, category) VALUES (0, X'27', 'ambient');
         INSERT INTO digest_records (removed, id, category) VALUES (0, 7, 'ambient');
         INSERT INTO memories (id, body) VALUES ('m', X'00ff');",
    )
    .unwrap();
    let t = digest_tokens_of(&conn, &["a".into(), "b".into(), "c".into()], false).unwrap();
    let set = |k: &str| t[k].iter().cloned().collect::<Vec<_>>();
    assert_eq!(set("a"), vec!["b'x", "y+'"]);
    assert_eq!(set("b"), vec!["None"]);
    assert_eq!(set("c"), vec!["2.5"]);
    let mut m = marks(Ok(Some("1:m")));
    let mut ambient = digest_ambient_ids(&conn, "S", &mut m)
        .unwrap()
        .rows
        .unwrap();
    ambient.sort();
    assert_eq!(ambient, vec!["7".to_owned(), "b\"'\"".to_owned()]);
    let bodies = bodies_of(&conn, &["m".into()]).unwrap();
    assert_eq!(bodies["m"], cps("b'\\x00\\xff'"));
}

#[test]
fn scopes_are_list_of_the_json_value() {
    let conn = store();
    conn.execute_batch(
        "INSERT INTO digest_records (removed, rid, scopes, cwd) VALUES (0, 1, '{\"k2\": 1, \"k1\": 2}', 'a');
         INSERT INTO digest_records (removed, rid, scopes, cwd) VALUES (0, 2, '\"ab\"', 'b');
         INSERT INTO digest_records (removed, rid, scopes, cwd) VALUES (0, 3, NULL, 4);
         INSERT INTO digest_records (removed, rid, scopes, cwd) VALUES (1, 0, 'nope', 'c');",
    )
    .unwrap();
    let mut m = marks(Ok(Some("1:m")));
    let groups = digest_scope_groups(&conn, "S", &mut m)
        .unwrap()
        .rows
        .unwrap();
    // What is no list names no scope: a damaged value, not an answer.
    assert_eq!(groups[0].0, vec![]);
    assert_eq!(groups[1].0, vec![]);
    assert_eq!(groups[2], (vec![], cps("4"), 1));
    conn.execute_batch("UPDATE digest_records SET scopes = '[\"k2\", 3]' WHERE rid = 2")
        .unwrap();
    let groups = digest_scope_groups(&conn, "S", &mut m).unwrap();
    assert_eq!(
        groups.rows.unwrap()[1].0,
        vec![PyValue::Str(cps("k2")), PyValue::Int("3".into())]
    );
}

#[test]
fn each_read_asks_with_its_build_flag() {
    let conn = store();
    let mut m = marks(Ok(Some("1:m")));
    digest_scope_groups(&conn, "S", &mut m).unwrap();
    digest_ambient_ids(&conn, "S", &mut m).unwrap();
    digest_unanswered_ids(&conn, &mut m).unwrap();
    memo_mark(&mut m).unwrap();
    assert_eq!(m.asked, vec![true, false, false, true]);
}

#[test]
fn a_mark_that_raises_is_an_error_not_none() {
    let conn = store();
    for e in [MarkError::Overflow, MarkError::Index] {
        let mut m = marks(Err(e));
        assert_eq!(
            digest_scope_groups(&conn, "S", &mut m).unwrap_err(),
            ReadError::Mark(e)
        );
        assert_eq!(
            digest_ambient_ids(&conn, "S", &mut m).unwrap_err(),
            ReadError::Mark(e)
        );
        assert_eq!(
            digest_unanswered_ids(&conn, &mut m).unwrap_err(),
            ReadError::Mark(e)
        );
    }
    assert_eq!(MarkError::Overflow.class(), "OverflowError");
}

#[test]
fn only_the_ambient_and_group_reads_warn() {
    let conn = store();
    conn.execute_batch("DROP TABLE digest_records").unwrap();
    let mut m = marks(Ok(Some("1:m")));
    let groups = digest_scope_groups(&conn, "P", &mut m).unwrap();
    assert!(groups.rows.is_none());
    assert_eq!(
        groups.warning.as_deref(),
        Some("store P: the digest could not be read (no such table: digest_records)")
    );
    assert!(digest_ambient_ids(&conn, "P", &mut m)
        .unwrap()
        .warning
        .is_some());
    assert_eq!(digest_unanswered_ids(&conn, &mut m).unwrap(), None);
    let e = digest_tokens_of(&conn, &["a".into()], false).unwrap_err();
    assert_eq!(e.class(), "OperationalError");
    assert!(digest_tokens_of(&conn, &[], false).unwrap().is_empty());
}

/// The warning carries `sqlite3`'s message for a text that is not UTF-8:
/// the column's name and the text, each byte past ASCII shown as U+FFFD
/// (read from CPython 3.13.13; the reference logs `str(exc)`).
#[test]
fn an_undecodable_column_warns_with_sqlite3s_message() {
    let conn = store();
    conn.execute_batch(
        "INSERT INTO digest_records (doc, removed, id, rid, category, sha, scopes, cwd, tokens) \
         VALUES (1, 0, CAST(X'61ff' AS TEXT), 1, 'ambient', 'h', '[]', CAST(X'61ff' AS TEXT), 't')",
    )
    .unwrap();
    let mut m = marks(Ok(Some("1:m")));
    let groups = digest_scope_groups(&conn, "S", &mut m).unwrap();
    assert!(groups.rows.is_none());
    assert_eq!(
        groups.warning.as_deref(),
        Some(
            "store S: the digest could not be read \
             (Could not decode to UTF-8 column 'cwd' with text 'a\u{fffd}')"
        )
    );
    let ambient = digest_ambient_ids(&conn, "S", &mut m).unwrap();
    assert!(ambient.rows.is_none());
    assert_eq!(
        ambient.warning.as_deref(),
        Some(
            "store S: the digest could not be read \
             (Could not decode to UTF-8 column 'id' with text 'a\u{fffd}')"
        )
    );
}

#[test]
fn a_light_record_that_cannot_be_read_is_left_out() {
    let conn = store();
    conn.execute_batch(
        "INSERT INTO memories (rowid, id, scopes_json, created, updated) VALUES (9, 'late', 'nope', 'x', 'x');
         INSERT INTO memories (rowid, id, scopes_json, confidence, created, updated) VALUES (2, 'early', '[]', 'high', 5, 'x');
         INSERT INTO memories (rowid, id, scopes_json, created, updated) VALUES (3, 'both', 'nope', 5, 'x');",
    )
    .unwrap();
    memory(&conn, 4, "sound", "2026-01-02T03:04:05Z");
    let read = |ids: &[&str]| {
        let ids: Vec<PyStr> = ids.iter().map(|i| cps(i)).collect();
        light_records(&conn, &ids, false)
    };
    // A number where the time stands is no damage a file has.
    assert_eq!(
        read(&["late", "early"]).unwrap_err().class(),
        "AttributeError"
    );
    let found = read(&["late", "both", "sound"]).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, cps("sound"));
    let surrogate = vec![cps("late"), vec![0xD800]];
    assert_eq!(
        light_records(&conn, &surrogate, false).unwrap_err().class(),
        "UnicodeEncodeError"
    );
}

/// D1: the reference raises the connection's last SQLite error
/// (OperationalError, `no such table: nosuch`) when its statement text ran
/// before on the connection and an earlier statement failed; this build
/// raises the bind's own UnicodeEncodeError, on either table.
#[test]
fn d1_a_bind_error_is_not_an_earlier_statements_error() {
    let conn = store();
    memory(&conn, 1, "x", "2026-01-02T03:04:05Z");
    let one = vec![cps("x")];
    let surrogate = vec![vec![0x62, 0xD800]];
    for removed in [false, true] {
        light_records(&conn, &one, removed).unwrap();
        for _ in 0..2 {
            assert!(conn.execute("SELECT * FROM nosuch", []).is_err());
            let err = light_records(&conn, &surrogate, removed).unwrap_err();
            assert_eq!(err.class(), "UnicodeEncodeError", "removed={removed}");
            assert_ne!(err.class(), "OperationalError");
        }
    }
}

struct Holder {
    memo: StoreDigestMemo,
    runs: usize,
}

fn holder() -> Holder {
    Holder {
        memo: StoreDigestMemo::new(),
        runs: 0,
    }
}

fn scope_key() -> ScopeMemoKey {
    ScopeMemoKey::ProjectScopesAndRoots
}

fn scopes(h: &mut Holder, mark: Option<&str>, answer: Option<&str>) -> Option<String> {
    let found = scopes_memo(
        h,
        |h| &mut h.memo,
        mark,
        &scope_key(),
        &mut |h: &mut Holder| {
            h.runs += 1;
            Ok::<_, ScopeError>(answer.map(|a| (BTreeSet::from([cps(a)]), vec![])))
        },
    )
    .unwrap();
    found.map(|(s, _)| {
        String::from_iter(
            s.iter()
                .next()
                .unwrap()
                .iter()
                .map(|&c| char::from_u32(c).unwrap()),
        )
    })
}

#[test]
fn the_memo_keeps_neither_none_nor_an_error() {
    let mut h = holder();
    assert_eq!(scopes(&mut h, Some("1:m"), None), None);
    assert!(h.memo.keys().next().is_none());
    let key = MemoKey {
        removed: false,
        body: cps("b"),
    };
    let failed = similar_memo(
        &mut h,
        |h| &mut h.memo,
        Some("1:m"),
        &key,
        &mut |h: &mut Holder| {
            h.runs += 1;
            Err(DedupError::EmptyCache)
        },
    );
    assert!(failed.is_err());
    assert!(h.memo.keys().next().is_none());
    assert_eq!(scopes(&mut h, Some("1:m"), Some("a")), Some("a".into()));
    assert_eq!(scopes(&mut h, Some("1:m"), Some("b")), Some("a".into()));
    assert_eq!(h.runs, 3);
    // No mark: computed, nothing kept, nothing dropped.
    assert_eq!(scopes(&mut h, None, Some("c")), Some("c".into()));
    assert_eq!(scopes(&mut h, Some("1:m"), Some("d")), Some("a".into()));
    // A new mark drops what is held.
    assert_eq!(scopes(&mut h, Some("2:m"), Some("e")), Some("e".into()));
    assert_eq!(h.runs, 5);
}

#[test]
fn the_three_callers_share_sixteen_answers() {
    let mut h = holder();
    let mark = Some("1:m");
    scopes(&mut h, mark, Some("g"));
    let sup = SupersessionMemoKey {
        body: cps("new"),
        exclude: BTreeSet::from([cps("a"), cps("b")]),
    };
    let report = SupersessionReport {
        eligible: false,
        supersedes: vec![],
        conflicts: vec![],
    };
    supersession_memo(
        &mut h,
        |h| &mut h.memo,
        mark,
        &sup,
        &mut |_: &mut Holder| Ok(Some(report.clone())),
    )
    .unwrap();
    for i in 0..15 {
        let key = MemoKey {
            removed: i % 2 == 0,
            body: cps(&format!("body {i}")),
        };
        similar_memo(
            &mut h,
            |h| &mut h.memo,
            mark,
            &key,
            &mut |_: &mut Holder| Ok(Some(vec![])),
        )
        .unwrap();
    }
    let held: Vec<&DigestMemoKey> = h.memo.keys().collect();
    assert_eq!(held.len(), 16);
    // The scope answer, the oldest, went; the supersession one stayed.
    assert!(!held.contains(&&DigestMemoKey::Scopes(scope_key())));
    assert_eq!(held[0], &DigestMemoKey::Supersession(sup.clone()));
    let runs = h.runs;
    assert_eq!(scopes(&mut h, mark, Some("h")), Some("h".into()));
    assert_eq!(h.runs, runs + 1);
    // A held key moves to the end.
    let first = h.memo.keys().next().unwrap().clone();
    assert!(h.memo.lookup(mark, &first).is_some());
    assert_eq!(h.memo.keys().last(), Some(&first));
    // keep with no mark keeps nothing.
    h.memo.keep(
        None,
        DigestMemoKey::Scopes(scope_key()),
        DigestAnswer::Similar(vec![]),
    );
    assert_eq!(h.memo.keys().count(), 16);
}
