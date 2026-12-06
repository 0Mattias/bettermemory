//! What a plausible wrong `memory_admin(action="conflicts")` gets wrong:
//! a verdict's link work outside the queue's batch or after a lost race,
//! one direction cleared, a sort that is not CPython's stable reverse
//! sort, a window that shrinks the total, a hint where the reference has
//! none, and `_sides`' word boundary.

mod common;

use bettermemory_core::conflicts::ConflictCandidate;
use bettermemory_core::handler_conflicts::{
    memory_conflicts, pending_hint, sides, Args, Deps, NOTHING_PENDING,
};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::session::SessionState;
use bettermemory_core::unicode::cps;
use common::conflicts_queue::{dt, enc};
use common::handler_conflicts::{answer_value, run_call, Fx, Recorder, Stub};
use serde_json::{json, Value};

const A: &str = "01JF8ZQ0000000000000000001";
const B: &str = "01JF8ZQ0000000000000000002";
const C: &str = "01JF8ZQ0000000000000000003";
const U: &str = "2024-03-01T12:00:00+00:00";
const NOW: &str = "2026-02-03T04:05:06.789012+00:00";

fn row(id: &str, a: &str, b: &str, similarity: f64) -> Value {
    let c = ConflictCandidate {
        id: cps(id),
        a_id: cps(a),
        b_id: cps(b),
        summary_a: cps("sa"),
        summary_b: cps("sb"),
        similarity,
        method: cps("jaccard"),
        detector: cps("polarity"),
        created: cps("c0"),
        status: cps("pending"),
        verdict_ts: None,
        note: None,
        verdict_hash_a: None,
        verdict_hash_b: None,
    };
    enc(&c.to_dict())
}

struct Ran {
    answers: Vec<Value>,
    stub: Stub,
    rows: Vec<Value>,
}

fn run(spec: Value, calls: &[Value]) -> Ran {
    let mut stub = Stub::of(&spec, U);
    let state = SessionState::new(&mut Fx { n: 0 });
    let mut rec = Recorder::default();
    let mut warns = Vec::new();
    let now = dt(NOW);
    let answers = calls
        .iter()
        .map(|c| run_call(&mut stub, &state, &mut rec, &now, &mut warns, c))
        .collect();
    Ran {
        answers,
        stub,
        rows: rec.w,
    }
}

fn links_of(stub: &Stub, id: &str) -> Value {
    let id = cps(id);
    stub.links_value()
        .into_iter()
        .find(|(i, _)| *i == id)
        .expect("a memory")
        .1
}

fn ops(stub: &Stub) -> Vec<String> {
    stub.calls
        .iter()
        .map(|c| c[0].as_str().expect("op").to_owned())
        .collect()
}

fn get<'v>(answer: &'v Value, key: &str) -> &'v Value {
    answer["d"]
        .as_array()
        .expect("a dict")
        .iter()
        .find(|p| p[0] == json!(key))
        .map_or(&Value::Null, |p| &p[1])
}

fn linked_pair() -> Value {
    json!({
        "m": [
            {"i": A, "b": "one", "l": [["contradicts", B, null]]},
            {"i": B, "b": "two", "l": [["contradicts", A, null]]},
        ],
        "rows": [row("cf-1", A, B, 0.8)],
    })
}

/// One verdict whose clock pushes `utcnow` into the stub's write order:
/// the answer and that order.
fn clocked(spec: Value, verdict: &str) -> (Value, Vec<&'static str>) {
    let mut stub = Stub::of(&spec, U);
    let state = SessionState::new(&mut Fx { n: 0 });
    let mut rec = Recorder::default();
    let order = stub.order.clone();
    let mut clock = || {
        order.borrow_mut().push("utcnow");
        dt(NOW)
    };
    let mut warn = |_: &str| {};
    let deps = Deps {
        state: &state,
        fx: &mut Fx { n: 0 },
        log: &mut rec,
        utcnow: &mut clock,
        warn: &mut warn,
    };
    let verdict = cps(verdict);
    let id = cps("cf-1");
    let args = Args {
        scan: false,
        resolve: Some(&id),
        verdict: Some(&verdict),
        note: None,
        max_results: 10,
    };
    let answer = answer_value(memory_conflicts(deps, &mut stub, args));
    let order = stub.order.borrow().clone();
    (answer, order)
}

#[test]
fn the_verdict_time_is_read_after_the_link_writes() {
    // `resolve` reads `utcnow()` after `before_stamp`, so every memory the
    // verdict rewrote has `updated` at or before `verdict_ts`; a scan's
    // `updated > verdict_ts` fallback must not resurrect the pair.
    let (answer, order) = clocked(linked_pair(), "compatible");
    assert_eq!(answer["err"], Value::Null, "{answer}");
    assert_eq!(order, ["update", "update", "utcnow", "put"]);
    let spec = json!({
        "m": [{"i": A, "b": "one"}, {"i": B, "b": "two"}],
        "rows": [row("cf-1", A, B, 0.8)],
    });
    let (answer, order) = clocked(spec, "contradiction");
    assert_eq!(answer["err"], Value::Null, "{answer}");
    assert_eq!(order, ["update", "utcnow", "put"]);
}

#[test]
fn a_target_that_is_no_ulid_is_refused_and_writes_nothing() {
    let spec = json!({
        "m": [{"i": A, "b": "one"}, {"i": "x-not-ulid", "b": "two"}],
        "rows": [row("cf-1", A, "x-not-ulid", 0.8)],
    });
    let ran = run(
        spec,
        &[json!({"resolve": "cf-1", "verdict": "contradiction"})],
    );
    assert_eq!(
        ran.answers[0],
        json!({"err": "ValueError", "text": "target_id must be a valid ULID, got 'x-not-ulid'"})
    );
    assert!(!ops(&ran.stub).contains(&"update".to_owned()));
    assert_eq!(
        ran.stub.calls.last(),
        Some(&json!(["rollback", "ValidationError"]))
    );
    assert!(ran.rows.is_empty(), "no conflict_verdict row");
}

#[test]
fn only_a_contradicts_link_to_the_target_is_already_written() {
    for links in [
        json!([["contradicts", C, null]]),
        json!([["supersedes", B, null], ["extends", B, null]]),
    ] {
        let spec = json!({
            "m": [{"i": A, "b": "one", "l": links}, {"i": B, "b": "two"}],
            "rows": [row("cf-1", A, B, 0.8)],
        });
        let ran = run(
            spec,
            &[json!({"resolve": "cf-1", "verdict": "contradiction"})],
        );
        let resolved = get(&ran.answers[0], "resolved");
        assert_eq!(get(resolved, "link_written"), &json!(true), "{links}");
        let after = links_of(&ran.stub, A);
        let last = after.as_array().and_then(|a| a.last()).cloned();
        assert_eq!(
            last,
            Some(json!([
                "contradicts",
                B,
                "conflicts verdict (polarity detector)"
            ])),
            "{links}"
        );
    }
}

#[test]
fn a_concurrent_update_on_the_second_direction_rolls_the_first_back() {
    let mut spec = linked_pair();
    spec["stale"] = json!([B]);
    let ran = run(spec, &[json!({"resolve": "cf-1", "verdict": "compatible"})]);
    assert_eq!(ran.answers[0]["err"], json!("ValueError"));
    // a's link was cleared inside the batch, then the batch rolled back.
    assert!(ops(&ran.stub).contains(&"update".to_owned()));
    assert_eq!(links_of(&ran.stub, A), json!([["contradicts", B, null]]));
    assert_eq!(links_of(&ran.stub, B), json!([["contradicts", A, null]]));
    assert_eq!(
        ran.stub.calls.last(),
        Some(&json!(["rollback", "ValueError"]))
    );
    assert!(ran.rows.is_empty(), "no conflict_verdict row");
    // The row is still pending.
    assert_eq!(ran.stub.table_value(), json!([row("cf-1", A, B, 0.8)]));
}

#[test]
fn compatible_clears_both_directions() {
    let ran = run(
        linked_pair(),
        &[json!({"resolve": "cf-1", "verdict": "compatible"})],
    );
    assert_eq!(links_of(&ran.stub, A), json!([]));
    assert_eq!(links_of(&ran.stub, B), json!([]));
    let resolved = get(&ran.answers[0], "resolved");
    assert_eq!(
        get(resolved, "links_cleared").as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(
        ran.rows[0][1]["d"][4],
        json!(["memories_rewritten", {"i": "2"}])
    );
}

#[test]
fn the_clear_runs_inside_the_batch_before_the_stamp() {
    let ran = run(
        linked_pair(),
        &[json!({"resolve": "cf-1", "verdict": "compatible"})],
    );
    let ops = ops(&ran.stub);
    let batch = ops.iter().position(|o| o == "batch").expect("a batch");
    let update = ops.iter().position(|o| o == "update").expect("an update");
    let put = ops.iter().position(|o| o == "put").expect("a put");
    assert!(batch < update && update < put, "{ops:?}");
}

#[test]
fn a_lost_race_writes_no_link() {
    let mut spec = json!({
        "m": [{"i": A, "b": "one"}, {"i": B, "b": "two"}],
        "rows": [row("cf-1", A, B, 0.8)],
    });
    spec["race"] = json!([2, "cf-1", "dismissed"]);
    let ran = run(
        spec,
        &[json!({"resolve": "cf-1", "verdict": "contradiction"})],
    );
    let resolved = get(&ran.answers[0], "resolved");
    assert_eq!(get(resolved, "status"), &json!("already_resolved"));
    assert_eq!(get(resolved, "link_written"), &json!(false));
    assert!(!ops(&ran.stub).contains(&"update".to_owned()));
    assert_eq!(links_of(&ran.stub, A), json!([]));
}

#[test]
fn a_lost_race_clears_no_link() {
    let mut spec = linked_pair();
    spec["race"] = json!([2, "cf-1", "confirmed"]);
    let ran = run(spec, &[json!({"resolve": "cf-1", "verdict": "compatible"})]);
    let resolved = get(&ran.answers[0], "resolved");
    assert_eq!(get(resolved, "status"), &json!("already_resolved"));
    assert_eq!(links_of(&ran.stub, A), json!([["contradicts", B, null]]));
}

#[test]
fn contradiction_reads_only_the_forward_link() {
    // b→a does not count as the link already being there.
    let spec = json!({
        "m": [{"i": A, "b": "one"}, {"i": B, "b": "two", "l": [["contradicts", A, null]]}],
        "rows": [row("cf-1", A, B, 0.8)],
    });
    let ran = run(
        spec,
        &[json!({"resolve": "cf-1", "verdict": "contradiction", "note": ""})],
    );
    let resolved = get(&ran.answers[0], "resolved");
    assert_eq!(get(resolved, "link_written"), &json!(true));
    // An empty note is the detector's note on the link, and "" on the row.
    assert_eq!(
        links_of(&ran.stub, A),
        json!([["contradicts", B, "conflicts verdict (polarity detector)"]])
    );
    let PyValue::Dict(stored) = &common::conflicts_queue::dec(&ran.stub.table_value()[0]) else {
        panic!("a row")
    };
    let note = stored.iter().find(|(k, _)| *k == PyValue::str("note"));
    assert_eq!(note.map(|(_, v)| v.clone()), Some(PyValue::str("")));
}

#[test]
fn equal_similarities_keep_their_queue_order() {
    let spec = json!({
        "m": [{"i": A, "b": "one"}, {"i": B, "b": "two"}, {"i": C, "b": "three"}],
        "rows": [
            row("cf-1", A, B, 0.5),
            row("cf-2", A, C, 0.9),
            row("cf-3", B, C, 0.5),
            row("cf-4", B, A, 0.9),
        ],
    });
    let ran = run(spec, &[json!({})]);
    let ids: Vec<Value> = get(&ran.answers[0], "pending")
        .as_array()
        .expect("rows")
        .iter()
        .map(|r| r["d"][0][1].clone())
        .collect();
    assert_eq!(
        ids,
        vec![json!("cf-2"), json!("cf-4"), json!("cf-1"), json!("cf-3")]
    );
}

#[test]
fn the_window_does_not_shrink_the_total_and_dead_ids_load_once() {
    let spec = json!({
        "m": [{"i": A, "b": "one"}, {"i": B, "b": "two"}, {"i": C, "b": "three"}],
        "dead": {"01JF8ZQ0000000000000000009": "tomb"},
        "rows": [
            row("cf-1", A, B, 0.8),
            row("cf-2", A, C, 0.8),
            row("cf-3", "01JF8ZQ0000000000000000009", A, 0.8),
            row("cf-4", "01JF8ZQ0000000000000000009", C, 0.8),
        ],
    });
    let ran = run(spec, &[json!({"max_results": {"i": "1"}})]);
    assert_eq!(
        get(&ran.answers[0], "pending").as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(get(&ran.answers[0], "pending_total"), &json!({"i": "2"}));
    let loads = ran
        .stub
        .calls
        .iter()
        .filter(|c| c[0] == json!("load"))
        .count();
    assert_eq!(loads, 4, "each id loaded once: {:?}", ran.stub.calls);
    assert!(get(&ran.answers[0], "hint")
        .as_str()
        .is_some_and(|h| h.starts_with("2 queued")));
}

#[test]
fn a_verdict_answer_carries_no_listing_hint() {
    let spec = json!({
        "m": [{"i": A, "b": "one"}, {"i": B, "b": "two"}],
        "rows": [row("cf-1", A, B, 0.8)],
    });
    let ran = run(spec, &[json!({"resolve": "cf-1", "verdict": "compatible"})]);
    assert_eq!(get(&ran.answers[0], "pending"), &json!([]));
    assert_eq!(get(&ran.answers[0], "hint"), &Value::Null);
    assert_eq!(pending_hint(0, false, None), Some(cps(NOTHING_PENDING)));
    // A scan never prescribes itself.
    assert_eq!(pending_hint(0, false, Some(0)), None);
}

#[test]
fn the_turn_comes_before_the_argument_checks() {
    let mut stub = Stub::default();
    let state = SessionState::new(&mut Fx { n: 0 });
    let mut rec = Recorder::default();
    let now = dt(NOW);
    let mut warns = Vec::new();
    let r = run_call(
        &mut stub,
        &state,
        &mut rec,
        &now,
        &mut warns,
        &json!({"scan": true, "resolve": "x", "max_results": {"i": "0"}}),
    );
    assert_eq!(
        r["text"],
        json!("pass either scan=True or resolve=<id>, not both")
    );
    assert_eq!(state.lock().turn_counter, 1);
}

fn summary(v: &PyValue, side: usize) -> Vec<u32> {
    let PyValue::Dict(pair) = v else { panic!() };
    let PyValue::Dict(fields) = &pair[side].1 else {
        panic!()
    };
    let PyValue::Str(t) = &fields[1].1 else {
        panic!()
    };
    t.clone()
}

#[test]
fn sides_start_at_a_word_boundary_or_not_at_all() {
    let id = cps(A);
    // 40 shared characters with no space: the start is past zero, rfind
    // finds nothing, so the summary starts at the beginning, unmarked.
    let a = cps(&format!("{}1", "x".repeat(40)));
    let b = cps(&format!("{}2", "x".repeat(40)));
    let r = sides((&id, &a), (&id, &b));
    assert_eq!(summary(&r, 0), a);
    // With a space before the start, the summary opens after it, marked.
    let a = cps(&format!("{} {}1", "x".repeat(10), "y".repeat(30)));
    let b = cps(&format!("{} {}2", "x".repeat(10), "y".repeat(30)));
    let r = sides((&id, &a), (&id, &b));
    let mut want = vec![0x2026];
    want.extend(cps(&format!("{}1", "y".repeat(30))));
    assert_eq!(summary(&r, 0), want);
    // The common prefix is counted in code points, not UTF-8 bytes.
    let a = cps(&format!("{} {}a", "é".repeat(10), "é".repeat(30)));
    let b = cps(&format!("{} {}b", "é".repeat(10), "é".repeat(30)));
    let r = sides((&id, &a), (&id, &b));
    assert_eq!(summary(&r, 1)[0], 0x2026);
    assert_eq!(summary(&r, 1).len(), 32);
}

#[test]
fn a_surrogate_in_a_judged_body_is_the_encoders_value_error() {
    let spec = json!({
        "m": [{"i": A, "b_cps": [108, 0xdc80, 0xdc81]}, {"i": B, "b": "two"}],
        "rows": [row("cf-1", A, B, 0.8)],
    });
    let ran = run(spec, &[json!({"resolve": "cf-1", "verdict": "compatible"})]);
    assert_eq!(
        ran.answers[0]["text"],
        json!("'utf-8' codec can't encode characters in position 1-2: surrogates not allowed")
    );
    assert!(ran.rows.is_empty());
}
