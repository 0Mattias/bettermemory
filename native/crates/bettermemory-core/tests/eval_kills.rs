//! Cases a plausible wrong port of `compute_eval` and the threshold sweep
//! fails, each with the reference's answer (CPython 3.13.13): `by_id`
//! keeping the first of two records with one id, the scope admitting an
//! id it cannot find, the floor not clamped to 1, the ratio threshold read
//! without `clamp_ratio_threshold`, the review section over another window,
//! a rate from the wrong pair of counts, `window_seconds` by floor
//! division or by a float of the microseconds, a negative one floored; in
//! the sweep, a value that is not a dict counted, a cutoff marker
//! buffered, `>=` in place of the strict `>` when picking the latest
//! cutoff, `<=` in place of `<` when a row meets it, a legacy row kept past
//! it, `miss_ack` honoured, an empty rules dict read as no rules,
//! `delta_pct` 0.0 where it is None, v1 sorted by its count, and the
//! window read with `>` for the stamps it counts; and a naive `now` met by
//! an aware value answered as false instead of TypeError, or answered by a
//! later chain's deadline before the first chain left unanswered.

use bettermemory_core::datetime::DateTime;
use bettermemory_core::eval::{
    buffer_sweep_misses, compute_eval, compute_threshold_sweep, whole_seconds, EvalOptions,
    EvalReport, ThresholdSweepReport,
};
use bettermemory_core::eval_model::{
    rule_named, Bound, ThresholdRule, THRESHOLD_RULES, WIDENING_RULES,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Confidence, Memory, RecordFields, Source};
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

fn plain(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => PyValue::int(i128::from(i)),
            None => PyValue::Float(n.as_f64().expect("a float")),
        },
        Value::String(s) => PyValue::str(s),
        Value::Array(items) => PyValue::List(items.iter().map(plain).collect()),
        Value::Object(m) => {
            PyValue::Dict(m.iter().map(|(k, v)| (PyValue::str(k), plain(v))).collect())
        }
    }
}

fn log(events: Value) -> Vec<PyValue> {
    events
        .as_array()
        .expect("a log")
        .iter()
        .map(plain)
        .collect()
}

fn dt(text: &str) -> DateTime {
    DateTime::from_isoformat(&cps(text)).expect("an isoformat")
}

fn t(day: u32) -> String {
    format!("2026-10-{day:02}T00:00:00Z")
}

fn now() -> DateTime {
    dt("2026-10-20T00:00:00+00:00")
}

fn memory(id: &str, scope: &str) -> Memory {
    let at = dt("2026-10-01T00:00:00+00:00");
    Memory {
        fields: RecordFields {
            id: cps(id),
            created: at,
            updated: at,
            scopes: vec![cps(scope)],
            confidence: Confidence::MEMBERS[0].1,
            source: Source::MEMBERS[0].1,
            body: cps("A body."),
            origin: None,
            actor: None,
            last_verified_at: None,
            category: None,
            verified_paths: Vec::new(),
            verified_commits: Vec::new(),
            verified_versions: Vec::new(),
            verified_absent_paths: Vec::new(),
            verified_path_targets: None,
            verified_absent_path_targets: None,
            claims: Vec::new(),
            verified_head: None,
            verified_blobs: None,
            valid_until: None,
        },
        links: Vec::new(),
        corroborations: "0".to_owned(),
        last_corroborated: None,
    }
}

fn eval(memories: Vec<Memory>, events: &[PyValue], options: &EvalOptions) -> EvalReport {
    compute_eval(memories, events, &now(), options).expect("a report")
}

fn sweep(events: &[PyValue], rules: Option<&[(PyStr, ThresholdRule)]>) -> ThresholdSweepReport {
    compute_threshold_sweep(events, rules, None, &now()).expect("a report")
}

fn rule(name: &str) -> ThresholdRule {
    *rule_named(&THRESHOLD_RULES, name)
        .or_else(|| rule_named(&WIDENING_RULES, name))
        .expect("a rule")
}

fn high() -> Value {
    json!({"relevance": "high", "score": 80})
}

fn names(r: &ThresholdSweepReport) -> Vec<String> {
    r.rows
        .iter()
        .map(|row| to_string(&row.rule).expect("a name"))
        .collect()
}

#[test]
fn the_later_of_two_records_with_one_id_wins() {
    let events = log(json!([{"kind": "search", "returned": ["d", "z"], "ts": t(5)}]));
    let options = EvalOptions {
        scope: Some(cps("global")),
        ..EvalOptions::default()
    };
    let later_global = vec![memory("d", "repo:x"), memory("d", "global")];
    assert_eq!(
        eval(later_global, &events, &options).retrieval_occurrences,
        1
    );
    let later_repo = vec![memory("d", "global"), memory("d", "repo:x")];
    // "z" is in no record: a scope test that admits an id it cannot find
    // counts it here.
    assert_eq!(eval(later_repo, &events, &options).retrieval_occurrences, 0);
}

#[test]
fn the_floor_is_at_least_one_and_the_ratio_is_clamped() {
    for (given, read) in [(0, 1), (-5, 1), (2, 2)] {
        let options = EvalOptions {
            endorsement_min_retrievals: given,
            ..EvalOptions::default()
        };
        assert_eq!(eval(vec![], &[], &options).endorsement_min_retrievals, read);
    }
    for (given, read) in [(2.0, 1.0), (f64::NAN, 0.0), (-1.0, 0.0), (0.25, 0.25)] {
        let options = EvalOptions {
            cold_endorsement_ratio_threshold: given,
            ..EvalOptions::default()
        };
        let got = eval(vec![], &[], &options).cold_endorsement_ratio_threshold;
        assert_eq!(got.to_bits(), f64::to_bits(read), "{given}");
    }
}

#[test]
fn the_review_section_reads_the_window() {
    let events = log(json!([
        {"kind": "review_issued", "review_id": "r0", "ts": t(3)},
        {"kind": "review_issued", "review_id": "r1", "ts": t(14)},
        {"kind": "review_issued", "review_id": "r2", "ts": t(17)},
    ]));
    let options = EvalOptions {
        since: Some(Bound::At(dt("2026-10-10T00:00:00+00:00"))),
        until: Some(Bound::At(dt("2026-10-16T00:00:00+00:00"))),
        ..EvalOptions::default()
    };
    let review = eval(vec![], &events, &options).review.expect("a review");
    let chains = review.get("chains").expect("chains");
    assert_eq!(chains.get("issued"), Some(&PyValue::int(1)));
    assert_eq!(chains.get("unanswered"), Some(&PyValue::int(1)));
}

#[test]
fn each_rate_reads_its_own_counts() {
    let events = log(json!([
        {"kind": "search", "returned": ["a", "b", "c", "d", "e"], "ts": t(2)},
        {"kind": "use", "outcome": "applied", "ids": ["a", "b"], "claim_excerpts": ["x", ""], "ts": t(3)},
        {"kind": "use", "outcome": "applied", "ids": ["c"], "auto": true, "ts": t(3)},
        {"kind": "use", "outcome": "applied", "ids": ["d"], "attribution": "hook", "ts": t(3)},
        {"kind": "turn_audited", "ts": t(4)},
        {"kind": "turn_audited", "ts": t(4)},
        {"kind": "turn_audited", "ts": t(4)},
        {"kind": "search_miss", "ts": t(4), "session_id": "s"},
    ]));
    let r = eval(vec![], &events, &EvalOptions::default());
    // A hook-attributed apply is explicit but not the model's, so the
    // endorsement rate's numerator (applied_explicit, 3) differs from
    // applied_model (2).
    assert_eq!(
        (r.applied_explicit, r.applied_model, r.applied_total),
        (3, 2, 4)
    );
    let pair = |rate: &bettermemory_core::eval_model::RateCI| (rate.numerator, rate.denominator);
    assert_eq!(pair(&r.memory_helped_rate), (1, 5));
    assert_eq!(pair(&r.endorsement_rate), (3, 4));
    assert_eq!(pair(&r.silent_miss_rate), (1, 3));
    assert_eq!(r.endorsement_rate.rate, Some(0.75));
}

#[test]
fn window_seconds_is_total_seconds_truncated() {
    // The quotient correctly rounded, then truncated: floor division and a
    // float of the microseconds each miss one of these.
    for (us, seconds) in [
        (280_879_278_454_999_979_i128, 280_879_278_455_i64),
        (247_518_263_417_999_984, 247_518_263_417),
        (280_196_567_052_999_995, 280_196_567_053),
        (-1_500_000, -1),
        (1_500_000, 1),
    ] {
        assert_eq!(whole_seconds(us), seconds, "{us}");
        let far = dt("9999-12-31T00:00:00+00:00");
        let r = compute_threshold_sweep(&[], None, Some(us), &far).expect("a report");
        assert_eq!(r.window_seconds, Some(seconds), "{us}");
        let options = EvalOptions {
            since: Some(Bound::Span(us)),
            ..EvalOptions::default()
        };
        let r = compute_eval(Vec::new(), &[], &far, &options).expect("a report");
        assert_eq!(r.window_seconds, Some(seconds), "{us}");
    }
    let options = EvalOptions {
        since: Some(Bound::Span(0)),
        until: Some(Bound::Span(1_500_001)),
        ..EvalOptions::default()
    };
    assert_eq!(eval(vec![], &[], &options).window_seconds, Some(-1));
}

#[test]
fn a_value_that_is_not_a_dict_is_not_counted() {
    let events = log(json!([null, "x", {"kind": "search_miss", "ts": t(5), "top_hits": [high()]}]));
    let r = sweep(&events, None);
    assert_eq!((r.total_events_scanned, r.events_in_window), (1, 1));
}

#[test]
fn a_cutoff_marker_is_not_buffered() {
    let events = log(json!([
        {"kind": "silent_miss_cutoff", "cutoff_ts": t(1), "top_hits": [high()], "top_hit_ids": ["a"], "ts": t(5)},
    ]));
    let r = sweep(&events, None);
    assert_eq!(
        (
            r.replayable_misses,
            r.skipped_legacy_event_count,
            r.total_events_scanned
        ),
        (0, 0, 1)
    );
}

#[test]
fn the_latest_cutoff_must_be_strictly_later() {
    let events = log(json!([
        {"kind": "silent_miss_cutoff", "cutoff_ts": "2026-10-05T00:00:00Z"},
        {"kind": "silent_miss_cutoff", "cutoff_ts": "2026-10-05T02:00:00+02:00"},
    ]));
    let b = buffer_sweep_misses(&events, None).expect("a buffer");
    assert_eq!(
        b.latest_miss_cutoff.expect("a cutoff").isoformat(),
        "2026-10-05T00:00:00+00:00"
    );
}

#[test]
fn a_row_at_the_cutoff_stays_and_legacy_rows_before_it_go() {
    let events = log(json!([
        {"kind": "silent_miss_cutoff", "cutoff_ts": t(5)},
        {"kind": "search_miss", "ts": t(5), "top_hits": [high()]},
        {"kind": "search_miss", "ts": "2026-10-04T23:59:59.999999Z", "top_hits": [high()]},
        {"kind": "search_miss", "ts": t(4), "top_hit_ids": ["a"]},
        {"kind": "search_miss", "ts": t(6), "top_hit_ids": ["a"]},
        {"kind": "search_miss", "top_hit_ids": ["a"]},
    ]));
    let r = sweep(&events, None);
    assert_eq!((r.replayable_misses, r.skipped_legacy_event_count), (1, 1));
}

#[test]
fn miss_ack_is_not_honoured() {
    let events = log(json!([
        {"kind": "search_miss", "ts": t(5), "top_hits": [high()], "event_id": "e1"},
        {"kind": "miss_ack", "event_id": "e1"},
    ]));
    let r = sweep(&events, None);
    assert_eq!((r.replayable_misses, r.rows[0].would_flag), (1, 1));
}

#[test]
fn an_empty_rules_dict_is_every_rule() {
    let events = log(json!([{"kind": "search_miss", "ts": t(5), "top_hits": [high()]}]));
    let r = sweep(&events, Some(&[]));
    assert_eq!(
        names(&r),
        [
            "v1_top1_high",
            "v2_top1_high_score_50",
            "v3_top1_high_dominant",
            "v4_top1_high_strict_combined"
        ]
    );
}

#[test]
fn without_v1_delta_pct_is_none() {
    let events = log(json!([{"kind": "search_miss", "ts": t(5), "top_hits": [high()]}]));
    let rules = [(cps("v2"), rule("v2_top1_high_score_50"))];
    let r = sweep(&events, Some(&rules));
    let row = &r.rows[0];
    assert_eq!(
        (row.would_flag, row.delta_from_v1, row.delta_pct),
        (1, 1, None)
    );
    assert_eq!(r.v1_drift, 1);
}

#[test]
fn v1_sorts_first_whatever_its_count() {
    let events = log(json!([
        {"kind": "search_miss", "ts": t(5), "top_hits": [{"relevance": "high", "score": 10}]},
        {"kind": "search_miss", "ts": t(5), "top_hits": [{"relevance": "medium", "relevance_v2": "high"}]},
    ]));
    let rules = [
        (cps("w2"), rule("w2_top1_v2_high_from_medium")),
        (cps("v1_top1_high"), rule("v1_top1_high")),
        (cps("a"), rule("v4_top1_high_strict_combined")),
    ];
    let r = sweep(&events, Some(&rules));
    assert_eq!(names(&r), ["v1_top1_high", "w2", "a"]);
    let pct: Vec<Option<f64>> = r.rows.iter().map(|row| row.delta_pct).collect();
    assert_eq!(pct, [Some(1.0), Some(2.0), Some(0.0)]);
}

#[test]
fn the_window_counts_stamps_at_or_after_the_cutoff() {
    let events = log(json!([
        {"kind": "search_miss", "ts": t(5), "top_hits": [high()]},
        {"kind": "other", "ts": "2026-10-13T00:00:00Z"},
    ]));
    let r =
        compute_threshold_sweep(&events, None, Some(7 * 86_400_000_000), &now()).expect("a report");
    assert_eq!((r.events_in_window, r.replayable_misses), (1, 0));
}

#[test]
fn a_naive_now_met_by_an_aware_value_raises() {
    let naive = dt("2026-10-20T00:00:00");
    let unanswered = log(json!([{"kind": "review_issued", "review_id": "r0", "ts": t(3)}]));
    let answered = log(json!([
        {"kind": "review_issued", "review_id": "r0", "ts": t(3)},
        {"kind": "write", "review_id": "r0", "ts": t(3), "status": "committed"},
    ]));
    let options = EvalOptions::default();
    let class = |r: Result<EvalReport, _>| {
        r.map(|_| "ok")
            .unwrap_or_else(|e: bettermemory_core::eval_rates::EvalRatesError| e.name())
    };
    assert_eq!(
        class(compute_eval(Vec::new(), &unanswered, &naive, &options)),
        "TypeError"
    );
    assert_eq!(
        class(compute_eval(Vec::new(), &answered, &naive, &options)),
        "ok"
    );
    // The first chain left unanswered decides: TypeError at the earlier
    // chain before the later one's deadline leaves the calendar, and
    // OverflowError when the earlier chain is answered.
    let late = json!({"kind": "review_issued", "review_id": "r3", "ts": "9999-12-31T23:45:00Z"});
    let two_open = log(json!([
        {"kind": "review_issued", "review_id": "r1", "ts": t(6)},
        late.clone(),
    ]));
    assert_eq!(
        class(compute_eval(Vec::new(), &two_open, &naive, &options)),
        "TypeError"
    );
    let one_open = log(json!([
        {"kind": "review_issued", "review_id": "r0", "ts": t(3)},
        {"kind": "write", "review_id": "r0", "ts": t(3), "status": "committed"},
        late,
    ]));
    assert_eq!(
        class(compute_eval(Vec::new(), &one_open, &naive, &options)),
        "OverflowError"
    );
    let until = EvalOptions {
        until: Some(Bound::At(dt("2026-10-10T00:00:00+00:00"))),
        ..EvalOptions::default()
    };
    assert_eq!(
        class(compute_eval(Vec::new(), &[], &naive, &until)),
        "TypeError"
    );
    let stamped = log(json!([{"kind": "x", "ts": t(1)}]));
    let got = compute_threshold_sweep(&stamped, None, Some(86_400_000_000), &naive);
    assert_eq!(got.map(|_| "ok").unwrap_or_else(|e| e.name()), "TypeError");
}
