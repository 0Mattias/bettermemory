//! Every row of `symbols_extract.jsonl` and
//! `symbols_extract_unicode.jsonl`: the two patterns as the reference
//! holds them, `extract_symbol_citations` of each body, and
//! `check_symbol_citations` over a body with its tree in memory. Under
//! the Windows flavour a body that cites something against a root
//! declines, and one that cites nothing answers the empty report.

mod common;

use bettermemory_core::fsdata::Flavour;
use bettermemory_core::handlers::verify::bound::symbol_drift;
use bettermemory_core::handlers::verify::Machine;
use bettermemory_core::pyre::regex::Regex;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::symbols::extract::{extract_symbol_citations, BodyError, PATTERNS};
use bettermemory_core::symbols::Declined;
use bettermemory_core::unicode::to_string;
use bettermemory_core::verify_anchoring::anchor::ClaimAnchor;
use common::jsonl;
use common::parity::Ledger;
use common::symbols::{mem_tree, report_json, root_of, spelled, text, Replay};
use serde_json::{json, Value};

const HERE: &str = "/S";

/// A body: a text, or `pre`, `rep` `n` times, then `post`.
fn body(spec: &Value) -> PyStr {
    let Value::Object(map) = spec else {
        return text(spec);
    };
    let part = |key: &str| map.get(key).map(text).unwrap_or_default();
    let mut out = part("pre");
    let rep = part("rep");
    for _ in 0..map["n"].as_u64().expect("n") {
        out.extend_from_slice(&rep);
    }
    out.extend(part("post"));
    out
}

/// The body checked as the verify handler checks it
/// (`bound::symbol_drift`), `cwd` the working directory.
fn checked_from(
    case: &Value,
    flavour: Flavour,
    cwd: Option<&[u8]>,
) -> (Result<Value, BodyError>, usize) {
    let fs = mem_tree(case, HERE);
    let names = Replay::of(case);
    let root = case.get("w").map(|w| root_of(w, HERE));
    let anchor = case.get("a").map(|a| {
        let root = (!a[0].is_null()).then(|| to_string(&root_of(&a[0], HERE)).expect("a root"));
        ClaimAnchor::new(root, a[1].as_str().expect("a rule"))
    });
    let machine = Machine {
        fs: &fs,
        flavour,
        cwd,
    };
    let got = symbol_drift(
        &machine,
        &names,
        &body(&case["b"]),
        root.as_deref(),
        anchor.as_ref(),
    );
    let misses = *names.misses.borrow();
    (got.map(|r| report_json(&r)), misses)
}

fn checked(case: &Value, flavour: Flavour) -> (Result<Value, BodyError>, usize) {
    checked_from(case, flavour, Some(HERE.as_bytes()))
}

/// The root the case reads: the anchor's where there is one.
fn read_root(case: &Value) -> Option<String> {
    let root = match case.get("a") {
        Some(a) => &a[0],
        None => case.get("w")?,
    };
    root.as_str().map(str::to_owned)
}

/// The row's answer beside the reference's, as texts to compare.
fn row(r: &Value) -> (Value, Value) {
    match r["k"].as_str().expect("k") {
        "pat" => {
            let id = r["id"].as_str().expect("id");
            let &(_, pattern, flags) = PATTERNS
                .iter()
                .find(|(name, _, _)| *name == id)
                .unwrap_or_else(|| panic!("no pattern {id}"));
            let built = Regex::new_str(pattern, flags).expect("the engine builds it");
            (json!([pattern, built.flags()]), json!([r["p"], r["f"]]))
        }
        "x" => {
            let got = extract_symbol_citations(&body(&r["b"])).expect("the parser answers");
            let pairs: Vec<Value> = got
                .iter()
                .map(|(s, m)| json!([spelled(s), spelled(m)]))
                .collect();
            (Value::Array(pairs), r["c"].clone())
        }
        "chk" => {
            let (got, misses) = checked(r, Flavour::Posix);
            (
                json!([got.expect("the POSIX flavour answers"), misses]),
                json!([r["r"], 0]),
            )
        }
        other => panic!("unknown row kind {other}"),
    }
}

fn run(test: &str, file: &str) -> Vec<Value> {
    let lines = jsonl(file);
    let rows = &lines[1..];
    assert_eq!(lines[0]["cases"].as_u64(), Some(rows.len() as u64));
    assert!(!rows.is_empty());
    let ledger = Ledger::new(test, file);
    let mut failures = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let (got, want) = row(r);
        if got != want {
            let shown: String = r["b"].to_string().chars().take(120).collect();
            failures.push(format!(
                "line {} {shown}: native {got} reference {want}",
                i + 2
            ));
        }
    }
    ledger.settle(rows.len(), &failures);
    rows.to_vec()
}

#[test]
fn symbols_extract_every_case() {
    let rows = run("symbols_extract_every_case", "symbols_extract.jsonl");
    let ids: Vec<&str> = rows
        .iter()
        .filter(|r| r["k"] == "pat")
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    let mine: Vec<&str> = PATTERNS.iter().map(|(id, _, _)| *id).collect();
    assert_eq!(ids, mine, "the file pins both patterns, in order");
    for kind in ["x", "chk"] {
        assert!(rows.iter().any(|r| r["k"] == kind), "no {kind} row");
    }
}

#[test]
fn symbols_extract_unicode_every_case() {
    run(
        "symbols_extract_unicode_every_case",
        "symbols_extract_unicode.jsonl",
    );
}

#[test]
fn symbols_extract_windows_flavour_declines_or_answers_empty() {
    let lines = jsonl("symbols_extract.jsonl");
    let (mut declined, mut empty) = (0, 0);
    for case in lines[1..].iter().filter(|r| r["k"] == "chk") {
        let cites = !extract_symbol_citations(&body(&case["b"]))
            .expect("the parser answers")
            .is_empty();
        let rooted = cites && read_root(case).is_some();
        match checked(case, Flavour::Windows).0 {
            Err(BodyError::Declined(Declined::NotPorted)) => {
                assert!(rooted, "{case}");
                declined += 1;
            }
            Ok(report) => {
                assert!(!rooted, "{case}");
                assert_eq!(
                    report,
                    json!({"checked": [], "missing": [], "unresolved": []})
                );
                empty += 1;
            }
            Err(other) => panic!("{other:?}: {case}"),
        }
    }
    assert!(declined > 0 && empty > 0);
}

/// With no working directory a relative root is not confirmed (the empty
/// report); an absolute one reads as it does with one.
#[test]
fn symbols_extract_without_a_working_directory() {
    let lines = jsonl("symbols_extract.jsonl");
    let (mut relative, mut same) = (0, 0);
    for case in lines[1..].iter().filter(|r| r["k"] == "chk") {
        let got = checked_from(case, Flavour::Posix, None).0.expect("POSIX");
        if read_root(case).is_some_and(|r| !r.starts_with('@')) {
            assert_eq!(got, json!({"checked": [], "missing": [], "unresolved": []}));
            assert_ne!(got, case["r"], "{case}");
            relative += 1;
        } else {
            assert_eq!(got, case["r"], "{case}");
            same += 1;
        }
    }
    assert!(relative > 0 && same > 0);
}
