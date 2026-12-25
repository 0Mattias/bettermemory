//! Every case of `handler_write_review.jsonl` against
//! `handler_write_review`: each review leaf over a scripted `ReviewDeps`,
//! compared on its answer, the recorder's rows and the collaborators'
//! calls in order; and every case of `handler_write_review_native.jsonl`:
//! the ENG-408 replies, with each stated difference counted and the
//! reference's answer beside it.

mod common;

use std::collections::{HashSet, VecDeque};

use bettermemory_core::handler_write_review::*;
use bettermemory_core::identity::Actor;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::review::{
    AnswerFault, CueReport, RelatedEntry, RelatedSet, ReviewAnswers, ReviewDecision,
};
use bettermemory_core::standing_guard::GuardDeps;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

fn t(v: &Value) -> PyStr {
    cps(v.as_str().expect("a text"))
}

fn ot(v: &Value) -> Option<PyStr> {
    v.as_str().map(cps)
}

fn s(text: &[u32]) -> Value {
    json!(to_string(text).expect("text"))
}

fn texts(v: &Value) -> Vec<PyStr> {
    v.as_array()
        .map_or_else(Vec::new, |a| a.iter().map(t).collect())
}

fn strs(items: &[PyStr]) -> Value {
    Value::Array(items.iter().map(|x| s(x)).collect())
}

/// The generator's `_v` read back: a dict is `{"dict": [[key, value], ...]}`.
fn py(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) if n.is_i64() => PyValue::Int(n.to_string()),
        Value::Number(n) => PyValue::Float(n.as_f64().expect("a float")),
        Value::String(x) => PyValue::Str(cps(x)),
        Value::Array(items) => PyValue::List(items.iter().map(py).collect()),
        Value::Object(o) => PyValue::Dict(
            o["dict"]
                .as_array()
                .expect("pairs")
                .iter()
                .map(|p| (py(&p[0]), py(&p[1])))
                .collect(),
        ),
    }
}

/// The generator's `_v`.
fn jv(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(n) => json!(n.parse::<i64>().expect("an int")),
        PyValue::Float(f) => json!(f),
        PyValue::Str(x) => s(x),
        PyValue::List(x) | PyValue::Tuple(x) => Value::Array(x.iter().map(jv).collect()),
        PyValue::Dict(x) => {
            json!({"dict": x.iter().map(|(k, v)| json!([jv(k), jv(v)])).collect::<Vec<_>>()})
        }
        other => panic!("unexpected {other:?}"),
    }
}

fn fields_json(fields: &[(&'static str, PyValue)]) -> Value {
    json!({"dict": fields.iter().map(|(k, v)| json!([k, jv(v)])).collect::<Vec<_>>()})
}

/// The scripted collaborators.
struct D {
    script: Value,
    ids: VecDeque<PyStr>,
    rows: Vec<Value>,
    calls: Vec<Value>,
}

impl D {
    fn new(script: &Value, header: &Value) -> Self {
        D {
            script: script.clone(),
            ids: texts(&header["ids"]).into(),
            rows: Vec::new(),
            calls: Vec::new(),
        }
    }
}

impl GuardDeps for D {
    type Caller = ();
    type Error = ();
    fn guarded_ids(&mut self, ids: &[PyStr]) -> Vec<PyStr> {
        self.calls.push(json!(["guarded_ids", strs(ids)]));
        texts(&self.script["guarded"])
    }
    fn asking(&mut self) -> bool {
        panic!("asking is not the review's")
    }
    fn caller(&mut self) -> Result<(Option<PyStr>, ()), ()> {
        panic!("the review never resolves the caller")
    }
    fn refusal_rows(&mut self, _ids: &[PyStr], _caller: &()) -> PyValue {
        panic!("refusal_rows is not the review's")
    }
    fn same_repository(&mut self, checkout: &[u32]) -> Vec<PyStr> {
        vec![checkout.to_vec()]
    }
    fn words_seen(&mut self, checkout: &[u32]) -> bool {
        self.calls.push(json!(["seen", s(checkout)]));
        self.script["seen"].as_bool().unwrap_or(false)
    }
    fn words_hold(&mut self, checkout: &[u32], quote: &[u32]) -> bool {
        self.calls.push(json!(["holds", s(checkout), s(quote)]));
        self.script["holds"].as_bool().unwrap_or(false)
    }
    fn record_row(&mut self, kind: &str, fields: Vec<(&'static str, PyValue)>) {
        self.rows.push(json!([kind, fields_json(&fields)]));
    }
}

impl ReviewDeps for D {
    fn mint_id(&mut self) -> PyStr {
        self.calls.push(json!(["mint"]));
        self.ids.pop_front().expect("an id left")
    }
}

fn actor(v: &Value) -> Option<Actor> {
    if v.is_null() {
        return None;
    }
    Some(Actor {
        client: ot(&v[0]),
        model: ot(&v[1]),
        ..Actor::default()
    })
}

fn answers(v: &Value) -> ReviewAnswers {
    let relation = v["rel"].as_array().map_or_else(Vec::new, |pairs| {
        pairs.iter().map(|p| (t(&p[0]), t(&p[1]))).collect()
    });
    ReviewAnswers {
        relation,
        r#unsafe: v["u"].as_f64().unwrap_or(0.0),
        secret: v["s"].as_f64().unwrap_or(0.0),
        review_id: ot(&v["id"]),
        standing: v["st"].as_f64(),
        said: ot(&v["said"]),
        named: v.get("named").filter(|n| !n.is_null()).map(texts),
    }
}

fn entry(id: PyStr) -> RelatedEntry {
    RelatedEntry {
        id,
        scopes: Vec::new(),
        updated: String::new(),
        claim_sized: true,
        text: Vec::new(),
    }
}

fn related(v: &Value) -> RelatedSet {
    let cues = texts(&v["cues"]);
    RelatedSet {
        entries: texts(&v["ids"]).into_iter().map(entry).collect(),
        report: (!cues.is_empty()).then(|| CueReport {
            supersedes: cues,
            conflicts: Vec::new(),
        }),
    }
}

fn decision(v: &Value) -> ReviewDecision {
    ReviewDecision {
        action: t(&v["action"]),
        restated: texts(&v["restated"]),
        standing: texts(&v["standing"]),
        standing_write: v["sw"].as_bool().unwrap_or(false),
        ..ReviewDecision::default()
    }
}

fn issued(a: &Value) -> Issued {
    Issued {
        review_id: t(&a["review_id"]),
        related_ids: texts(&a["related_ids"]),
        pre_answered: a["pre_answered"].as_bool().expect("a bool"),
        parent_review_id: ot(&a["parent_review_id"]),
        response_chars: a["response_chars"].as_u64(),
        sent_review_id: ot(&a["sent_review_id"]),
        deferred: a["deferred"].as_bool().unwrap_or(false),
        roster_ids: a.get("roster_ids").filter(|r| !r.is_null()).map(texts),
        door: ot(&a["door"]),
        record: ot(&a["record"]),
        subject: ot(&a["subject"]),
    }
}

fn run(row: &Value, header: &Value) -> (Value, Value, Value) {
    let mut d = D::new(row.get("script").unwrap_or(&Value::Null), header);
    let who = actor(&row["actor"]);
    let r = match row["k"].as_str().expect("a kind") {
        "actor" => {
            let pairs = actor_fields(who.as_ref());
            json!({"dict": pairs.iter().map(|(k, v)| json!([k, jv(v)])).collect::<Vec<_>>()})
        }
        "issued" => {
            record_review_issued(&mut d, who.as_ref(), &issued(&row["a"]));
            Value::Null
        }
        "decided" => {
            let subject = ot(&row["subject"]);
            let id = decided_review_id(
                &mut d,
                who.as_ref(),
                &answers(&row["a"]),
                &related(&row["related"]),
                subject.as_ref(),
            );
            s(&id)
        }
        "guard" => {
            let checkout = ot(&row["checkout"]);
            match standing_guard(
                &mut d,
                checkout.as_deref(),
                &answers(&row["a"]),
                &related(&row["related"]),
                &texts(&row["declared"]),
                &texts(&row["missing"]),
                row["write_standing"].as_bool().expect("a bool"),
            ) {
                Ok((ids, rests, words)) => json!([
                    strs(&ids),
                    strs(&rests),
                    words.map_or(Value::Null, |w| json!([s(&w.quote), w.checked]))
                ]),
                Err(text) => json!({"value": s(&text)}),
            }
        }
        "fields" => {
            let (fields, standing) = review_fields(
                &cps("01REV"),
                &answers(&row["a"]),
                &decision(&row["d"]),
                who.as_ref(),
            )
            .expect("a valid standing");
            json!({
                "fields": fields_json(&fields),
                "standing": standing.map_or(Value::Null, |a| json!([
                    jv(&a.probability), jv(&a.source), jv(&a.answered_by)
                ])),
            })
        }
        "refusal" => {
            let dec = decision(&row["d"]);
            let base = json!({"rel": [["01A", "unrelated"], ["01B", "update"]], "u": 0.25, "s": 0.0, "st": 0.7});
            let (fields, _) = review_fields(&cps("01REV"), &answers(&base), &dec, who.as_ref())
                .expect("a valid standing");
            let lines: Vec<PyValue> = header["lines"]
                .as_array()
                .expect("lines")
                .iter()
                .map(py)
                .collect();
            match review_refusal(&mut d, &texts(&header["scopes"]), &dec, &fields, &lines) {
                Refusal::Reply(reply) if dec.action == cps("refused_standing") => {
                    assert_eq!(reply, standing_reply(&lines, dec.standing_write));
                    Value::Null
                }
                Refusal::Reply(reply) => jv(&reply),
                Refusal::Commit => Value::Null,
                Refusal::Restates => panic!("no restates row"),
            }
        }
        other => panic!("kind {other}"),
    };
    (r, Value::Array(d.rows), Value::Array(d.calls))
}

#[test]
fn handler_write_review_every_case() {
    let name = "handler_write_review.jsonl";
    let lines = common::jsonl(name);
    let (header, rows) = lines.split_first().expect("a header");
    let mut checked = 0;
    let mut bad = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let (r, recorded, calls) = run(row, header);
        if r != row["r"] || recorded != row["rows"] || calls != row["calls"] {
            bad.push(format!(
                "row {i} ({}): got r={r} rows={recorded} calls={calls}\n  want r={} rows={} calls={}",
                row["k"], row["r"], row["rows"], row["calls"]
            ));
        }
        checked += 1;
    }
    assert!(bad.is_empty(), "{name}:\n{}", bad.join("\n"));
    let cases = usize::try_from(header["cases"].as_u64().expect("cases")).expect("usize");
    common::assert_count(name, checked, cases);
}

#[test]
fn the_constants_are_the_reference_s() {
    let lines = common::jsonl("handler_write_review.jsonl");
    let c = &lines[0]["constants"];
    assert_eq!(c["secret_hint"], REVIEW_SECRET_HINT);
    assert_eq!(c["unsafe_hint"], REVIEW_UNSAFE_HINT);
    assert_eq!(c["review_issued"], bettermemory_core::review::REVIEW_ISSUED);
    assert_eq!(c["undeclared"], bettermemory_core::review::UNDECLARED);
}

/// The native reply of one row of the native file.
fn native(row: &Value, header: &Value) -> Value {
    match row["k"].as_str().expect("a kind") {
        "standing" => {
            let lines: Vec<PyValue> = row["lines"]
                .as_array()
                .expect("lines")
                .iter()
                .map(py)
                .collect();
            jv(&standing_reply(
                &lines,
                row["standing_write"].as_bool().expect("a bool"),
            ))
        }
        "page" => {
            let mut d = D::new(&Value::Null, header);
            let raw = py(&row["raw"]);
            let raw = (!row["raw"].is_null()).then_some(&raw);
            let page = questions_page(&mut d, raw);
            assert!(d.rows.is_empty(), "the questions page records no row");
            match page {
                Ok(page) => page.map_or(Value::Null, |p| jv(&p)),
                Err(AnswerFault::Teach(text)) => json!({"teach": s(&text)}),
                Err(other) => panic!("not a teaching error: {other:?}"),
            }
        }
        other => panic!("kind {other}"),
    }
}

#[test]
fn handler_write_review_native_every_case() {
    let name = "handler_write_review_native.jsonl";
    let lines = common::jsonl(name);
    let (header, rows) = lines.split_first().expect("a header");
    let stated: HashSet<&str> = header["stated_differences"]
        .as_object()
        .expect("stated differences")
        .keys()
        .map(String::as_str)
        .collect();
    let mut checked = 0;
    let mut differing = 0;
    let mut bad = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let got = native(row, header);
        if got != row["r"] {
            bad.push(format!("row {i}: got {got}\n  want {}", row["r"]));
        }
        if let Some(id) = row.get("difference") {
            let id = id.as_str().expect("an id");
            assert!(stated.contains(id), "row {i}: {id} is not stated");
            assert!(row.get("reference").is_some(), "row {i}: no reference");
            differing += 1;
        }
        checked += 1;
    }
    assert!(bad.is_empty(), "{name}:\n{}", bad.join("\n"));
    assert!(
        stated.is_empty() || differing > 0,
        "{name}: differences stated, none pinned"
    );
    let cases = usize::try_from(header["cases"].as_u64().expect("cases")).expect("usize");
    common::assert_count(name, checked, cases);
}

#[test]
fn the_native_constants_are_the_fixture_s() {
    let lines = common::jsonl("handler_write_review_native.jsonl");
    let c = &lines[0]["constants"];
    assert_eq!(c["standing_conflict_hint"], STANDING_CONFLICT_HINT);
    assert_eq!(c["standing_write_hint"], STANDING_WRITE_HINT);
    assert_eq!(c["questions_hint"], QUESTIONS_HINT);
    for hint in [STANDING_CONFLICT_HINT, STANDING_WRITE_HINT, QUESTIONS_HINT] {
        assert!(hint.len() <= 600, "{hint}");
        assert!(!hint.contains("review_id"), "{hint}");
    }
}
