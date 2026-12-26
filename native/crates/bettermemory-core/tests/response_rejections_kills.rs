//! Cases a plausible wrong `response_rejections` fails: `most_recent_ts`
//! spelled with `Z` (not `+00:00`, not converted to UTC), only a use not
//! marked `auto` clearing the buckets, the window's edge, the order of the
//! timeline, a truthy `auto` that is not a bool, the reads
//! `recent_rejections` makes, and the decline of a naive `now` where the
//! reference reads it in the host's zone.

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::response_rejections::{
    attach_recent_negative_outcomes, recent_rejections, settled_at, NaiveNowNotPorted,
    RejectionFault, Settled,
};
use bettermemory_core::response_trust::{get, Row};
use common::response_objections::{cps, event_row, text};
use common::response_rejections::{now_of, rows, store_of, unsettled, NOW};
use serde_json::{json, Value};

fn ids(list: &[&str]) -> Vec<PyStr> {
    list.iter().map(|s| cps(s)).collect()
}

fn now() -> DateTime {
    now_of(&json!(NOW))
}

/// The entries `attach_recent_negative_outcomes` sets on one hit `A`.
fn entries_at(events: Value, now: &DateTime, window: i64) -> Option<Vec<PyValue>> {
    let events: Vec<Row> = events
        .as_array()
        .expect("events")
        .iter()
        .map(event_row)
        .collect();
    let hits = ids(&["A"]);
    let mut out = rows(&hits, 1);
    attach_recent_negative_outcomes(&mut out, &hits, &events, now, window, &Settled::new())
        .expect("an aware now");
    match get(&out[0], "recent_negative_outcomes") {
        Some(PyValue::List(e)) => Some(e.clone()),
        None => None,
        other => panic!("not a list: {other:?}"),
    }
}

fn field(entry: &PyValue, key: &str) -> PyValue {
    let PyValue::Dict(pairs) = entry else {
        panic!("not a dict")
    };
    get(pairs, key).cloned().expect(key)
}

fn str_of(v: &PyValue) -> String {
    match v {
        PyValue::Str(s) => text(s),
        other => panic!("not a str: {other:?}"),
    }
}

fn use_event(outcome: &str, ts: &str) -> Value {
    json!({"kind": "use", "ids": ["A"], "outcome": outcome, "ts": ts})
}

#[test]
fn most_recent_ts_is_spelled_with_z() {
    let got = entries_at(
        json!([use_event("ignored", "2026-06-29T10:00:00.123+00:00")]),
        &now(),
        30,
    )
    .expect("an entry");
    assert_eq!(
        str_of(&field(&got[0], "most_recent_ts")),
        "2026-06-29T10:00:00.123000Z"
    );
}

#[test]
fn most_recent_ts_keeps_its_own_offset() {
    // `isoformat_utc` replaces `+00:00`; it converts nothing.
    let got = entries_at(
        json!([use_event("ignored", "2026-06-28T10:00:00+02:00")]),
        &now(),
        30,
    )
    .expect("an entry");
    assert_eq!(
        str_of(&field(&got[0], "most_recent_ts")),
        "2026-06-28T10:00:00+02:00"
    );
}

#[test]
fn an_offset_with_seconds_spells_z_colon() {
    let got = entries_at(
        json!([use_event("ignored", "2026-06-20T12:00:00+00:00:30")]),
        &now(),
        30,
    )
    .expect("an entry");
    assert_eq!(
        str_of(&field(&got[0], "most_recent_ts")),
        "2026-06-20T12:00:00Z:30"
    );
}

#[test]
fn only_a_non_auto_applied_use_clears() {
    let before = "2026-06-28T10:00:00Z";
    let after = "2026-06-29T10:00:00Z";
    // An auto applied use leaves the contradiction standing.
    let mut auto = use_event("applied", after);
    auto["auto"] = json!(true);
    let got = entries_at(json!([use_event("contradicted", before), auto]), &now(), 30);
    let got = got.expect("the auto apply does not clear");
    assert_eq!(str_of(&field(&got[0], "outcome")), "contradicted");
    // A genuine one clears both buckets.
    let got = entries_at(
        json!([
            use_event("contradicted", before),
            use_event("ignored", before),
            use_event("applied", after)
        ]),
        &now(),
        30,
    );
    assert_eq!(got, None);
    // `auto: 0` is falsy: it clears.
    let mut zero = use_event("applied", after);
    zero["auto"] = json!(0);
    assert_eq!(
        entries_at(json!([use_event("ignored", before), zero]), &now(), 30),
        None
    );
    // A clear touches only what came before it in time, not in the list.
    let got = entries_at(
        json!([use_event("applied", before), use_event("ignored", after)]),
        &now(),
        30,
    )
    .expect("the later rejection stands");
    assert_eq!(field(&got[0], "count_in_window"), PyValue::int(1));
}

#[test]
fn the_window_edge_is_kept_and_a_microsecond_past_it_dropped() {
    let kept = entries_at(
        json!([use_event("ignored", "2026-05-31T12:00:00Z")]),
        &now(),
        30,
    );
    assert!(kept.is_some());
    let dropped = entries_at(
        json!([use_event("ignored", "2026-05-31T11:59:59.999999Z")]),
        &now(),
        30,
    );
    assert_eq!(dropped, None);
}

#[test]
fn the_most_recent_is_by_instant_not_by_place() {
    let mut late = use_event("ignored", "2026-06-29T00:00:00-05:00");
    late["note"] = json!("late");
    let mut early = use_event("ignored", "2026-06-29T03:00:00+02:00");
    early["note"] = json!("early");
    let got = entries_at(json!([late, early]), &now(), 30).expect("an entry");
    assert_eq!(str_of(&field(&got[0], "note")), "late");
    assert_eq!(field(&got[0], "count_in_window"), PyValue::int(2));
}

#[test]
fn entries_keep_the_reference_key_order() {
    let got = entries_at(
        json!([use_event("contradicted", NOW), use_event("ignored", NOW)]),
        &now(),
        30,
    )
    .expect("entries");
    assert_eq!(str_of(&field(&got[0], "outcome")), "ignored");
    assert_eq!(str_of(&field(&got[1], "outcome")), "contradicted");
    let PyValue::Dict(pairs) = &got[0] else {
        panic!("a dict")
    };
    let keys: Vec<String> = pairs.iter().map(|(k, _)| str_of(k)).collect();
    assert_eq!(
        keys,
        [
            "outcome",
            "most_recent_ts",
            "count_in_window",
            "session_id",
            "note",
            "claim_excerpt"
        ]
    );
}

#[test]
fn a_truthy_auto_that_is_not_a_bool_does_not_clear() {
    // `bool(event.get("auto"))`: 1, "yes" and a list are auto; 0, "" and
    // None are not. Each applied use comes after the contradiction.
    let before = "2026-06-20T10:00:00Z";
    let after = "2026-06-20T11:00:00Z";
    for (auto, clears) in [
        (json!(1), false),
        (json!("yes"), false),
        (json!([0]), false),
        (json!(0), true),
        (json!(""), true),
        (json!(null), true),
        (json!([]), true),
    ] {
        let mut applied = use_event("applied", after);
        applied["auto"] = auto.clone();
        let got = entries_at(
            json!([use_event("contradicted", before), applied]),
            &now(),
            30,
        );
        if clears {
            assert_eq!(got, None, "auto {auto} clears");
        } else {
            let got = got.unwrap_or_else(|| panic!("auto {auto} does not clear"));
            assert_eq!(str_of(&field(&got[0], "outcome")), "contradicted");
            assert_eq!(field(&got[0], "count_in_window"), PyValue::int(1));
        }
    }
}

#[test]
fn a_naive_now_is_declined_where_the_reference_reads_the_host_zone() {
    // The reference's `now.timestamp()` reads a naive now in the host's
    // zone: under TZ=UTC it keeps one of these, under Asia/Tokyo both,
    // under America/New_York neither. This build declines and leaves the
    // rows as they were.
    let events: Vec<Row> = [
        use_event("ignored", "2026-05-31T08:00:00Z"),
        use_event("ignored", "2026-05-31T12:00:00Z"),
    ]
    .iter()
    .map(event_row)
    .collect();
    let naive = now_of(&json!("2026-06-30T12:00:00"));
    let hits = ids(&["A"]);
    let mut out = rows(&hits, 1);
    assert_eq!(
        attach_recent_negative_outcomes(&mut out, &hits, &events, &naive, 30, &Settled::new()),
        Err(NaiveNowNotPorted)
    );
    assert_eq!(out, rows(&hits, 1));
    // Before the window is reached the reference answers on every host,
    // and so does this build.
    assert_eq!(
        attach_recent_negative_outcomes(&mut out, &hits, &[], &naive, 30, &Settled::new()),
        Ok(())
    );

    // recent_rejections: both reads are made with the naive since, then
    // the decline.
    let (log, mut store) = store_of(json!({
        "neg": ["ok", [{"kind": "use", "ids": ["A"], "outcome": "ignored"}]],
        "uses": ["ok", [use_event("ignored", "2026-06-29T10:00:00Z")]]
    }));
    assert_eq!(
        recent_rejections(&mut store, &unsettled(&hits), &naive),
        Err(RejectionFault::NotPorted(NaiveNowNotPorted))
    );
    assert_eq!(
        *log.borrow(),
        vec![
            json!(["neg", "2026-05-31T12:00:00"]),
            json!([
                "uses",
                ["use", "update", "write"],
                "2026-05-31T12:00:00",
                ["A"]
            ])
        ]
    );
    // Nothing rejected, or no use event read: the reference's answer is
    // the empty map on every host.
    let (_, mut store) = store_of(json!({"neg": ["ok", []]}));
    assert_eq!(
        recent_rejections(&mut store, &unsettled(&hits), &naive),
        Ok(Vec::new())
    );
    let (_, mut store) = store_of(json!({
        "neg": ["ok", [{"kind": "use", "ids": ["A"], "outcome": "ignored"}]],
        "uses": ["ok", []]
    }));
    assert_eq!(
        recent_rejections(&mut store, &unsettled(&hits), &naive),
        Ok(Vec::new())
    );
}

#[test]
fn recent_rejections_reads_uses_only_for_a_named_wanted_id() {
    let (log, mut store) = store_of(json!({
        "neg": ["ok", [{"kind": "use", "ids": ["B", "Z"], "outcome": "ignored"}]],
        "uses": ["err", "os"]
    }));
    let got = recent_rejections(&mut store, &unsettled(&ids(&["A"])), &now());
    assert_eq!(got, Ok(Vec::new()));
    assert_eq!(log.borrow().len(), 1, "no use read: {:?}", log.borrow());

    let (log, mut store) = store_of(json!({
        "neg": ["ok", [
            {"kind": "use", "ids": ["c", "B"], "outcome": "ignored"},
            {"kind": "use", "memory_ids": ["a", "B"], "ids": [], "outcome": "ignored"}
        ]],
        "uses": ["ok", [use_event("ignored", NOW)]]
    }));
    let got = recent_rejections(&mut store, &unsettled(&ids(&["a", "c", "B", "Q"])), &now());
    assert_eq!(got, Ok(Vec::new()));
    // The naming is sorted by code point and each id once.
    assert_eq!(
        log.borrow()[1],
        json!([
            "uses",
            ["use", "update", "write"],
            "2026-05-31T12:00:00+00:00",
            ["B", "a", "c"]
        ])
    );
}

#[test]
fn recent_rejections_raises_what_the_store_raises() {
    let (_, mut store) = store_of(json!({"neg": ["err", "sql"]}));
    assert!(matches!(
        recent_rejections(&mut store, &unsettled(&ids(&["A"])), &now()),
        Err(RejectionFault::Read(_))
    ));
    let (log, mut store) = store_of(json!({}));
    let early = now_of(&json!("0001-01-30T23:59:59+00:00"));
    assert!(matches!(
        recent_rejections(&mut store, &unsettled(&ids(&["A"])), &early),
        Err(RejectionFault::Date(_))
    ));
    assert!(
        log.borrow().is_empty(),
        "the window is computed before any read"
    );
}

#[test]
fn a_rejection_up_to_the_last_verify_is_settled() {
    let rejected = |settled: DateTime| {
        let (_, mut store) = store_of(json!({
            "neg": ["ok", [{"kind": "use", "ids": ["A"], "outcome": "contradicted"}]],
            "uses": ["ok", [use_event("contradicted", "2026-06-20T12:00:00Z")]]
        }));
        let records = Settled::from([(cps("A"), settled)]);
        !recent_rejections(&mut store, &records, &now())
            .expect("an answer")
            .is_empty()
    };
    let at = |text: &str| now_of(&json!(text));
    // At the very moment, and in another zone, it is settled; a
    // microsecond before it, not.
    assert!(!rejected(at("2026-06-20T12:00:00+00:00")));
    assert!(!rejected(at("2026-06-20T14:00:00+02:00")));
    assert!(rejected(at("2026-06-20T11:59:59.999999+00:00")));
    // The later of the two counts, compared as instants.
    let (early, late) = (
        at("2026-06-20T13:00:00+02:00"),
        at("2026-06-20T12:30:00+00:00"),
    );
    assert_eq!(settled_at(&early, Some(&late)), late);
    assert_eq!(settled_at(&late, Some(&early)), late);
    assert_eq!(settled_at(&early, None), early);
}

#[test]
fn only_a_committed_change_of_the_text_settles_a_rejection() {
    let update = |ts: &str, more: Value| {
        let mut row = json!({"kind": "update", "id": "A", "ts": ts, "fields": ["content"]});
        for (key, value) in more.as_object().expect("an object") {
            row[key] = value.clone();
        }
        row
    };
    let rejected = |update: Value| {
        let (_, mut store) = store_of(json!({
            "neg": ["ok", [{"kind": "use", "ids": ["A"], "outcome": "contradicted"}]],
            "uses": ["ok", [use_event("contradicted", "2026-06-20T12:00:00Z"), update]]
        }));
        !recent_rejections(&mut store, &unsettled(&ids(&["A"])), &now())
            .expect("an answer")
            .is_empty()
    };
    let at = "2026-06-20T12:00:00Z";
    assert!(!rejected(update(at, json!({}))));
    assert!(!rejected(update(at, json!({"status": "committed"}))));
    // Before the rejection, of something else about the record, refused,
    // or of another record.
    assert!(rejected(update("2026-06-20T11:59:59.999999Z", json!({}))));
    assert!(rejected(update(at, json!({"fields": ["scopes", "links"]}))));
    assert!(rejected(update(at, json!({"status": "stale"}))));
    assert!(rejected(update(at, json!({"id": "B"}))));
    assert!(rejected(update("not a date", json!({}))));
}
