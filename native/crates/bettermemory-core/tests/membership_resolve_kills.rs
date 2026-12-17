//! Wrong ladders the golden rows of `membership_resolve.jsonl` catch: a
//! rung taken out of the reference's order, a folder resolved as a
//! repository, a retry inside a caller's batch or one too many, a SILENT
//! outcome where an open question makes it ASK, the rows read outside the
//! call, `_caller`'s tenant choice (ENG-252 and ENG-281) as the
//! reference makes it, a declared folder matched through the spelling
//! `prefetch_declared` kept, and `_caller`'s sort of the witness codes,
//! its GLOBAL caller and its empty proposal.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_observe_cases;
mod membership_resolve_cases;
#[path = "common/membership_rung.rs"]
mod rung;
#[path = "membership_sight_cases/mod.rs"]
mod sight;

use std::collections::BTreeMap;

use bettermemory_core::membership::sight::SightReads;
use bettermemory_core::pyvalue::PyValue;
use common::membership_rows::{field, lines, list, name, same};
use membership_resolve_cases::{named, run, run_by};

const FILE: &str = "membership_resolve.jsonl";

fn rows() -> BTreeMap<String, PyValue> {
    named(&lines(FILE))
}

fn s(t: &str) -> PyValue {
    PyValue::str(t)
}

/// The answer's field `i` (`_resolution`'s order), as spelled.
fn at(o: &PyValue, i: usize) -> PyValue {
    list(o)[i].clone()
}

/// How many calls of `kind` the run logged.
fn count(calls: &PyValue, kind: &str) -> usize {
    list(calls)
        .iter()
        .filter(|c| matches!(c, PyValue::List(v) if v.first() == Some(&s(kind))))
        .count()
}

#[test]
fn first_sight_before_the_shared_object_store_is_caught() {
    let rows = rows();
    let case = &rows["by_common"];
    assert!(same(&run(case).o, field(case, "o")));
    let wrong = run_by(case, &mut |m, r, at, strict, _| {
        let (enclosing, tenant, _) = m.enclosing(at)?;
        let reads: SightReads<'_, _> = r.rungs.reads;
        let t = tenant.as_deref();
        Ok(
            m.first_sight(&mut r.rungs, at, &enclosing, t, strict, reads)?
                .0,
        )
    });
    assert!(!same(&wrong.o, field(case, "o")));
    assert_eq!(at(field(case, "o"), 3), s("common_object"));
}

#[test]
fn a_folder_resolved_as_a_repository_is_caught() {
    let rows = rows();
    let case = &rows["folder_known"];
    assert!(same(&run(case).o, field(case, "o")));
    let wrong = run_by(case, &mut |m, r, at, strict, _| {
        m.resolve_repository(r, at, &[], None, strict)
    });
    assert!(!same(&wrong.o, field(case, "o")));
    assert_eq!(at(field(case, "o"), 3), s("folder_object"));
}

#[test]
fn the_rule_names_how_rung_two_continued() {
    let rows = rows();
    for (n, rule) in [
        ("rung_two_birth", "object"),
        ("rung_two_token", "object+token"),
        ("rung_two_settled", "object+remint"),
        ("folder_became_repository", "rekeyed:F+O"),
        ("evicted_known", "object:birth:file_evicted"),
        ("evicted_known_by_token", "object:token:file_evicted"),
    ] {
        let case = &rows[n];
        assert_eq!(at(&run(case).o, 3), s(rule), "{n}");
        assert_eq!(at(field(case, "o"), 3), s(rule), "{n}");
    }
}

#[test]
fn git_is_asked_once_per_need_and_never_inside_a_batch() {
    let rows = rows();
    for (n, attempts, asked, prefetched) in [
        ("need_answered", 2, 1, 1),
        ("need_answered_none", 2, 1, 1),
        ("need_without_git", 1, 0, 1),
        ("need_in_batch", 1, 0, 0),
        ("need_once", 2, 1, 1),
        ("need_twice", 3, 2, 1),
        ("need_raised_without_git", 1, 0, 1),
        ("need_raised_in_batch", 1, 0, 0),
        ("in_batch", 1, 0, 0),
        ("rung_two_birth", 1, 0, 1),
    ] {
        let case = &rows[n];
        let ran = run(case);
        for calls in [&ran.calls, field(case, "calls")] {
            assert_eq!(count(calls, "attempt"), attempts, "{n} attempts");
            assert_eq!(count(calls, "independent"), asked, "{n} independent");
            assert_eq!(count(calls, "prefetch"), prefetched, "{n} prefetch");
        }
    }
    let raised = &rows["need_raised_in_batch"];
    assert_eq!(
        name(&list(field(field(raised, "o"), "need"))[0]),
        "a".repeat(40)
    );
}

#[test]
fn an_open_question_turns_silent_into_ask_and_shows_its_line_once() {
    let rows = rows();
    let case = &rows["caller_open_proposals"];
    let o = run(case).o;
    assert!(same(&o, field(case, "o")));
    assert_eq!(at(&o, 0), s("ask"));
    assert_eq!(at(&o, 4), s("Q1"));
    assert_eq!(list(&at(&o, 9)).len(), 1);
    let quiet = &rows["rung_two_birth"];
    assert_eq!(at(field(quiet, "o"), 0), s("silent"));
    assert_eq!(at(field(quiet, "o"), 4), PyValue::None);
}

#[test]
fn the_rows_are_read_inside_the_call() {
    let rows = rows();
    for n in [
        "rung_two_birth",
        "first_sight_new",
        "unreadable",
        "by_common",
    ] {
        let o = run(&rows[n]).o;
        assert!(!list(&at(&o, 10)).is_empty(), "{n}");
    }
    assert!(list(&at(&run(&rows["outside"]).o, 10)).is_empty());
}

#[test]
fn eng_252_a_known_checkout_keeps_its_project_tenant() {
    let rows = rows();
    let case = &rows["ENG-252"];
    let o = run(case).o;
    assert!(same(&o, field(case, "o")));
    assert_eq!(at(&o, 8), s("W1"));
    assert_eq!(at(&o, 7), PyValue::List(vec![s("P1")]));
}

#[test]
fn eng_281_a_sub_project_keeps_its_own_tenant() {
    let rows = rows();
    let case = &rows["ENG-281"];
    let o = run(case).o;
    assert!(same(&o, field(case, "o")));
    assert_eq!(at(&o, 1), s("P2"));
    assert_eq!(at(&o, 8), s("W1"));
}

#[test]
fn a_boundary_in_the_chain_or_above_is_the_tenant() {
    let rows = rows();
    for n in ["caller_boundary_in_chain", "caller_boundary_in_enclosing"] {
        let o = run(&rows[n]).o;
        assert_eq!(at(&o, 8), s("B1"), "{n}");
        assert_eq!(at(&o, 7), PyValue::List(vec![s("P1"), s("B1")]), "{n}");
    }
}

#[test]
fn an_evicted_unknown_checkout_waits_for_head() {
    let rows = rows();
    for n in ["evicted_unknown", "evicted_unknown_empty_root"] {
        let o = run(&rows[n]).o;
        assert!(same(&o, field(&rows[n], "o")), "{n}");
        assert_eq!(at(&o, 0), s("deferred"), "{n}");
        // `loc.root or loc.cwd`: an empty root names the cwd.
        let line = name(&list(&at(&o, 9))[0]);
        assert!(line.contains("\"/w/c\": \"HEAD\""), "{n}: {line}");
    }
}

#[test]
fn the_declared_map_reaches_prefetch_and_comes_back() {
    let rows = rows();
    let case = &rows["folder_declared_spelling"];
    let ran = run(case);
    assert_eq!(ran.kept.as_ref(), case.get("kept"));
    assert_eq!(
        ran.kept,
        Some(PyValue::List(vec![PyValue::List(vec![
            s("/w/x"),
            PyValue::None
        ])]))
    );
}

#[test]
fn a_declared_folder_matches_through_its_kept_spelling() {
    let rows = rows();
    let case = &rows["folder_declared_through_spelling"];
    let ran = run(case);
    assert!(same(&ran.o, field(case, "o")));
    assert_eq!(at(&ran.o, 3), s("declared_folder"));
    // The snapshot ignored: the stored folder /w/real alone is not here.
    let blind = run_by(case, &mut |m, r, at, strict, _| {
        m.resolve_ladder(r, at, strict, &|_: &[u32]| None)
    });
    assert!(!same(&blind.o, field(case, "o")));
    assert_eq!(at(&blind.o, 3), s("ask:one_witness"));
    let elsewhere = &rows["folder_declared_spelling_elsewhere"];
    assert!(same(&run(elsewhere).o, field(elsewhere, "o")));
    assert_eq!(at(field(elsewhere, "o"), 3), s("ask:one_witness"));
}

#[test]
fn the_caller_sorts_each_project_s_witness_codes() {
    let rows = rows();
    let case = &rows["caller_direct_witnesses_unsorted"];
    let o = run(case).o;
    assert!(same(&o, field(case, "o")));
    let codes = |p: &str, c: &[&str]| {
        PyValue::List(vec![s(p), PyValue::List(c.iter().map(|x| s(x)).collect())])
    };
    assert_eq!(
        at(&o, 6),
        PyValue::List(vec![
            codes("P1", &["C", "Hb", "R"]),
            codes("P2", &["F", "T"])
        ])
    );
}

#[test]
fn a_global_caller_s_tenant_is_not_read() {
    let rows = rows();
    let case = &rows["caller_direct_global"];
    let o = run(case).o;
    assert!(same(&o, field(case, "o")));
    assert_eq!(at(&o, 1), s("global"));
    assert_eq!(at(&o, 8), PyValue::None);
}

#[test]
fn an_empty_proposal_takes_the_open_question_s_id() {
    let rows = rows();
    let case = &rows["caller_direct_empty_proposal"];
    let o = run(case).o;
    assert!(same(&o, field(case, "o")));
    assert_eq!(at(&o, 4), s("Q1"));
    assert_eq!(at(&o, 0), s("ask"));
}
