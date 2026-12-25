//! What a sighting adds (`Membership::observe`): facts a plausible wrong
//! port gets wrong, read from the port's own answer and calls over the
//! named cases of `membership_observe.jsonl`, and the same cases edited.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_observe_cases;
#[path = "common/membership_rung.rs"]
mod rung;
#[path = "membership_sight_cases/mod.rs"]
mod sight;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::cps;
use common::membership_rows::{dec, list, name};
use membership_observe_cases::{cases, raw_run, rows_after, run_with};

fn case(n: &str) -> PyValue {
    cases()
        .into_iter()
        .find(|c| c.get("n") == Some(&PyValue::str(n)))
        .unwrap_or_else(|| panic!("no case {n}"))
}

/// The port's answer and calls, decoded.
fn port(c: &PyValue) -> (PyValue, Vec<PyValue>) {
    let (o, calls) = raw_run(c, &|_, _| {});
    (dec(&o), calls)
}

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

fn strs(v: &[&str]) -> PyValue {
    PyValue::List(v.iter().map(|x| s(x)).collect())
}

/// The rows the calls put of a kind.
fn puts(calls: &[PyValue], kind: &str) -> Vec<PyValue> {
    calls
        .iter()
        .filter(|c| list(c)[0] == s("put") && list(c)[1] == s(kind))
        .map(|c| list(c)[2].clone())
        .collect()
}

/// The payloads the calls record of a kind.
fn records(calls: &[PyValue], kind: &str) -> Vec<PyValue> {
    calls
        .iter()
        .filter(|c| list(c)[0] == s("record") && list(c)[1] == s(kind))
        .map(|c| list(c)[2].clone())
        .collect()
}

fn named(calls: &[PyValue], what: &str) -> usize {
    calls.iter().filter(|c| list(c)[0] == s(what)).count()
}

fn remint(o: &PyValue) -> PyValue {
    list(o)[2].clone()
}

fn col<'a>(row: &'a PyValue, key: &str) -> &'a PyValue {
    row.get(key)
        .unwrap_or_else(|| panic!("no {key} in {row:?}"))
}

#[test]
fn an_empty_token_remints_only_beside_an_empty_one() {
    // `token in (None, k.token)`: "" is not None; a port testing the
    // token's truthiness remints both.
    let (o, _) = port(&case("empty-none"));
    assert_eq!(remint(&o), PyValue::None);
    assert_eq!(*col(&list(&o)[0], "token_status"), s("present"));
    let (o, _) = port(&case("empty-empty"));
    assert_eq!(remint(&o), s("K1"));
    assert_eq!(*col(&list(&o)[0], "token_status"), s("superseded"));
}

#[test]
fn a_new_token_settles_a_superseded_one() {
    let (o, calls) = port(&case("new-token"));
    let k = &list(&o)[0];
    assert_eq!(*col(k, "token"), s("tok2"));
    assert_eq!(*col(k, "token_status"), s("present"));
    assert_eq!(remint(&o), PyValue::None);
    assert_eq!(puts(&calls, "checkout").len(), 1);
}

#[test]
fn a_diverged_remote_asks_with_the_first_keys_and_holds_the_remotes() {
    let (o, calls) = port(&case("diverged"));
    let opened = puts(&calls, "proposal");
    assert_eq!(opened.len(), 1);
    let q = &opened[0];
    assert_eq!(*col(q, "kind"), s("remote_diverged"));
    assert_eq!(*col(q, "candidates_json"), strs(&["P"]));
    let evidence = col(q, "evidence_json");
    assert_eq!(*col(evidence, "old"), strs(&["old", "older"]));
    assert_eq!(*col(evidence, "new"), strs(&["b-new", "new"]));
    let stored = rows_after(&case("diverged"), &|_, _| {}, "proposals");
    let line = name(col(&stored[0], "line"));
    assert!(line.contains("\"b-new\""), "{line}");
    assert!(line.contains("\"old\""), "{line}");
    assert!(line.contains("Q001"), "{line}");
    assert!(puts(&calls, "project_remote").is_empty());
    assert_eq!(
        *col(&list(&o)[0], "remotes_json"),
        strs(&["old", "older"]),
        "the checkout keeps its remotes while the question is open"
    );
}

#[test]
fn an_empty_root_quotes_the_cwd_and_the_evidence_keeps_it_empty() {
    // `loc.root or loc.cwd`: "" is no root; a port testing only for None
    // quotes the empty root. The binding's evidence spells `loc.root`
    // itself, so there "" stays "".
    for n in ["empty-root-diverged", "empty-root-file"] {
        let stored = rows_after(&case(n), &|_, _| {}, "proposals");
        assert_eq!(stored.len(), 1, "{n}");
        let line = name(col(&stored[0], "line"));
        assert!(line.starts_with("bettermemory: \"/w/c\" "), "{n}: {line}");
    }
    let (_, calls) = port(&case("empty-root-bound"));
    let bound = puts(&calls, "project_file");
    assert_eq!(bound.len(), 1);
    assert_eq!(*col(&bound[0], "evidence"), s("checkout K1 at "));
}

#[test]
fn others_sharing_the_common_object_are_no_others() {
    let (_, calls) = port(&case("same-common"));
    assert!(puts(&calls, "proposal").is_empty());
    assert_eq!(puts(&calls, "project_remote").len(), 1);
}

#[test]
fn first_asks_no_diverged_question() {
    let c = case("diverged");
    let (_, calls) = run_with_first(&c);
    assert!(puts(&calls, "proposal").is_empty());
    assert_eq!(puts(&calls, "project_remote").len(), 2);
}

fn run_with_first(c: &PyValue) -> (PyValue, Vec<PyValue>) {
    let PyValue::Dict(items) = c else {
        panic!("a case")
    };
    let mut items = items.clone();
    items.retain(|(k, _)| *k != s("first"));
    items.push((s("first"), PyValue::Bool(true)));
    port(&PyValue::Dict(items))
}

#[test]
fn an_open_diverged_question_blocks_the_remotes() {
    let (o, calls) = port(&case("blocked"));
    assert!(puts(&calls, "project_remote").is_empty());
    assert!(puts(&calls, "proposal").is_empty());
    assert_eq!(*col(&list(&o)[0], "remotes_json"), strs(&["old", "older"]));
}

#[test]
fn a_root_file_is_bound_with_its_evidence() {
    let (_, calls) = port(&case("tracked"));
    let bound = puts(&calls, "project_file");
    assert_eq!(bound.len(), 1);
    assert_eq!(
        *col(&bound[0], "evidence"),
        s("checkout K1 at /w/r (tracked at HEAD)")
    );
    assert_eq!(puts(&calls, "project").len(), 1, "a boundary file");
    let (_, calls) = port(&case("folder"));
    assert_eq!(
        *col(&puts(&calls, "project_file")[0], "evidence"),
        s("checkout K1 at None")
    );
    let (_, calls) = port(&case("provisional"));
    assert!(puts(&calls, "project_file").is_empty());
}

#[test]
fn a_file_bound_to_an_unknown_project_mints_then_raises() {
    let (o, calls) = port(&case("unknown-bound"));
    assert_eq!(
        *col(&o, "raised"),
        PyValue::List(vec![s("KeyError"), s("'Z'")])
    );
    // The id is minted, and the look at the questions still open, which
    // comes after it, writes nothing either.
    assert_eq!(named(&calls, "next_id"), 1);
    assert!(puts(&calls, "proposal").is_empty());
}

#[test]
fn an_equal_signature_is_compared_as_python_compares_it() {
    for n in ["same-sig", "zero-sig"] {
        let (_, calls) = port(&case(n));
        assert!(puts(&calls, "proposal").is_empty(), "{n}");
        assert_eq!(named(&calls, "holds"), 0, "{n}: no re-tally");
    }
}

#[test]
fn collapsed_candidates_are_asked_again_canonical_and_once() {
    let (_, calls) = port(&case("collapsed"));
    let put = puts(&calls, "proposal");
    assert!(!put.is_empty());
    assert_eq!(*col(&put[0], "candidates_json"), strs(&["P", "Q"]));
}

#[test]
fn one_strong_witness_pair_answers_the_question() {
    let (o, calls) = port(&case("by-history"));
    let merged = records(&calls, "project_merged");
    assert_eq!(merged.len(), 1);
    assert_eq!(
        *col(&merged[0], "evidence"),
        s("evidence:H+R for proposal Q1")
    );
    let answered = records(&calls, "proposal_answered");
    assert_eq!(*col(&answered[0], "answer"), s("join:Q"));
    assert_eq!(*col(&answered[0], "by"), s("evidence:H+R"));
    let lines = list(&list(&o)[1]).to_vec();
    assert_eq!(lines.len(), 1);
    assert!(name(&lines[0]).contains("what was written here joined it"));
    let (_, calls) = port(&case("by-file"));
    let merged = records(&calls, "project_merged");
    assert_eq!(
        *col(&merged[0], "evidence"),
        s("project_file for proposal Q1")
    );
}

#[test]
fn strict_neither_merges_nor_rejoins() {
    let (_, calls) = port(&case("strict"));
    assert!(records(&calls, "project_merged").is_empty());
    assert_eq!(named(&calls, "rejoin"), 0);
    assert!(
        named(&calls, "holds") > 0,
        "the question is still re-tallied"
    );
}

#[test]
fn rejoin_lines_follow_the_joined_line() {
    let (o, calls) = port(&case("rejoin"));
    assert_eq!(list(&list(&o)[1]).to_vec(), vec![s("alias line")]);
    let call = calls
        .iter()
        .find(|c| list(c)[0] == s("rejoin"))
        .expect("rejoin");
    assert_eq!(list(call)[1], s("ten"));
}

#[test]
fn a_token_keeps_an_unborn_checkout_s_manifest() {
    let (o, _) = port(&case("manifest-token"));
    assert_eq!(*col(&list(&o)[0], "manifest_json"), PyValue::None);
    // The same sighting with the checkout's token taken away copies it.
    let (o, _) = run_with(&case("manifest-token"), &|k, _| k.token = None);
    let o = dec(&o);
    assert_ne!(*col(&list(&o)[0], "manifest_json"), PyValue::None);
}

#[test]
fn the_checkout_is_put_only_where_it_changed() {
    let (_, calls) = port(&case("blocked"));
    assert!(puts(&calls, "checkout").is_empty());
    let (_, calls) = run_with(&case("blocked"), &|_, loc| {
        loc.branch = Some(cps("main"));
    });
    let calls = list(&dec(&calls)).to_vec();
    assert_eq!(puts(&calls, "checkout").len(), 1);
}
