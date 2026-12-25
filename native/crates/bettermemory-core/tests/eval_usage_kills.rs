//! Cases a plausible wrong `eval::usage` fails: an unmapped tally that
//! takes in a side-effect kind, a settlement counted as a tool call, the
//! scanned count taken after the window, the window's count taken after
//! the kind check or for events outside it, a share from a float of each
//! count, rows sorted by count alone, unmapped kinds sorted, the window's
//! report computed again when there is no window, an admin row's session
//! counted, `session` read only when `session_id` is absent, a list kind
//! answered False, the `cli_` prefix read without case, an event that is
//! not a dict answered False, and `window_seconds` truncated from the
//! microseconds instead of rounded as `total_seconds`.

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{
    admin_recorded_event_kinds, compute_report, compute_tool_usage, is_admin_recorded_event,
    usage_rows, ReportOptions,
};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::{self, cps};

fn now() -> DateTime {
    DateTime::from_isoformat(&cps("2026-10-20T00:00:00+00:00")).expect("now")
}

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn ev(fields: &[(&str, PyValue)]) -> PyValue {
    PyValue::Dict(fields.iter().map(|(k, v)| (s(k), v.clone())).collect())
}

fn kind(k: &str) -> PyValue {
    ev(&[("kind", s(k))])
}

fn options(since: Option<i128>) -> ReportOptions {
    ReportOptions {
        since,
        tombstoned_ids: None,
        version: cps("9"),
        cold_endorsement_ratio_threshold: 0.0,
    }
}

fn sessions(events: &[PyValue]) -> i64 {
    compute_report(Vec::new(), events, &now(), &options(None))
        .expect("a report")
        .distinct_session_count
}

const DAY: i128 = 86_400_000_000;

#[test]
fn a_side_effect_kind_is_not_unmapped() {
    let r = compute_tool_usage(&[kind("capture_grade"), kind("search_miss")], None, &now())
        .expect("usage");
    assert!(r.unmapped_event_kinds.is_empty());
    assert_eq!(r.total_tool_calls, 0);
    assert_eq!(r.events_in_window, 2);
}

#[test]
fn a_settlement_is_no_tool_call() {
    let events = [
        ev(&[("kind", s("use")), ("surface", s("brief"))]),
        ev(&[("kind", s("use")), ("surface", s("recall"))]),
        ev(&[("kind", s("use")), ("surface", s("other"))]),
    ];
    let r = compute_tool_usage(&events, None, &now()).expect("usage");
    assert_eq!(r.total_tool_calls, 1);
    assert_eq!(r.events_in_window, 3);
}

#[test]
fn the_scanned_count_comes_before_the_window() {
    let events = [
        ev(&[("kind", s("search")), ("ts", s("2026-10-01T00:00:00Z"))]),
        ev(&[("kind", s("search")), ("ts", s("bad"))]),
        ev(&[("kind", s("search"))]),
        s("not a dict"),
    ];
    let r = compute_tool_usage(&events, Some(DAY), &now()).expect("usage");
    assert_eq!(r.total_events_scanned, 3);
    assert_eq!(r.events_in_window, 0);
    assert_eq!(r.total_tool_calls, 0);
}

#[test]
fn the_window_count_comes_before_the_kind_check() {
    let events = [
        ev(&[("kind", PyValue::None), ("ts", s("2026-10-19T12:00:00Z"))]),
        ev(&[("kind", PyValue::int(3)), ("ts", s("2026-10-19T12:00:00Z"))]),
        ev(&[("ts", s("2026-10-19T12:00:00Z"))]),
        ev(&[("kind", PyValue::None), ("ts", s("2026-10-01T00:00:00Z"))]),
    ];
    let r = compute_tool_usage(&events, Some(DAY), &now()).expect("usage");
    assert_eq!(r.total_events_scanned, 4);
    assert_eq!(r.events_in_window, 3);
}

#[test]
fn a_share_divides_the_ints() {
    let big = 1i64 << 53;
    let rows = usage_rows(&[("memory_search", big + 1)], big + 3);
    // `(2**53 + 1) / (2**53 + 3)` in Python; a float of each count gives
    // 0.9999999999999996.
    assert_eq!(rows[0].share, Some(0.999_999_999_999_999_8));
}

#[test]
fn ties_sort_by_tool_name() {
    let events = [kind("write"), kind("show"), kind("search")];
    let r = compute_tool_usage(&events, None, &now()).expect("usage");
    let order: Vec<String> = r
        .rows
        .iter()
        .map(|row| unicode::to_string(&row.tool).expect("ASCII"))
        .collect();
    assert_eq!(
        order,
        [
            "memory_search",
            "memory_show",
            "memory_write",
            "episode",
            "memory_admin",
            "memory_record_use",
            "memory_remove",
            "memory_update",
            "memory_verify",
        ]
    );
    assert_eq!(r.rows[0].share, Some(1.0 / 3.0));
    assert_eq!(r.rows[3].share, Some(0.0));
}

#[test]
fn unmapped_kinds_keep_the_order_first_met() {
    let events = [kind("zeta"), kind("alpha"), kind("zeta"), kind("Search")];
    let r = compute_tool_usage(&events, None, &now()).expect("usage");
    let got: Vec<(String, i64)> = r
        .unmapped_event_kinds
        .iter()
        .map(|(k, n)| (unicode::to_string(k).expect("ASCII"), *n))
        .collect();
    assert_eq!(
        got,
        [
            ("zeta".into(), 2),
            ("alpha".into(), 1),
            ("Search".into(), 1)
        ]
    );
}

#[test]
fn the_window_report_is_the_alltime_one_without_a_window() {
    let events = [kind("search")];
    let doc = compute_report(Vec::new(), &events, &now(), &options(None)).expect("a report");
    assert!(doc.window_eval.is_none());
    assert_eq!(doc.window(), &doc.alltime_eval);
    assert_eq!(doc.window_seconds, None);
    let doc = compute_report(Vec::new(), &events, &now(), &options(Some(0))).expect("a report");
    assert!(doc.window_eval.is_some());
    assert_eq!(doc.window_seconds, Some(0));
}

#[test]
fn admin_rows_publish_no_session() {
    let events = [
        ev(&[("kind", s("capture_grade")), ("session_id", s("s9"))]),
        ev(&[
            ("kind", s("restore")),
            ("session_id", s("s8")),
            ("attribution", s("cli_tombstones_restore")),
        ]),
        ev(&[
            ("kind", s("restore")),
            ("session_id", s("s7")),
            ("attribution", s("model")),
        ]),
    ];
    assert_eq!(sessions(&events), 1);
}

#[test]
fn a_falsy_session_id_falls_to_session() {
    assert_eq!(
        sessions(&[ev(&[("session_id", s("")), ("session", s("c2"))])]),
        1
    );
    assert_eq!(
        sessions(&[ev(&[("session_id", PyValue::int(0)), ("session", s("c3"))])]),
        1
    );
    // A truthy `session_id` that is not a `str` hides `session`.
    assert_eq!(
        sessions(&[ev(&[("session_id", PyValue::int(5)), ("session", s("c4"))])]),
        0
    );
    assert_eq!(
        sessions(&[
            ev(&[("session_id", s("s1"))]),
            ev(&[("session", s("s1"))]),
            ev(&[("session_id", s("s2"))]),
        ]),
        2
    );
}

#[test]
fn a_list_kind_is_unhashable() {
    let e = is_admin_recorded_event(&ev(&[
        ("kind", PyValue::List(Vec::new())),
        ("attribution", s("cli_x")),
    ]))
    .expect_err("TypeError");
    assert_eq!(e.name(), "TypeError");
    let e = is_admin_recorded_event(&ev(&[("kind", PyValue::Dict(Vec::new()))]))
        .expect_err("TypeError");
    assert_eq!(e.name(), "TypeError");
    assert_eq!(
        is_admin_recorded_event(&ev(&[("kind", PyValue::int(1))])),
        Ok(false)
    );
}

#[test]
fn the_prefix_is_cli_underscore_with_case() {
    let with =
        |a: PyValue| is_admin_recorded_event(&ev(&[("kind", s("restore")), ("attribution", a)]));
    assert_eq!(with(s("cli_")), Ok(true));
    assert_eq!(with(s("cli_rename_scope")), Ok(true));
    assert_eq!(with(s("CLI_rename_scope")), Ok(false));
    assert_eq!(with(s("cli")), Ok(false));
    assert_eq!(with(s(" cli_x")), Ok(false));
    assert_eq!(with(PyValue::List(vec![s("cli_")])), Ok(false));
}

#[test]
fn the_admin_kinds_are_the_difference_of_the_rosters() {
    let kinds: Vec<&str> = admin_recorded_event_kinds().collect();
    assert_eq!(
        kinds,
        [
            "capture_grade",
            "outside_confirmed",
            "recall_grade",
            "review_grade",
            "silent_miss_cutoff"
        ]
    );
    for k in [
        "search_miss",
        "turn_audited",
        "outside_input",
        "restore",
        "use",
    ] {
        assert_eq!(is_admin_recorded_event(&kind(k)), Ok(false), "{k}");
    }
}

#[test]
fn an_event_that_is_not_a_dict_has_no_get() {
    for event in [
        PyValue::List(vec![PyValue::int(1)]),
        s("cli_"),
        s("capture_grade"),
        PyValue::None,
        PyValue::List(vec![kind("capture_grade")]),
    ] {
        let e = is_admin_recorded_event(&event).expect_err("AttributeError");
        assert_eq!(e.name(), "AttributeError", "{event:?}");
    }
}

#[test]
fn window_seconds_rounds_as_total_seconds_past_two_to_the_34() {
    let since = 17_200_000_000_999_999_i128;
    let usage = compute_tool_usage(&[], Some(since), &now()).expect("usage");
    assert_eq!(usage.window_seconds, Some(17_200_000_001));
    let doc = compute_report(Vec::new(), &[], &now(), &options(Some(since))).expect("report");
    assert_eq!(doc.window_seconds, Some(17_200_000_001));
}
