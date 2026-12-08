//! Hostile input for `capture_batch`: megabyte bodies and payloads,
//! 100,000 prompt times and scopes, a payload nested 100,000 deep, and
//! an int of 4,300 digits. No panic in debug or release, and linear
//! growth where the work is linear.

mod timing;

use bettermemory_core::capture_batch::{self as cb, rows};
use bettermemory_core::log::LogRow;
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::unicode::cps;

fn row(payload: String) -> LogRow {
    LogRow {
        seq: 1,
        ts: "2026-11-15T10:00:00.000Z".to_string(),
        session: None,
        kind: "capture".to_string(),
        payload,
        prev_mac: String::new(),
        mac: String::new(),
    }
}

fn body(n: usize) -> PyStr {
    let mut out = Vec::with_capacity(n * 8);
    for _ in 0..n {
        out.extend(cps("Wo\u{df}rd \t\u{3000}"));
    }
    out
}

#[test]
fn a_megabyte_body_hashes_in_linear_time() {
    let small = body(12_500);
    let large = body(125_000);
    assert_eq!(cb::body_hash(&large).unwrap().len(), 64);
    timing::grows_within(
        "body_hash: 100 KB and 1 MB",
        timing::TENFOLD,
        &mut || timing::once(|| cb::body_hash(&small)),
        &mut || timing::once(|| cb::body_hash(&large)),
    );
}

#[test]
fn a_body_of_only_spaces_hashes_the_empty_text() {
    let spaces = vec![0x20u32; 1 << 20];
    assert_eq!(cb::body_hash(&spaces), cb::body_hash(&[]));
}

fn times(n: usize) -> Vec<PyStr> {
    (0..n)
        .map(|i| cps(&format!("2026-10-12T09:{:02}:00Z", i % 60)))
        .collect()
}

#[test]
fn a_hundred_thousand_prompt_times_keep_twenty() {
    let small = times(10_000);
    let large = times(100_000);
    let token = cps("0123456789abcdef");
    let out = cb::in_session_instruction(&token, None, &[], &large, true);
    assert!(out.len() <= cb::INSTRUCTION_MAX_CHARS);
    timing::grows_within(
        "in_session_instruction: 10,000 and 100,000 times",
        timing::TENFOLD,
        &mut || timing::once(|| cb::in_session_instruction(&token, None, &[], &small, false)),
        &mut || timing::once(|| cb::in_session_instruction(&token, None, &[], &large, false)),
    );
}

#[test]
fn a_hundred_thousand_scopes_are_all_named() {
    let scopes: Vec<PyStr> = (0..100_000).map(|i| cps(&format!("s{i}"))).collect();
    let line = cb::scopes_line(&scopes);
    assert!(line.len() > 100_000 * 4);
}

fn wide_payload(n: usize) -> String {
    let mut p = String::from(r#"{"batch":"b","session_id":"s","relations_pending":{"#);
    for i in 0..n {
        if i > 0 {
            p.push(',');
        }
        p.push_str(&format!(r#""m{i}":["a",1,"b"]"#));
    }
    p.push_str("}}");
    p
}

#[test]
fn a_megabyte_payload_reads_in_linear_time() {
    let small = row(wide_payload(6_000));
    let large = row(wide_payload(60_000));
    assert!(large.payload.len() > 1_000_000);
    let c = rows::close_of(&large).unwrap().unwrap();
    assert_eq!(c.relations_pending.len(), 60_000);
    timing::grows_within(
        "close_of: 100 KB and 1 MB",
        timing::TENFOLD,
        &mut || timing::once(|| rows::close_of(&small)),
        &mut || timing::once(|| rows::close_of(&large)),
    );
}

#[test]
fn a_megabyte_text_field_is_kept_whole() {
    let big = "x".repeat(1 << 20);
    let b = rows::batch_of(&row(format!(
        r#"{{"batch":"{big}","token":"t","session_id":"s"}}"#
    )))
    .unwrap()
    .unwrap();
    assert_eq!(b.batch.len(), 1 << 20);
}

/// The readers pass up the `RecursionError` `json::loads` raises past its
/// depth limit, as the README states; they never read it as an empty dict.
#[test]
fn a_payload_nested_deep_raises_recursion() {
    for open in ["[", "{\"a\":"] {
        let p = format!("{}{}", open.repeat(100_000), "1");
        let got = rows::batch_of(&row(p));
        assert!(matches!(got, Err(PyError::RecursionError)), "{got:?}");
    }
    let mut p = String::from(r#"{"batch":"b","memory_id":"m","body_hash":"h","review":"#);
    p.push_str(&"[".repeat(100_000));
    let got = rows::member_of(&row(p));
    assert!(matches!(got, Err(PyError::RecursionError)), "{got:?}");
}

#[test]
fn integers_at_the_digit_limit() {
    let at = "9".repeat(4300);
    let b = rows::batch_of(&row(format!(
        r#"{{"batch":"b","token":"t","session_id":"s","offset":{at}}}"#
    )))
    .unwrap()
    .unwrap();
    assert_eq!(b.offset, PyValue::Int(at));
    let past = "9".repeat(4301);
    let got = rows::batch_of(&row(format!(
        r#"{{"batch":"b","token":"t","session_id":"s","offset":{past}}}"#
    )));
    assert_eq!(got, Ok(None));
}

#[test]
fn a_token_of_a_million_spaces() {
    let mut s = cps("capture:");
    s.extend(std::iter::repeat_n(0x20u32, 1 << 20));
    assert_eq!(cb::token_of(&s), Some(Vec::new()));
    assert!(!cb::is_token(&s));
}
