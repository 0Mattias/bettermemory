//! Cases a plausible wrong first sighting fails: the strict rule dropping
//! only a history-only candidate, a strength of two read as weak, a tie
//! read through the most-specific rule when one project holds the top
//! strength alone or when not every tied project is held, the
//! witnesses handed on sorted where the tally's order is kept, the
//! questions' projects left unsorted, the superseded flag set without a
//! superseded project, the content bound read as at least three, the
//! join's codes keeping C or its candidates unsorted, the re-key taking
//! the checkout's kind where the location names one, the same object
//! observed before it is refreshed, and git's reading wanted for one
//! commit.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_sight_cases;
#[path = "common/membership_rung.rs"]
mod rung;

use bettermemory_core::json;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::cps;
use common::membership_rows::{dec, list, name};
use membership_sight_cases::run;

/// A case written as the generator writes one, its tables as plain rows.
fn case(text: &str) -> PyValue {
    json::loads(&cps(text)).expect("a case")
}

/// The answer and the calls, decoded.
fn go(text: &str) -> (PyValue, Vec<PyValue>) {
    let (o, calls) = run(&case(text));
    (dec(&o), list(&dec(&calls)).to_vec())
}

fn called<'a>(calls: &'a [PyValue], what: &str) -> Vec<&'a PyValue> {
    calls.iter().filter(|c| name(&list(c)[0]) == what).collect()
}

fn at(calls: &[PyValue], what: &str) -> usize {
    calls
        .iter()
        .position(|c| name(&list(c)[0]) == what)
        .unwrap_or_else(|| panic!("no {what} call"))
}

fn rule(o: &PyValue) -> String {
    name(&list(o)[3])
}

fn arg(call: &PyValue, i: usize) -> &PyValue {
    &list(call)[i]
}

fn strs(v: &PyValue) -> Vec<String> {
    list(v).iter().map(name).collect()
}

const PROJECTS: &str = r#""projects": [
    {"id": "P", "name": "p", "merged_into": null, "tenant": null, "boundary": 0, "folder": 0, "parent": null, "provisional": null, "minted": "t"},
    {"id": "Q", "name": "q", "merged_into": null, "tenant": null, "boundary": 0, "folder": 0, "parent": null, "provisional": null, "minted": "t"},
    {"id": "S", "name": "s", "merged_into": null, "tenant": null, "boundary": 0, "folder": 0, "parent": null, "provisional": null, "minted": "t"}]"#;

fn first(tables: &str, rest: &str) -> String {
    format!(r#"{{"f": "first", "tables": {{{PROJECTS}{tables}}}{rest}}}"#)
}

const HELD_P: &str = r#", "project_witnesses": [{"project": "P", "commit_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "arrival": 1, "fingerprint": null}]"#;
const BORN_A: &str =
    r#", "loc": {"h": "h"}, "history": {"holds": ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]}"#;

#[test]
fn strict_drops_a_held_candidate_with_a_remote_not_only_a_history_only_one() {
    let tables =
        format!(r#", "project_remotes": [{{"project": "P", "remote_key": "up"}}]{HELD_P}"#);
    let (o, calls) = go(&first(
        &tables,
        &format!(r#"{BORN_A}, "keys": ["up"], "strict": true"#),
    ));
    assert_eq!(rule(&o), "ask:a3_history_join");
    assert!(called(&calls, "caller").is_empty());
    let (o, _) = go(&first(&tables, &format!(r#"{BORN_A}, "keys": ["up"]"#)));
    assert_eq!(rule(&o), "join:H+R", "a strength of two is strong");
}

#[test]
fn strict_keeps_a_held_candidate_its_project_file_names() {
    let tables = format!(r#", "project_files": [{{"file_id": "F1", "project": "P"}}]{HELD_P}"#);
    let rest = r#", "loc": {"h": "h", "files": [["F1", "n", "/w/r", false, null]]}, "history": {"holds": ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]}, "strict": true"#;
    let (o, _) = go(&first(&tables, rest));
    assert_eq!(rule(&o), "join:F+H");
}

#[test]
fn one_project_at_the_top_strength_joins_without_reading_the_history_order() {
    // P {H, R, F} at three, Q {D, R} at two: P joins, no traversal.
    let tables = format!(
        r#", "project_remotes": [{{"project": "P", "remote_key": "up"}}, {{"project": "Q", "remote_key": "up"}}],
        "declared_remotes": [{{"project": "Q", "remote_key": "up"}}],
        "project_files": [{{"file_id": "F1", "project": "P"}}]{HELD_P}"#
    );
    let rest = r#", "loc": {"h": "h", "files": [["F1", "n", "/w/r", false, null]]}, "history": {"holds": ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]}, "keys": ["up"], "shallow": true"#;
    let (o, calls) = go(&first(&tables, rest));
    assert_eq!(rule(&o), "join:F+H+R");
    assert!(called(&calls, "reachable_among").is_empty());
}

#[test]
fn a_tie_not_every_project_of_is_held_asks_without_the_unordered_words() {
    let tables = format!(
        r#", "project_remotes": [{{"project": "P", "remote_key": "up"}}, {{"project": "Q", "remote_key": "up"}}],
        "declared_remotes": [{{"project": "Q", "remote_key": "up"}}]{HELD_P}"#
    );
    let rest = format!(r#"{BORN_A}, "keys": ["up"], "shallow": true"#);
    let (o, calls) = go(&first(&tables, &rest));
    assert_eq!(rule(&o), "ask:several_projects");
    assert!(called(&calls, "reachable_among").is_empty());
    let ask = called(&calls, "ask")[0];
    assert!(!name(arg(ask, 4)).contains("each hold a witness commit"));
    assert_eq!(strs(arg(ask, 1)), ["P", "Q"]);
}

#[test]
fn the_witnesses_keep_the_tally_order_and_the_question_its_sorted_projects() {
    // Q is held (H comes first in the tally), P only names the remote.
    let tables = r#", "project_remotes": [{"project": "P", "remote_key": "up"}],
        "project_witnesses": [{"project": "Q", "commit_id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "arrival": 1, "fingerprint": null}]"#;
    let rest = r#", "loc": {"h": "h"}, "history": {"holds": ["bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"]}, "keys": ["up"]"#;
    let (o, calls) = go(&first(tables, rest));
    assert_eq!(rule(&o), "ask:one_witness");
    let ask = called(&calls, "ask")[0];
    assert_eq!(strs(arg(ask, 1)), ["P", "Q"]);
    let order: Vec<String> = list(arg(ask, 2))
        .iter()
        .map(|w| name(&list(w)[0]))
        .collect();
    assert_eq!(order, ["Q", "P"]);
}

#[test]
fn a_contradiction_asks_the_history_holders_too() {
    let tables = format!(r#", "project_files": [{{"file_id": "F1", "project": "S"}}]{HELD_P}"#);
    let rest = r#", "loc": {"h": "h", "files": [["F1", "n", "/w/r", false, null]]}, "history": {"holds": ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]}"#;
    let (o, calls) = go(&first(&tables, rest));
    assert_eq!(rule(&o), "ask:file_names_other_history");
    assert_eq!(strs(arg(called(&calls, "ask")[0], 1)), ["P", "S"]);
}

#[test]
fn a_token_that_supersedes_nothing_is_not_superseded() {
    // Unborn: the token rule never supersedes; Q's checkout is elsewhere.
    let tables = r#", "checkouts": [{"id": "K5", "project": "Q", "machine": "M2", "kind": "primary", "object_device": "1", "object_inode": "2", "object_birth": null, "common_device": null, "common_inode": null, "common_birth": null, "git_dir": null, "token": "tok1", "token_status": "written", "stamps_json": [], "last_head": null, "branch": null, "remotes_json": [], "manifest_json": null, "legacy": 0, "retired": 0, "registered": "t", "unresolved_json": null}]"#;
    let (o, calls) = go(&first(tables, r#", "loc": {"t": "tok1"}"#));
    // T alone counts as two for a commit-less caller and project: joined.
    assert_eq!(rule(&o), "join:T");
    assert_eq!(list(&o)[4], PyValue::Bool(false));
    assert!(called(&calls, "record")
        .iter()
        .all(|c| name(arg(c, 1)) != "token_superseded"));
}

#[test]
fn three_content_candidates_are_asked_and_four_are_not() {
    let (o, calls) = go(&first("", r#", "content": ["S", "Q", "P"]"#));
    assert_eq!(rule(&o), "ask:content_only");
    assert!(name(arg(called(&calls, "ask")[0], 4)).contains("\"s\" (S): has its folder name"));
    let (o, calls) = go(&first("", r#", "content": ["S", "Q", "P", "P"]"#));
    assert_eq!(rule(&o), "new");
    let line = name(&list(arg(called(&calls, "new")[0], 3))[0]);
    assert!(line.contains(" of 4 commit-less projects"), "{line}");
}

#[test]
fn one_content_candidate_is_named_by_its_words_alone() {
    let (_, calls) = go(&first("", r#", "content": ["P"]"#));
    let ask = called(&calls, "ask")[0];
    assert_eq!(
        name(arg(ask, 4)),
        "has its folder name and the same files and sizes"
    );
    assert_eq!(dec(arg(ask, 2)), dec(&case(r#"[["P", ["C"]]]"#)));
}

fn join(rest: &str) -> String {
    format!(
        r#"{{"f": "join", "tables": {{{PROJECTS}, "checkouts": [{{"id": "K1", "project": "P", "machine": "M1", "kind": "primary", "object_device": "1", "object_inode": "100", "object_birth": null, "common_device": null, "common_inode": null, "common_birth": null, "git_dir": null, "token": null, "token_status": "written", "stamps_json": [], "last_head": null, "branch": null, "remotes_json": [], "manifest_json": null, "legacy": 0, "retired": 0, "registered": "t", "unresolved_json": null}}]}}, "pid": "P"{rest}}}"#
    )
}

#[test]
fn the_join_rule_leaves_out_c_and_its_candidates_are_sorted() {
    let (o, calls) = go(&join(
        r#", "loc": {"h": "h"}, "cands": [["Q", ["R"]], ["P", ["C", "R", "H"]]], "witnesses": []"#,
    ));
    assert_eq!(rule(&o), "join:H+R");
    let caller = called(&calls, "caller")[0];
    assert_eq!(strs(arg(caller, 8)), ["P", "Q"]);
    let joined = called(&calls, "record")
        .into_iter()
        .find(|c| name(arg(c, 1)) == "resolution_joined")
        .expect("the joined row");
    assert_eq!(
        dec(arg(joined, 2)).get("witnesses"),
        Some(&case(r#"["H", "R"]"#))
    );
}

#[test]
fn the_rekey_takes_the_location_kind_and_keeps_the_checkout_kind_without_one() {
    let base = r#", "cands": [["P", ["B", "H"]]], "rekey": [["P", "K1"]], "witnesses": []"#;
    for (kind, want) in [(r#""linked""#, "linked"), ("null", "primary")] {
        let (o, calls) = go(&join(&format!(
            r#"{base}, "loc": {{"h": "h", "o": ["2", "200", null], "kind": {kind}}}"#
        )));
        assert_eq!(rule(&o), "rekeyed:B+H");
        let caller = called(&calls, "caller")[0];
        assert_eq!(name(&list(arg(caller, 1))[2]), want);
    }
}

#[test]
fn the_same_object_is_refreshed_then_observed_then_handed_on() {
    let (o, calls) = go(&join(
        r#", "loc": {"h": "h", "o": ["1", "100", "b9"]}, "cands": [["P", ["B", "H"]]], "rekey": [["P", "K1"]], "witnesses": []"#,
    ));
    assert_eq!(rule(&o), "same_object:B+H");
    assert!(called(&calls, "record")
        .iter()
        .all(|c| name(arg(c, 1)) != "checkout_rekeyed"));
    let refreshed = at(&calls, "record");
    let observed = at(&calls, "observe");
    assert!(refreshed < observed && observed < at(&calls, "caller"));
    let seen = arg(called(&calls, "observe")[0], 1);
    assert_eq!(dec(&list(seen)[3]), case(r#"["1", "100", "b9"]"#));
}

#[test]
fn one_shared_commit_needs_no_git_reading() {
    // P and Q hold one commit: `_independent` answers it, so a git reader
    // whose ancestry is unread is not asked.
    let tables = r#", "project_remotes": [{"project": "P", "remote_key": "up"}, {"project": "Q", "remote_key": "up"}],
        "project_witnesses": [{"project": "P", "commit_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "arrival": 1, "fingerprint": null},
                              {"project": "Q", "commit_id": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "arrival": 2, "fingerprint": null}]"#;
    let rest = r#", "loc": {"h": "h"}, "keys": ["up"], "ancestry": [], "history": {"holds": ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"], "git": true}"#;
    let (o, calls) = go(&first(tables, rest));
    assert_eq!(rule(&o), "ask:several_projects");
    let evidence = name(arg(called(&calls, "ask")[0], 4));
    assert!(
        evidence.contains("other of the tied projects' 1 witness commits"),
        "{evidence}"
    );
    assert!(called(&calls, "reachable_among").is_empty());
}

#[test]
fn two_tied_commits_want_git_with_their_lowered_names() {
    let tables = r#", "project_remotes": [{"project": "P", "remote_key": "up"}, {"project": "Q", "remote_key": "up"}],
        "project_witnesses": [{"project": "P", "commit_id": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "arrival": 1, "fingerprint": null},
                              {"project": "Q", "commit_id": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "arrival": 2, "fingerprint": null}]"#;
    let rest = r#", "loc": {"h": "h"}, "keys": ["up"], "ancestry": [], "history": {"holds": ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"], "git": true}"#;
    let (o, calls) = go(&first(tables, rest));
    assert_eq!(
        o,
        case(
            r#"{"need": ["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"]}"#
        )
    );
    assert!(called(&calls, "ask").is_empty() && called(&calls, "caller").is_empty());
}
