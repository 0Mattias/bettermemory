//! Cases a plausible wrong `CommitLegs` fails: a gate moved, an unmapped
//! anchor read after the caller's pass, a counted record whose caller
//! history does not apply left at None, a second pass at one root, the
//! history read per record, a row back at an earlier root read through
//! another root's pass, `NO_HISTORY` where a history applies, a global
//! record read as `NO_HOME`, `UNCONFIRMED` without its rule, the head
//! withheld from `commit_root` for a home checkout with no live root, an
//! unresolved row reading the history, the store skipping a pass or
//! sorting them, `read_root` spelled as the origin is, `eager` keeping the
//! legs active, an error swallowed at any of the passes' calls (the
//! caller's and a root's open, lookup and store, `eager`'s history) or a
//! deadline opening a root's pass escaping the hit, the raw anchors handed
//! to a pass where the views project them; and the bindings: `DriftPasses`
//! over a real `DriftPass` (its history read as `eager` reads it) and
//! `Bound` as the verdict's legs.
//!
//! The records carry declared claims and no path, so no anchor is compared
//! through the host's `Path` and the cases run on every platform; the
//! unmapped and the projected anchors need a path and run on POSIX only.
//! The `PathHost` the passes answer reaches only `project_commit_anchors`,
//! whose `relpath` of two absolute POSIX paths reads no cwd, so no POSIX
//! case tells one host's cwd from another's and none is pinned here.

mod common;
mod response_drift_script;

use bettermemory_core::admission::{CountedRecords, DriftScope};
use bettermemory_core::attestation_paths::PathRefs;
use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::commit_legs::{
    unchecked_verdict, Admit, AtHome, Bound, CommitLegUnchecked, CommitLegs, DriftPasses, LegError,
    PassScope, Passes, NO_HOME,
};
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::Scope;
use bettermemory_core::origin_history::HistoryUnread;
use bettermemory_core::records::Origin;
use bettermemory_core::response_drift::Memo;
use bettermemory_core::unicode::cps;
use bettermemory_core::verdict::{resolve_verdicts, Reads, Resolved, VerdictError, VerdictMemory};
use bettermemory_core::verify::status::ResolvedCommitDrift;
use bettermemory_core::verify_anchoring::report::PathDriftReport;
use common::commit_legs::{memory, open, run, since, step, try_open, Anchors};
use serde_json::{json, Value};

const CLAIM: &str = "symbol:src/a.py::f";
const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn recs() -> Value {
    let homed = json!({"repo": "u", "wr": "/w/h"});
    json!({
        "c1": {"claims": [CLAIM], "origin": homed},
        "c2": {"claims": [CLAIM], "origin": homed},
        "c3": {"claims": [CLAIM], "origin": homed},
        "bare": {"origin": homed},
        "empty": {"claims": ["", " "], "origin": homed},
        "headed": {"claims": [CLAIM], "vh": HEAD},
    })
}

fn caller() -> Value {
    json!({"cwd": "/w/a", "repo": "u"})
}

/// A case: `caller` and `adm` null unless given.
fn case(mut c: Value) -> Value {
    for (k, v) in [
        ("caller", Value::Null),
        ("adm", Value::Null),
        ("anc", Value::Null),
        ("passes", json!({})),
        ("eager", json!(false)),
    ] {
        if c.get(k).is_none() {
            c[k] = v;
        }
    }
    if c.get("recs").is_none() {
        c["recs"] = recs();
    }
    c
}

fn look(id: &str) -> Value {
    json!(["lookup", id, true, true])
}

fn homes(ids: &[&str], root: &str) -> Value {
    let mut t = json!({});
    for id in ids {
        t[*id] = json!({"root": root, "rule": "home_checkout"});
    }
    t
}

fn kinds<'a>(log: &'a [Value], kind: &str) -> Vec<&'a Value> {
    log.iter().filter(|l| l[0] == kind).collect()
}

fn posix(c: Value) -> (Vec<Value>, Vec<Value>) {
    run(&case(c), Flavour::Posix)
}

#[test]
fn a_record_with_no_anchor_and_no_claim_asks_no_anchor_and_no_pass() {
    let (out, log) = posix(json!({
        "caller": caller(), "adm": [], "anc": homes(&["bare", "empty"], "/w/h"),
        "steps": [look("bare"), look("empty")],
    }));
    assert_eq!(out, vec![json!([true, null]), json!([true, null])]);
    assert_eq!(log, vec![json!(["open", "/w/a", "u", "caller", false])]);
}

#[test]
fn an_unstamped_record_reads_nothing() {
    let (out, log) = posix(json!({
        "caller": caller(), "adm": [], "anc": homes(&["c1"], "/w/h"),
        "steps": [["lookup", "c1", true, false]],
    }));
    assert_eq!(out, vec![json!([true, null])]);
    assert_eq!(log.len(), 1, "{log:?}");
}

#[test]
fn a_record_naming_no_repository_asks_no_anchor() {
    let recs = json!({"c1": {"claims": [CLAIM], "origin": {"repo": "", "wr": ""}, "vh": ""}});
    let (out, log) = posix(json!({
        "caller": caller(), "adm": [], "anc": homes(&["c1"], "/w/h"), "recs": recs,
        "steps": [look("c1")],
    }));
    assert_eq!(out, vec![json!([true, null])]);
    assert!(kinds(&log, "for_record").is_empty() && kinds(&log, "admit").is_empty());
}

#[cfg(unix)]
#[test]
fn an_unmapped_anchor_is_answered_before_the_callers_pass() {
    let recs = json!({"m": {"vp": ["/w/o/src/a.py"], "origin": {"repo": "u", "wr": "/w/o"}}});
    let (out, log) = posix(json!({
        "caller": caller(), "adm": [], "recs": recs,
        "anc": {"m": {"root": "/w/live", "rule": "project_checkout"}},
        "passes": {"/w/a": {"look": {"m": {"drift": 9}}}},
        "steps": [look("m")],
    }));
    assert_eq!(
        out,
        vec![json!([true, {"unchecked": ["unmapped_anchor", ""]}])]
    );
    assert!(kinds(&log, "lookup").is_empty() && kinds(&log, "admit").is_empty());
    assert_eq!(kinds(&log, "for_record").len(), 1);
}

#[test]
fn a_counted_record_with_no_history_at_the_caller_is_read_at_its_home() {
    let (out, log) = posix(json!({
        "caller": caller(), "adm": [], "anc": homes(&["c1"], "/w/h"),
        "passes": {"/w/a": {"ha": false}, "/w/h": {"look": {"c1": {"drift": 4}}}},
        "steps": [look("c1"), ["active"]],
    }));
    assert_eq!(out, vec![json!([true, {"drift": 4}]), json!(true)]);
    assert_eq!(
        kinds(&log, "open")[1],
        &json!(["open", "/w/h", "", "home", true])
    );
}

#[test]
fn a_caller_history_that_applies_ends_the_row_at_none() {
    let (out, log) = posix(json!({
        "caller": caller(), "adm": [], "anc": homes(&["c1", "c2"], "/w/h"),
        "passes": {"/w/a": {"ha": true}},
        "steps": [look("c1"), look("c2")],
    }));
    assert_eq!(out, vec![json!([true, null]); 2]);
    assert_eq!(kinds(&log, "open").len(), 1, "no home pass");
    assert_eq!(kinds(&log, "applies").len(), 1, "read once");
}

#[test]
fn one_pass_and_one_history_read_per_root() {
    let (out, log) = posix(json!({
        "anc": homes(&["c1", "c2", "c3"], "/w/h"),
        "steps": [look("c1"), look("c2"), look("c3"), ["store"]],
    }));
    assert_eq!(out[..3], vec![json!([true, null]); 3]);
    assert_eq!(kinds(&log, "open").len(), 1);
    assert_eq!(kinds(&log, "applies").len(), 1);
    assert_eq!(kinds(&log, "lookup").len(), 3);
    assert_eq!(kinds(&log, "store").len(), 1);
}

#[test]
fn a_row_back_at_an_earlier_root_reads_that_roots_pass_and_history() {
    let anc = json!({
        "c1": {"root": "/w/r1", "rule": "home_checkout"},
        "c2": {"root": "/w/r2", "rule": "home_checkout"},
        "c3": {"root": "/w/r1", "rule": "home_checkout"},
    });
    let (out, log) = posix(json!({
        "anc": anc, "passes": {"/w/r1": {"ha": false}, "/w/r2": {"ha": true}},
        "steps": [look("c1"), look("c2"), look("c3")],
    }));
    let no_history = json!([true, {"unchecked": ["no_history", ""]}]);
    assert_eq!(
        out,
        vec![no_history.clone(), json!([true, null]), no_history]
    );
    let at: Vec<Value> = kinds(&log, "lookup")
        .iter()
        .map(|l| json!([l[1], l[2]]))
        .collect();
    assert_eq!(
        at,
        vec![
            json!(["/w/r1", "c1"]),
            json!(["/w/r2", "c2"]),
            json!(["/w/r1", "c3"])
        ]
    );
    assert_eq!(kinds(&log, "open").len(), 2);
    assert_eq!(kinds(&log, "applies").len(), 2);
}

#[test]
fn no_history_only_where_none_applies() {
    for (ha, want) in [
        (true, json!([true, null])),
        (false, json!([true, {"unchecked": ["no_history", ""]}])),
    ] {
        let (out, _) = posix(json!({
            "anc": homes(&["c1", "c2"], "/w/h"), "passes": {"/w/h": {"ha": ha}},
            "steps": [look("c1"), look("c2")],
        }));
        assert_eq!(out, vec![want.clone(), want]);
    }
}

#[test]
fn a_global_record_has_no_leg_and_no_home_row_is_no_home() {
    let (out, log) = posix(json!({
        "anc": {"c1": {"root": null, "rule": "global_record"}, "c2": null},
        "steps": [look("c1"), look("c2")],
    }));
    assert_eq!(
        out,
        vec![
            json!([true, null]),
            json!([true, {"unchecked": [NO_HOME, ""]}])
        ]
    );
    assert!(kinds(&log, "open").is_empty());
}

#[test]
fn unconfirmed_carries_the_anchor_rule() {
    let (out, log) = posix(json!({
        "anc": {
            "headed": {"root": "/w/p", "rule": "project_checkout", "cr": "/w/c"},
            "c1": {"root": null, "rule": "no_live_checkout"},
        },
        "steps": [look("headed"), look("c1")],
    }));
    assert_eq!(
        out,
        vec![
            json!([true, {"unchecked": ["unconfirmed", "project_checkout"]}]),
            json!([true, {"unchecked": ["unconfirmed", "no_live_checkout"]}]),
        ]
    );
    assert_eq!(
        kinds(&log, "holds"),
        vec![
            &json!(["holds", "/w/c", HEAD]),
            &json!(["holds", "/w/p", HEAD])
        ]
    );
}

#[test]
fn a_home_checkout_with_no_live_root_hands_commit_root_the_head() {
    // `commit_root` answers a home checkout first only where its root is
    // live; with none it asks the caller's store for the head.
    let (out, log) = posix(json!({
        "anc": {"headed": {
            "root": null, "rule": "home_checkout", "cr": "/w/c", "held": [["/w/c", HEAD]],
        }},
        "steps": [look("headed"), ["read_root", "headed"]],
    }));
    assert_eq!(out, vec![json!([true, null]), json!("/w/c")]);
    assert_eq!(
        kinds(&log, "holds"),
        vec![&json!(["holds", "/w/c", HEAD]); 2]
    );
    assert_eq!(
        kinds(&log, "open"),
        vec![&json!(["open", "/w/c", "", "home", true])]
    );
}

#[test]
fn an_unresolved_row_reads_no_history() {
    let (out, log) = posix(json!({
        "caller": caller(), "adm": [], "anc": homes(&["headed"], "/w/h"),
        "steps": [["lookup", "c1", false, true], ["lookup", "headed", false, true]],
    }));
    assert_eq!(out, vec![json!([true, null]); 2]);
    assert!(kinds(&log, "applies").is_empty());
    assert_eq!(kinds(&log, "lookup").len(), 2);
}

#[test]
fn an_unanswered_row_or_a_leg_stands_at_either_pass() {
    let (out, log) = posix(json!({
        "caller": caller(), "adm": ["c2", "c3"], "anc": homes(&["c2", "c3"], "/w/h"),
        "passes": {
            "/w/a": {"look": {"c1": "u"}},
            "/w/h": {"look": {"c2": "u", "c3": {"unread": "shallow"}}},
        },
        "steps": [look("c1"), look("c2"), look("c3")],
    }));
    assert_eq!(
        out,
        vec![
            json!([false, null]),
            json!([false, null]),
            json!([true, {"unread": "shallow"}])
        ]
    );
    assert!(kinds(&log, "applies").is_empty());
}

#[test]
fn store_follows_the_order_the_passes_opened() {
    let anc = json!({
        "c1": {"root": "/w/r3", "rule": "home_checkout"},
        "c2": {"root": "/w/r1", "rule": "home_checkout"},
        "c3": {"root": "/w/r2", "rule": "home_checkout"},
    });
    let (_, log) = posix(json!({
        "caller": caller(), "adm": ["c1", "c2", "c3"], "anc": anc,
        "steps": [look("c1"), look("c2"), look("c3"), ["store"]],
    }));
    let stores: Vec<&Value> = kinds(&log, "store");
    assert_eq!(
        stores,
        vec![
            &json!(["store", "/w/a"]),
            &json!(["store", "/w/r3"]),
            &json!(["store", "/w/r1"]),
            &json!(["store", "/w/r2"]),
        ]
    );
}

#[test]
fn roots_path_spells_alike_are_two_passes_read_under_their_own_spelling() {
    let anc = json!({
        "c1": {"root": "/w/r//", "rule": "home_checkout"},
        "c2": {"root": "/w/r", "rule": "home_checkout"},
    });
    let (_, log) = posix(json!({"anc": anc, "steps": [look("c1"), look("c2")]}));
    assert_eq!(
        kinds(&log, "open"),
        vec![&json!(["open", "/w/r", "", "home", true]); 2]
    );
    assert_eq!(
        kinds(&log, "applies"),
        vec![
            &json!(["applies", "/w/r", ["/w/r//", true], true]),
            &json!(["applies", "/w/r", ["/w/r", true], true]),
        ]
    );
}

#[test]
fn the_callers_history_is_read_under_its_cwd_not_as_a_home() {
    let (_, log) = posix(json!({
        "caller": {"cwd": "/w/./a/", "repo": "u"}, "adm": [], "anc": homes(&["c1"], "/w/h"),
        "passes": {"/w/a": {"ha": false}},
        "steps": [look("c1")],
    }));
    assert_eq!(
        kinds(&log, "applies"),
        vec![
            &json!(["applies", "/w/a", ["/w/a", false], true]),
            &json!(["applies", "/w/h", ["/w/h", true], true]),
        ]
    );
    // The legs' own `hit` sets no root: a pass reads under none but an
    // active budget.
    assert_eq!(kinds(&log, "lookup")[0][5], Value::Null);
    assert_eq!(kinds(&log, "lookup")[0][6], json!(true));
}

#[test]
fn read_root_is_the_callers_pass_as_path_spells_it_under_either_flavour() {
    for (flavour, want) in [(Flavour::Posix, "/w/a"), (Flavour::Windows, "\\w\\a")] {
        let c = case(json!({
            "caller": {"cwd": "/w//a/", "repo": "u"}, "adm": [],
            "anc": homes(&["c1", "headed"], "/w/h//"),
            "steps": [["read_root", "c1"], ["read_root", "headed"]],
        }));
        let (out, log) = run(&c, flavour);
        assert_eq!(out, vec![json!(want), json!("/w/h//")], "{flavour:?}");
        assert_eq!(log[0], json!(["open", want, "u", "caller", false]));
    }
}

#[test]
fn a_root_pass_opens_at_the_flavours_spelling() {
    let c = case(json!({"anc": homes(&["c1"], "/w/h//"), "steps": [look("c1")]}));
    let (_, log) = run(&c, Flavour::Windows);
    assert_eq!(log[2], json!(["open", "\\w\\h", "", "home", true]));
    assert_eq!(log[4], json!(["applies", "\\w\\h", ["/w/h//", true], true]));
}

#[test]
fn eager_with_no_history_leaves_the_legs_inactive() {
    for (ts, active) in [
        (Value::Null, false),
        (json!("dates"), true),
        (json!("unread"), true),
    ] {
        let (out, log) = posix(json!({
            "caller": caller(), "adm": [], "eager": true,
            "passes": {"/w/a": {"ts": ts, "ha": false, "look": {"c1": {"drift": 2}}}},
            "steps": [["active"], look("c1")],
        }));
        let leg = if active {
            json!([true, {"drift": 2}])
        } else {
            json!([true, null])
        };
        assert_eq!(out, vec![json!(active), leg]);
        assert_eq!(log[1], json!(["timestamps", "/w/a", null, false]));
    }
}

#[test]
fn a_deadline_in_a_history_leaves_it_unread_for_the_next_row() {
    let (out, log) = posix(json!({
        "caller": caller(), "adm": [],
        "passes": {"/w/a": {"ha": false, "raise": {"history_applies": ["ReadDeadline"]}}},
        "steps": [look("c1"), look("c2"), ["active"]],
    }));
    assert_eq!(
        out,
        vec![
            json!([true, {"unread": "call_budget"}]),
            json!([true, null]),
            json!(false)
        ]
    );
    assert_eq!(kinds(&log, "applies").len(), 2);
}

#[test]
fn a_pass_error_reaches_the_caller() {
    let (out, _) = posix(json!({
        "caller": caller(), "adm": [],
        "passes": {"/w/a": {"raise": {"lookup": ["RuntimeError"]}}},
        "steps": [look("c1"), look("c2")],
    }));
    assert_eq!(
        out,
        vec![json!({"raise": "RuntimeError"}), json!([true, null])]
    );
}

/// The case's legs opened, or what their constructor raised.
fn opened(c: Value) -> Result<(), LegError<&'static str>> {
    let mut scope = Scope::default();
    try_open(&case(c), &mut scope, Flavour::Posix)
        .map(|_| ())
        .map_err(|(e, _)| e)
}

/// The passes table with `cwd`'s `method` raising `names` in turn.
fn raising(cwd: &str, method: &str, names: &[&str], mut table: Value) -> Value {
    let mut by = json!({});
    by[method] = json!(names);
    table["raise"] = by;
    let mut passes = json!({});
    passes[cwd] = table;
    passes
}

#[test]
fn an_error_opening_the_callers_pass_or_reading_eagers_history_leaves_the_constructor() {
    for (method, name, want) in [
        ("open", "RuntimeError", LegError::Pass("RuntimeError")),
        ("open", "ReadDeadline", LegError::Deadline),
        ("timestamps", "RuntimeError", LegError::Pass("RuntimeError")),
        ("timestamps", "ReadDeadline", LegError::Deadline),
    ] {
        let passes = raising("/w/a", method, &[name], json!({"ts": "dates"}));
        let c = json!({"caller": caller(), "adm": [], "eager": true, "passes": passes});
        assert_eq!(opened(c), Err(want), "{method} {name}");
    }
    let c =
        json!({"caller": caller(), "adm": [], "eager": true, "passes": {"/w/a": {"ts": "dates"}}});
    assert_eq!(opened(c), Ok(()));
}

#[test]
fn an_error_at_a_roots_pass_reaches_the_caller() {
    for method in ["open", "lookup"] {
        let (out, log) = posix(json!({
            "anc": homes(&["c1", "c2"], "/w/h"),
            "passes": raising("/w/h", method, &["RuntimeError"], json!({})),
            "steps": [look("c1"), look("c2"), ["store"]],
        }));
        assert_eq!(
            out,
            vec![
                json!({"raise": "RuntimeError"}),
                json!([true, null]),
                Value::Null
            ],
            "{method}"
        );
        // A pass that failed to open is not kept: the next row opens one.
        let opens = if method == "open" { 2 } else { 1 };
        assert_eq!(kinds(&log, "open").len(), opens, "{method}");
        assert_eq!(kinds(&log, "store").len(), 1, "{method}");
    }
}

#[test]
fn a_deadline_opening_a_roots_pass_is_the_hits_fallback() {
    let (out, log) = posix(json!({
        "anc": homes(&["c1", "c2"], "/w/h"),
        "passes": raising("/w/h", "open", &["ReadDeadline"], json!({})),
        "steps": [look("c1"), look("c2")],
    }));
    assert_eq!(
        out,
        vec![
            json!([true, {"unread": "call_budget"}]),
            json!([true, null])
        ]
    );
    assert_eq!(kinds(&log, "open").len(), 2, "opened again");
}

#[test]
fn an_error_in_a_store_stops_it_at_that_pass() {
    let anc = json!({
        "c1": {"root": "/w/r1", "rule": "home_checkout"},
        "c2": {"root": "/w/r2", "rule": "home_checkout"},
        "c3": {"root": "/w/r3", "rule": "home_checkout"},
    });
    for (at, name, want, stored) in [
        (
            "/w/a",
            "RuntimeError",
            json!({"raise": "RuntimeError"}),
            vec!["/w/a"],
        ),
        (
            "/w/a",
            "ReadDeadline",
            json!({"raise": "ReadDeadline"}),
            vec!["/w/a"],
        ),
        (
            "/w/r2",
            "RuntimeError",
            json!({"raise": "RuntimeError"}),
            vec!["/w/a", "/w/r1", "/w/r2"],
        ),
    ] {
        let (out, log) = posix(json!({
            "caller": caller(), "adm": ["c1", "c2", "c3"], "anc": anc,
            "passes": raising(at, "store", &[name], json!({})),
            "steps": [look("c1"), look("c2"), look("c3"), ["store"]],
        }));
        assert_eq!(out[3], want, "{at} {name}");
        let got: Vec<Value> = kinds(&log, "store").into_iter().cloned().collect();
        let want: Vec<Value> = stored.iter().map(|s| json!(["store", s])).collect();
        assert_eq!(got, want, "{at} {name}");
    }
}

#[cfg(unix)]
#[test]
fn both_passes_are_asked_with_the_anchors_the_views_project() {
    let homed = json!({"repo": "u", "wr": "/w/h"});
    let recs = json!({
        "abs": {"body": "see /w/h/src/a.py and src/a.py", "origin": homed},
        "viewed": {"vp": ["/w/old/src/e.py"], "origin": homed},
    });
    let anchor = json!({"root": "/w/h", "rule": "home_checkout", "rr": ["/w/old"]});
    let (out, log) = posix(json!({
        "caller": caller(), "adm": [], "recs": recs,
        "anc": {"abs": anchor, "viewed": anchor},
        "passes": {"/w/a": {"ha": false, "look": {"abs": {"drift": 1}}}},
        "steps": [look("abs"), look("viewed"), look("abs")],
    }));
    assert_eq!(
        out,
        vec![
            json!([true, {"drift": 1}]),
            json!([true, null]),
            json!([true, null])
        ]
    );
    let asked: Vec<Value> = kinds(&log, "lookup")
        .iter()
        .map(|l| json!([l[1], l[2], l[4]]))
        .collect();
    assert_eq!(
        asked,
        vec![
            json!(["/w/a", "abs", ["src/a.py"]]),
            json!(["/w/a", "viewed", ["src/e.py"]]),
            json!(["/w/h", "viewed", ["src/e.py"]]),
            json!(["/w/h", "abs", ["src/a.py"]]),
        ]
    );
}

fn no_drift(
    _: &Vec<u32>,
    _: &PathRefs<'_>,
    _: &PathRefs<'_>,
    _: Option<&[u32]>,
    _: Option<&bettermemory_core::verify_anchoring::anchor::ClaimAnchor>,
) -> PathDriftReport {
    PathDriftReport::default()
}

fn stamped(id: &str) -> VerdictMemory {
    let mut m = memory(id, &recs()[id]);
    m.last_verified_at = Some(since());
    m
}

fn now() -> bettermemory_core::datetime::DateTime {
    bettermemory_core::datetime::DateTime::from_isoformat(&cps("2026-01-03T00:00:00+00:00"))
        .unwrap()
}

#[test]
fn the_bound_legs_are_the_verdicts_legs() {
    let c = case(json!({"anc": {"c1": null}, "passes": {}}));
    let mut scope = Scope::default();
    let (mut legs, mut passes, log) = open(&c, &mut scope, Flavour::Posix);
    let mut pd = no_drift;
    let mut reads = Reads::<Anchors> {
        anchoring: None,
        path_drift: &mut pd,
        unchecked_verdict: &unchecked_verdict,
    };
    let bound = Bound {
        legs: &mut legs,
        passes: &mut passes,
        scope: &mut scope,
    };
    let got = resolve_verdicts(&[stamped("c1")], || bound, now(), 30, &mut reads).unwrap();
    assert_eq!(
        got[0].commit_drift_unchecked,
        Some(CommitLegUnchecked::new(NO_HOME))
    );
    assert_eq!(got[0].staleness_verdict, "spot_check_recommended");
    assert_eq!(kinds(&log.borrow(), "for_record").len(), 2);
}

#[test]
fn the_bound_legs_keep_the_first_error_and_answer_nothing_after_it() {
    let c = case(json!({
        "caller": caller(), "adm": [],
        "passes": {"/w/a": {"raise": {"lookup": ["RuntimeError"]}, "look": {"c2": {"drift": 1}}}},
    }));
    let mut scope = Scope::default();
    let (mut legs, mut passes, log) = open(&c, &mut scope, Flavour::Posix);
    let mut pd = no_drift;
    let mut reads = Reads::<Anchors> {
        anchoring: None,
        path_drift: &mut pd,
        unchecked_verdict: &unchecked_verdict,
    };
    let bound = Bound {
        legs: &mut legs,
        passes: &mut passes,
        scope: &mut scope,
    };
    let got = resolve_verdicts(
        &[stamped("c1"), stamped("c2")],
        || bound,
        now(),
        30,
        &mut reads,
    );
    assert_eq!(got, Err(VerdictError::Unanswered));
    assert_eq!(
        kinds(&log.borrow(), "lookup").len(),
        1,
        "nothing read after it"
    );
    assert!(kinds(&log.borrow(), "store").is_empty());
    let mut bound = Bound {
        legs: &mut legs,
        passes: &mut passes,
        scope: &mut scope,
    };
    use bettermemory_core::verdict::CommitLegs as _;
    assert_eq!(
        bound.lookup(&stamped("c2"), Some(&since()), true),
        (false, Resolved::None)
    );
    assert_eq!(
        kinds(&log.borrow(), "lookup").len(),
        1,
        "nothing read while it is kept"
    );
    bound.store();
    assert!(
        kinds(&log.borrow(), "store").is_empty(),
        "no store after an error"
    );
    assert_eq!(legs.take_error(), Some(LegError::Pass("RuntimeError")));
    assert_eq!(legs.take_error(), None);
    let recs = recs();
    let answer = step(&mut legs, &mut passes, &mut scope, &recs, &look("c2"));
    assert_eq!(
        answer,
        json!([true, {"drift": 1}]),
        "taken, the legs read again"
    );
}

#[test]
fn at_home_and_the_pass_scope_count_as_the_reference_does() {
    let mut home = AtHome;
    home.prime(&["x".to_owned()]);
    assert!(home.drift_counts("") && home.drift_counts("x"));
    let mut caller = PassScope::Caller(CountedRecords {
        ids: ["a".to_owned()].into_iter().collect(),
    });
    assert!(caller.drift_counts("a") && !caller.drift_counts("b"));
    let mut at: PassScope<CountedRecords> = PassScope::AtHome;
    assert!(at.drift_counts("b"));
}

#[test]
fn drift_passes_open_the_callers_and_the_homes_passes_over_a_real_drift_pass() {
    use response_drift_script::{shared, Reads as ScriptReads, Resolver};
    let cell = shared(&json!({
        "files": "H", "git": "H", "moved": false, "head": "H", "dates": [2, 3],
        "sig": "s1", "attrs": 1, "chains": {}, "walk": 1, "held": true,
        "deny": [], "now": 100.0, "raise": "", "error": "RuntimeError"
    }));
    let mut reads = ScriptReads(cell.clone());
    let mut resolver = Resolver(cell.clone());
    let memo = Memo::new();
    let mut passes = DriftPasses {
        reads: &mut reads,
        resolver: &mut resolver,
        memo: &memo,
        admission: CountedRecords {
            ids: ["m1".to_owned()].into_iter().collect(),
        },
        host: PathHost {
            nt: false,
            cwd: Ok(cps("/w/cwd")),
        },
    };
    let mut scope = Scope::default();
    let mut at_caller = passes
        .open(&mut scope, cps("/r/s"), &cps("u"), Admit::Caller)
        .unwrap();
    let mut at_home = passes
        .open(&mut scope, cps("/r/h"), &[], Admit::AtHome)
        .unwrap();
    assert_eq!(
        DriftPasses::<ScriptReads, CountedRecords>::cwd(&at_home),
        cps("/r/h")
    );
    let given = [cps("src/a.py")];
    let stamp = since();
    let mut m = VerdictMemory {
        id: "m1".to_owned(),
        ..VerdictMemory::default()
    };
    cell.borrow_mut().res = json!({"v": 3});
    // No origin repo: the caller's pass has no leg for a record its
    // admission counts, and the home's has one for it.
    let got = passes.lookup(&mut at_caller, &mut scope, &m, &stamp, true, &given);
    assert_eq!(got, Ok((true, Resolved::None)));
    let got = passes.lookup(&mut at_home, &mut scope, &m, &stamp, true, &given);
    assert_eq!(
        got,
        Ok((true, Resolved::Drift(ResolvedCommitDrift::new(3))))
    );
    // The caller's admission decides there: m2 is not counted, m1 is.
    m.origin_repo = Some(cps("u"));
    m.id = "m2".to_owned();
    let got = passes.lookup(&mut at_caller, &mut scope, &m, &stamp, true, &given);
    assert_eq!(got, Ok((true, Resolved::None)));
    m.id = "m1".to_owned();
    cell.borrow_mut().res = json!({"v": "timeout"});
    let got = passes.lookup(&mut at_caller, &mut scope, &m, &stamp, true, &given);
    assert_eq!(got, Ok((true, Resolved::Unread(HistoryUnread::Timeout))));
    assert_eq!(passes.timestamps(&mut at_home, &mut scope), Ok(true));
    assert_eq!(passes.history_applies(&mut at_home, &mut scope), Ok(true));
    assert_eq!(passes.store(&mut at_home, &mut scope), Ok(true));
    assert_eq!(passes.home(), None);
    assert!(scope.root.is_none() && scope.active.is_none());
}

#[test]
fn drift_passes_read_an_unread_history_as_one_that_applies() {
    use response_drift_script::{shared, Reads as ScriptReads, Resolver};
    for (dates, applies) in [
        (json!([2, 3]), true),
        (json!("timeout"), true),
        (Value::Null, false),
    ] {
        let cell = shared(&json!({
            "files": "H", "git": "H", "moved": false, "head": "H", "dates": dates,
            "sig": "s1", "attrs": 1, "chains": {}, "walk": 1, "held": true,
            "deny": [], "now": 100.0, "raise": "", "error": "RuntimeError"
        }));
        let mut reads = ScriptReads(cell.clone());
        let mut resolver = Resolver(cell.clone());
        let memo = Memo::new();
        let mut passes = DriftPasses {
            reads: &mut reads,
            resolver: &mut resolver,
            memo: &memo,
            admission: CountedRecords::default(),
            host: PathHost {
                nt: false,
                cwd: Ok(cps("/w/cwd")),
            },
        };
        let mut scope = Scope::default();
        let mut pass = passes
            .open(&mut scope, cps("/r/s"), &cps("u"), Admit::Caller)
            .unwrap();
        let got = passes.timestamps(&mut pass, &mut scope);
        assert_eq!(got, Ok(applies), "{dates}");
        // The eager legs over the same reads: active only where a history
        // applies, an unread one included.
        let caller = Origin {
            cwd: Some(cps("/r/s")),
            repo: Some(cps("u")),
            ..Origin::default()
        };
        let legs: CommitLegs<_, Anchors, CountedRecords> = CommitLegs::new(
            &mut passes,
            &mut scope,
            Flavour::Posix,
            Some(caller),
            Some(CountedRecords::default()),
            None,
            true,
        )
        .unwrap();
        assert_eq!(legs.active(), applies, "{dates}");
        assert!(scope.root.is_none() && scope.active.is_none());
    }
}
