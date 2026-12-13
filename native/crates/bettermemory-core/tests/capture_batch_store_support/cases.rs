//! The runner of `capture_batch_store.jsonl` and
//! `capture_batch_store_posix.jsonl`: each case against the native
//! `capture_batch::store`, over the generator's `_Store` and its patched
//! clock (`capture_batch_store_support`). The spelling of the cases is the
//! generator's (`tests/contract/gen_capture_batch_store.py`). A test that
//! uses it declares `common` and `capture_batch_store_support` too.

use crate::capture_batch_store_support::{self as support, log_row, FakeFx, FakeStore};
use crate::common::parity::Ledger;
use bettermemory_core::capture_batch::rows::batch_of;
use bettermemory_core::capture_batch::store::{self as st, DeferredReview, OpenArgs, StoreError};
use bettermemory_core::capture_batch::{Batch, Close, Member, MODE_CHECKPOINT};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::json;
use bettermemory_core::log::LogRow;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{self, cps};
use serde_json::{json, Map, Value};

fn text_json(name: &str, t: &[u32]) -> (String, Value) {
    match unicode::to_string(t) {
        Some(s) => (name.to_string(), json!(s)),
        None => (format!("{name}_cps"), json!(t)),
    }
}

fn opt_json(m: &mut Map<String, Value>, name: &str, t: Option<&PyStr>) {
    match t {
        None => {
            m.insert(name.to_string(), Value::Null);
        }
        Some(t) => {
            let (k, v) = text_json(name, t);
            m.insert(k, v);
        }
    }
}

fn int(v: &PyValue) -> Value {
    match v {
        PyValue::Int(t) => json!(t),
        other => panic!("not an int: {other:?}"),
    }
}

/// `_common.neutral` of a value.
fn to_neutral(v: &PyValue) -> Value {
    let tagged = |t: &str, items: Vec<Value>| json!({"t": t, "v": items});
    match v {
        PyValue::None => json!({"t": "null"}),
        PyValue::Bool(b) => json!({"t": "bool", "v": b}),
        PyValue::Int(t) => json!({"t": "int", "v": t}),
        PyValue::Float(f) => json!({
            "t": "float",
            "bits": format!("{:016x}", f.to_bits()),
            "repr": bettermemory_core::float_repr::repr(*f),
        }),
        PyValue::Str(t) => {
            let (k, val) = text_json("v", t);
            let mut m = Map::new();
            m.insert("t".into(), json!("str"));
            m.insert(k, val);
            Value::Object(m)
        }
        PyValue::List(items) => tagged("list", items.iter().map(to_neutral).collect()),
        PyValue::Tuple(items) => tagged("tuple", items.iter().map(to_neutral).collect()),
        PyValue::Dict(items) => tagged(
            "dict",
            items
                .iter()
                .map(|(k, v)| json!([to_neutral(k), to_neutral(v)]))
                .collect(),
        ),
        other => panic!("no case holds {other:?}"),
    }
}

/// `gen_capture_batch._record` of a batch.
fn batch_json(b: &Batch) -> Value {
    let mut m = Map::new();
    opt_json(&mut m, "batch", Some(&b.batch));
    opt_json(&mut m, "token", Some(&b.token));
    opt_json(&mut m, "session_id", Some(&b.session_id));
    m.insert("opened_at".into(), json!(b.opened_at.isoformat()));
    m.insert("seq".into(), json!(b.seq.to_string()));
    opt_json(&mut m, "mode", Some(&b.mode));
    m.insert("offset".into(), int(&b.offset));
    m.insert("transcript_bytes".into(), int(&b.transcript_bytes));
    opt_json(&mut m, "transcript_path", b.transcript_path.as_ref());
    opt_json(&mut m, "worktree_root", b.worktree_root.as_ref());
    Value::Object(m)
}

fn close_json(c: &Close) -> Value {
    let mut m = Map::new();
    opt_json(&mut m, "batch", Some(&c.batch));
    opt_json(&mut m, "session_id", Some(&c.session_id));
    opt_json(&mut m, "outcome", Some(&c.outcome));
    m.insert("watermark".into(), int(&c.watermark));
    m.insert("transcript_bytes".into(), int(&c.transcript_bytes));
    m.insert("closed_at".into(), json!(c.closed_at.isoformat()));
    m.insert(
        "relations_pending".into(),
        pending_json(&c.relations_pending),
    );
    Value::Object(m)
}

fn member_json(x: &Member) -> Value {
    let mut m = Map::new();
    opt_json(&mut m, "batch", Some(&x.batch));
    opt_json(&mut m, "memory_id", Some(&x.memory_id));
    opt_json(&mut m, "body_hash", Some(&x.body_hash));
    opt_json(&mut m, "harness_session", x.harness_session.as_ref());
    opt_json(&mut m, "server_session", x.server_session.as_ref());
    opt_json(&mut m, "joined_by", Some(&x.joined_by));
    m.insert("seq".into(), json!(x.seq.to_string()));
    m.insert(
        "review".into(),
        x.review.as_ref().map_or(Value::Null, to_neutral),
    );
    Value::Object(m)
}

fn pending_json(p: &[(PyStr, Vec<PyStr>)]) -> Value {
    Value::Array(
        p.iter()
            .map(|(k, ids)| {
                json!([
                    unicode::to_string(k).unwrap(),
                    ids.iter()
                        .map(|i| unicode::to_string(i).unwrap())
                        .collect::<Vec<_>>()
                ])
            })
            .collect(),
    )
}

fn row_json(r: &LogRow) -> Value {
    json!([r.seq, r.ts, r.session, r.kind, r.payload])
}

fn set_json(s: &std::collections::BTreeSet<PyStr>) -> Value {
    Value::Array(
        s.iter()
            .map(|t| json!(unicode::to_string(t).unwrap()))
            .collect(),
    )
}

fn row_of(v: &Value) -> LogRow {
    log_row(
        v[0].as_i64().unwrap(),
        v[1].as_str().unwrap(),
        v[2].as_str(),
        v[3].as_str().unwrap(),
        v[4].as_str().unwrap(),
    )
}

fn batch_arg(v: &Value) -> Batch {
    let row = log_row(
        v[0].as_i64().unwrap(),
        v[1].as_str().unwrap(),
        None,
        "capture_open",
        v[2].as_str().unwrap(),
    );
    batch_of(&row).unwrap().expect("a batch argument")
}

struct World {
    header: Value,
    clock: DateTime,
}

/// A neutral argument: absent reads as the reference's default (None).
fn arg(a: &Value, name: &str) -> PyValue {
    a.get(name).map_or(PyValue::None, crate::common::neutral)
}

fn text(v: &PyValue) -> PyStr {
    match v {
        PyValue::Str(t) => t.clone(),
        other => panic!("not a str: {other:?}"),
    }
}

fn opt(v: &PyValue) -> Option<PyStr> {
    match v {
        PyValue::None => None,
        other => Some(text(other)),
    }
}

fn strs(v: &PyValue) -> Vec<PyStr> {
    match v {
        PyValue::List(items) | PyValue::Tuple(items) => items.iter().map(text).collect(),
        other => panic!("not a list: {other:?}"),
    }
}

fn floats(v: &PyValue) -> Vec<f64> {
    match v {
        PyValue::List(items) => items
            .iter()
            .map(|f| match f {
                PyValue::Float(f) => *f,
                other => panic!("not a float: {other:?}"),
            })
            .collect(),
        other => panic!("not a list: {other:?}"),
    }
}

fn float(v: &PyValue) -> f64 {
    match v {
        PyValue::Float(f) => *f,
        other => panic!("not a float: {other:?}"),
    }
}

fn boolean(v: &PyValue) -> bool {
    match v {
        PyValue::Bool(b) => *b,
        PyValue::None => false,
        other => panic!("not a bool: {other:?}"),
    }
}

fn now(a: &Value) -> Option<DateTime> {
    opt(&arg(a, "now")).map(|t| DateTime::from_isoformat(&t).expect("an isoformat"))
}

fn str_pairs(v: &PyValue) -> Vec<(PyStr, PyValue)> {
    match v {
        PyValue::Dict(items) => items.iter().map(|(k, v)| (text(k), v.clone())).collect(),
        other => panic!("not a dict: {other:?}"),
    }
}

fn run_case(w: &World, r: &Value) -> (Result<Value, StoreError>, FakeStore, FakeFx) {
    let rows: Vec<LogRow> = w.header["logs"][r["log"].as_str().unwrap()]
        .as_array()
        .unwrap()
        .iter()
        .map(row_of)
        .collect();
    let mut store = FakeStore::new(rows);
    store.events = w.header["events"][r["ev"].as_str().unwrap()]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| json::loads(&cps(e.as_str().unwrap())).unwrap())
        .collect();
    let mut fx = FakeFx::new(w.clock, w.header["local_offset"].as_i64().unwrap());
    let a = &r["a"];
    let batch_opt = match a.get("batch") {
        Some(v) if v.is_object() => opt(&crate::common::neutral(v)),
        _ => None,
    };
    let got: Result<Value, StoreError> = match r["k"].as_str().unwrap() {
        "batches" => {
            st::batches(&mut store).map(|v| json!(v.iter().map(batch_json).collect::<Vec<_>>()))
        }
        "closes" => st::closes(&mut store).map(|v| {
            json!(v
                .iter()
                .map(|c| json!([unicode::to_string(&c.batch).unwrap(), close_json(c)]))
                .collect::<Vec<_>>())
        }),
        "members" => st::members(&mut store, batch_opt.as_deref())
            .map(|v| json!(v.iter().map(member_json).collect::<Vec<_>>())),
        "open_batches" => st::open_batches(&mut store, &mut fx, now(a).as_ref())
            .map(|v| json!(v.iter().map(batch_json).collect::<Vec<_>>())),
        "open_batch_for_session" => st::open_batch_for_session(
            &mut store,
            &mut fx,
            &text(&arg(a, "session_id")),
            now(a).as_ref(),
        )
        .map(|b| b.as_ref().map_or(Value::Null, batch_json)),
        "batch_for_token" => st::batch_for_token(
            &mut store,
            &mut fx,
            &text(&arg(a, "token")),
            now(a).as_ref(),
        )
        .map(|(b, why)| json!([b.as_ref().map_or(Value::Null, batch_json), why])),
        "open_batch" => {
            let transcript_bytes = arg(a, "transcript_bytes");
            let offset = arg(a, "offset");
            let session_id = text(&arg(a, "session_id"));
            let transcript_path = opt(&arg(a, "transcript_path"));
            let worktree_root = opt(&arg(a, "worktree_root"));
            let mode = opt(&arg(a, "mode")).unwrap_or_else(|| cps(MODE_CHECKPOINT));
            let token = opt(&arg(a, "token"));
            let args = OpenArgs {
                session_id: &session_id,
                transcript_bytes: &transcript_bytes,
                offset: &offset,
                transcript_path: transcript_path.as_deref(),
                worktree_root: worktree_root.as_deref(),
                mode: &mode,
                token: token.as_deref(),
                now: now(a),
            };
            st::open_batch(&mut store, &mut fx, &args).map(|b| batch_json(&b))
        }
        "close_batch" => st::close_batch(
            &mut store,
            &mut fx,
            &batch_arg(&a["batch"]),
            &text(&arg(a, "outcome")),
            &arg(a, "watermark"),
            &arg(a, "transcript_bytes"),
            now(a).as_ref(),
        )
        .map(|c| close_json(&c)),
        "record_member" => {
            let review = match &arg(a, "review") {
                PyValue::None => None,
                PyValue::Dict(items) => Some(items.clone()),
                other => panic!("review {other:?}"),
            };
            st::record_member(
                &mut store,
                &batch_arg(&a["batch"]),
                &text(&arg(a, "memory_id")),
                &text(&arg(a, "body")),
                opt(&arg(a, "harness_session")).as_deref(),
                opt(&arg(a, "server_session")).as_deref(),
                &text(&arg(a, "joined_by")),
                review.as_deref(),
            )
            .map(|r| row_json(&r))
        }
        "deferred_review" => {
            let relation: Vec<(PyStr, PyStr)> = str_pairs(&arg(a, "relation"))
                .into_iter()
                .map(|(k, v)| (k, text(&v)))
                .collect();
            let related: Vec<(PyStr, bool)> = match &arg(a, "related") {
                PyValue::List(items) => items
                    .iter()
                    .map(|p| match p {
                        PyValue::Tuple(p) => (text(&p[0]), boolean(&p[1])),
                        other => panic!("related {other:?}"),
                    })
                    .collect(),
                other => panic!("related {other:?}"),
            };
            let tau = floats(&arg(a, "tau"));
            let (review_id, cue, declared, pending) = (
                text(&arg(a, "review_id")),
                strs(&arg(a, "cue_linked")),
                strs(&arg(a, "declared")),
                strs(&arg(a, "pending")),
            );
            let standing = match arg(a, "standing") {
                PyValue::None => Vec::new(),
                v => strs(&v),
            };
            Ok(to_neutral(&st::deferred_review(&DeferredReview {
                review_id: &review_id,
                unsafe_: float(&arg(a, "unsafe")),
                secret: float(&arg(a, "secret")),
                tau: &tau,
                relation: &relation,
                related: &related,
                cue_linked: &cue,
                claim_sized: boolean(&arg(a, "claim_sized")),
                declared: &declared,
                pending: &pending,
                standing: &standing,
                said: boolean(&arg(a, "said")),
                write_standing: boolean(&arg(a, "write_standing")),
            })))
        }
        "relations_rows" => st::relations_rows(&mut store, batch_opt.as_deref())
            .map(|v| to_neutral(&PyValue::List(v))),
        "relations_answered" => st::relations_answered(&mut store, &batch_opt.unwrap()).map(|v| {
            to_neutral(&PyValue::Dict(
                v.into_iter()
                    .map(|(k, given)| {
                        (
                            PyValue::Str(k),
                            PyValue::Dict(
                                given
                                    .into_iter()
                                    .map(|(k, v)| (PyValue::Str(k), v))
                                    .collect(),
                            ),
                        )
                    })
                    .collect(),
            ))
        }),
        "relations_pending" => {
            st::relations_pending(&mut store, &batch_opt.unwrap()).map(|v| pending_json(&v))
        }
        "record_relations" => st::record_relations(
            &mut store,
            &batch_opt.unwrap(),
            &str_pairs(&arg(a, "payload")),
            opt(&arg(a, "session")).as_deref(),
        )
        .map(|r| row_json(&r)),
        "record_undo" => st::record_undo(
            &mut store,
            &batch_opt.unwrap(),
            &strs(&arg(a, "memory_ids")),
            opt(&arg(a, "session")).as_deref(),
        )
        .map(|r| row_json(&r)),
        "undone_hashes" => st::undone_hashes(&mut store).map(|s| set_json(&s)),
        "undone_ids" => st::undone_ids(&mut store).map(|s| set_json(&s)),
        "watermark" => st::watermark(&mut store, &text(&arg(a, "session_id"))).map(|v| int(&v)),
        "last_close" => st::last_close(&mut store, &text(&arg(a, "session_id")))
            .map(|c| c.as_ref().map_or(Value::Null, close_json)),
        "daily_count" => st::daily_count(&mut store, &mut fx, now(a).as_ref()).map(|n| json!(n)),
        "joined_by" => st::joined_by(
            &mut store,
            &batch_arg(&a["batch"]),
            opt(&arg(a, "harness_session")).as_deref(),
            opt(&arg(a, "server_session")).as_deref(),
        )
        .map(|j| json!(j)),
        other => panic!("unknown case kind {other}"),
    };
    (got, store, fx)
}

/// The generator's `_raised`: the class and message of what the
/// reference's own `raise` worded (the capture errors, `close_batch`'s
/// `ValueError`), the class alone of a built-in exception CPython raised.
fn raised(e: &StoreError) -> Value {
    match e {
        StoreError::Value(_) | StoreError::Batch(_) => json!([e.name(), e.message()]),
        _ => json!([e.name()]),
    }
}

fn check(w: &World, r: &Value) {
    let (got, store, fx) = run_case(w, r);
    match (&got, &r["e"]) {
        (Ok(o), Value::Null) => assert_eq!(o, &r["o"], "answer"),
        (Err(e), want @ Value::Array(_)) => assert_eq!(&raised(e), want, "raised {e:?}"),
        (got, want) => panic!("got {got:?}, want error {want}"),
    }
    let written: Vec<Value> = store.written.iter().map(row_json).collect();
    assert_eq!(json!(written), r["w"], "rows written");
    assert_eq!(json!(store.since), r["since"], "events_since");
    assert_eq!(json!(fx.draws), r["draws"], "draws");
}

/// Every case of `name` under the ledger of `test`.
pub fn every_case(test: &str, name: &str) {
    let lines = crate::common::jsonl(name);
    let header = lines[0].clone();
    let rows = &lines[1..];
    assert_eq!(header["k"], "store");
    assert_eq!(header["cases"].as_u64().unwrap() as usize, rows.len());
    assert_eq!(header["row_ts"], support::ROW_TS);
    let clock = DateTime::from_isoformat(&cps(header["clock"].as_str().unwrap())).unwrap();
    let world = World { header, clock };
    let mut ledger = Ledger::new(test, name);
    for (i, r) in rows.iter().enumerate() {
        ledger.case(format!("line {} {}", i + 2, r["k"]), || check(&world, r));
    }
    ledger.finish(rows.len());
}
