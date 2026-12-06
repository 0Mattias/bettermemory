//! Hostile input for `recall::compact`: segments far past `i64` on both
//! paths, and 10,000 shown ids settled by one confirmation, to linear
//! growth.

mod common;
mod timing;

use bettermemory_core::pyvalue::PyValue;
use common::recall_compact::{field, recorded, run, SESSION};
use serde_json::{json, Value};

fn rows_text(rows: &[String]) -> Value {
    Value::String(format!("[{}]", rows.join(",")))
}

const HUGE: &str = "123456789012345678901234567890123456789";

fn brief4(segment: &str) -> String {
    format!(
        r#"{{"kind":"session_brief","ts":"2026-01-01T12:04:00.000Z","session_id":"{SESSION}","source":"compact","ids":["b"],"event_id":"E4","marker_absent":true,"segment":{segment}}}"#
    )
}

#[test]
fn segments_past_i64_open_and_take_back() {
    let opened = format!(
        r#"{{"kind":"segment_opened","ts":"2026-01-01T12:02:00.000Z","session_id":"{SESSION}","segment":{HUGE},"marker":"m0"}}"#
    );
    let case = json!({
        "rows": rows_text(&[opened, brief4(HUGE)]),
        "near": ["m1", "2026-01-01T12:04:10+00:00"],
    });
    let (answer, log, _) = run(&case);
    let next = "123456789012345678901234567890123456790";
    assert_eq!(answer["seg"], json!(next));
    let row = &recorded(&log, "segment_opened")[0];
    assert_eq!(field(row, "segment"), Some(&PyValue::Int(next.into())));

    let scope = format!(
        r#"{{"kind":"segment_opened","ts":"2026-01-01T12:03:00.000Z","session_id":"{SESSION}","segment":{HUGE},"marker":"mZ","agent_id":"A1"}}"#
    );
    let case = json!({
        "rows": rows_text(&[scope, brief4("0")]),
        "on": true,
        "sub": ["A1", "Explore", "mA", "2026-01-01T12:04:05+00:00"],
    });
    let (answer, log, _) = run(&case);
    assert_eq!(answer, Value::Null);
    let row = &recorded(&log, "segment_opened")[0];
    assert_eq!(field(row, "segment"), Some(&PyValue::Int(next.into())));
}

fn shown_case(n: usize) -> Value {
    let ids: Vec<String> = (0..n).map(|i| format!("\"id{i:06}\"")).collect();
    let recall = format!(
        r#"{{"kind":"prompt_recall","ts":"2026-01-01T12:01:00.000Z","session_id":"{SESSION}","shown_ids":[{}],"event_id":"E1","segment":0}}"#,
        ids.join(",")
    );
    json!({
        "rows": rows_text(&[recall, brief4("0")]),
        "near": ["m1", "2026-01-01T12:04:10+00:00"],
    })
}

#[test]
fn ten_thousand_shown_ids_settle_once_each() {
    let (answer, log, _) = run(&shown_case(10_000));
    assert_eq!(answer["seg"], json!("1"));
    assert_eq!(recorded(&log, "use").len(), 10_000);
    assert_eq!(recorded(&log, "segment_opened").len(), 1);
}

#[test]
fn the_settlement_grows_linearly() {
    let small = shown_case(1_000);
    let large = shown_case(10_000);
    timing::grows_within(
        "confirm_compaction over shown ids",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}
