//! Cases a plausible wrong folder resolution fails: the expected tenant
//! read as the boundary project's own instead of its canonical parent's,
//! a parent tested by is-None rather than truthiness, a non-boundary
//! project's parent read, F alone joined, the codes unsorted, the first
//! re-key candidate taken instead of the last, B read from this
//! machine's views only, the re-key's path read as cwd, a re-key with the
//! same number written, a non-folder rung-two answer taken, the asked
//! folder matched on a proven key or without its question, a declared
//! folder found while the project has a checkout, the kept spelling
//! ignored, the declarations parsed lazily or before the id test, and
//! the new folder's name not falling back to the folder's basename.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_folder_cases;
mod membership_sight_cases;
#[path = "common/membership_rung.rs"]
mod rung;

use bettermemory_core::json;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::cps;
use common::membership_rows::{dec, list, name};
use membership_folder_cases::run;

fn go(text: &str) -> (PyValue, Vec<PyValue>) {
    let case = json::loads(&cps(text)).expect("a case");
    let (o, calls) = run(&case);
    (dec(&o), list(&dec(&calls)).to_vec())
}

fn called<'a>(calls: &'a [PyValue], what: &str) -> Vec<&'a PyValue> {
    calls.iter().filter(|c| name(&list(c)[0]) == what).collect()
}

fn records<'a>(calls: &'a [PyValue], kind: &str) -> Vec<&'a PyValue> {
    calls
        .iter()
        .filter(|c| name(&list(c)[0]) == "record" && name(&list(c)[1]) == kind)
        .collect()
}

fn rule(o: &PyValue) -> String {
    name(&list(o)[3])
}

fn project(id: &str, rest: &str) -> String {
    format!(
        r#"{{"id": "{id}", "name": "n{id}", "merged_into": null, "provisional": null, "parent": null, "tenant": null, "folder": 1, "boundary": 0, "minted": "t"{rest}}}"#
    )
}

fn checkout(id: &str, rest: &str) -> String {
    format!(
        r#"{{"id": "{id}", "project": "P1", "machine": "M1", "kind": "folder", "object_device": "1", "object_inode": "77", "object_birth": null, "common_device": null, "common_inode": null, "common_birth": null, "git_dir": null, "token": null, "token_status": "written", "stamps_json": [], "last_head": null, "branch": null, "remotes_json": [], "manifest_json": null, "legacy": 0, "retired": 0, "registered": "t", "unresolved_json": null{rest}}}"#
    )
}

fn view(k: &str, path: &str, order: i64, machine: &str) -> String {
    format!(
        r#"{{"checkout": "{k}", "machine": "{machine}", "path": "{path}", "first_seen": "t1", "last_seen": "t2", "seen_order": {order}}}"#
    )
}

const HERE: &str = r#"{"kind": "folder", "r": "/w/f", "cwd": "/w/f", "g": null, "o": ["1", "50", null], "files": [["F1", "fold", "/w/f", false, null]]}"#;
const BOUND: &str = r#"[{"file_id": "F1", "project": "P1", "evidence": "e"}]"#;

/// A resolve case: the projects, checkouts and views given, F1 bound to
/// P1, and `rest` (a leading comma) appended.
fn resolve(projects: &[String], checkouts: &[String], views: &[String], rest: &str) -> String {
    format!(
        r#"{{"f": "resolve", "loc": {HERE}, "tables": {{"projects": [{}], "project_files": {BOUND}, "checkouts": [{}], "checkout_views": [{}]}}{rest}}}"#,
        projects.join(", "),
        checkouts.join(", "),
        views.join(", ")
    )
}

/// P1 a boundary under `parent`, its own tenant P1; P0 of tenant T0;
/// K3 a folder checkout of P1 gone from /w/f, so B re-keys it.
fn boundary(parent: &str, caller: &str) -> (PyValue, Vec<PyValue>) {
    let p1 = project(
        "P1",
        &format!(r#", "boundary": 1, "parent": {parent}, "tenant": "P1""#),
    );
    let p0 = project("P0", r#", "tenant": "T0""#);
    go(&resolve(
        &[p0, p1],
        &[checkout("K3", "")],
        &[view("K3", "/w/f", 1, "M1")],
        &format!(r#", "tenant": {caller}"#),
    ))
}

#[test]
fn a_boundary_expects_its_parents_tenant_not_its_own() {
    let (o, calls) = boundary(r#""P0""#, r#""T0""#);
    assert_eq!(rule(&o), "rekeyed:B+F");
    assert!(called(&calls, "ask").is_empty());
    let (o, _) = boundary(r#""P0""#, r#""P1""#);
    assert_eq!(
        rule(&o),
        "ask:boundary",
        "its own tenant is not the one expected"
    );
}

#[test]
fn an_empty_parent_is_no_parent() {
    let (o, calls) = boundary(r#""""#, "null");
    assert_eq!(rule(&o), "rekeyed:B+F");
    assert!(called(&calls, "ask").is_empty());
    let (o, _) = boundary(r#""""#, r#""T0""#);
    assert_eq!(rule(&o), "ask:boundary");
    let (o, _) = boundary("null", r#""P1""#);
    assert_eq!(
        rule(&o),
        "ask:boundary",
        "a boundary without a parent expects None"
    );
}

#[test]
fn a_project_not_a_boundary_expects_its_own_tenant_whatever_its_parent() {
    let p1 = project("P1", r#", "parent": "P0", "tenant": "X""#);
    let p0 = project("P0", r#", "tenant": "T0""#);
    let ks = [checkout("K3", "")];
    let vs = [view("K3", "/w/f", 1, "M1")];
    let (o, _) = go(&resolve(
        &[p0.clone(), p1.clone()],
        &ks,
        &vs,
        r#", "tenant": "X""#,
    ));
    assert_eq!(rule(&o), "rekeyed:B+F");
    let (o, calls) = go(&resolve(&[p0, p1], &ks, &vs, r#", "tenant": "T0""#));
    assert_eq!(rule(&o), "ask:boundary");
    let ask = called(&calls, "ask")[0];
    assert_eq!(
        dec(&list(ask)[2]),
        json::loads(&cps(r#"[["P1", ["B", "F"]]]"#)).unwrap()
    );
    assert!(
        records(&calls, "checkout_rekeyed").is_empty(),
        "asked before any re-key"
    );
}

#[test]
fn f_alone_asks_and_never_joins() {
    let (o, calls) = go(&resolve(
        &[project("P1", "")],
        &[checkout("K3", "")],
        &[view("K3", "/w/x", 1, "M1")],
        "",
    ));
    assert_eq!(rule(&o), "ask:one_witness");
    assert!(called(&calls, "caller").is_empty());
    let ask = called(&calls, "ask")[0];
    assert_eq!(
        name(&list(ask)[4]),
        "carries its project file and none of its files"
    );
}

#[test]
fn the_codes_leave_sorted_and_the_last_candidate_is_re_keyed() {
    let mf = r#", "manifest_json": {"name": "f", "entries": [["a", 1]]}"#;
    let rest = r#", "loc": {"kind": "folder", "r": "/w/f", "cwd": "/w/f", "g": null, "o": ["1", "50", null], "mf": "f", "mfe": [["a", 1]], "files": [["F1", "fold", "/w/f", false, null]]}"#;
    let (o, calls) = go(&resolve(
        &[project("P1", "")],
        &[
            checkout("K3", mf),
            checkout("K4", r#", "object_inode": "78""#),
        ],
        &[view("K3", "/w/f", 1, "M1"), view("K4", "/w/f", 2, "M1")],
        rest,
    ));
    assert_eq!(rule(&o), "rekeyed:B+C+F");
    assert_eq!(name(&list(&o)[2]), "K4", "the last B is the one re-keyed");
    let rekeyed = records(&calls, "checkout_rekeyed");
    assert_eq!(rekeyed.len(), 1);
}

#[test]
fn b_reads_every_machines_views_at_the_path() {
    let (o, _) = go(&resolve(
        &[project("P1", "")],
        &[checkout("K3", "")],
        &[view("K3", "/w/f", 1, "M2")],
        "",
    ));
    assert_eq!(rule(&o), "rekeyed:B+F");
    let (o, _) = go(&resolve(
        &[project("P1", "")],
        &[checkout("K3", "")],
        &[view("K3", "/w/f", 1, "M1")],
        r#", "states": {"/w/f": "live"}"#,
    ));
    assert_eq!(rule(&o), "ask:one_witness", "a live view is no B");
}

#[test]
fn the_re_key_row_names_the_root_and_a_same_number_writes_none() {
    let rest = r#", "loc": {"kind": "folder", "r": null, "cwd": "/w/f", "g": null, "o": ["1", "50", null], "files": [["F1", "fold", "/w/f", false, null]]}"#;
    let (_, calls) = go(&resolve(
        &[project("P1", "")],
        &[checkout("K3", "")],
        &[view("K3", "/w/f", 1, "M1")],
        rest,
    ));
    let row = records(&calls, "checkout_rekeyed")[0];
    let payload = &list(row)[2];
    assert_eq!(payload.get("path"), Some(&PyValue::None));
    let (o, calls) = go(&resolve(
        &[project("P1", "")],
        &[checkout("K3", r#", "object_inode": "50""#)],
        &[view("K3", "/w/f", 1, "M1")],
        "",
    ));
    assert_eq!(rule(&o), "folder_object");
    assert!(records(&calls, "checkout_rekeyed").is_empty());
}

#[test]
fn a_rung_two_answer_that_is_not_a_folder_is_passed_over() {
    let (o, calls) = go(&resolve(
        &[project("P1", "")],
        &[checkout(
            "K2",
            r#", "kind": "primary", "object_inode": "50""#,
        )],
        &[view("K2", "/w/f", 1, "M1")],
        r#", "by": "K2""#,
    ));
    assert_eq!(rule(&o), "ask:one_witness");
    assert_eq!(called(&calls, "by_object").len(), 1);
}

fn asked(rest_checkout: &str, proposal: &str) -> PyValue {
    let q = format!(
        r#"{{"id": "Q1", "checkout": "K1", "kind": "first_sight", "candidates_json": [], "evidence_json": {{}}, "reason": "r", "line": "l", "state": "open", "answer": null, "answered_by": null, "signature_json": [null, [], "F1", null, false], "opened": "t"{proposal}}}"#
    );
    let k1 = checkout("K1", &format!(r#", "object_inode": "50"{rest_checkout}"#));
    let text = format!(
        r#"{{"f": "asked", "loc": {HERE}, "tables": {{"projects": [], "checkouts": [{k1}], "checkout_views": [{}], "proposals": [{q}]}}}}"#,
        view("K1", "/w/f", 1, "M1")
    );
    go(&text).0
}

#[test]
fn the_asked_folder_wants_an_unproven_key_and_its_open_question() {
    assert_eq!(asked("", ""), PyValue::str("K1"));
    assert_eq!(asked(r#", "object_birth": "5""#, ""), PyValue::str("K1"));
    assert_eq!(asked("", r#", "state": "closed""#), PyValue::None);
    assert_eq!(
        asked("", r#", "signature_json": [null, [], "F2", null, false]"#),
        PyValue::None
    );
    assert_eq!(
        asked("", r#", "signature_json": [null, [], "F1", null, 0]"#),
        PyValue::str("K1"),
        "False == 0"
    );
}

fn declared(log: &str, rest: &str) -> PyValue {
    let text = format!(
        r#"{{"f": "declared", "file": "F1", "pid": "P1", "loc": {HERE}, "log": {log}, "tables": {{"projects": [{}]{rest}}}}}"#,
        project("P1", "")
    );
    go(&text).0
}

fn declared_live(log: &str, live: &str) -> PyValue {
    let text = format!(
        r#"{{"f": "declared", "file": "F1", "pid": "P1", "loc": {HERE}, "log": {log}, "live": {live}, "tables": {{"projects": [{}]}}}}"#,
        project("P1", "")
    );
    go(&text).0
}

const DECL: &str = r#"[["project_file_bound", "{\"file_id\": \"F1\", \"evidence\": \"declaration: init\", \"dir\": \"/w/link\"}"]]"#;
const DECL_HERE: &str = r#"[["project_file_bound", "{\"file_id\": \"F1\", \"evidence\": \"declaration: init\", \"dir\": \"/w/f\"}"]]"#;

#[test]
fn a_declared_folder_needs_no_checkout_and_reads_the_kept_spelling() {
    assert_eq!(declared(DECL_HERE, ""), PyValue::Bool(true));
    let k = format!(r#", "checkouts": [{}]"#, checkout("K5", ""));
    assert_eq!(declared(DECL_HERE, &k), PyValue::Bool(false));
    assert_eq!(declared(DECL, ""), PyValue::Bool(false));
    assert_eq!(
        declared_live(DECL, r#"{"/w/link": "/w/f"}"#),
        PyValue::Bool(true)
    );
}

fn dirs(log: &str) -> PyValue {
    let text = format!(r#"{{"f": "dirs", "file": "F1", "log": {log}, "tables": {{}}}}"#);
    go(&text).0
}

#[test]
fn the_declarations_are_read_whole_and_the_id_tested_on_the_raw_text() {
    let after = r#"[["project_file_bound", "{\"file_id\": \"F1\", \"evidence\": \"declaration:\", \"dir\": \"/a\"}"], ["project_file_bound", "F1 {"]]"#;
    let got = dirs(after);
    assert_eq!(
        name(&list(got.get("raised").expect("a raise"))[0]),
        "JSONDecodeError"
    );
    let skipped = r#"[["project_file_bound", "F2 {"], ["project_file_bound", "{\"file_id\": \"F\\u0031\", \"evidence\": \"declaration:\", \"dir\": \"/a\"}"]]"#;
    assert_eq!(dirs(skipped), PyValue::List(Vec::new()));
}

#[test]
fn a_new_folder_is_named_for_its_folder_where_its_file_names_none() {
    let text = r#"{"f": "resolve", "loc": {"kind": "folder", "r": null, "cwd": "/w/c", "g": null, "o": ["1", "50", null], "files": [["F1", "", "/w/f", false, null]]}, "tables": {"projects": []}}"#;
    let (o, calls) = go(text);
    assert_eq!(rule(&o), "new_folder");
    let minted = records(&calls, "project_minted")[0];
    assert_eq!(list(minted)[2].get("name"), Some(&PyValue::str("c")));
    let caller = called(&calls, "caller")[0];
    let lines = list(&list(caller)[6]);
    assert!(name(&lines[0]).contains("/w/c"));
}
