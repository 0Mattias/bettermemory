//! Cases a plausible wrong `confirm_compaction` or `_attribute_compaction`
//! fails: a settlement run for a subagent's own compaction, the subagent
//! scope's marker compared to the session's, `brief_event_id` written
//! without withdrawn ids, the caller captured though an origin was given,
//! the subagent scope built with the caller's bounds, the wait's bound,
//! the settlement's rows written after the row that opens the segment,
//! a marker acted on after the signal was resolved meanwhile, and the
//! wait measured on wall clocks when a live signal was held at a naive one.

mod common;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::recall_state::RecallState;
use bettermemory_core::unicode::cps;
use common::recall_compact::{calls, field, key, recorded, run, run_on, Store, World, SESSION};
use common::recall_state::dt;
use serde_json::{json, Value};

fn row(kind: &str, minute: u32, extra: Value) -> Value {
    let mut r = json!({
        "kind": kind,
        "ts": format!("2026-01-01T12:{minute:02}:00.000Z"),
        "session_id": SESSION,
    });
    r.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    r
}

fn rows(items: &[Value]) -> Value {
    Value::String(serde_json::to_string(items).unwrap())
}

fn recall1() -> Value {
    row(
        "prompt_recall",
        1,
        json!({"shown_ids": ["a"], "event_id": "E1", "segment": 0}),
    )
}

fn brief4() -> Value {
    row(
        "session_brief",
        4,
        json!({"source": "compact", "ids": ["b", "c"], "event_id": "E4",
               "marker_absent": true, "segment": 0}),
    )
}

fn agent_row(marker: &str) -> Value {
    row(
        "segment_opened",
        3,
        json!({"segment": 3, "marker": marker, "agent_id": "A1", "agent_from": "payload"}),
    )
}

const NEAR: [&str; 2] = ["m1", "2026-01-01T12:04:10+00:00"];

fn take(sub_marker: &str) -> Value {
    json!(["A1", "Explore", sub_marker, "2026-01-01T12:04:05+00:00"])
}

fn the_take_back(case: Value) -> Vec<(PyValue, PyValue)> {
    let (answer, log, _) = run(&case);
    assert_eq!(answer, Value::Null);
    let mut rows = recorded(&log, "segment_opened");
    assert_eq!(rows.len(), 1, "one take-back row");
    rows.remove(0)
}

#[test]
fn a_subagents_own_compaction_settles_nothing() {
    let shown = row(
        "prompt_recall",
        1,
        json!({"shown_ids": ["y"], "event_id": "EY", "agent_id": "A1"}),
    );
    let signal = row(
        "session_brief",
        4,
        json!({"source": "compact", "ids": ["x"], "event_id": "EA",
               "marker_absent": true, "agent_id": "A1"}),
    );
    let case = json!({
        "rows": rows(&[shown, signal]),
        "state": {"agent": "A1"},
        "agent": ["A1", "Explore"],
        "near": NEAR,
    });
    let state = RecallState::new(1000, 86_400, Some(common::settle::cps("A1")));
    let (answer, log, _) = run_on(&case, &state);
    assert!(answer.is_object(), "a segment opened");
    assert!(recorded(&log, "use").is_empty(), "no unused rows");
    let names = calls(&log);
    for read in ["es", "eok", "joined"] {
        assert!(!names.contains(&read.to_string()), "{read} read: {names:?}");
    }
    // The segment it left is still waiting: nothing took it.
    let closed = state.take_closed(&key()).expect("the closed segment kept");
    assert!(closed.shown_by.contains_key(&common::settle::cps("y")));
    let opened = &recorded(&log, "segment_opened")[0];
    assert_eq!(field(opened, "agent_id"), Some(&PyValue::str("A1")));
    assert_eq!(field(opened, "agent_type"), Some(&PyValue::str("Explore")));
}

#[test]
fn the_session_settles_before_its_row() {
    let case = json!({"rows": rows(&[recall1(), brief4()]), "near": NEAR});
    let (_, log, _) = run(&case);
    let names = calls(&log);
    let use_at = names.iter().position(|n| n == "rec").unwrap();
    assert_eq!(recorded(&log, "use").len(), 1);
    let opened_at = names.iter().rposition(|n| n == "rec").unwrap();
    assert!(use_at < opened_at);
    let opened = &recorded(&log, "segment_opened")[0];
    assert_eq!(field(opened, "agent_id"), None);
    assert_eq!(field(opened, "segment"), Some(&PyValue::int(1)));
}

#[test]
fn the_scope_marker_is_compared_to_the_found_marker() {
    let base = [agent_row("mA"), recall1(), brief4()];
    let same = the_take_back(json!({"rows": rows(&base), "on": true, "sub": take("mA")}));
    assert_eq!(field(&same, "segment"), Some(&PyValue::int(3)));
    let other = the_take_back(json!({"rows": rows(&base), "on": true, "sub": take("mB")}));
    assert_eq!(field(&other, "segment"), Some(&PyValue::int(4)));
    // The session's own marker (m0) is the found one, the scope's is not.
    let opened_m0 = row(
        "segment_opened",
        2,
        json!({"segment": 1, "marker": "m0", "source": "compact"}),
    );
    let mut signal = brief4();
    signal["segment"] = json!(1);
    let mixed = [opened_m0, agent_row("mZ"), signal];
    let got = the_take_back(json!({"rows": rows(&mixed), "on": true, "sub": take("m0")}));
    assert_eq!(field(&got, "segment"), Some(&PyValue::int(4)));
    assert_eq!(field(&got, "marker"), Some(&PyValue::str("m0")));
}

#[test]
fn brief_event_id_only_beside_withdrawn_ids() {
    let earlier = row(
        "session_brief",
        2,
        json!({"ids": ["b", "c"], "event_id": "E2", "segment": 0}),
    );
    let none = the_take_back(json!({
        "rows": rows(&[recall1(), earlier, brief4()]), "on": true, "sub": take("mA"),
    }));
    assert_eq!(field(&none, "withdrawn"), Some(&PyValue::List(Vec::new())));
    assert_eq!(field(&none, "brief_event_id"), None);
    let some = the_take_back(json!({
        "rows": rows(&[recall1(), brief4()]), "on": true, "sub": take("mA"),
    }));
    assert_eq!(
        field(&some, "withdrawn"),
        Some(&PyValue::List(vec![PyValue::str("b"), PyValue::str("c")]))
    );
    assert_eq!(field(&some, "brief_event_id"), Some(&PyValue::str("E4")));
    assert_eq!(some.last().unwrap().0, PyValue::str("brief_event_id"));
}

#[test]
fn a_given_origin_is_never_captured() {
    for case in [
        json!({"rows": rows(&[recall1(), brief4()]), "near": NEAR, "origin": "/o"}),
        json!({"rows": rows(&[recall1(), brief4()]), "on": true, "sub": take("mA"), "origin": "/o"}),
    ] {
        let (_, log, _) = run(&case);
        assert!(!calls(&log).contains(&"cap".to_string()));
        let PyValue::List(items) = &log else { panic!() };
        let roots: Vec<&PyValue> = items
            .iter()
            .filter_map(|c| match c {
                PyValue::List(i) if i[0] == PyValue::str("recorder") => Some(&i[3]),
                _ => None,
            })
            .collect();
        assert!(!roots.is_empty());
        assert!(roots.iter().all(|r| **r == PyValue::str("/o")));
    }
}

#[test]
fn the_subagent_scope_takes_the_class_bounds() {
    // Year 1: the caller's sweep of 3,600 s stays in range, the scope's
    // default of a day does not, so the scope's read raises.
    let y1 = |minute: u32, mut r: Value| {
        r["ts"] = json!(format!("0001-01-01T11:{minute:02}:00.000Z"));
        r
    };
    let case = json!({
        "rows": rows(&[y1(1, recall1()), y1(4, brief4())]),
        "state": {"idle": 3600},
        "now": "0001-01-01T11:06:00+00:00",
        "on": true,
        "sub": take("mA"),
    });
    let (answer, log, _) = run(&case);
    assert_eq!(answer, json!({"err": "OverflowError"}));
    assert!(recorded(&log, "segment_opened").is_empty());
}

#[test]
fn the_wait_is_sixty_seconds_inclusive() {
    for (now, reads) in [
        ("2026-01-01T12:04:59.999999+00:00", false),
        ("2026-01-01T12:05:00+00:00", true),
    ] {
        let case = json!({"rows": rows(&[recall1(), brief4()]), "now": now, "on": false});
        let (_, log, _) = run(&case);
        assert_eq!(calls(&log).contains(&"on".to_string()), reads, "{now}");
    }
}

#[test]
fn a_signal_resolved_meanwhile_answers_none_and_writes_nothing() {
    // Another hook forgets the session while the marker is read: the
    // marker is answered, but resolve_compaction finds no signal. The
    // question for a later signal reads the session's rows once more.
    let case = json!({
        "rows": rows(&[recall1(), brief4()]),
        "near": NEAR,
        "during": "forget_near",
    });
    let (answer, log, end) = run(&case);
    assert_eq!(answer, Value::Null);
    assert_eq!(calls(&log), ["sev", "near", "sev"]);
    assert!(recorded(&log, "segment_opened").is_empty());
    // Rebuilt from the log, the session holds its signal still: the next
    // hook asks again.
    assert_eq!(end[0][1]["sig"]["at"], "2026-01-01T12:04:00+00:00");
}

#[test]
fn a_signal_held_at_a_naive_clock_waits_on_wall_clocks() {
    // open_segment holds a compact signal at the caller's own clock, so a
    // naive caller holds a naive stamp and the wait compares wall clocks.
    for (now, reads) in [
        ("2026-01-01T12:00:59.999999", false),
        ("2026-01-01T12:01:00", true),
    ] {
        let case = json!({"rows": rows(&[]), "now": now, "on": false});
        let state = RecallState::new(1000, 86_400, None);
        {
            let world = World::new(&case, &state);
            let (_, opened) = state
                .open_segment(
                    &mut Store(&world),
                    &key(),
                    &cps("compact"),
                    dt("2026-01-01T12:00:00"),
                    None,
                )
                .expect("a segment");
            assert!(!opened);
        }
        let (answer, log, _) = run_on(&case, &state);
        assert_eq!(answer, Value::Null, "{now}");
        assert_eq!(calls(&log).contains(&"on".to_string()), reads, "{now}");
    }
}
