//! What the write-gate tests share: the fixtures' encoding of a context,
//! a result and the context's lists (`gen_write_gates.py`), a recording
//! scope store, and deps over it with a table probe.

use bettermemory_core::control_tokens::Hit;
use bettermemory_core::credentials::spans::CredentialMatch;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::durability::TransientMatch;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Confidence, Memory, Origin, RecordFields, Source};
use bettermemory_core::scope_match::detect::{
    ComputedScopes, ScopeGroup, ScopeMemoKey, ScopeStore, ScopesAndRoots,
};
use bettermemory_core::scope_match::{EntryKind, Probe, ScopeError, ScopeMismatchEntry};
use bettermemory_core::write_gates::{
    ControlTokenGate, CredentialGate, GateContext, GateDeps, GateError, GateResult,
    ScopeMismatchGate, TransientGate, UserClaimHit, WriteGate,
};
use serde_json::{json, Value};

pub fn cps(t: &str) -> PyStr {
    t.chars().map(u32::from).collect()
}

/// A text of the fixture: a string, `{"cps": [...]}`, or a body in
/// `{"pieces": [...]}`, joined.
pub fn s(v: &Value) -> PyStr {
    match v {
        Value::String(t) => cps(t),
        Value::Object(o) if o.contains_key("pieces") => o["pieces"]
            .as_array()
            .expect("pieces")
            .iter()
            .flat_map(|p| cps(p.as_str().expect("a piece")))
            .collect(),
        Value::Object(o) => o["cps"]
            .as_array()
            .expect("cps")
            .iter()
            .map(|c| u32::try_from(c.as_u64().expect("code point")).expect("u32"))
            .collect(),
        other => panic!("not a text: {other}"),
    }
}

/// The generator's `_s`.
pub fn text(t: &[u32]) -> Value {
    let plain: Option<String> = t.iter().map(|&c| char::from_u32(c)).collect();
    match plain {
        Some(p) if !p.contains("\\\\") => Value::String(p),
        _ => json!({ "cps": t }),
    }
}

pub fn texts(v: &Value) -> Vec<PyStr> {
    v.as_array().expect("texts").iter().map(s).collect()
}

/// The generator's `_v`: a text, a bool, a list, or `{"dict": pairs}`.
pub fn value(v: &PyValue) -> Value {
    match v {
        PyValue::Str(t) => text(t),
        PyValue::Bool(b) => Value::Bool(*b),
        PyValue::List(items) => Value::Array(items.iter().map(value).collect()),
        PyValue::Dict(pairs) => json!({
            "dict": pairs.iter().map(|(k, x)| json!([value(k), value(x)])).collect::<Vec<_>>()
        }),
        other => panic!("not a value a gate answers: {other:?}"),
    }
}

fn leak(t: &str) -> &'static str {
    Box::leak(t.to_owned().into_boxed_str())
}

fn entry_kind(t: &str) -> EntryKind {
    match t {
        "project_name" => EntryKind::ProjectName,
        "project_root" => EntryKind::ProjectRoot,
        other => panic!("no entry kind {other}"),
    }
}

/// A row's context: its body, scopes, flags and `pre` lists.
pub fn context(row: &Value) -> GateContext {
    let mut gc = GateContext::new(s(&row["body"]), texts(&row["scopes"]), cps("fact"));
    for flag in row["on"].as_array().expect("on") {
        match flag.as_str().expect("a flag") {
            "force" => gc.force = true,
            "acknowledge_transient" => gc.acknowledge_transient = true,
            "acknowledge_scope_mismatch" => gc.acknowledge_scope_mismatch = true,
            "acknowledge_credential" => gc.acknowledge_credential = true,
            "acknowledge_user_claim" => gc.acknowledge_user_claim = true,
            other => panic!("no flag {other}"),
        }
    }
    let pre = row["pre"].as_object().expect("pre");
    for (name, items) in pre {
        let items = items.as_array().expect("items");
        match name.as_str() {
            "credential_hits" => {
                gc.credential_hits = items
                    .iter()
                    .map(|i| CredentialMatch {
                        kind: leak(i[0].as_str().expect("kind")),
                        snippet: s(&i[1]),
                    })
                    .collect();
            }
            "transient_hits" => {
                gc.transient_hits = items
                    .iter()
                    .map(|i| TransientMatch {
                        marker: s(&i[0]),
                        snippet: s(&i[1]),
                    })
                    .collect();
            }
            "scope_mismatch_hits" => {
                gc.scope_mismatch_hits = items
                    .iter()
                    .map(|i| ScopeMismatchEntry {
                        kind: entry_kind(i[0].as_str().expect("kind")),
                        evidence: s(&i[1]),
                        suggested_scope: s(&i[2]),
                    })
                    .collect();
            }
            "user_claim_hits" => {
                gc.user_claim_hits = items
                    .iter()
                    .map(|i| UserClaimHit {
                        phrase: s(&i[0]),
                        sentence: s(&i[1]),
                    })
                    .collect();
            }
            other => panic!("no list {other}"),
        }
    }
    gc
}

/// The generator's `_ctx`.
pub fn ctx_out(gc: &GateContext) -> Value {
    json!({
        "credential_hits": gc.credential_hits.iter()
            .map(|h| json!([h.kind, text(&h.snippet)])).collect::<Vec<_>>(),
        "transient_hits": gc.transient_hits.iter()
            .map(|h| json!([text(&h.marker), text(&h.snippet)])).collect::<Vec<_>>(),
        "scope_mismatch_hits": gc.scope_mismatch_hits.iter()
            .map(|m| json!([m.kind.as_str(), text(&m.evidence), text(&m.suggested_scope)]))
            .collect::<Vec<_>>(),
        "user_claim_hits": gc.user_claim_hits.iter()
            .map(|h| json!([text(&h.phrase), text(&h.sentence)])).collect::<Vec<_>>(),
        "related": gc.related.len(),
        "removed_related": gc.removed_related.len(),
        "active_snapshot": gc.active_snapshot.as_ref().map(|_| "set"),
    })
}

/// The generator's `_result`.
pub fn result_out(got: Result<GateResult, GateError>) -> Value {
    match got {
        Ok(GateResult::Continue) => json!("continue"),
        Ok(GateResult::Reject(r)) => json!({
            "response": value(&r.response),
            "event": r.event_kwargs.iter().map(|(k, v)| json!([k, value(v)])).collect::<Vec<_>>(),
        }),
        Err(GateError::Scope(ScopeError::Home(_))) => json!({"raise": "RuntimeError"}),
        Err(GateError::Scope(ScopeError::Index)) => json!({"raise": "IndexError"}),
        Err(e) => panic!("not an answer of the reference: {e:?}"),
    }
}

/// `ControlTokenHit.to_dict()` as the fixture writes it.
pub fn hit_out(h: &Hit) -> Value {
    json!({"dict": [["kind", h.kind], ["token", text(&h.token)]]})
}

/// The generator's `_Store`: logs each call; keeps every answer but None
/// while `mark` holds, none without it.
#[derive(Default)]
pub struct Recording {
    pub groups: Option<Vec<ScopeGroup>>,
    pub records: Vec<Memory>,
    pub mark: bool,
    pub held: Vec<(ScopeMemoKey, ScopesAndRoots)>,
    pub log: Vec<String>,
}

impl ScopeStore for Recording {
    fn digest_scope_groups(&mut self) -> Option<Vec<ScopeGroup>> {
        self.log.push("groups".to_owned());
        self.groups.clone()
    }

    fn digest_memo(
        &mut self,
        key: &ScopeMemoKey,
        compute: &mut dyn FnMut(&mut Self) -> ComputedScopes,
    ) -> ComputedScopes {
        self.log.push(format!("memo {}", key.as_str()));
        if !self.mark {
            return compute(self);
        }
        if let Some((_, held)) = self.held.iter().find(|(k, _)| k == key) {
            return Ok(Some(held.clone()));
        }
        let answer = compute(self)?;
        if let Some(kept) = &answer {
            self.held.push((*key, kept.clone()));
        }
        Ok(answer)
    }

    fn load_all(&mut self) -> Vec<Memory> {
        self.log.push("load_all".to_owned());
        self.records.clone()
    }
}

/// A record with only `scopes` and `origin.cwd` read: `[scopes]` (no
/// origin), `[scopes, null]` (no cwd) or `[scopes, cwd]`.
pub fn memory(rec: &Value) -> Memory {
    let origin = rec.get(1).map(|cwd| Origin {
        cwd: (!cwd.is_null()).then(|| s(cwd)),
        repo: None,
        branch: None,
        worktree_root: None,
        source: None,
    });
    let at = DateTime::from_isoformat(&cps("2024-03-01T12:00:00+00:00")).expect("an isoformat");
    Memory {
        fields: RecordFields {
            id: cps("01J00000000000000000000000"),
            created: at,
            updated: at,
            scopes: texts(&rec[0]),
            confidence: Confidence::MEMBERS[0].1,
            source: Source::MEMBERS[0].1,
            body: cps("b"),
            origin,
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
        },
        links: Vec::new(),
        corroborations: "0".to_owned(),
        last_corroborated: None,
    }
}

/// Deps over a store, a home and a probe table that logs every path.
#[derive(Default)]
pub struct Deps {
    pub store: Recording,
    pub home: Option<PyStr>,
    pub folds: Vec<PyStr>,
    pub probes: Vec<PyStr>,
}

impl GateDeps for Deps {
    type Store = Recording;

    fn with_scope_world<R>(
        &mut self,
        f: impl FnOnce(&mut Recording, Option<&[u32]>, &mut Probe<'_>) -> R,
    ) -> R {
        let folds = &self.folds;
        let probes = &mut self.probes;
        let mut probe = |path: &[u32]| -> Result<bool, ScopeError> {
            probes.push(path.to_vec());
            Ok(folds.iter().any(|f| f == path))
        };
        f(&mut self.store, self.home.as_deref(), &mut probe)
    }
}

/// A row's deps: its store, home and folds (the body rows hold none).
pub fn deps(row: &Value) -> Deps {
    let mut d = Deps::default();
    if let Some(store) = row.get("store") {
        d.store.groups = store["groups"].as_array().map(|gs| {
            gs.iter()
                .map(|g| (texts(&g[0]), s(&g[1]), g[2].as_u64().expect("count")))
                .collect()
        });
        d.store.records = store["records"]
            .as_array()
            .expect("records")
            .iter()
            .map(memory)
            .collect();
        d.store.mark = store["mark"].as_bool().expect("mark");
        d.home = (!row["home"].is_null()).then(|| s(&row["home"]));
        d.folds = texts(&row["folds"]);
    }
    d
}

/// Runs the row's gate.
pub fn evaluate(gate: &str, d: &mut Deps, gc: &mut GateContext) -> Result<GateResult, GateError> {
    match gate {
        "credential" => CredentialGate.evaluate(d, gc),
        "control" => ControlTokenGate.evaluate(d, gc),
        "transient" => TransientGate.evaluate(d, gc),
        "scope" => ScopeMismatchGate.evaluate(d, gc),
        other => panic!("no gate {other}"),
    }
}

/// Checks one row: the result and the context's lists, and for a scope
/// row the store's calls and the paths probed (sorted). Answers the
/// differences found, as text.
pub fn check(row: &Value) -> Vec<String> {
    let mut d = deps(row);
    let mut gc = context(row);
    let gate = row["g"].as_str().expect("a gate");
    let got = result_out(evaluate(gate, &mut d, &mut gc));
    let mut bad = Vec::new();
    let mut cmp = |what: &str, got: Value, want: &Value| {
        if &got != want {
            bad.push(format!("{what}: got {got}, want {want}"));
        }
    };
    cmp("r", got, &row["r"]);
    cmp("ctx", ctx_out(&gc), &row["ctx"]);
    if gate == "scope" {
        cmp("log", json!(d.store.log), &row["log"]);
        let mut probes = d.probes.clone();
        probes.sort();
        cmp(
            "probes",
            Value::Array(probes.iter().map(|p| text(p)).collect()),
            &row["probes"],
        );
    }
    bad
}
