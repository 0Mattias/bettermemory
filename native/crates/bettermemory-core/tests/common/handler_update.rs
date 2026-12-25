//! The stubs of `gen_handler_update`: the scripted reads (`guarded_ids`,
//! `answers`, `has_memory`) and the recorder, each logging its calls as
//! the generator's do, the record a row describes, and one row's answer.

use std::collections::HashSet;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::float_repr;
use bettermemory_core::handler_update::{
    answer_for, check_update_policy_with, check_update_request, dropped_supersedes, guarded_change,
    new_confidence, new_scopes, words_written, Acknowledge, Change, StandingRoster, UpdateError,
    UpdateReads, UpdateRequest, CONTROL_TOKEN_HINT,
};
use bettermemory_core::identity::Actor;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{
    Category, Confidence, LinkType, Memory, MemoryLink, RecordFields, Source,
};
use bettermemory_core::standing::ReadError;
use bettermemory_core::standing_guard::{GuardDeps, Held, Words};
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

/// A `V` text.
pub fn t(v: &Value) -> PyStr {
    match v {
        Value::String(s) => cps(s),
        _ => super::cps_of(&v["$cps"]),
    }
}

pub fn texts(v: &Value) -> Vec<PyStr> {
    v.as_array().expect("a list").iter().map(t).collect()
}

/// A `V` dict's value under `k`.
pub fn get<'a>(v: &'a Value, k: &str) -> &'a Value {
    v["$d"]
        .as_array()
        .expect("a dict")
        .iter()
        .find(|p| p[0] == k)
        .map_or(&Value::Null, |p| &p[1])
}

/// A Python value written as the generator's `V`.
pub fn w(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Str(s) => ws(s),
        PyValue::List(a) | PyValue::Tuple(a) => Value::Array(a.iter().map(w).collect()),
        PyValue::Dict(d) => {
            json!({"$d": d.iter().map(|(k, x)| json!([w(k), w(x)])).collect::<Vec<_>>()})
        }
        other => panic!("no V form for {other:?}"),
    }
}

pub fn ws(s: &[u32]) -> Value {
    match to_string(s) {
        Some(s) => json!(s),
        None => json!({ "$cps": s }),
    }
}

pub fn wl(items: &[PyStr]) -> Value {
    Value::Array(items.iter().map(|s| ws(s)).collect())
}

fn member<T: Copy>(members: &[(&str, T)], value: &str) -> T {
    members
        .iter()
        .find(|(v, _)| *v == value)
        .unwrap_or_else(|| panic!("no member {value}"))
        .1
}

pub fn links(v: &Value) -> Vec<MemoryLink> {
    v.as_array()
        .expect("links")
        .iter()
        .map(|p| MemoryLink {
            link_type: member(LinkType::MEMBERS, p[0].as_str().unwrap()),
            target_id: t(&p[1]),
            note: None,
        })
        .collect()
}

/// A record: `id`, `body`, `scopes`, `conf`, supersedes and other links.
pub fn record(
    id: &str,
    body: &str,
    scopes: &[&str],
    conf: Confidence,
    l: Vec<MemoryLink>,
) -> Memory {
    let at = DateTime::from_isoformat(&cps("2026-01-02T03:04:05+00:00")).expect("a time");
    Memory {
        fields: RecordFields {
            id: cps(id),
            created: at,
            updated: at,
            scopes: scopes.iter().map(|s| cps(s)).collect(),
            confidence: conf,
            source: Source::MEMBERS[0].1,
            body: cps(body),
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
        links: l,
        corroborations: "0".to_owned(),
        last_corroborated: None,
    }
}

/// The record a row's `ex` (or `up`) describes.
pub fn mem(v: &Value) -> Memory {
    let mut m = record(
        "",
        "",
        &[],
        member(Confidence::MEMBERS, get(v, "conf").as_str().unwrap()),
        links(get(v, "links")),
    );
    m.fields.id = t(get(v, "id"));
    m.fields.body = t(get(v, "body"));
    m.fields.scopes = texts(get(v, "scopes"));
    m
}

/// The scripted reads and the recorder, logging every call.
#[derive(Default)]
pub struct Stub {
    pub guarded: Vec<PyStr>,
    pub answers: Vec<(PyStr, Option<f64>)>,
    /// The ids the store holds, looked up in a hash set so a timed run
    /// measures the unit and not the stub.
    pub has: HashSet<PyStr>,
    pub log: Vec<Value>,
}

impl UpdateReads for Stub {
    fn guarded_ids(&mut self, ids: &[PyStr]) -> Result<Vec<PyStr>, ReadError> {
        self.log.push(json!(["ids", wl(ids)]));
        Ok(self.guarded.clone())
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
    type Error = ();
    fn guarded_ids(&mut self, _: &[PyStr]) -> Vec<PyStr> {
        unreachable!("the leaves read guarded_ids through UpdateReads")
    }
    fn asking(&mut self) -> bool {
        unreachable!("not read by the leaves")
    }
    fn caller(&mut self) -> Result<(Option<PyStr>, ()), ()> {
        unreachable!("not read by the leaves")
    }
    fn refusal_rows(&mut self, _: &[PyStr], _: &()) -> PyValue {
        unreachable!("not read by the leaves")
    }
    fn same_repository(&mut self, _: &[u32]) -> Vec<PyStr> {
        unreachable!("not read by the leaves")
    }
    fn words_seen(&mut self, _: &[u32]) -> bool {
        unreachable!("not read by the leaves")
    }
    fn words_hold(&mut self, _: &[u32], _: &[u32]) -> bool {
        unreachable!("not read by the leaves")
    }
    fn record_row(&mut self, kind: &str, fields: Vec<(&'static str, PyValue)>) {
        let d = PyValue::Dict(
            fields
                .into_iter()
                .map(|(k, v)| (PyValue::str(k), v))
                .collect(),
        );
        self.log.push(json!(["rec", kind, w(&d)]));
    }
}

/// A roster with its words and whether the change rests on them.
pub struct Roster {
    pub words: Option<Words>,
    pub rests: bool,
}

impl StandingRoster for Roster {
    fn words(&self) -> Option<&Words> {
        self.words.as_ref()
    }
    fn rests(&self) -> bool {
        self.rests
    }
}

/// A probability written as `repr`, or None.
pub fn prob(v: &Value) -> Option<f64> {
    v.as_str().map(|s| s.parse::<f64>().expect("a float repr"))
}

pub fn pr(p: Option<f64>) -> Value {
    p.map_or(Value::Null, |p| json!(float_repr::repr(p)))
}

pub fn err(e: UpdateError) -> Value {
    json!({"err": e.class.name(), "m": ws(&e.text)})
}

/// The stub a row's script describes.
pub fn stub(r: &Value) -> Stub {
    let answers = r["a"].as_array().map_or_else(Vec::new, |a| {
        a.iter().map(|p| (t(&p[0]), prob(&p[1]))).collect()
    });
    Stub {
        guarded: r.get("g").map_or_else(Vec::new, texts),
        answers,
        has: r
            .get("has")
            .map_or_else(HashSet::new, |v| texts(v).into_iter().collect()),
        log: Vec::new(),
    }
}

/// The standing argument of a `request` row.
pub fn standing_value(v: &Value) -> PyValue {
    let text = || v["v"].as_str().unwrap().to_owned();
    match v["t"].as_str().unwrap() {
        "float" => PyValue::Float(text().parse().unwrap()),
        "int" => PyValue::Int(text()),
        "bool" => PyValue::Bool(v["v"].as_bool().unwrap()),
        "str" => PyValue::str(&text()),
        "list" => PyValue::List(Vec::new()),
        other => panic!("no standing type {other}"),
    }
}

fn opt(v: &Value) -> Option<PyStr> {
    (!v.is_null()).then(|| t(v))
}

/// One row's answer and the calls it made, as the generator writes them.
pub fn run(r: &Value) -> (Value, Vec<Value>) {
    let mut s = stub(r);
    let o = match r["k"].as_str().unwrap() {
        "hint" => json!(CONTROL_TOKEN_HINT),
        "guarded" => {
            let ex = mem(&r["ex"]);
            let body = t(&r["body"]);
            let scopes = texts(&r["scopes"]);
            let l = links(&r["links"]);
            let change = Change {
                new_body: &body,
                new_scopes: &scopes,
                new_category: r["cat"].as_str().map(|c| member(Category::MEMBERS, c)),
                new_links: &l,
                standing_answer: prob(&r["p"]),
            };
            let (out, rule_s) = guarded_change(&mut s, &ex, &change).expect("scripted reads");
            json!([wl(&out), wl(&rule_s)])
        }
        "dropped" => wl(&dropped_supersedes(&mem(&r["ex"]), &mem(&r["up"]))),
        "words" => {
            let held = r["held"].as_array().map(|h| Held {
                door: t(&h[0]),
                records: texts(&h[1]),
                words: Words {
                    quote: t(&h[2]),
                    checked: h[3].as_bool().unwrap(),
                },
            });
            let roster = (!r["roster"].is_null()).then(|| {
                let words = get(&r["roster"], "words");
                Roster {
                    words: words.as_array().map(|w| Words {
                        quote: t(&w[0]),
                        checked: w[1].as_bool().unwrap(),
                    }),
                    rests: get(&r["roster"], "rests").as_bool().unwrap(),
                }
            });
            w(&words_written(&mut s, held.as_ref(), roster.as_ref(), None))
        }
        "answer_for" => {
            let ex = mem(&json!({"$d": [["id", "01M8A000000000000000000000"],
                ["body", "the body"], ["scopes", ["global"]], ["conf", "high"], ["links", []]]}));
            pr(answer_for(&mut s, &ex, prob(&r["p"])).expect("scripted reads"))
        }
        "policy" => {
            let fa: Vec<String> = r["fa"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect();
            let mk: Vec<String> = r["mk"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect();
            let a = |i: usize| r["ack"][i].as_bool().unwrap();
            let ack = Acknowledge {
                credential: a(0),
                transient: a(1),
                user_claim: a(2),
                truncation: a(3),
            };
            match check_update_policy_with(
                &mut s,
                r["ff"].as_bool().unwrap(),
                &fa,
                &|k| mk.iter().any(|m| m == k),
                &cps("01M8A000000000000000000000"),
                ack,
            ) {
                Ok(()) => Value::Null,
                Err(e) => err(e),
            }
        }
        "request" => {
            let content = opt(&r["content"]);
            let given = |i: usize| r["given"][i].as_bool().unwrap();
            let standing = r.get("standing").map(standing_value);
            let actor = r["actor"].as_array().map(|a| Actor {
                client: opt(&a[0]),
                client_version: None,
                model: opt(&a[1]),
                principal: None,
                session: None,
                sources: Vec::new(),
            });
            let request = UpdateRequest {
                content: content.as_deref(),
                scopes: given(0),
                confidence: given(1),
                category: given(2),
                links: given(3),
                standing: standing.as_ref(),
            };
            match check_update_request(&request, r["max"].as_i64().unwrap(), actor.as_ref()) {
                Ok((metadata_only, answer)) => json!([
                    metadata_only,
                    answer.map(|a| {
                        let PyValue::Float(p) = a.probability else {
                            panic!("a float")
                        };
                        json!([float_repr::repr(p), w(&a.source), w(&a.answered_by)])
                    })
                ]),
                Err(e) => err(e),
            }
        }
        "scopes" => {
            let scopes = r["scopes"].as_array().map(|_| texts(&r["scopes"]));
            match new_scopes(
                &mem(&r["ex"]),
                scopes.as_deref(),
                r["max"].as_i64().unwrap(),
                &texts(&r["allowed"]),
            ) {
                Ok(v) => wl(&v),
                Err(e) => err(e),
            }
        }
        "confidence" => match new_confidence(&mem(&r["ex"]), opt(&r["c"]).as_deref()) {
            Ok(c) => json!(c.value()),
            Err(e) => err(e),
        },
        other => panic!("no row kind {other}"),
    };
    (o, s.log)
}
