//! Every case of `admission_recorded.jsonl` (not gated) against
//! `admission::recorded_caller_on`: each model rebuilt over the recording
//! fake of `gen_membership_core` (`common::membership_core`), a fresh one
//! for every path asked, and the answer compared whole under each flavour
//! the line names (`posixpath`, `ntpath`): no match, the resolution's
//! twelve fields in order, or what the model raised.

mod common;

use std::collections::BTreeMap;

use bettermemory_core::admission::recorded_caller_on;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::caller::Resolution;
use common::membership_core::{model, raised};
use common::membership_rows::{dec, field, int, lines, list, name};
use common::parity::Ledger;

const FILE: &str = "admission_recorded.jsonl";
const TABLES: [&str; 3] = ["projects", "checkouts", "checkout_views"];
const FIELDS: [&str; 12] = [
    "outcome",
    "project",
    "checkout",
    "rule",
    "proposal",
    "candidates",
    "witnesses",
    "chain",
    "tenant",
    "lines",
    "rows",
    "remint_token",
];

fn s(t: &[u32]) -> PyValue {
    PyValue::Str(t.to_vec())
}

fn o(t: &Option<Vec<u32>>) -> PyValue {
    t.as_ref().map_or(PyValue::None, |x| s(x))
}

fn strs(v: &[Vec<u32>]) -> PyValue {
    PyValue::Tuple(v.iter().map(|x| s(x)).collect())
}

/// A resolution as the generator spells it: its fields' values in order.
fn spelled(r: &Resolution) -> PyValue {
    PyValue::List(vec![
        s(&r.outcome),
        o(&r.project),
        o(&r.checkout),
        s(&r.rule),
        o(&r.proposal),
        strs(&r.candidates),
        PyValue::Dict(r.witnesses.iter().map(|(k, v)| (s(k), strs(v))).collect()),
        strs(&r.chain),
        o(&r.tenant),
        strs(&r.lines),
        PyValue::Tuple(
            r.rows
                .iter()
                .map(|n| PyValue::int(n.parse::<i128>().expect("a row number")))
                .collect(),
        ),
        PyValue::Bool(r.remint_token),
    ])
}

/// A model line's rows: each base row with the columns the line sets put
/// in place and those it names alone left out.
fn tables(header: &PyValue, line: &PyValue) -> BTreeMap<String, Vec<PyValue>> {
    let bases = field(header, "bases");
    TABLES
        .iter()
        .map(|t| {
            let base = match &dec(field(bases, t)) {
                PyValue::Dict(items) => items.clone(),
                other => panic!("a base row: {other:?}"),
            };
            let rows = list(field(line, t))
                .iter()
                .map(|sets| {
                    let mut row = base.clone();
                    for set in list(sets) {
                        let set = list(set);
                        let key = set[0].clone();
                        match set.get(1) {
                            None => row.retain(|(k, _)| *k != key),
                            Some(v) => match row.iter_mut().find(|(k, _)| *k == key) {
                                Some(slot) => slot.1 = dec(v),
                                None => row.push((key, dec(v))),
                            },
                        }
                    }
                    PyValue::Dict(row)
                })
                .collect();
            ((*t).to_string(), rows)
        })
        .collect()
}

fn fail_of(v: &PyValue) -> Option<(String, usize)> {
    match v {
        PyValue::None => None,
        PyValue::List(x) => Some((name(&x[0]), int(&x[1]) as usize)),
        other => panic!("not a fail: {other:?}"),
    }
}

fn flavour(key: &str) -> Flavour {
    match key {
        "posix" => Flavour::Posix,
        "nt" => Flavour::Windows,
        other => panic!("no flavour {other}"),
    }
}

#[test]
fn every_path_under_every_flavour() {
    let all = lines(FILE);
    let header = &all[0];
    let fields: Vec<String> = list(field(header, "fields")).iter().map(name).collect();
    assert_eq!(fields, FIELDS, "Resolution's fields, in order");
    let init = field(header, "init");
    let mut ledger = Ledger::new("golden_admission_recorded", FILE);
    let mut asked = 0usize;
    let mut answers: BTreeMap<String, usize> = BTreeMap::new();
    for line in &all[1..] {
        let model_name = name(field(line, "model"));
        let rows = tables(header, line);
        let fail = fail_of(field(line, "fail"));
        let flavours: Vec<String> = list(field(line, "flavours")).iter().map(name).collect();
        for ask in list(field(line, "asks")) {
            asked += 1;
            let path = match &dec(field(ask, "p")) {
                PyValue::Str(t) => t.clone(),
                other => panic!("a path: {other:?}"),
            };
            let path = &path;
            ledger.case(format!("{model_name} {path:?}"), || {
                for key in &flavours {
                    let mut m = model(init, rows.clone(), fail.clone(), false);
                    let got = match recorded_caller_on(&mut m, path, flavour(key)) {
                        Ok(None) => PyValue::None,
                        Ok(Some(r)) => spelled(&r),
                        Err(e) => raised(&e),
                    };
                    let want = dec(field(ask, key));
                    assert_eq!(got, want, "{model_name} {path:?} under {key}");
                    *answers.entry(key.clone()).or_default() += 1;
                }
                for key in ["posix", "nt"] {
                    assert_eq!(
                        ask.get(key).is_some(),
                        flavours.iter().any(|f| f == key),
                        "{model_name} {path:?}: the answers are the line's flavours"
                    );
                }
            });
        }
    }
    assert_eq!(
        int(field(header, "models")) as usize,
        all.len() - 1,
        "{FILE}: the models"
    );
    assert!(
        answers.get("posix").is_some_and(|&n| n > 0),
        "no posix answer"
    );
    assert!(answers.get("nt").is_some_and(|&n| n > 0), "no nt answer");
    assert_eq!(
        asked,
        int(field(header, "asks")) as usize,
        "{FILE}: the asks"
    );
    ledger.finish(asked);
}
