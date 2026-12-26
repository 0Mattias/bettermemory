//! Every case of `handler_update_edit.jsonl`,
//! `handler_update_edit_unicode.jsonl` and `handler_update_edit_python.jsonl`
//! (the unhashable link type's `TypeError` text, gated on the Python
//! release) against `handler_update_edit`:
//! each row's answer and every call it made to the scripted reads, the
//! standing switch and the guard's collaborators, in order.

mod common;

use std::collections::HashSet;

use bettermemory_core::credentials::find_credential_markers;
use bettermemory_core::handler_update::{Acknowledge, Change, UpdateError, UpdateReads};
use bettermemory_core::handler_update_edit::{
    asks_standing, gate_body_edit, guard_change, new_category, new_links, parse_link, EditError,
    LINK_FORMAT, ROW,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Category, Confidence, LinkType, Memory, MemoryLink};
use bettermemory_core::standing::ReadError;
use bettermemory_core::standing_guard::{GuardDeps, GuardError};
use bettermemory_core::unicode::{cps, to_string};
use common::handler_update::{get, record};
use common::parity::Ledger;
use serde_json::{json, Value};

/// A text: plain, `{"$cps": [...]}` or `{"$p": [...]}`.
fn t(v: &Value) -> PyStr {
    match v {
        Value::String(s) => cps(s),
        _ if v.get("$p").is_some() => v["$p"].as_array().unwrap().iter().flat_map(t).collect(),
        _ => common::cps_of(&v["$cps"]),
    }
}

fn opt(v: &Value) -> Option<PyStr> {
    (!v.is_null()).then(|| t(v))
}

fn texts(v: &Value) -> Vec<PyStr> {
    v.as_array().expect("a list").iter().map(t).collect()
}

/// A link entry written by `J` (a tuple as `{"$t": [...]}`).
fn py(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => PyValue::Int(n.to_string()),
        Value::String(s) => PyValue::str(s),
        Value::Array(a) => PyValue::List(a.iter().map(py).collect()),
        Value::Object(o) => {
            if let Some(f) = o.get("$f") {
                PyValue::Float(f.as_str().unwrap().parse().unwrap())
            } else if let Some(items) = o.get("$t") {
                PyValue::Tuple(items.as_array().unwrap().iter().map(py).collect())
            } else if let Some(d) = o.get("$d") {
                let pairs = d.as_array().unwrap();
                PyValue::Dict(pairs.iter().map(|p| (py(&p[0]), py(&p[1]))).collect())
            } else {
                PyValue::Str(t(v))
            }
        }
    }
}

fn ws(s: &[u32]) -> Value {
    match to_string(s) {
        Some(s) => json!(s),
        None => json!({ "$cps": s }),
    }
}

/// A body as `C` writes it.
fn wc(s: &[u32]) -> Value {
    if find_credential_markers(s).is_empty() {
        return ws(s);
    }
    let pieces: Vec<Value> = s.chunks(8).map(ws).collect();
    json!({ "$p": pieces })
}

fn wl(items: &[PyStr]) -> Value {
    Value::Array(items.iter().map(|s| ws(s)).collect())
}

/// A Python value written as `V`.
fn w(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(n) => serde_json::from_str(n).expect("an int"),
        PyValue::Str(s) => ws(s),
        PyValue::List(a) | PyValue::Tuple(a) => Value::Array(a.iter().map(w).collect()),
        PyValue::Dict(d) => {
            json!({"$d": d.iter().map(|(k, x)| json!([w(k), w(x)])).collect::<Vec<_>>()})
        }
        other => panic!("no V form for {other:?}"),
    }
}

fn wlink(l: &MemoryLink) -> Value {
    json!([
        l.link_type.value(),
        ws(&l.target_id),
        l.note.as_deref().map_or(Value::Null, ws)
    ])
}

fn err(e: &UpdateError, want: &Value) -> Value {
    let mut out = json!({"err": e.class.name()});
    if want.get("m").is_some() {
        out["m"] = ws(&e.text);
    }
    out
}

fn member<T: Copy>(members: &[(&str, T)], value: &str) -> T {
    members
        .iter()
        .find(|(v, _)| *v == value)
        .expect("a member")
        .1
}

fn category(v: &Value) -> Option<Category> {
    v.as_str().map(|c| member(Category::MEMBERS, c))
}

fn link_list(v: &Value) -> Vec<MemoryLink> {
    v.as_array()
        .expect("links")
        .iter()
        .map(|p| MemoryLink {
            link_type: member(LinkType::MEMBERS, p[0].as_str().unwrap()),
            target_id: t(&p[1]),
            note: p.get(2).and_then(opt),
        })
        .collect()
}

const R: &str = "01M8A000000000000000000000";

fn mem(body: &[u32], cat: Option<Category>, scopes: &[PyStr], links: Vec<MemoryLink>) -> Memory {
    let mut m = record(R, "", &[], Confidence::High, links);
    m.fields.body = body.to_vec();
    m.fields.scopes = scopes.to_vec();
    m.fields.category = cat;
    m
}

fn global() -> Vec<PyStr> {
    vec![cps("global")]
}

fn prob(v: &Value) -> Option<f64> {
    v.as_str().map(|s| s.parse().expect("a float repr"))
}

/// The scripted reads, switch and guard collaborators, logging each call.
#[derive(Default)]
struct Stub {
    guarded: HashSet<PyStr>,
    answers: Vec<(PyStr, Option<f64>)>,
    has: HashSet<PyStr>,
    asking: bool,
    caller: Option<Result<Option<PyStr>, PyStr>>,
    seen: bool,
    holds: bool,
    log: Vec<Value>,
}

impl Stub {
    fn ids(&mut self, ids: &[PyStr]) -> Vec<PyStr> {
        self.log.push(json!(["ids", wl(ids)]));
        ids.iter()
            .filter(|i| self.guarded.contains(*i))
            .cloned()
            .collect()
    }
}

impl UpdateReads for Stub {
    fn guarded_ids(&mut self, ids: &[PyStr]) -> Result<Vec<PyStr>, ReadError> {
        Ok(self.ids(ids))
    }
    fn answers(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, Option<f64>)>, ReadError> {
        self.log.push(json!(["answers", wl(ids)]));
        Ok(self.answers.clone())
    }
    fn has_memory(&mut self, id: &[u32]) -> Result<bool, ReadError> {
        self.log.push(json!(["has", ws(id)]));
        Ok(self.has.contains(id))
    }
}

impl GuardDeps for Stub {
    type Caller = ();
    type Error = PyStr;
    fn guarded_ids(&mut self, ids: &[PyStr]) -> Vec<PyStr> {
        self.ids(ids)
    }
    fn asking(&mut self) -> bool {
        self.log.push(json!(["asking"]));
        self.asking
    }
    fn caller(&mut self) -> Result<(Option<PyStr>, ()), PyStr> {
        self.log.push(json!(["caller"]));
        self.caller
            .clone()
            .expect("a scripted caller")
            .map(|co| (co, ()))
    }
    fn refusal_rows(&mut self, ids: &[PyStr], _: &()) -> PyValue {
        self.log.push(json!(["rows", wl(ids)]));
        let row = |i: &PyStr| PyValue::Dict(vec![(PyValue::str("id"), PyValue::Str(i.clone()))]);
        PyValue::List(ids.iter().map(row).collect())
    }
    fn same_repository(&mut self, checkout: &[u32]) -> Vec<PyStr> {
        vec![checkout.to_vec()]
    }
    fn words_seen(&mut self, checkout: &[u32]) -> bool {
        self.log.push(json!(["seen", ws(checkout)]));
        self.seen
    }
    fn words_hold(&mut self, checkout: &[u32], quote: &[u32]) -> bool {
        self.log.push(json!(["holds", ws(checkout), ws(quote)]));
        self.holds
    }
    fn record_row(&mut self, _: &str, _: Vec<(&'static str, PyValue)>) {
        unreachable!("the unit writes no row")
    }
}

fn ack(v: &Value) -> Acknowledge {
    let a = |i: usize| v[i].as_bool().unwrap();
    Acknowledge {
        credential: a(0),
        transient: a(1),
        user_claim: a(2),
        truncation: a(3),
    }
}

fn guard_row(r: &Value, s: &mut Stub) -> Value {
    let ex = &r["ex"];
    s.guarded = texts(&r["g"]).into_iter().collect();
    s.answers = r["a"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (t(&p[0]), prob(&p[1])))
        .collect();
    s.has = texts(&r["has"]).into_iter().collect();
    s.asking = r["asking"].as_bool().unwrap();
    let caller = &r["caller"];
    s.caller = Some(match get(caller, "raise") {
        Value::Null => Ok(opt(get(caller, "co"))),
        text => Err(t(text)),
    });
    s.seen = r["seen"].as_bool().unwrap();
    s.holds = r["holds"].as_bool().unwrap();
    let existing = mem(
        &t(get(ex, "body")),
        category(get(ex, "cat")),
        &texts(get(ex, "scopes")),
        link_list(get(ex, "links")),
    );
    let body = t(&r["body"]);
    let scopes = texts(&r["scopes"]);
    let links = link_list(&r["links"]);
    let change = Change {
        new_body: &body,
        new_scopes: &scopes,
        new_category: category(&r["cat"]),
        new_links: &links,
        standing_answer: prob(&r["p"]),
    };
    let said = opt(&r["said"]);
    match guard_change(s, &existing, &change, said.as_deref()) {
        Ok((refusal, held)) => json!([
            refusal.as_ref().map_or(Value::Null, w),
            held.map_or(Value::Null, |h| json!([
                ws(&h.door),
                wl(&h.records),
                ws(&h.words.quote),
                h.words.checked
            ]))
        ]),
        Err(EditError::Guard(GuardError::Value(m))) => json!({"err": "ValueError", "m": ws(&m)}),
        Err(EditError::Guard(GuardError::Caller(m))) => json!({"err": "caller", "m": ws(&m)}),
        Err(other) => panic!("an unscripted error {other:?}"),
    }
}

/// One row's answer and the calls it made.
fn run(r: &Value) -> (Value, Vec<Value>) {
    let mut s = Stub::default();
    let o = match r["k"].as_str().unwrap() {
        "row" => json!(ROW),
        "format" => json!(LINK_FORMAT),
        "category" => {
            let ex = mem(&cps("b"), category(&r["ex"]), &global(), Vec::new());
            match new_category(&ex, opt(&r["c"]).as_deref()) {
                Ok(c) => c.map_or(Value::Null, |c| json!(c.value())),
                Err(e) => err(&e, &r["o"]),
            }
        }
        "gate" => {
            let mut ex = mem(&t(&r["old"]), category(&r["ex"]), &global(), Vec::new());
            ex.fields.scopes = r["had"].as_array().unwrap().iter().map(t).collect();
            let content = opt(&r["content"]);
            let scopes: Vec<_> = r["scopes"].as_array().unwrap().iter().map(t).collect();
            let edit = gate_body_edit::<()>(
                &ex,
                content.as_deref(),
                &scopes,
                category(&r["cat"]),
                ack(&r["ack"]),
            )
            .expect("the detectors answer");
            json!([
                wc(&edit.body),
                edit.refusal.as_ref().map_or(Value::Null, w),
                wl(&edit.credentials_acknowledged),
                wl(&edit.user_claims_acknowledged),
                edit.truncation_acknowledged,
                wl(&edit.markers_acknowledged)
            ])
        }
        "link" => {
            let i = r["i"].as_u64().unwrap() as usize;
            match parse_link(i, &py(&r["e"])) {
                Ok(l) => wlink(&l),
                Err(e) => err(&e, &r["o"]),
            }
        }
        "links" => {
            let ex = mem(&cps("b"), None, &global(), link_list(&r["ex"]));
            let entries: Option<Vec<PyValue>> = match r.get("n") {
                Some(n) => Some(
                    (1..=n.as_u64().unwrap())
                        .map(|i| {
                            PyValue::Dict(vec![
                                (PyValue::str("type"), PyValue::str("supersedes")),
                                (
                                    PyValue::str("target_id"),
                                    PyValue::str(&format!("01M8A{i:021}")),
                                ),
                            ])
                        })
                        .collect(),
                ),
                None => r["l"].as_array().map(|a| a.iter().map(py).collect()),
            };
            match new_links(&t(&r["id"]), &ex, entries.as_deref()) {
                Ok(l) => Value::Array(l.iter().map(wlink).collect()),
                Err(e) => err(&e, &r["o"]),
            }
        }
        "guard" => guard_row(r, &mut s),
        "asks" => {
            s.asking = r["asking"].as_bool().unwrap();
            let ex = mem(&t(&r["old"]), None, &global(), Vec::new());
            json!(asks_standing(&mut s, &ex, &t(&r["new"]), prob(&r["p"])))
        }
        other => panic!("no row kind {other}"),
    };
    (o, s.log)
}

fn every_case(name: &str, kinds_wanted: usize) {
    let all = common::jsonl(name);
    let rows = &all[1..];
    assert_eq!(all[0]["cases"].as_u64(), Some(rows.len() as u64));
    let ledger = Ledger::new("golden_handler_update_edit", name);
    let mut failures = Vec::new();
    let mut kinds = std::collections::BTreeSet::new();
    for (i, r) in rows.iter().enumerate() {
        kinds.insert(r["k"].as_str().unwrap().to_owned());
        let (o, log) = run(r);
        let want_log = r.get("log").cloned().unwrap_or(Value::Array(Vec::new()));
        if o != r["o"] || Value::Array(log.clone()) != want_log {
            failures.push(format!(
                "#{i} {}: native {o} {log:?}\n reference {} {want_log}",
                r["k"], r["o"]
            ));
        }
    }
    assert!(!rows.is_empty());
    assert_eq!(
        kinds.len(),
        kinds_wanted,
        "every kind of row is present: {kinds:?}"
    );
    ledger.settle(rows.len(), &failures);
}

#[test]
fn handler_update_edit_every_case() {
    every_case("handler_update_edit.jsonl", 8);
}

#[test]
fn handler_update_edit_unicode_every_case() {
    every_case("handler_update_edit_unicode.jsonl", 1);
}

/// Each row is the unhashable link type's `TypeError` with CPython
/// 3.13.13's text, which the native build gives under every release.
#[test]
fn handler_update_edit_python_every_case() {
    every_case("handler_update_edit_python.jsonl", 1);
    let all = common::jsonl("handler_update_edit_python.jsonl");
    for r in &all[1..] {
        assert_eq!(r["o"]["err"], "TypeError", "{r}");
        let m = r["o"]["m"].as_str().expect("the text is pinned");
        assert!(m.starts_with("unhashable type: '"), "3.13.13's text: {m}");
    }
}
