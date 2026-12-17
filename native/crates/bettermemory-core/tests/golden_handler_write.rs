//! Every case of `handler_write.jsonl` against `handler_write`: each
//! carried leaf of `memory_write` over a scripted `WriteDeps`, compared
//! on its answer, the recorder's rows and the collaborators' calls in
//! order; and the constants the header records.

mod common;

use std::collections::VecDeque;

use bettermemory_core::credentials::spans::CredentialMatch;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::durability::TransientMatch;
use bettermemory_core::handler_write::*;
use bettermemory_core::identity::Actor;
use bettermemory_core::origin_model::CapturedOrigin;
use bettermemory_core::policy::{check_overrides_with, PolicyRefusal};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{self, Category, Confidence, Source};
use bettermemory_core::scope_match::{EntryKind, ScopeMismatchEntry};
use bettermemory_core::search_dedup::SimilarHit;
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::write_gates::{GateContext, Reject, UserClaimHit};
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

fn os(text: &Option<PyStr>) -> Value {
    text.as_ref().map_or(Value::Null, |x| s(x))
}

fn texts(v: &Value) -> Vec<PyStr> {
    v.as_array().expect("a list").iter().map(t).collect()
}

fn leak(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

/// The generator's `_value`: JSON as a Python value.
fn py(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) if n.is_i64() => PyValue::Int(n.to_string()),
        Value::Number(n) => PyValue::Float(n.as_f64().expect("a float")),
        Value::String(x) => PyValue::Str(cps(x)),
        Value::Array(items) => PyValue::List(items.iter().map(py).collect()),
        Value::Object(o) if o.contains_key("tuple") => PyValue::Tuple(
            o["tuple"]
                .as_array()
                .expect("items")
                .iter()
                .map(py)
                .collect(),
        ),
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
        PyValue::List(x) => Value::Array(x.iter().map(jv).collect()),
        PyValue::Tuple(x) => json!({"tuple": x.iter().map(jv).collect::<Vec<_>>()}),
        PyValue::Dict(x) => {
            json!({"dict": x.iter().map(|(k, v)| json!([jv(k), jv(v)])).collect::<Vec<_>>()})
        }
        other => panic!("unexpected {other:?}"),
    }
}

fn failed(f: Failure) -> Value {
    match f {
        Failure::Value(text) => json!({"value": s(&text)}),
        Failure::Other(class) => json!({"raised": s(&class)}),
        other => panic!("unexpected failure {other:?}"),
    }
}

struct Batch(PyStr);

impl CaptureBatchId for Batch {
    fn batch(&self) -> PyStr {
        self.0.clone()
    }
}

struct Scripted<'a> {
    s: &'a Value,
    limits: WriteLimits,
    origins: VecDeque<Value>,
    calls: Vec<Value>,
    rows: Vec<Value>,
}

impl<'a> Scripted<'a> {
    fn new(s: &'a Value, header: &Value) -> Scripted<'a> {
        let l = &header["limits"];
        let int = |k: &str| l[k].as_i64().expect("an int");
        Scripted {
            s,
            limits: WriteLimits {
                allowed_scopes: texts(&l["allowed_scopes"]),
                max_content_bytes: int("max_content_bytes"),
                min_content_tokens: int("min_content_tokens"),
                max_scopes_per_write: int("max_scopes_per_write"),
            },
            origins: s["origins"].as_array().cloned().unwrap_or_default().into(),
            calls: Vec::new(),
            rows: Vec::new(),
        }
    }

    fn answer<T>(&self, key: &str, ok: impl Fn(&Value) -> T) -> Result<T, Failure> {
        let spec = &self.s[key];
        match spec.get("value") {
            Some(text) => Err(Failure::Value(t(text))),
            None => Ok(ok(&spec["ok"])),
        }
    }
}

fn origin(spec: &Value) -> Option<CapturedOrigin> {
    let o = spec.get("o")?;
    let mut c = CapturedOrigin::new(records::Origin {
        cwd: ot(&o[0]),
        repo: ot(&o[1]),
        branch: ot(&o[2]),
        worktree_root: ot(&o[3]),
        source: ot(&o[4]),
    });
    c.git_refusal = spec.get("refusal").and_then(ot);
    Some(c)
}

impl WriteDeps for Scripted<'_> {
    type Batch = Batch;
    type Caller = PyStr;

    fn record(
        &mut self,
        kind: &str,
        fields: PyValue,
    ) -> Result<(), bettermemory_core::store::exception::StoreException> {
        self.rows.push(json!([kind, jv(&fields)]));
        Ok(())
    }

    fn limits(&self) -> WriteLimits {
        self.limits.clone()
    }

    fn check_overrides(
        &self,
        tool: &str,
        force: bool,
        acknowledge: &dyn Fn(&str) -> bool,
    ) -> Result<(), PolicyRefusal> {
        let p = &self.s["policy"];
        let strs = |v: &Value| -> Vec<String> {
            v.as_array()
                .map(|a| a.iter().map(|x| x.as_str().unwrap().to_owned()).collect())
                .unwrap_or_default()
        };
        let managed = strs(&p[2]);
        check_overrides_with(
            p[0].as_bool().unwrap_or(false),
            &strs(&p[1]),
            &|k| managed.iter().any(|m| m == k),
            tool,
            force,
            acknowledge,
        )
    }

    fn batch_for_token(&mut self, token: &[u32]) -> (Option<Batch>, Option<PyStr>) {
        self.calls.push(json!(["batch_for_token", s(token)]));
        let pair = &self.s["token"];
        (ot(&pair[0]).map(Batch), ot(&pair[1]))
    }

    fn joined_by(
        &mut self,
        batch: &Batch,
        harness: Option<&[u32]>,
        server: &[u32],
    ) -> Option<PyStr> {
        let h = harness.map_or(Value::Null, s);
        self.calls
            .push(json!(["joined_by", s(&batch.0), h, s(server)]));
        ot(&self.s["joined"])
    }

    fn current_harness_session(&mut self) -> Option<PyStr> {
        self.calls.push(json!(["current_harness_session"]));
        match self.s["harness"].as_str() {
            Some("no-caller") | None => None,
            Some(h) => Some(cps(h)),
        }
    }

    fn current_actor(&mut self) -> Option<Actor> {
        self.calls.push(json!(["current_actor"]));
        let a = self.s.get("actor").filter(|a| !a.is_null())?;
        Some(Actor {
            client: ot(&a[0]),
            client_version: ot(&a[1]),
            model: ot(&a[2]),
            principal: ot(&a[3]),
            session: ot(&a[4]),
            sources: a[5]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| (t(&p[0]), t(&p[1])))
                .collect(),
        })
    }

    fn capture_origin(&mut self) -> Option<CapturedOrigin> {
        self.calls.push(json!(["capture_origin"]));
        origin(&self.origins.pop_front().expect("a scripted origin"))
    }

    fn follow_unsettled(&mut self, o: &CapturedOrigin) -> bool {
        self.calls
            .push(json!(["follow_unsettled", os(&o.origin.cwd)]));
        self.s["follow"].as_bool().expect("follow scripted")
    }

    fn payload_caller(&mut self, payload: &mut Payload<Batch, PyStr>) -> Result<(), Failure> {
        self.calls.push(json!(["payload_caller"]));
        if let Some(text) = self.s["caller"].as_str() {
            return Err(Failure::Value(cps(text)));
        }
        payload.caller.get_or_insert_with(|| cps("resolved"));
        Ok(())
    }

    fn validate_declared_claims(
        &mut self,
        claims: &[PyStr],
        root: Option<&[u32]>,
        surface: &str,
        refusal: Option<&[u32]>,
    ) -> Result<Vec<PyStr>, Failure> {
        let listed: Vec<Value> = claims.iter().map(|c| s(c)).collect();
        let r = |x: Option<&[u32]>| x.map_or(Value::Null, s);
        self.calls.push(json!([
            "validate_declared_claims",
            listed,
            r(root),
            surface,
            r(refusal)
        ]));
        self.answer("claims", texts)
    }

    fn validate_declared_supersedes(&mut self, ids: &[PyStr]) -> Result<Vec<PyValue>, Failure> {
        let listed: Vec<Value> = ids.iter().map(|c| s(c)).collect();
        self.calls
            .push(json!(["validate_declared_supersedes", listed]));
        self.answer("links", |v| v.as_array().unwrap().iter().map(py).collect())
    }

    fn record_corroboration(
        &mut self,
        id: &[u32],
        session: &[u32],
    ) -> Result<Option<PyValue>, PyStr> {
        self.calls
            .push(json!(["record_corroboration", s(id), s(session)]));
        let bump = &self.s["bump"];
        if let Some(text) = bump.get("raise") {
            return Err(t(text));
        }
        Ok((!bump["ok"].is_null()).then(|| py(&bump["ok"])))
    }
}

const FLAGS: [&str; 5] = [
    "force",
    "acknowledge_transient",
    "acknowledge_scope_mismatch",
    "acknowledge_credential",
    "acknowledge_user_claim",
];

fn flags(on: &Value) -> Flags {
    let names: Vec<&str> = on
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for n in &names {
        assert!(FLAGS.contains(n), "flag {n}");
    }
    let has = |n: &str| names.contains(&n);
    Flags {
        force: has("force"),
        acknowledge_transient: has("acknowledge_transient"),
        acknowledge_scope_mismatch: has("acknowledge_scope_mismatch"),
        acknowledge_credential: has("acknowledge_credential"),
        acknowledge_user_claim: has("acknowledge_user_claim"),
    }
}

fn member<T: PartialEq + Copy>(members: &[(&'static str, T)], v: T) -> Value {
    json!(members.iter().find(|(_, m)| *m == v).expect("a member").0)
}

fn payload_out(p: &Payload<Batch, PyStr>) -> Value {
    let mut keys = vec!["content", "scopes", "confidence", "source", "category"];
    let mut out = serde_json::Map::new();
    if let Some(c) = &p.capture {
        keys.push("capture");
        out.insert(
            "capture".into(),
            json!([
                s(&c.batch.0),
                os(&c.harness_session),
                os(&c.server_session),
                s(&c.joined_by)
            ]),
        );
    }
    keys.push("origin");
    if p.caller.is_some() {
        keys.push("caller");
    }
    keys.push("actor");
    if p.claims.is_some() {
        keys.push("claims");
    }
    if p.links.is_some() {
        keys.push("links");
    }
    let c = &p.checked;
    out.insert("keys".into(), json!(keys));
    out.insert("content".into(), s(&c.content));
    out.insert(
        "scopes".into(),
        Value::Array(c.scopes.iter().map(|x| s(x)).collect()),
    );
    out.insert(
        "confidence".into(),
        member(Confidence::MEMBERS, c.confidence),
    );
    out.insert("source".into(), member(Source::MEMBERS, c.source));
    out.insert("category".into(), member(Category::MEMBERS, c.category));
    let origin = p.origin.as_ref().map_or(Value::Null, |o| {
        let r = &o.origin;
        json!({"o": [os(&r.cwd), os(&r.repo), os(&r.branch), os(&r.worktree_root), os(&r.source)],
               "refusal": os(&o.git_refusal)})
    });
    out.insert("origin".into(), origin);
    out.insert("caller".into(), os(&p.caller));
    let actor = p.actor.as_ref().map_or(Value::Null, |a| {
        let sources: Vec<Value> = a.sources.iter().map(|(k, v)| json!([s(k), s(v)])).collect();
        json!([
            os(&a.client),
            os(&a.client_version),
            os(&a.model),
            os(&a.principal),
            os(&a.session),
            sources
        ])
    });
    out.insert("actor".into(), actor);
    let claims = p.claims.as_ref().map_or(Value::Null, |c| {
        Value::Array(c.iter().map(|x| s(x)).collect())
    });
    out.insert("claims".into(), claims);
    let links = p
        .links
        .as_ref()
        .map_or(Value::Null, |l| Value::Array(l.iter().map(jv).collect()));
    out.insert("links".into(), links);
    json!({"payload": Value::Object(out)})
}

fn hit(id: &Value) -> SimilarHit {
    let at = DateTime::from_isoformat(&cps("2026-01-02T03:04:05+00:00")).expect("dt");
    SimilarHit {
        id: t(id),
        scopes: vec![cps("projects:demo")],
        confidence: Confidence::High,
        snippet: cps("snippet"),
        similarity: 0.5,
        relevance: "medium",
        created: at,
        updated: at,
        removed_at: None,
        removed_reason: None,
    }
}

fn context(header: &Value, lists: &Value) -> GateContext {
    let h = &header["hits"];
    let mut gc = GateContext::new(cps("body"), vec![cps("projects:demo")], cps("fact"));
    for name in lists.as_array().unwrap() {
        let name = name.as_str().unwrap();
        let items = h[name].as_array().unwrap();
        match name {
            "transient_hits" => {
                gc.transient_hits = items
                    .iter()
                    .map(|i| TransientMatch {
                        marker: t(&i[0]),
                        snippet: t(&i[1]),
                    })
                    .collect()
            }
            "credential_hits" => {
                gc.credential_hits = items
                    .iter()
                    .map(|i| CredentialMatch {
                        kind: leak(i[0].as_str().unwrap()),
                        snippet: t(&i[1]),
                    })
                    .collect()
            }
            "user_claim_hits" => {
                gc.user_claim_hits = items
                    .iter()
                    .map(|i| UserClaimHit {
                        phrase: t(&i[0]),
                        sentence: t(&i[1]),
                    })
                    .collect()
            }
            "scope_mismatch_hits" => {
                gc.scope_mismatch_hits = items
                    .iter()
                    .map(|i| ScopeMismatchEntry {
                        kind: if i[0] == "project_name" {
                            EntryKind::ProjectName
                        } else {
                            EntryKind::ProjectRoot
                        },
                        evidence: t(&i[1]),
                        suggested_scope: t(&i[2]),
                    })
                    .collect()
            }
            "related" => gc.related = items.iter().map(hit).collect(),
            "removed_related" => gc.removed_related = items.iter().map(hit).collect(),
            other => panic!("list {other}"),
        }
    }
    gc
}

fn commit_out(c: &CommitArgs) -> Value {
    let ids = |hits: &[SimilarHit]| Value::Array(hits.iter().map(|h| s(&h.id)).collect());
    json!({
        "related": ids(&c.related),
        "removed_related": ids(&c.removed_related),
        "forced": c.forced,
        "acknowledged": c.acknowledged.iter().map(|x| s(x)).collect::<Vec<_>>(),
        "credentials_acknowledged": c.credentials_acknowledged,
        "user_claims_acknowledged": c.user_claims_acknowledged.iter().map(|x| s(x)).collect::<Vec<_>>(),
        "scope_mismatches_acknowledged": c.scope_mismatches_acknowledged,
    })
}

fn run(row: &Value, header: &Value) -> (Value, Value, Value) {
    let empty = json!({});
    let script = row.get("s").unwrap_or(&empty);
    let mut d = Scripted::new(script, header);
    let session = t(&header["session"]);
    let r = match row["k"].as_str().unwrap() {
        "token" => token_of(&t(&row["x"])).map_or(Value::Null, |x| s(&x)),
        "admit" => match admit_capture(&mut d, &session, &t(&row["token"]), &texts(&row["scopes"]))
        {
            Ok(Admission::Refused(v)) => json!({"refused": jv(&v)}),
            Ok(Admission::Joined(c)) => json!({"joined": [
                s(&c.batch.0), os(&c.harness_session), os(&c.server_session), s(&c.joined_by),
                c.review.as_ref().map_or(Value::Null, jv)]}),
            Err(f) => failed(f),
        },
        "policy" => match check_write_policy(&mut d, flags(&row["on"])) {
            Ok(()) => json!("ok"),
            Err(f) => failed(f),
        },
        "payload" => {
            let c = &row["call"];
            let (content, scopes) = (t(&c[0]), texts(&c[1]));
            let (confidence, source, category) = (t(&c[2]), t(&c[3]), t(&c[4]));
            let call = WriteCall {
                content: &content,
                scopes: &scopes,
                confidence: &confidence,
                source: &source,
                category: &category,
            };
            let captured = ot(&row["captured"]).map(|b| CaptureWrite {
                batch: Batch(b),
                harness_session: Some(cps("harness-1")),
                server_session: Some(session.clone()),
                joined_by: cps("stop_session"),
                review: None,
            });
            let claims = row["claims"].as_array().map(|_| texts(&row["claims"]));
            let sup = row["supersedes"]
                .as_array()
                .map(|_| texts(&row["supersedes"]));
            match write_payload(&mut d, call, captured, claims.as_deref(), sup.as_deref()) {
                Ok(p) => payload_out(&p),
                Err(f) => failed(f),
            }
        }
        "commit" => commit_out(&commit_args(
            &context(header, &row["lists"]),
            flags(&row["on"]),
        )),
        "hint" => {
            let mut response = py(&row["response"]);
            match capture_refusal_hint(&mut response) {
                Ok(()) => json!({"response": jv(&response)}),
                Err(f) => failed(f),
            }
        }
        "corroborate" => {
            let event_kwargs = row["event"]["dict"]
                .as_array()
                .expect("pairs")
                .iter()
                .map(|p| (leak(p[0].as_str().expect("a key")), py(&p[1])))
                .collect();
            let mut result = Reject {
                response: py(&row["response"]),
                event_kwargs,
            };
            match corroborate_duplicate(&mut d, &session, &mut result) {
                Ok(warning) => {
                    let event: Vec<Value> = result
                        .event_kwargs
                        .iter()
                        .map(|(k, v)| json!([k, jv(v)]))
                        .collect();
                    json!({"response": jv(&result.response), "event": {"dict": event}, "warning": os(&warning)})
                }
                Err(f) => failed(f),
            }
        }
        other => panic!("kind {other}"),
    };
    (r, Value::Array(d.rows), Value::Array(d.calls))
}

#[test]
fn handler_write_every_case() {
    let name = "handler_write.jsonl";
    let lines = common::jsonl(name);
    let (header, rows) = lines.split_first().expect("a header");
    let mut checked = 0;
    let mut bad = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let (r, recorded, calls) = run(row, header);
        let want_rows = row.get("rows").cloned().unwrap_or(json!([]));
        let want_calls = row.get("calls").cloned().unwrap_or(json!([]));
        if r != row["r"] || recorded != want_rows || calls != want_calls {
            bad.push(format!(
                "row {i} ({}): got r={r} rows={recorded} calls={calls}\n  want r={} rows={want_rows} calls={want_calls}",
                row["k"], row["r"]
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
    let lines = common::jsonl("handler_write.jsonl");
    let c = &lines[0]["constants"];
    assert_eq!(c["acknowledgeable"], json!(ACKNOWLEDGEABLE));
    assert_eq!(c["end_capture"], END_CAPTURE);
    assert_eq!(c["source_prefix"], SOURCE_PREFIX);
    assert_eq!(
        c["rules"],
        json!([TOKEN_UNKNOWN, BATCH_CLOSED, BATCH_EXPIRED])
    );
    let pairs = |table: &[(&str, &str)]| {
        json!(table.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>())
    };
    assert_eq!(c["token_hints"], pairs(&CAPTURE_TOKEN_HINTS));
    assert_eq!(c["refusal_hints"], pairs(&CAPTURE_REFUSAL_HINTS));
}
