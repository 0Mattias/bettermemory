//! Cases a plausible wrong `response_objections` fails: the order of the
//! admission and the loads, which errors each read swallows, the bounds,
//! the de-duplication and the entry's shape.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::admission::EveryRecord;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::response_objections::{
    admitted_ids, attach_link_annotations, contradicting_ids, AdmissionError, Fault, LinkBounds,
    LinkMap, ObjectionAdmission, ReadError,
};
use bettermemory_core::response_trust::{get, Row};
use common::response_objections::{cps, map_of, memory, text, Gate, Log, Store};
use serde_json::{json, Value};

fn ids(list: &[&str]) -> Vec<PyStr> {
    list.iter().map(|s| cps(s)).collect()
}

fn setup(script: Value, gate: Option<Value>) -> (Log, Store, Option<Gate>) {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let store = Store {
        s: script,
        log: log.clone(),
    };
    (log.clone(), store, gate.map(|g| Gate::new(&g, log)))
}

fn m(id: &str, links: Value) -> Value {
    json!([id, ["s"], format!("Body of {id}. More."), links])
}

fn attach(
    script: Value,
    gate: Option<Value>,
    hits: &[&str],
    bounds: LinkBounds,
) -> (Vec<Row>, Result<LinkMap, Fault>, Vec<Value>) {
    let (log, mut store, mut gate) = setup(script, gate);
    let hits = ids(hits);
    let mut out: Vec<Row> = hits
        .iter()
        .map(|h| vec![(PyValue::str("id"), PyValue::Str(h.clone()))])
        .collect();
    let got = attach_link_annotations(
        &mut out,
        &hits,
        &[],
        &mut store,
        gate.as_mut().map(|g| g as &mut dyn ObjectionAdmission),
        &[],
        bounds,
    );
    let calls = log.borrow().clone();
    (out, got, calls)
}

fn entry_ids(row: &Row, key: &str) -> Vec<String> {
    match get(row, key) {
        Some(PyValue::List(entries)) => entries
            .iter()
            .map(|e| match e {
                PyValue::Dict(pairs) => match &pairs[0].1 {
                    PyValue::Str(s) => text(s),
                    _ => panic!("an id"),
                },
                _ => panic!("an entry"),
            })
            .collect(),
        None => Vec::new(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_refused_target_is_never_loaded() {
    let script = json!({
        "links": ["ok", [["A", [], [["supersedes", "B", null], ["supersedes", "C", null]]]]],
        "load": {"B": m("B", json!([])), "C": m("C", json!([]))},
    });
    let (out, got, calls) = attach(
        script,
        Some(json!({"no": ["B"]})),
        &["A"],
        LinkBounds::default(),
    );
    assert!(got.is_ok());
    assert!(!calls.contains(&json!(["load", "B"])), "{calls:?}");
    assert_eq!(entry_ids(&out[0], "superseded_by"), ["C"]);
    // The prime covers every linked id before the first admits_id.
    assert_eq!(calls[1], json!(["prime", ["B", "C"]]));
}

#[test]
fn a_bare_prime_error_escapes_but_one_inside_admit_is_swallowed() {
    let lm = json!([["A", [["contradicts", "B", null]], []]]);
    // attach: the prime after the read raises.
    let (out, got, _) = attach(
        json!({"links": ["ok", lm]}),
        Some(json!({"pe": [0]})),
        &["A"],
        LinkBounds::default(),
    );
    assert_eq!(got, Err(Fault::Admission(AdmissionError("adm".into()))));
    assert_eq!(out[0].len(), 1);
    // attach: the links read fails, the admit filter's prime raises inside
    // records_linking_to and is swallowed; the next prime is the bare one.
    let (_, got, calls) = attach(
        json!({"links": ["err", "os"], "lt": ["ok", [m("D", json!([["contradicts", "A", null]]))]]}),
        Some(json!({"pe": [0]})),
        &["A"],
        LinkBounds::default(),
    );
    assert!(got.is_ok(), "{got:?}");
    assert_eq!(calls[1], json!(["lt", ["A"], true]));
    // contradicting_ids: the same two placements.
    let (_, mut store, mut gate) = setup(json!({"links": ["ok", lm]}), Some(json!({"pe": [0]})));
    let got = contradicting_ids(
        &mut store,
        &ids(&["A"]),
        gate.as_mut().map(|g| g as &mut dyn ObjectionAdmission),
        &[],
        None,
    );
    assert_eq!(got, Err(Fault::Admission(AdmissionError("adm".into()))));
    let (_, mut store, mut gate) = setup(
        json!({"links": ["err", "os"], "load": {"A": m("A", json!([["contradicts", "B", null]]))},
               "lt": ["ok", [m("D", json!([]))]], "sc": ["ok", [["B", ["s"]]]]}),
        Some(json!({"pe": [0]})),
    );
    let got = contradicting_ids(
        &mut store,
        &ids(&["A"]),
        gate.as_mut().map(|g| g as &mut dyn ObjectionAdmission),
        &[],
        None,
    );
    assert_eq!(got, Ok(vec![(cps("A"), ids(&["B"]))]));
}

#[test]
fn load_errors_four_skipped_the_rest_escape() {
    for (key, escapes) in [
        ("nf", false),
        ("tomb", false),
        ("os", false),
        ("sql", false),
        ("other", true),
    ] {
        let script = json!({
            "links": ["ok", [["A", [], [["supersedes", "B", null], ["supersedes", "C", null]]]]],
            "load": {"B": key, "C": m("C", json!([]))},
        });
        let (out, got, _) = attach(script, None, &["A"], LinkBounds::default());
        if escapes {
            assert_eq!(got, Err(Fault::Read(ReadError::Other("other".into()))));
        } else {
            assert!(got.is_ok());
            assert_eq!(entry_ids(&out[0], "superseded_by"), ["C"], "{key}");
        }
    }
}

#[test]
fn scopes_errors_two_swallowed_the_rest_escape() {
    let lm = json!([["A", [["contradicts", "B", null]], []]]);
    for (key, escapes) in [
        ("os", false),
        ("sql", false),
        ("nf", true),
        ("tomb", true),
        ("other", true),
    ] {
        let (_, mut store, _) = setup(json!({"links": ["ok", lm], "sc": ["err", key]}), None);
        let got = contradicting_ids(&mut store, &ids(&["A"]), None, &[], None);
        assert_eq!(got.is_err(), escapes, "{key}");
        if !escapes {
            assert_eq!(got, Ok(vec![]));
        }
    }
}

#[test]
fn contradictions_dedup_first_order_and_skip_self() {
    let lm = json!([[
        "A",
        [
            ["contradicts", "C", "1"],
            ["contradicts", "A", null],
            ["supersedes", "Z", null]
        ],
        [
            ["contradicts", "B", null],
            ["contradicts", "C", "2"],
            ["supersedes", "Y", null]
        ]
    ]]);
    let script = json!({"links": ["ok", lm], "load": {
        "B": m("B", json!([])), "C": m("C", json!([])), "Y": m("Y", json!([])), "Z": m("Z", json!([]))}});
    let (out, _, _) = attach(script.clone(), None, &["A"], LinkBounds::default());
    assert_eq!(entry_ids(&out[0], "contradicts"), ["C", "B"]);
    // superseded_by reads inbound edges only.
    assert_eq!(entry_ids(&out[0], "superseded_by"), ["Y"]);
    // The first edge's note wins.
    let Some(PyValue::List(e)) = get(&out[0], "contradicts") else {
        panic!()
    };
    let PyValue::Dict(pairs) = &e[0] else {
        panic!()
    };
    assert_eq!(pairs[3].1, PyValue::str("1"));
    let (_, mut store, _) = setup(
        json!({"links": ["ok", lm], "sc": ["ok", [["B", ["s"]], ["C", ["s"]]]]}),
        None,
    );
    let got = contradicting_ids(&mut store, &ids(&["A"]), None, &[], None).unwrap();
    assert_eq!(got, vec![(cps("A"), ids(&["C", "B"]))]);
}

#[test]
fn bounds_count_resolved_entries_only() {
    let inbound: Vec<Value> = (0..6)
        .map(|i| json!(["supersedes", format!("S{i}"), null]))
        .collect();
    let mut load = serde_json::Map::new();
    // S0 and S1 fail to load: they do not count against the bound.
    load.insert("S0".into(), json!("tomb"));
    load.insert("S1".into(), json!("nf"));
    for i in 2..6 {
        load.insert(format!("S{i}"), m(&format!("S{i}"), json!([])));
    }
    let script = json!({"links": ["ok", [["A", [], inbound], ["B", [], inbound], ["C", [], inbound], ["D", [], inbound]]], "load": load});
    let (out, _, _) = attach(
        script.clone(),
        None,
        &["A", "B", "C", "D"],
        LinkBounds::default(),
    );
    assert_eq!(entry_ids(&out[0], "superseded_by"), ["S2", "S3", "S4"]);
    let counts: Vec<usize> = out
        .iter()
        .map(|r| entry_ids(r, "superseded_by").len())
        .collect();
    assert_eq!(counts, [3, 3, 3, 1]);
    let (out, _, _) = attach(
        script,
        None,
        &["A", "B"],
        LinkBounds {
            max_per_hit: 2,
            max_total: 3,
        },
    );
    let counts: Vec<usize> = out
        .iter()
        .map(|r| entry_ids(r, "superseded_by").len())
        .collect();
    assert_eq!(counts, [2, 1]);
}

#[test]
fn a_passed_links_map_reads_nothing_and_primes_nothing() {
    let lm = map_of(&json!([["A", [["contradicts", "B", null]], []]]));
    let (log, mut store, mut gate) = setup(json!({"sc": ["ok", [["B", ["s"]]]]}), Some(json!({})));
    let got = contradicting_ids(
        &mut store,
        &ids(&["A"]),
        gate.as_mut().map(|g| g as &mut dyn ObjectionAdmission),
        &[],
        Some(&lm),
    );
    assert_eq!(got, Ok(vec![(cps("A"), ids(&["B"]))]));
    assert_eq!(
        *log.borrow(),
        vec![json!(["admits", "B"]), json!(["sc", ["B"]])]
    );
}

#[test]
fn an_empty_answer_wins_over_the_candidates() {
    let (log, mut store, _) = setup(json!({"links": ["ok", []]}), None);
    let a = memory(&m("A", json!([["contradicts", "B", null]])));
    let mut out = vec![vec![(PyValue::str("id"), PyValue::str("A"))]];
    let got = attach_link_annotations(
        &mut out,
        &ids(&["A"]),
        &[a],
        &mut store,
        None,
        &[],
        LinkBounds::default(),
    );
    assert_eq!(got, Ok(vec![]));
    assert_eq!(out[0].len(), 1);
    assert_eq!(log.borrow().len(), 1);
}

#[test]
fn the_entry_holds_four_keys_in_order() {
    let body = "x".repeat(100);
    let script = json!({"links": ["ok", [["A", [], [["supersedes", "B", null]]]]],
        "load": {"B": ["B", ["s", "t"], body, []]}});
    let (out, _, _) = attach(script, None, &["A"], LinkBounds::default());
    let Some(PyValue::List(e)) = get(&out[0], "superseded_by") else {
        panic!()
    };
    let PyValue::Dict(pairs) = &e[0] else {
        panic!()
    };
    let keys: Vec<PyValue> = pairs.iter().map(|(k, _)| k.clone()).collect();
    assert_eq!(
        keys,
        ["id", "scopes", "summary", "link_note"].map(PyValue::str)
    );
    assert_eq!(
        pairs[1].1,
        PyValue::List(vec![PyValue::str("s"), PyValue::str("t")])
    );
    let PyValue::Str(summary) = &pairs[2].1 else {
        panic!()
    };
    // `first_summary_line(body, 80)`: 80 characters and `...`, as the
    // reference answers.
    assert_eq!(summary.len(), 83);
    assert_eq!(pairs[3].1, PyValue::None);
}

#[test]
fn every_record_admits_and_the_filter_primes_first() {
    let mut all = EveryRecord;
    assert_eq!(
        admitted_ids(&mut all, &ids(&["a", "b"])),
        Ok(ids(&["a", "b"]))
    );
    let log: Log = Rc::default();
    let mut gate = Gate::new(&json!({"no": ["b"]}), log.clone());
    assert_eq!(
        admitted_ids(&mut gate, &ids(&["a", "b", "c"])),
        Ok(ids(&["a", "c"]))
    );
    assert_eq!(log.borrow()[0], json!(["prime", ["a", "b", "c"]]));
}

#[test]
fn contradicting_ids_dedups_wanted_and_keeps_their_order() {
    let lm = json!([
        ["A", [["contradicts", "C", null]], []],
        ["B", [["contradicts", "C", null]], []]
    ]);
    let (log, mut store, _) = setup(
        json!({"links": ["ok", lm], "sc": ["ok", [["C", ["s"]]]]}),
        None,
    );
    let got = contradicting_ids(&mut store, &ids(&["B", "A", "B"]), None, &[], None).unwrap();
    assert_eq!(got, vec![(cps("B"), ids(&["C"])), (cps("A"), ids(&["C"]))]);
    assert_eq!(log.borrow()[0], json!(["links", ["B", "A"]]));
    assert_eq!(log.borrow()[1], json!(["sc", ["C"]]));
}

/// A `scopes_for` answer that names one id twice reads as the dict the
/// reference holds: the id's last scopes decide, in either order.
#[test]
fn a_repeated_scopes_id_reads_its_last_scopes() {
    let lm = json!([["A", [["contradicts", "B", null]], []]]);
    let hidden = vec![cps("hidden")];
    let (_, mut store, _) = setup(
        json!({"links": ["ok", lm.clone()], "sc": ["ok", [["B", ["s"]], ["B", ["hidden"]]]]}),
        None,
    );
    let got = contradicting_ids(&mut store, &ids(&["A"]), None, &hidden, None);
    assert_eq!(got, Ok(Vec::new()));
    let (_, mut store, _) = setup(
        json!({"links": ["ok", lm], "sc": ["ok", [["B", ["hidden"]], ["B", ["s"]]]]}),
        None,
    );
    let got = contradicting_ids(&mut store, &ids(&["A"]), None, &hidden, None);
    assert_eq!(got, Ok(vec![(cps("A"), ids(&["B"]))]));
}

/// A store that answers one id twice reads as the dict the reference
/// builds from those pairs: the id at its first place, its last rows.
#[test]
fn a_repeated_id_reads_as_a_dict_first_place_last_rows() {
    let lm = json!([
        ["A", [["contradicts", "B", null]], []],
        ["Z", [["contradicts", "Y", null]], []],
        ["A", [["contradicts", "C", null]], []]
    ]);
    let load = json!({"B": m("B", json!([])), "C": m("C", json!([]))});
    let (out, got, calls) = attach(
        json!({"links": ["ok", lm.clone()], "load": load}),
        Some(json!({})),
        &["A"],
        LinkBounds::default(),
    );
    assert_eq!(entry_ids(&out[0], "contradicts"), ["C"]);
    assert_eq!(
        got,
        Ok(map_of(&json!([
            ["A", [["contradicts", "C", null]], []],
            ["Z", [["contradicts", "Y", null]], []]
        ])))
    );
    assert_eq!(calls[1], json!(["prime", ["C", "Y"]]));

    let sc = json!(["ok", [["B", ["s"]], ["C", ["s"]]]]);
    let (_, mut store, _) = setup(json!({"links": ["ok", lm.clone()], "sc": sc}), None);
    let got = contradicting_ids(&mut store, &ids(&["A"]), None, &[], None);
    assert_eq!(got, Ok(vec![(cps("A"), ids(&["C"]))]));

    let passed = map_of(&lm);
    let (_, mut store, _) = setup(json!({"sc": sc}), None);
    let got = contradicting_ids(&mut store, &ids(&["A"]), None, &[], Some(&passed));
    assert_eq!(got, Ok(vec![(cps("A"), ids(&["C"]))]));
}
