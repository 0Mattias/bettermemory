//! The runners of `response_rejections.jsonl` and its sweep rule, as the
//! generator writes them (`tests/contract/gen_response_rejections.py`).
//! The scripted store is `response_objections`' own, whose use-event
//! reads answer their script and log the call.

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::datetime::{DateError, DateTime};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::response_reason::NEGATIVE_OUTCOME_WINDOW_DAYS;
use bettermemory_core::response_rejections::{
    attach_recent_negative_outcomes, recent_rejections, settled_at, RejectionFault, Settled,
};
use bettermemory_core::response_trust::Row;
use serde_json::{json, Value};

use super::response_objections::{cps, event_row, text, to_neutral, Draw, Log, Store};

/// The generator's `NOW`.
pub const NOW: &str = "2026-06-30T12:00:00+00:00";

pub fn strs(v: &Value) -> Vec<PyStr> {
    v.as_array()
        .expect("a list")
        .iter()
        .map(|s| cps(s.as_str().expect("a str")))
        .collect()
}

pub fn now_of(v: &Value) -> DateTime {
    DateTime::from_isoformat(&cps(v.as_str().expect("now"))).expect("an isoformat")
}

/// `_rows`: row `i` is `{"id": hits[i]}`, or `{"id": "x<i>"}` past them.
pub fn rows(hits: &[PyStr], nout: usize) -> Vec<Row> {
    (0..nout)
        .map(|i| {
            let id = hits.get(i).map_or_else(
                || PyValue::str(&format!("x{i}")),
                |h| PyValue::Str(h.clone()),
            );
            vec![(PyValue::str("id"), id)]
        })
        .collect()
}

pub fn spell_rows(rows: &[Row]) -> Value {
    Value::Array(
        rows.iter()
            .map(|r| to_neutral(&PyValue::Dict(r.clone())))
            .collect(),
    )
}

pub fn events_of(v: &Value) -> Vec<Row> {
    v.as_array()
        .expect("events")
        .iter()
        .map(event_row)
        .collect()
}

/// `ids`, each last updated before any use (the generator's default).
#[allow(dead_code)]
pub fn unsettled(ids: &[PyStr]) -> Settled {
    let never = now_of(&json!("0001-01-01T00:00:00+00:00"));
    ids.iter().map(|id| (id.clone(), never)).collect()
}

/// A case's ``set``: the moment each id was settled.
fn settled_of(case: &Value) -> Settled {
    let given = case.get("set").and_then(Value::as_object);
    given
        .into_iter()
        .flatten()
        .map(|(id, at)| (cps(id), now_of(at)))
        .collect()
}

pub fn run_neg_events(
    hits: &[PyStr],
    nout: usize,
    events: &[Row],
    now: &DateTime,
    w: i64,
    settled: &Settled,
) -> Value {
    let mut out = rows(hits, nout);
    match attach_recent_negative_outcomes(&mut out, hits, events, now, w, settled) {
        Ok(()) => json!({"rows": spell_rows(&out)}),
        Err(_) => json!({"declined": "naive now"}),
    }
}

pub fn run_neg(case: &Value) -> Value {
    let w = case
        .get("w")
        .map_or(NEGATIVE_OUTCOME_WINDOW_DAYS, |w| w.as_i64().expect("days"));
    run_neg_events(
        &strs(&case["hits"]),
        case["nout"].as_u64().expect("nout") as usize,
        &events_of(&case["ev"]),
        &now_of(&case["now"]),
        w,
        &settled_of(case),
    )
}

pub fn fault_key(f: &RejectionFault) -> String {
    match f {
        RejectionFault::Read(e) => super::response_objections::fault_key(
            &bettermemory_core::response_objections::Fault::Read(e.clone()),
        ),
        RejectionFault::Date(DateError::OverflowError) => "overflow".into(),
        RejectionFault::Date(DateError::ValueError) => "value".into(),
        RejectionFault::NotPorted(_) => "not_ported".into(),
    }
}

pub fn store_of(script: Value) -> (Log, Store) {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    (log.clone(), Store { s: script, log })
}

pub fn spell_rejections(r: &[(PyStr, Vec<PyValue>)]) -> Value {
    Value::Array(
        r.iter()
            .map(|(id, entries)| json!([text(id), to_neutral(&PyValue::List(entries.clone()))]))
            .collect(),
    )
}

pub fn run_rej(case: &Value) -> Value {
    let (log, mut store) = store_of(case.get("st").cloned().unwrap_or(json!({})));
    let mut records = unsettled(&strs(&case["ids"]));
    for (id, touched) in case
        .get("rec")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let verified = (!touched[1].is_null()).then(|| now_of(&touched[1]));
        records.insert(cps(id), settled_at(&now_of(&touched[0]), verified.as_ref()));
    }
    let got = recent_rejections(&mut store, &records, &now_of(&case["now"]));
    let mut answer = json!({});
    match got {
        Ok(r) => answer["r"] = spell_rejections(&r),
        Err(f) => answer["raise"] = json!(fault_key(&f)),
    }
    answer["log"] = Value::Array(log.borrow().clone());
    answer
}

const POOL: [&str; 6] = ["a", "b", "c", "d", "e", "f"];

/// `_neg_case`: random use events over a few hits.
pub fn neg_case(d: &mut Draw) -> Value {
    let sweep_ts: [Value; 10] = [
        json!("2026-06-30T11:00:00Z"),
        json!("2026-06-29T10:00:00.123Z"),
        json!("2026-06-28T10:00:00+02:00"),
        json!("2026-06-28T10:00:00-05:30"),
        json!("2026-06-01T09:00:00"),
        json!("2026-05-31T12:00:00+00:00"),
        json!("2026-05-31T11:59:59.999999Z"),
        json!("2026-05-31T14:00:00+02:00"),
        json!("not a date"),
        json!(7),
    ];
    let outcomes = [
        json!("applied"),
        json!("ignored"),
        json!("contradicted"),
        json!("corrected"),
        Value::Null,
    ];
    let nh = d.next(3) + 1;
    let hits: Vec<PyStr> = (0..nh).map(|_| cps(POOL[d.next(4) as usize])).collect();
    let mut events: Vec<Value> = Vec::new();
    for _ in 0..d.next(8) {
        let n = d.next(4);
        let picked: Vec<&str> = (0..n).map(|_| POOL[d.next(5) as usize]).collect();
        let shape = d.next(4);
        let ids = match shape {
            0 | 1 => json!(picked),
            2 => json!(picked.first().copied().unwrap_or("")),
            _ => json!([picked]),
        };
        let mut event = serde_json::Map::new();
        event.insert(
            "kind".into(),
            json!(if d.next(6) != 0 { "use" } else { "other" }),
        );
        event.insert("ts".into(), sweep_ts[d.next(10) as usize].clone());
        event.insert("outcome".into(), outcomes[d.next(5) as usize].clone());
        let key = if d.next(4) == 0 { "memory_ids" } else { "ids" };
        event.insert(key.into(), ids);
        if d.next(2) != 0 {
            event.insert("auto".into(), json!(d.next(2) == 0));
        }
        if d.next(2) != 0 {
            event.insert("session".into(), json!(format!("s{}", d.next(3))));
        }
        if d.next(3) == 0 {
            let c: Vec<String> = (0..d.next(3)).map(|i| format!("c{i}")).collect();
            event.insert("claim_excerpts".into(), json!(c));
        }
        events.push(Value::Object(event));
    }
    let rows: Vec<Row> = events.iter().map(event_row).collect();
    let nout = hits.len();
    run_neg_events(
        &hits,
        nout,
        &rows,
        &now_of(&json!(NOW)),
        NEGATIVE_OUTCOME_WINDOW_DAYS,
        &Settled::new(),
    )
}
