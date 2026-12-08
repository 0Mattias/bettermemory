//! Cases a plausible wrong `capture_batch` fails: a scopes line left as a
//! trailing space instead of stripped, the first twenty times kept instead
//! of the last, scope names unquoted or a blank one dropped, an empty
//! `since` read as a time, `true` read as the int 1, an int past i64
//! narrowed, the mode, outcome and joined-by defaults, `>` in place of
//! `>=` at the TTL, a naive `now` compared, `lower` in place of
//! `casefold`, Rust's whitespace in place of Python's, a duplicate key's
//! first value kept, and malformed relations kept.

use bettermemory_core::capture_batch::{self as cb, rows};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::handler_write::{self, CaptureBatchId};
use bettermemory_core::log::LogRow;
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::unicode::{self, cps};

const TOKEN: &str = "0123456789abcdef";

fn text(t: &[u32]) -> String {
    unicode::to_string(t).unwrap()
}

fn instr(since: Option<&str>, scopes: &[&str], times: &[String], compacted: bool) -> String {
    let scopes: Vec<PyStr> = scopes.iter().map(|s| cps(s)).collect();
    let times: Vec<PyStr> = times.iter().map(|s| cps(s)).collect();
    let since = since.map(cps);
    text(&cb::in_session_instruction(
        &cps(TOKEN),
        since.as_deref(),
        &scopes,
        &times,
        compacted,
    ))
}

fn row(ts: &str, payload: &str) -> LogRow {
    LogRow {
        seq: 9,
        ts: ts.to_string(),
        session: None,
        kind: "capture".to_string(),
        payload: payload.to_string(),
        prev_mac: String::new(),
        mac: String::new(),
    }
}

const OPEN: &str = r#"{"batch":"b1","token":"t","session_id":"s1"}"#;

fn dt(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).unwrap()
}

#[test]
fn an_empty_scopes_line_leaves_no_trailing_space() {
    let out = instr(None, &[], &[], false);
    assert!(out.contains(&format!("source=\"capture:{TOKEN}\".\n\nDo not update")));
    let blank = instr(None, &["", ""], &[], false);
    assert_eq!(out, blank);
}

#[test]
fn the_last_twenty_times_are_kept_in_order() {
    let times: Vec<String> = (0..25).map(|i| format!("T{i:02}")).collect();
    let out = instr(None, &[], &times, false);
    let listed: Vec<String> = (5..25).map(|i| format!("T{i:02}")).collect();
    assert!(out.contains(&format!("(UTC): {}.", listed.join(", "))));
    assert!(!out.contains("T04"));
}

#[test]
fn empty_times_are_dropped_before_the_last_twenty() {
    let mut times: Vec<String> = (0..20).map(|i| format!("T{i:02}")).collect();
    times.extend(std::iter::repeat_n(String::new(), 10));
    let out = instr(None, &[], &times, false);
    assert!(out.contains("(UTC): T00, T01"));
    let none = instr(
        None,
        &[],
        &[String::new(), String::new(), String::new()],
        false,
    );
    assert!(!none.contains("(UTC)"));
}

#[test]
fn scope_names_are_quoted_and_a_blank_one_kept() {
    let out = instr(None, &["projects:x", "", " "], &[], false);
    assert!(out.contains(r#"This folder's project scope is "projects:x", " ": use it"#));
}

#[test]
fn an_empty_since_reads_as_none() {
    assert_eq!(
        instr(Some(""), &[], &[], false),
        instr(None, &[], &[], false)
    );
    assert!(instr(Some("X"), &[], &[], false).contains("this conversation since X and"));
}

#[test]
fn compacted_adds_its_part_only_when_set() {
    assert!(instr(None, &[], &[], true).contains("Part of this stretch was compacted"));
    assert!(!instr(None, &[], &[], false).contains("compacted"));
}

#[test]
fn a_bool_is_not_an_int() {
    let b = rows::batch_of(&row(
        "",
        r#"{"batch":"b","token":"t","session_id":"s","offset":true,"transcript_bytes":1.0}"#,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(b.offset, PyValue::int(0));
    assert_eq!(b.transcript_bytes, PyValue::int(0));
}

#[test]
fn an_int_past_i64_is_kept_whole() {
    let wide = "123456789012345678901234567890";
    let c = rows::close_of(&row(
        "",
        &format!(r#"{{"batch":"b","session_id":"s","watermark":{wide},"transcript_bytes":-9223372036854775809}}"#),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(c.watermark, PyValue::Int(wide.to_string()));
    assert_eq!(
        c.transcript_bytes,
        PyValue::Int("-9223372036854775809".to_string())
    );
}

#[test]
fn the_defaults_of_mode_outcome_and_joined_by() {
    let b = rows::batch_of(&row("", OPEN)).unwrap().unwrap();
    assert_eq!(b.mode, cps(cb::MODE_CHECKPOINT));
    let b = rows::batch_of(&row(
        "",
        r#"{"batch":"b","token":"t","session_id":"s","mode":""}"#,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(b.mode, cps("checkpoint"));
    let c = rows::close_of(&row("", r#"{"batch":"b","session_id":"s","outcome":7}"#))
        .unwrap()
        .unwrap();
    assert_eq!(c.outcome, cps("settled"));
    let m = rows::member_of(&row(
        "",
        r#"{"batch":"b","memory_id":"m","body_hash":"h","joined_by":""}"#,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(m.joined_by, cps("stop_session"));
}

#[test]
fn the_ttl_bound_is_inclusive() {
    let b = rows::batch_of(&row("2026-11-15T10:00:00.000Z", OPEN))
        .unwrap()
        .unwrap();
    assert_eq!(b.expired(&dt("2026-11-15T10:30:00+00:00")), Ok(true));
    assert_eq!(
        b.expired(&dt("2026-11-15T10:29:59.999999+00:00")),
        Ok(false)
    );
    assert_eq!(b.expired(&dt("2026-11-15T11:30:00+01:00")), Ok(true));
    assert_eq!(
        b.expired(&dt("2026-11-15T10:30:00")),
        Err(PyError::TypeError)
    );
}

#[test]
fn a_bad_stamp_is_the_earliest_time() {
    let b = rows::batch_of(&row("garbage", OPEN)).unwrap().unwrap();
    assert_eq!(b.opened_at.isoformat(), "0001-01-01T00:00:00+00:00");
    let naive = rows::batch_of(&row("2026-11-15T10:00:00", OPEN))
        .unwrap()
        .unwrap();
    assert_eq!(naive.opened_at.offset_us, Some(0));
}

#[test]
fn casefold_not_lower() {
    let a = cb::body_hash(&cps("Stra\u{df}e  X")).unwrap();
    let b = cb::body_hash(&cps("STRASSE x")).unwrap();
    assert_eq!(a, b);
    assert_eq!(
        cb::body_hash(&cps("a\u{1c}b")).unwrap(),
        cb::body_hash(&cps("a b")).unwrap()
    );
    assert_ne!(
        cb::body_hash(&cps("a\u{200b}b")).unwrap(),
        cb::body_hash(&cps("a b")).unwrap()
    );
    assert_eq!(
        cb::body_hash(&[0x61, 0xD800]),
        Err(PyError::UnicodeEncodeError)
    );
}

#[test]
fn token_of_strips_python_whitespace() {
    assert_eq!(
        cb::token_of(&cps("capture:\u{1f}ab\u{1c}")),
        Some(cps("ab"))
    );
    assert_eq!(cb::token_of(&cps("capture:")), Some(Vec::new()));
    assert_eq!(cb::token_of(&cps(" capture:ab")), None);
    assert_eq!(handler_write::SOURCE_PREFIX, cb::SOURCE_PREFIX);
}

#[test]
fn the_token_is_sixteen_lowercase_hex_digits() {
    assert!(cb::is_token(&cps(TOKEN)));
    assert!(!cb::is_token(&cps("0123456789ABCDEF")));
    assert!(!cb::is_token(&cps("0123456789abcdef\n")));
    assert!(!cb::is_token(&cps("0123456789abcde")));
    assert_eq!(
        cb::mint_token([0, 1, 0xab, 0xff, 0, 0, 0, 0x10]),
        "0001abff00000010"
    );
}

#[test]
fn a_duplicate_key_reads_its_last_value() {
    let b = rows::batch_of(&row(
        "",
        r#"{"batch":"a","batch":"b","token":"t","session_id":"s"}"#,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(b.batch(), cps("b"));
}

#[test]
fn malformed_relations_and_reviews_are_dropped() {
    let c = rows::close_of(&row(
        "",
        r#"{"batch":"b","session_id":"s","relations_pending":{"m1":["a",1,"b"],"m2":"x","m3":[]}}"#,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(
        c.relations_pending,
        vec![(cps("m1"), vec![cps("a"), cps("b")]), (cps("m3"), vec![])]
    );
    let m = rows::member_of(&row(
        "",
        r#"{"batch":"b","memory_id":"m","body_hash":"h","review":[1]}"#,
    ))
    .unwrap()
    .unwrap();
    assert_eq!(m.review, None);
}

#[test]
fn a_payload_that_is_not_a_dict_reads_as_empty() {
    for p in ["[]", "\"x\"", "", "{", "null", "NaN"] {
        assert_eq!(
            rows::payload(&row("", p)),
            Ok(PyValue::Dict(Vec::new())),
            "{p}"
        );
        assert_eq!(rows::batch_of(&row("", p)), Ok(None), "{p}");
    }
}
