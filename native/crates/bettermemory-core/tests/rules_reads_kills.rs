//! `rules::reads` and `lifetimes::lapsed_ids` over a scripted store: which
//! reads each makes, and what it answers from them. A wrong build fails
//! here: a body read again while the memo holds its sha, or not read again
//! once it changed, the records left unread where the digest does not
//! answer, a hunch or an agent's own words read as a rule, a standing
//! record listed among the ones nobody answered for, the refused or the
//! answered kept, the answers read for a record whose own dates are inside
//! its lifetime, the log read for one an answer or its words make a rule,
//! a current answer below the threshold giving way to the words, and a use
//! at the lifetime's very end taken for none.

mod common;
mod standing_reads_world;

use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use bettermemory_core::datetime::DateTime;
use bettermemory_core::lifetimes::lapsed_ids;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::records::Memory;
use bettermemory_core::rules::{clear_read, rule_ids, unanswered_rules, RuleStore};
use bettermemory_core::store::record_reads::TextRow;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::{caches, standing};
use common::lifetimes::{at, memory};
use serde_json::{json, Value};
use standing_reads_world::{build, sha_hex, View, World};

/// The tests share the two memos of the process.
fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    clear_read();
    standing::clear_shas();
    turn
}

/// The scripted store's texts: an id that starts with `U` is the user's.
impl RuleStore for World {
    fn digest_unanswered_shas(&mut self) -> Option<Vec<(String, String)>> {
        let ids = self.unanswered.clone()?;
        let sha = |id: &String| sha_hex(&to_string(&self.bodies[id]).unwrap());
        Some(ids.iter().map(|id| (id.clone(), sha(id))).collect())
    }
    fn memory_ids(&mut self) -> Vec<String> {
        self.recs.iter().map(|r| r.id.clone()).collect()
    }
    fn texts_of(&mut self, ids: &[String]) -> Vec<TextRow> {
        self.log.borrow_mut().push(json!(["x", ids]));
        let row = |id: &String| {
            let rec = self.recs.iter().find(|r| r.id == *id)?;
            let user = id.starts_with('U');
            Some(TextRow {
                id: id.clone(),
                category: rec.category.clone(),
                source: Some(if user { "user-correction" } else { "inferred" }.to_owned()),
                body: to_string(&self.bodies[id]).unwrap(),
            })
        };
        ids.iter().filter_map(row).collect()
    }
}

/// A store of `(id, category, body, answer)`, newest first, every answer
/// for the body held.
fn script(records: &[(&str, Value, &str, Value)]) -> (World, View) {
    let recs: Vec<Value> = records
        .iter()
        .enumerate()
        .map(|(n, (id, category, body, answer))| {
            let updated = format!("{:02}", 99 - n);
            json!([id, category, updated, ["ops"], "P001", null, answer, body])
        })
        .collect();
    let bodies: serde_json::Map<String, Value> = records
        .iter()
        .map(|(id, _, body, _)| ((*id).to_owned(), json!(body)))
        .collect();
    let unanswered: Vec<&str> = records
        .iter()
        .filter(|r| r.3.is_null())
        .map(|r| r.0)
        .collect();
    build(&json!({
        "recs": recs, "bodies": bodies, "tau": true, "links": {}, "returned": [],
        "unanswered": unanswered, "candidates": null, "tombs": {}, "mems": [],
        "admit": null, "deny": []
    }))
}

/// The logged calls of kind `kind`, and the log emptied.
fn calls(world: &World, kind: &str) -> Vec<Value> {
    let all = std::mem::take(&mut *world.log.borrow_mut());
    all.into_iter().filter(|c| c[0] == kind).collect()
}

#[test]
fn what_reads_as_a_rule_is_one_until_an_agent_answers() {
    let _turn = turn();
    let (mut world, mut view) = script(&[
        ("A1", json!(null), "Ruling: squash.", json!(null)),
        ("A2", json!(null), "The job never retries.", json!(null)),
        ("U3", json!(null), "Never push on Friday.", json!(null)),
        ("U4", json!("hunch"), "Rule: maybe.", json!(null)),
        ("U5", json!(null), "The port is 6543.", json!(null)),
        ("U6", json!(null), "Always ask Ana.", json!(0.1)),
        ("A7", json!(null), "Reviews go to Ana.", json!(0.9)),
        ("U8", json!("ambient"), "Always lint.", json!(null)),
    ]);
    let got = rule_ids(&mut world, &mut view).unwrap();
    // U8 is standing by its category, whatever its words.
    assert_eq!(
        got.0,
        ["A7", "U8"],
        "answered or ambient, in the rows' order"
    );
    assert_eq!(got.1, ["A1", "U3"]);
    view.deny = vec![Some("P001".to_owned())];
    let none: Vec<String> = Vec::new();
    assert_eq!(
        rule_ids(&mut world, &mut view).unwrap(),
        (none.clone(), none)
    );
}

#[test]
fn a_body_is_read_once_and_again_when_it_changes() {
    let _turn = turn();
    let (mut world, mut view) = script(&[
        ("A1", json!(null), "Ruling: squash.", json!(null)),
        ("A2", json!(null), "The port is 6543.", json!(null)),
    ]);
    let ask = |world: &mut World, view: &mut View| {
        let got = unanswered_rules(world, view).unwrap();
        (got, calls(world, "x"))
    };
    let (got, reads) = ask(&mut world, &mut view);
    assert_eq!(got, ["A1"]);
    // Every body, then the category and source of the one that directs.
    assert_eq!(reads, [json!(["x", ["A1", "A2"]]), json!(["x", ["A1"]])]);
    let (got, reads) = ask(&mut world, &mut view);
    assert_eq!(got, ["A1"]);
    assert_eq!(reads, [json!(["x", []]), json!(["x", ["A1"]])]);
    world.bodies.insert("A2".into(), cps("Rule: the port."));
    let (got, reads) = ask(&mut world, &mut view);
    assert_eq!(got, ["A1", "A2"]);
    assert_eq!(reads[0], json!(["x", ["A2"]]));
    caches::clear_all();
    let (_, reads) = ask(&mut world, &mut view);
    assert_eq!(
        reads[0],
        json!(["x", ["A1", "A2"]]),
        "the registry empties it"
    );
}

#[test]
fn without_the_digest_every_record_is_read_each_time() {
    let _turn = turn();
    let (mut world, mut view) = script(&[
        ("A1", json!(null), "Ruling: squash.", json!(null)),
        ("A2", json!(null), "Rule: answered.", json!(0.1)),
    ]);
    world.unanswered = None;
    for _ in 0..2 {
        assert_eq!(unanswered_rules(&mut world, &mut view).unwrap(), ["A1"]);
        assert_eq!(calls(&world, "x")[0], json!(["x", ["A1", "A2"]]));
    }
    // Nothing that directs: no row is read.
    let (mut world, mut view) = script(&[("A1", json!(null), "A fact.", json!(null))]);
    assert!(unanswered_rules(&mut world, &mut view).unwrap().is_empty());
    assert!(calls(&world, "r").is_empty());
}

/// Record `id` of the lifetimes' fixtures: a fact last changed on the
/// second of January.
fn fact(id: &str, body: &str, more: Value) -> Memory {
    let mut row = json!({
        "c": null, "src": "inferred", "s": ["global"], "b": body,
        "u": "2026-01-02T03:04:05+00:00"
    });
    for (key, value) in more.as_object().unwrap() {
        row[key] = value.clone();
    }
    let mut m = memory(&row);
    m.fields.id = cps(id);
    m
}

struct Asked {
    lapsed: Vec<String>,
    rows: Vec<Value>,
    /// The ids the log was asked for, None where it was not read.
    log: Option<Vec<String>>,
}

fn ask(world: &mut World, memories: &[Memory], now: &str, used: &[(&str, &str)]) -> Asked {
    let texts = |ids: &[PyStr]| ids.iter().map(|i| to_string(i).unwrap()).collect();
    let used: BTreeMap<PyStr, DateTime> = used.iter().map(|(id, t)| (cps(id), at(t))).collect();
    let mut log = None;
    let got: HashSet<PyStr> = lapsed_ids(world, memories, &at(now), &mut |ids| {
        log = Some(texts(ids));
        used.clone()
    })
    .unwrap();
    let mut lapsed: Vec<String> = texts(&got.into_iter().collect::<Vec<_>>());
    lapsed.sort();
    Asked {
        lapsed,
        rows: calls(world, "r"),
        log,
    }
}

#[test]
fn the_store_is_read_only_for_records_past_their_own_dates() {
    let _turn = turn();
    let (mut world, _) = script(&[
        ("A1", json!(null), "The port is 6543.", json!(null)),
        ("A2", json!(null), "Reviews go to Ana.", json!(0.9)),
        ("A3", json!(null), "Ruling: squash.", json!(null)),
        ("A4", json!(null), "Ruling: not one.", json!(0.1)),
    ]);
    let memories = [
        fact("A1", "The port is 6543.", json!({})),
        fact("A2", "Reviews go to Ana.", json!({})),
        fact("A3", "Ruling: squash.", json!({})),
        fact("A4", "Ruling: not one.", json!({})),
        fact("A5", "The user's.", json!({"src": "explicit-statement"})),
        fact("A6", "Verified.", json!({"v": "2026-03-01T00:00:00+00:00"})),
    ];
    // Ninety days on, to the second: nothing is past its lifetime.
    let got = ask(&mut world, &memories, "2026-04-02T03:04:05+00:00", &[]);
    assert!(got.lapsed.is_empty() && got.rows.is_empty() && got.log.is_none());
    let now = "2026-04-02T03:04:06+00:00";
    let got = ask(&mut world, &memories, now, &[]);
    assert_eq!(got.rows, [json!(["r", ["A1", "A2", "A3", "A4"]])]);
    assert_eq!(got.log.unwrap(), ["A1", "A4"], "the rules pay for no log");
    assert_eq!(got.lapsed, ["A1", "A4"]);
    // Used at the very end of the lifetime, and a second before it.
    let used = [
        ("A1", "2026-01-02T03:04:06+00:00"),
        ("A4", "2026-01-02T03:04:05+00:00"),
    ];
    let got = ask(&mut world, &memories, now, &used);
    assert_eq!(got.lapsed, ["A4"]);
    // Rules alone: the answers are read, the log is not.
    let got = ask(&mut world, &memories[1..3], now, &[]);
    assert!(got.lapsed.is_empty() && got.log.is_none());
    assert_eq!(got.rows.len(), 1);
}
