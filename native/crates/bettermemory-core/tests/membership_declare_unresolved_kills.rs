//! Cases a plausible wrong port of the B6 writes fails: the last of
//! equal stamps kept, the views of every machine or of the location's
//! machine read for the session's checkout, a store error reading it
//! taken for a missing checkout, the chain deduplicated by a set, the hooked chain sliced
//! past its end, the tenant left at the prior one beside a boundary, the
//! ValueError raised inside the call, the target's name read eagerly
//! (raising where the reference returns an open question) or never
//! minted before its raise, an unresolved checkout found at two paths
//! asked about twice, `proposal or pr.id` read as `is None`, an empty
//! target or name taken as given, a replaced checkout put again, a
//! number equal to its text, and the events' keys in another order.

mod common;
#[path = "common/membership_declare_moves.rs"]
mod moves;
#[path = "common/membership_declare_unresolved.rs"]
mod unresolved;

use bettermemory_core::location_resolve::RecordHome;
use bettermemory_core::membership::Error;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{cps, to_string};
use common::membership_rows::{lines, name};

fn c(text: &str) -> PyStr {
    cps(text)
}

fn spec(pairs: &[(&str, PyValue)]) -> PyValue {
    PyValue::Dict(
        pairs
            .iter()
            .map(|(k, v)| (PyValue::str(k), v.clone()))
            .collect(),
    )
}

fn sv(text: &str) -> PyValue {
    PyValue::str(text)
}

fn strs(items: &[&str]) -> PyValue {
    PyValue::List(items.iter().map(|t| sv(t)).collect())
}

fn model(set: &str) -> moves::Model {
    let header = lines(unresolved::FILE).remove(0);
    unresolved::model(&spec(&[("tables", sv(set))]), &header)
}

/// The store calls made so far, as `[method, first argument]` texts.
fn calls(m: &moves::Model) -> Vec<(String, String)> {
    m.store()
        .inner
        .0
        .borrow()
        .log
        .iter()
        .filter_map(|call| match call {
            PyValue::List(v) if v.len() > 1 => Some((
                name(&v[0]),
                match &v[1] {
                    PyValue::Str(s) => to_string(s).unwrap_or_default(),
                    _ => String::new(),
                },
            )),
            _ => None,
        })
        .collect()
}

fn clear(m: &moves::Model) {
    m.store().inner.0.borrow_mut().log.clear();
}

fn texts(v: &[PyStr]) -> Vec<String> {
    v.iter().map(|t| to_string(t).expect("text")).collect()
}

#[test]
fn the_first_of_equal_registered_stamps_is_kept() {
    let m = model("world");
    let k = m
        .unresolved_at(&c("M1"), &c("/w/e"))
        .expect("read")
        .expect("one");
    assert_eq!(k.id, c("K7"));
}

#[test]
fn a_session_resolution_reads_the_views_on_the_checkouts_own_machine() {
    let mut m = model("world");
    // K1 (machine M1) has a view at /w/other on M2 only: a session on
    // M1 or on M2 does not hold it there.
    for machine in ["M1", "M2"] {
        let loc = unresolved::location(&spec(&[
            ("cwd", sv("/w/other")),
            ("machine", sv(machine)),
            ("session", sv("S1")),
        ]));
        let prior = unresolved::resolution(&spec(&[]));
        assert_eq!(
            m.session_resolution(&loc, &prior, &c("/w/other"))
                .expect("ok"),
            None,
            "{machine}"
        );
    }
    assert!(!calls(&m).iter().any(|(m, _)| m == "record"));
}

#[test]
fn a_store_error_reading_the_checkout_is_not_taken_for_a_missing_one() {
    let mut m = model("world");
    let loc = unresolved::location(&spec(&[("session", sv("S1"))]));
    let prior = unresolved::resolution(&spec(&[]));
    {
        let mut st = m.store().inner.0.borrow_mut();
        st.calls.clear();
        st.fail = Some(("rows".to_string(), 1));
    }
    match m.session_resolution(&loc, &prior, &c("/w/r")) {
        Err(Error::Store(e)) => assert_eq!(e, c("injected")),
        other => panic!("{other:?}"),
    }
    // A missing checkout is None.
    let mut m = model("world");
    let prior = unresolved::resolution(&spec(&[("checkout", sv("K404"))]));
    assert_eq!(
        m.session_resolution(&loc, &prior, &c("/w/r")).expect("ok"),
        None
    );
}

#[test]
fn the_chain_keeps_the_first_of_each_project_in_order() {
    let mut m = model("world");
    let loc = unresolved::location(&spec(&[("cwd", sv("/w/r/sub")), ("session", sv("S1"))]));
    let prior = unresolved::resolution(&spec(&[
        ("project", sv("P2")),
        ("chain", strs(&["P2", "P8", "P1", "P2"])),
        ("tenant", sv("T0")),
    ]));
    let res = m
        .session_resolution(&loc, &prior, &c("/w/r/sub"))
        .expect("ok")
        .expect("held");
    assert_eq!(texts(&res.chain), ["P2", "P1"]);
    // No boundary on the chain: the prior tenant stays.
    assert_eq!(res.tenant, Some(c("T0")));
    assert_eq!(res.outcome, c("silent"));
    assert_eq!(res.rule, c("session_resolved"));
    // The one resolution_session row, as its decimal sequence number.
    assert_eq!(res.rows.len(), 1);
    assert!(res.rows[0].parse::<i64>().is_ok());
}

#[test]
fn a_hooked_chain_shorter_than_the_prior_projects_adds_nothing() {
    let mut m = model("world");
    let loc = unresolved::location(&spec(&[("cwd", sv("/w/r")), ("session", sv("S1"))]));
    let prior = unresolved::resolution(&spec(&[("project", sv("P2")), ("chain", strs(&["P2"]))]));
    let res = m
        .session_resolution(&loc, &prior, &c("/w/r/sub"))
        .expect("ok")
        .expect("held");
    assert_eq!(texts(&res.chain), ["P1"]);
    assert_eq!(res.project, Some(c("P1")));
}

#[test]
fn the_tenant_is_the_first_boundary_of_the_chain() {
    let mut m = model("world");
    let loc = unresolved::location(&spec(&[("cwd", sv("/w/q/a")), ("session", sv("S1"))]));
    let prior = unresolved::resolution(&spec(&[
        ("checkout", sv("K2")),
        ("project", sv("P4")),
        ("chain", strs(&["P4", "P5"])),
        ("tenant", sv("T0")),
    ]));
    let res = m
        .session_resolution(&loc, &prior, &c("/w/q"))
        .expect("ok")
        .expect("held");
    assert_eq!(res.tenant, Some(c("P5")));
}

#[test]
fn a_location_that_was_read_raises_before_any_store_call() {
    let mut m = model("world");
    clear(&m);
    let loc = unresolved::location(&spec(&[("state", sv("repo"))]));
    match m.unresolved_home(&loc, None) {
        Err(Error::Raised(r)) => {
            assert_eq!(r.class, "ValueError");
            assert_eq!(
                r.message,
                "/w/r was read: a write there takes its resolution's home"
            );
        }
        other => panic!("{other:?}"),
    }
    assert!(m.store().inner.0.borrow().log.is_empty());
}

#[test]
fn a_known_session_is_not_written_again() {
    let mut m = model("world");
    let loc = unresolved::location(&spec(&[]));
    clear(&m);
    let home = m.unresolved_home(&loc, Some(&c("S2"))).expect("home");
    assert_eq!(
        home,
        RecordHome {
            project: c("P6"),
            checkout: Some(c("K3")),
            rule: c("unresolved:indeterminate"),
        }
    );
    assert!(!calls(&m).iter().any(|(m, _)| m == "put"));
}

#[test]
fn checkout_registered_names_its_keys_in_the_references_order() {
    let mut m = model("world");
    let loc = unresolved::location(&spec(&[("cwd", sv("/w/n/")), ("detail", sv("d"))]));
    clear(&m);
    m.unresolved_home(&loc, Some(&c("S5"))).expect("home");
    let log = m.store().inner.0.borrow().log.clone();
    let event = log
        .iter()
        .find_map(|call| match call {
            PyValue::List(v) if name(&v[0]) == "record" && name(&v[1]) == "checkout_registered" => {
                Some(v[2].clone())
            }
            _ => None,
        })
        .expect("checkout_registered");
    let PyValue::Dict(items) = &event else {
        panic!("a payload")
    };
    let keys: Vec<String> = items.iter().map(|(k, _)| name(k)).collect();
    assert_eq!(
        keys,
        [
            "checkout",
            "project",
            "path",
            "machine",
            "checkout_kind",
            "rule",
            "token",
            "session",
            "detail"
        ]
    );
    let path = items
        .iter()
        .find(|(k, _)| name(k) == "path")
        .map(|(_, v)| name(v));
    assert_eq!(path.as_deref(), Some("/w/n"));
}

#[test]
fn an_unknown_target_with_an_open_question_returns_it_without_raising() {
    let mut m = model("asks");
    let loc = unresolved::location(&spec(&[("cwd", sv("/w/t"))]));
    let res = unresolved::resolution(&spec(&[("checkout", sv("K12"))]));
    clear(&m);
    let got = m.settle_unresolved(&loc, &res).expect("Q15 is open");
    // Already open: nothing shown, nothing minted.
    assert!(got.lines.is_empty());
    assert!(!calls(&m).iter().any(|(m, _)| m == "next_id"));
}

#[test]
fn an_unknown_target_with_no_open_question_raises_after_the_id_is_minted() {
    let mut m = model("world");
    let loc = unresolved::location(&spec(&[("cwd", sv("/w/t"))]));
    let res = unresolved::resolution(&spec(&[("checkout", sv("K12"))]));
    clear(&m);
    match m.settle_unresolved(&loc, &res) {
        Err(Error::Raised(r)) => assert_eq!(r.class, "KeyError"),
        other => panic!("{other:?}"),
    }
    let made = calls(&m);
    assert_eq!(
        made.last().map(|(m, t)| (m.as_str(), t.as_str())),
        Some(("next_id", "proposals"))
    );
    assert!(!made.iter().any(|(m, _)| m == "put"));
}

#[test]
fn a_legacy_question_is_restated_without_reading_the_project_file() {
    // Q15's evidence holds no path, so `_written_afresh` raises KeyError
    // and the line falls back to `_restatement`, which reads the project
    // file only for a first sight: a reader that fails when asked is
    // never asked.
    let mut m = model("asks");
    let pr = m.proposal(&c("Q15")).expect("Q15");
    let never = |_: &[u32]| -> Result<Option<PyStr>, std::io::Error> {
        panic!("the project file is read for a legacy question")
    };
    let shown = m.restated(&pr, &never).expect("restated").line;
    assert_ne!(shown, pr.line);
    let text = to_string(&shown).expect("text");
    assert!(text.contains("Q15"), "{text}");
    // Written afresh where the evidence holds what the line needs.
    let pr = m.proposal(&c("Q6")).expect("Q6");
    assert!(m.restated(&pr, &never).is_ok());
}

#[test]
fn a_checkout_found_at_its_two_paths_is_asked_about_once() {
    let mut m = model("world");
    let loc = unresolved::location(&spec(&[
        ("cwd", sv("/w/s")),
        ("root", sv("/w/s2")),
        ("session", sv("S0")),
    ]));
    let res = unresolved::resolution(&spec(&[]));
    clear(&m);
    let got = m.settle_unresolved(&loc, &res).expect("settled");
    assert_eq!(got.lines.len(), 1);
    assert_eq!(got.outcome, c("ask"));
    assert_eq!(got.proposal, Some(c("Q001")));
    let opened = calls(&m)
        .iter()
        .filter(|(m, t)| m == "record" && t == "proposal_opened")
        .count();
    assert_eq!(opened, 1);
}

#[test]
fn an_empty_proposal_is_replaced_and_another_outcome_kept() {
    let mut m = model("world");
    let loc = unresolved::location(&spec(&[]));
    let res = unresolved::resolution(&spec(&[("outcome", sv("new")), ("proposal", sv(""))]));
    let got = m.settle_unresolved(&loc, &res).expect("settled");
    assert_eq!(got.outcome, c("new"));
    assert_eq!(got.proposal, Some(c("Q001")));
}

#[test]
fn the_same_session_merges_with_the_references_evidence() {
    let mut m = model("world");
    let loc = unresolved::location(&spec(&[("session", sv("S9"))]));
    let res = unresolved::resolution(&spec(&[]));
    m.settle_unresolved(&loc, &res).expect("settled");
    let p9 = m.project(&c("P9")).expect("P9");
    assert_eq!(p9.merged_into, Some(c("P1")));
    let log = m.store().inner.0.borrow().log.clone();
    let evidence = log.iter().find_map(|call| match call {
        PyValue::List(v) if name(&v[0]) == "record" && name(&v[1]) == "project_merged" => {
            v[2].get("evidence").map(name)
        }
        _ => None,
    });
    assert_eq!(
        evidence.as_deref(),
        Some("written while the path could not be read; the same session resolved it at the next prompt")
    );
    let k5 = m.checkout(&c("K5")).expect("K5");
    assert_eq!(k5.replaced_by, Some(c("K1")));
}

#[test]
fn an_empty_target_and_an_empty_name_are_not_taken() {
    let mut m = model("asks");
    let pr = m.proposal(&c("Q6")).expect("Q6");
    let k = m.checkout(&c("K1")).expect("K1");
    let mut decl = unresolved::declaration(None);
    decl.target = Some(Vec::new());
    let got = m
        .answer_unresolved(&pr, &k, &decl, &c("by"), true)
        .expect("joined");
    assert_eq!(got, c("P1"));

    let mut m = model("asks");
    let pr = m.proposal(&c("Q6")).expect("Q6");
    let mut decl = unresolved::declaration(None);
    decl.name = Some(Vec::new());
    m.answer_unresolved(&pr, &k, &decl, &c("by"), false)
        .expect("new");
    let p6 = m.project(&c("P6")).expect("P6");
    assert_eq!(p6.name, c("r"));
    assert_eq!(p6.provisional, None);
}

#[test]
fn a_replaced_checkout_is_not_put_again() {
    let mut m = model("asks");
    let pr = m.proposal(&c("Q7")).expect("Q7");
    let k = m.checkout(&c("K1")).expect("K1");
    clear(&m);
    m.answer_unresolved(&pr, &k, &unresolved::declaration(None), &c("by"), true)
        .expect("joined");
    assert!(!calls(&m).iter().any(|(m, t)| m == "put" && t == "checkout"));
}

#[test]
fn a_number_never_equals_the_imported_projects_text() {
    let mut m = model("asks");
    let pr = m.proposal(&c("Q4")).expect("Q4");
    let k = m.checkout(&c("K1")).expect("K1");
    m.answer_import(&pr, &k, &unresolved::declaration(None), &c("by"), false)
        .expect("new");
    assert_eq!(m.proposal(&c("Q10")).expect("Q10").state, c("answered"));
    assert_eq!(m.proposal(&c("Q12")).expect("Q12").state, c("open"));
    let q10 = m.proposal(&c("Q10")).expect("Q10");
    assert_eq!(q10.answered_by, Some(c("by (question Q4)")));
}

#[test]
fn naming_the_imported_project_joins_the_checkouts_own() {
    let mut m = model("asks");
    let pr = m.proposal(&c("Q2")).expect("Q2");
    let k = m.checkout(&c("K1")).expect("K1");
    let mut decl = unresolved::declaration(None);
    decl.target = Some(c("P10"));
    let got = m
        .answer_import(&pr, &k, &decl, &c("by"), true)
        .expect("joined");
    assert_eq!(got, c("P1"));
    assert_eq!(m.proposal(&c("Q2")).expect("Q2").answer, Some(c("join:P1")));
}
