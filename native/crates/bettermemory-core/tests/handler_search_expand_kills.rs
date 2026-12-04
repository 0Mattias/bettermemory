//! Cases a plausible wrong top-hit expansion fails: the margin arm firing
//! for a sole hit, a strict margin or a NaN runner-up, zero read as above
//! zero, a gate that compares a score before both are read or reads the
//! label after the margin, the record read
//! for a gate that did not fire, a caught store class let through or an
//! uncaught one swallowed, the body set after the verdict, a popped flag
//! left in its old place, the earlier verification block replaced (ENG-301
//! pins that it is kept), the verdict replaced over a remote stamp or an
//! unavailable trust rule, the legs' error swallowed or read after the
//! answer, and an anchoring the legs and the path drift read apart.

mod common;
mod search_expand_double;

use bettermemory_core::commit_legs::CommitLegUnchecked;
use bettermemory_core::handlers::search_request::expand::{
    apply_expanded_drift, caught, expand_top_hit, expand_unread, ExpandError, TopStore,
};
use bettermemory_core::origin_history::HistoryUnread;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::response_reason::Raised;
use bettermemory_core::response_trust::{get, Row};
use bettermemory_core::search::snippet::EXPAND_TOP_SCORE_MARGIN;
use bettermemory_core::store::record_reads::ReadError;
use bettermemory_core::unicode::cps;
use search_expand_double::{js, loaded, shown, Scripted, Store, TOP};
use serde_json::{json, Value};

fn row(pairs: &[(&str, PyValue)]) -> Row {
    pairs
        .iter()
        .map(|(k, v)| (PyValue::str(k), v.clone()))
        .collect()
}

fn hit(relevance: &str, score: f64) -> Row {
    row(&[
        ("id", PyValue::str(TOP)),
        ("relevance", PyValue::str(relevance)),
        ("score", PyValue::Float(score)),
        ("staleness_verdict", PyValue::str("fresh")),
        (
            "verification",
            PyValue::Dict(row(&[
                ("status", PyValue::str("fresh")),
                ("recommendation", PyValue::None),
            ])),
        ),
    ])
}

fn keys(r: &Row) -> Vec<String> {
    r.iter()
        .map(|(k, _)| js(k).as_str().unwrap().to_owned())
        .collect()
}

struct Run {
    out: Vec<Row>,
    got: Result<Value, String>,
    loads: usize,
    verdicts: usize,
}

fn run(mut out: Vec<Row>, load: Value, v: Value) -> Run {
    let mut store = Store {
        load: load.clone(),
        memory: loaded(&json!({"id": TOP, "body": "the body"})),
        asked: Vec::new(),
    };
    let mut verdict = Scripted {
        v,
        texts: json!([]),
        asked: Vec::new(),
    };
    let ids = [cps(TOP)];
    let got = expand_top_hit(&mut store, &mut verdict, &mut out, Some(&ids[0]), true)
        .map(|t| search_expand_double::te(&t))
        .map_err(|e| search_expand_double::class(&e, String::clone, String::clone));
    Run {
        out,
        got,
        loads: store.asked.len(),
        verdicts: verdict.asked.len(),
    }
}

#[test]
fn a_sole_low_hit_never_expands_however_high_its_score() {
    let r = run(vec![hit("low", 1e300)], json!({}), json!({}));
    assert_eq!(r.loads, 0, "no record read for a gate that did not fire");
    assert_eq!(r.got.unwrap()[0], Value::Null);
}

#[test]
fn the_margin_is_inclusive_and_a_hair_under_it_does_not_fire() {
    let next = 61.0;
    let at = next * (1.0 + EXPAND_TOP_SCORE_MARGIN);
    let r = run(vec![hit("low", at), hit("low", next)], json!({}), json!({}));
    assert_eq!(r.loads, 1, "top >= next * (1 + margin) fires");
    let under = f64::from_bits(at.to_bits() - 1);
    let r = run(
        vec![hit("low", under), hit("low", next)],
        json!({}),
        json!({}),
    );
    assert_eq!(r.loads, 0);
}

#[test]
fn the_label_arm_does_not_read_the_scores() {
    let mut top = hit("high", 0.0);
    top.retain(|(k, _)| *k != PyValue::str("score"));
    let r = run(vec![top, hit("low", 9.0)], json!({}), json!({}));
    assert_eq!(r.loads, 1);
    assert!(r.got.is_ok());
}

/// Both scores are read (KeyError where either is missing) before either
/// is compared: a missing top score raises KeyError over a runner-up whose
/// score would raise TypeError. Which of the two reads runs first cannot be
/// told apart, since a missing key raises KeyError either way.
#[test]
fn both_scores_are_read_before_either_is_compared() {
    let mut top = hit("low", 0.0);
    top.retain(|(k, _)| *k != PyValue::str("score"));
    let mut next = hit("low", 0.0);
    next.retain(|(k, _)| *k != PyValue::str("score"));
    next.push((PyValue::str("score"), PyValue::str("x")));
    let r = run(vec![top, next], json!({}), json!({}));
    assert_eq!(r.got, Err("KeyError".to_owned()));
}

/// `top_hit_leads_runner_up(top, nan)` is False for every top: the NaN
/// runner-up is not at or below zero, and the scaled compare is False.
#[test]
fn a_nan_runner_up_never_fires_beside_any_top() {
    let tops = [
        PyValue::Float(1.0),
        PyValue::Float(f64::INFINITY),
        PyValue::Int("1".into()),
        PyValue::Int(format!("1{}", "0".repeat(400))),
        PyValue::Bool(true),
    ];
    for top in tops {
        let mut t = hit("low", 0.0);
        t[2].1 = top.clone();
        let r = run(vec![t, hit("low", f64::NAN)], json!({}), json!({}));
        assert_eq!(r.loads, 0, "{top:?}");
        assert_eq!(r.got.unwrap()[0], Value::Null, "{top:?}");
    }
}

/// The margin arm over a float beside an int: zero is not above zero in
/// either kind, and a float top equal to the scaled int runner-up fires.
#[test]
fn zero_and_the_margin_hold_across_floats_and_ints() {
    let int = |t: &str| PyValue::Int(t.into());
    let cases = [
        (PyValue::Float(0.0), int("0"), false),
        (int("0"), int("0"), false),
        (PyValue::Float(-0.0), PyValue::Bool(false), false),
        (int("1"), PyValue::Float(-0.5), true),
        (
            PyValue::Float(61.0 * (1.0 + EXPAND_TOP_SCORE_MARGIN)),
            int("61"),
            true,
        ),
    ];
    for (top, next, fires) in cases {
        let mut t = hit("low", 0.0);
        t[2].1 = top.clone();
        let mut n = hit("low", 0.0);
        n[2].1 = next.clone();
        let r = run(vec![t, n], json!({}), json!({}));
        assert_eq!(r.loads, usize::from(fires), "{top:?} over {next:?}");
    }
}

#[test]
fn caught_classes_leave_the_body_out_and_others_raise() {
    for class in [
        "MemoryNotFoundError",
        "TombstonedError",
        "PermissionError",
        "OperationalError",
        "Error",
    ] {
        let r = run(vec![hit("high", 1.0)], json!({"raise": class}), json!({}));
        assert_eq!(r.got.unwrap()[0], Value::Null, "{class}");
        assert!(get(&r.out[0], "body").is_none(), "{class}");
        assert_eq!(r.verdicts, 0);
    }
    for class in [
        "KeyError",
        "ValueError",
        "UnknownFieldsError",
        "RecursionError",
    ] {
        let r = run(vec![hit("high", 1.0)], json!({"raise": class}), json!({}));
        assert_eq!(r.got, Err(class.to_owned()));
    }
    let sqlite = ReadError::Sqlite(rusqlite::Error::InvalidQuery);
    assert!(caught(&sqlite));
    assert!(!caught(&ReadError::NotPorted("x")));
}

/// `except (MemoryNotFoundError, TombstonedError)` and `except (OSError,
/// sqlite3.Error)`: every class of the two families `load_one` can raise,
/// and a bind failure, which is a sqlite3.Error.
#[test]
fn caught_holds_every_class_of_the_two_families() {
    let raised = |class: &'static str| ReadError::Raised {
        class,
        message: cps("m"),
    };
    for class in [
        "MemoryNotFoundError",
        "TombstonedError",
        "OSError",
        "BlockingIOError",
        "ChildProcessError",
        "ConnectionError",
        "BrokenPipeError",
        "ConnectionAbortedError",
        "ConnectionRefusedError",
        "ConnectionResetError",
        "FileExistsError",
        "FileNotFoundError",
        "InterruptedError",
        "IsADirectoryError",
        "NotADirectoryError",
        "PermissionError",
        "ProcessLookupError",
        "TimeoutError",
        "Error",
        "DatabaseError",
        "DataError",
        "IntegrityError",
        "InterfaceError",
        "InternalError",
        "NotSupportedError",
        "OperationalError",
        "ProgrammingError",
    ] {
        assert!(caught(&raised(class)), "{class}");
    }
    for class in [
        "Warning",
        "ValueError",
        "RuntimeError",
        "UnicodeDecodeError",
    ] {
        assert!(!caught(&raised(class)), "{class}");
    }
    let bind = ReadError::Bind {
        error: rusqlite::Error::InvalidQuery,
        context: Box::new(ReadError::NotPorted("x")),
    };
    assert!(caught(&bind));
}

#[test]
fn the_body_is_set_before_the_verdict_raises() {
    let r = run(
        vec![hit("high", 1.0)],
        json!({}),
        json!({"raise": "TypeError"}),
    );
    assert_eq!(r.got, Err("TypeError".to_owned()));
    assert_eq!(get(&r.out[0], "body"), Some(&PyValue::str("the body")));
}

#[test]
fn a_popped_flag_is_set_again_at_the_end() {
    let mut top = hit("high", 1.0);
    top.insert(
        1,
        (PyValue::str("commit_drift_unread"), PyValue::Bool(true)),
    );
    let r = run(vec![top], json!({}), json!({"u": "timeout"}));
    assert!(r.got.is_ok());
    let k = keys(&r.out[0]);
    assert_eq!(k.last().map(String::as_str), Some("commit_drift_unread"));
    assert_eq!(k.iter().filter(|x| *x == "commit_drift_unread").count(), 1);
}

#[test]
fn eng_301_the_earlier_verification_block_is_kept() {
    let r = run(
        vec![hit("high", 1.0)],
        json!({}),
        json!({"rec": "never verified", "sv": "spot_check_required"}),
    );
    assert!(r.got.is_ok());
    let v = get(&r.out[0], "verification").unwrap();
    assert_eq!(js(v)["d"][0], json!(["status", "fresh"]));
    assert_eq!(js(v)["d"][1], json!(["recommendation", null]));
    assert_eq!(
        get(&r.out[0], "staleness_verdict"),
        Some(&PyValue::str("spot_check_required"))
    );
}

#[test]
fn the_verdict_stays_over_a_remote_stamp_or_an_unavailable_trust_rule() {
    let mut remote = hit("high", 1.0);
    remote[4].1 = PyValue::Dict(row(&[("status", PyValue::str("remote"))]));
    let mut unavailable = hit("high", 1.0);
    unavailable.push((PyValue::str("trust_unavailable"), PyValue::str("yes")));
    for top in [remote, unavailable] {
        let r = run(vec![top], json!({}), json!({"sv": "spot_check_required"}));
        assert!(r.got.is_ok());
        assert_eq!(
            get(&r.out[0], "staleness_verdict"),
            Some(&PyValue::str("fresh"))
        );
    }
}

#[test]
fn a_leg_pops_the_count_only_where_unread_or_unchecked() {
    let base = || {
        let mut r = hit("high", 1.0);
        r.push((PyValue::str("commit_drift_count"), PyValue::Int("2".into())));
        r
    };
    let mut r = base();
    let unchecked = shown(&json!({"c": "no_home"}), &json!([]));
    apply_expanded_drift::<(), ()>(&mut r, &unchecked).unwrap();
    assert!(get(&r, "commit_drift_count").is_none());
    assert_eq!(
        get(&r, "staleness_verdict"),
        Some(&PyValue::str("spot_check_recommended"))
    );
    // `_expand_unread` alone keeps a count where no leg is unread.
    let mut r = base();
    expand_unread(&mut r, &shown(&json!({}), &json!([]))).unwrap();
    assert!(get(&r, "commit_drift_count").is_some());
    let mut r = base();
    let unknown = {
        let mut s = shown(&json!({}), &json!([]));
        s.commit_drift_unchecked = Some(CommitLegUnchecked::new("bogus"));
        s
    };
    assert_eq!(expand_unread(&mut r, &unknown), Err(Raised::KeyError));
    let mut r = base();
    let mut s = shown(&json!({}), &json!([]));
    s.commit_drift_unread = Some(HistoryUnread::CallBudget);
    expand_unread(&mut r, &s).unwrap();
    assert!(get(&r, "commit_drift_count").is_none());
}

#[test]
fn a_zip_mismatch_raises_value_error_after_the_counts() {
    let mut s = shown(&json!({}), &json!([]));
    s.path_drift.anchor = Some("home_checkout".into());
    s.path_drift.unconfirmed = vec!["a".into()];
    s.path_drift.missing = vec!["a".into()];
    let mut r = hit("high", 1.0);
    let e = apply_expanded_drift::<(), ()>(&mut r, &s).unwrap_err();
    assert!(matches!(e, ExpandError::Drift(_)));
    assert_eq!(
        get(&r, "path_drift_missing"),
        Some(&PyValue::Int("1".into()))
    );
}

#[test]
fn the_store_reads_a_real_connection() {
    let header = &common::jsonl("store_reads_seams.jsonl")[0];
    let conn = common::store_reads::full(header);
    let id = common::store_reads::ulid(11);
    let mut store = &conn;
    let m = store.load_one(&cps(&id)).unwrap().expect("the record");
    assert_eq!(m.id, id);
    let full = bettermemory_core::store::record_reads::load_one(&conn, &cps(&id)).unwrap();
    assert_eq!(m.body, full.fields.body);
    assert_eq!(m.claims, full.fields.claims);
    assert_eq!(store.load_one(&cps("not an id")).unwrap(), None);
    assert_eq!(
        store
            .load_one(&cps(&common::store_reads::ulid(999_999)))
            .unwrap(),
        None
    );
    // A tombstone whose reason is a BLOB: the reference raises
    // TombstonedError (the reason formatted as `b'...'`) and catches it;
    // the port does not format the reason, and the class is known first.
    let dead = "01J00000000000000000000009";
    assert!(matches!(
        bettermemory_core::store::record_reads::load_one(&conn, &cps(dead)),
        Err(ReadError::Raised {
            class: "TombstonedError",
            ..
        })
    ));
    conn.execute(
        "UPDATE tombstones SET removed_reason = X'00ff' WHERE id = ?1",
        [dead],
    )
    .unwrap();
    assert!(matches!(
        bettermemory_core::store::record_reads::load_one(&conn, &cps(dead)),
        Err(ReadError::NotPorted(_))
    ));
    assert_eq!(store.load_one(&cps(dead)).unwrap(), None);
    // A memory row whose column the port does not read still declines.
    conn.execute("UPDATE memories SET body = X'00ff' WHERE id = ?1", [&id])
        .unwrap();
    let blob = store.load_one(&cps(&id));
    assert!(
        !matches!(blob, Ok(None)),
        "a memory row is not a tombstone: {blob:?}"
    );
    conn.execute("UPDATE memories SET body = 'the body' WHERE id = ?1", [&id])
        .unwrap();
    conn.execute_batch("DROP TABLE memories").unwrap();
    assert_eq!(
        store.load_one(&cps(&id)).unwrap(),
        None,
        "sqlite3.Error is caught"
    );
}

#[cfg(unix)]
mod legs {
    use super::search_expand_double::legs_outcome;
    use serde_json::{json, Value};

    const TOP: &str = super::TOP;

    fn case(passes: Value, adm: Value, anc: Value) -> Value {
        json!({
            "out": [{"d": [["id", TOP], ["relevance", "high"], ["score", 0.5],
                     ["staleness_verdict", "fresh"],
                     ["verification", {"d": [["status", "fresh"], ["recommendation", null]]}]]}],
            "ids": [TOP], "et": true,
            "caller": {"cwd": "/w/a", "repo": "u"}, "adm": adm, "anc": anc,
            "passes": passes,
            "rec": {"claims": ["symbol:src/a.py::f"], "body": "see src/a.py",
                    "origin": {"repo": "u", "wr": "/w/h"}},
            "pd": null, "unstamped": false, "load": {"id": TOP},
        })
    }

    #[test]
    fn the_legs_error_is_raised_not_read_as_unanswered() {
        let got = legs_outcome(
            &case(
                json!({"/w/a": {"raise": {"lookup": ["RuntimeError"]}}}),
                json!([]),
                Value::Null,
            ),
            &json!([]),
        );
        assert_eq!(got["raise"], "RuntimeError");
    }

    #[test]
    fn the_path_drift_reads_the_anchor_the_legs_read() {
        let got = legs_outcome(
            &case(
                json!({"/w/h": {"look": {TOP: {"drift": 1}}}}),
                json!([TOP]),
                json!({TOP: {"root": "/w/h", "rule": "home_checkout"}}),
            ),
            &json!([]),
        );
        let log = got["log"].as_array().unwrap();
        let pd: Vec<&Value> = log.iter().filter(|l| l[0] == "pd").collect();
        assert_eq!(
            pd,
            vec![&json!(["pd", "see src/a.py", null, "home_checkout"])]
        );
        let primes = log.iter().filter(|l| l[0] == "anc_prime").count();
        assert_eq!(primes, 1, "one anchoring, primed once through the legs");
        assert_eq!(got["te"][2], "drift");
    }
}
