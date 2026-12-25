//! What the write-gate tests share: the fixtures' encoding of a context,
//! a result and the context's lists (`gen_write_gates.py`), a recording
//! scope store, and deps over it with a table probe, recorded dedup hits
//! and a recorded undone set.

use std::collections::BTreeSet;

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
use bettermemory_core::search_dedup::{DedupError, SimilarHit};
use bettermemory_core::write_gates::{
    apply_write_gates, write_gates, CaptureBatch, CaptureRulesGate, ControlTokenGate,
    CredentialGate, DedupActiveGate, DedupTombstoneGate, GateContext, GateDeps, GateError,
    GateResult, PreviouslyUndoneGate, ScopeMismatchGate, TransientGate, UserClaimGate,
    UserClaimHit, WriteGate,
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
        PyValue::Int(i) => json!(i.parse::<i64>().expect("an int")),
        PyValue::Float(f) => json!(f),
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

/// The generator's `_hit`: a `SimilarHit` from `[id, relevance,
/// similarity]`, the rest following from the id.
pub fn hit(spec: &Value) -> SimilarHit {
    let id = s(&spec[0]);
    let relevance = leak(spec[1].as_str().expect("relevance"));
    let at = |t: &str| DateTime::from_isoformat(&cps(t)).expect("an isoformat");
    let removed = relevance.ends_with("-removed");
    let mut reason = cps("obsolete ");
    reason.extend(&id);
    let mut snippet = cps("snippet of ");
    snippet.extend(&id);
    SimilarHit {
        scopes: vec![cps("projects:demo")],
        confidence: Confidence::High,
        snippet,
        similarity: spec[2]
            .as_str()
            .expect("similarity")
            .parse()
            .expect("a float"),
        relevance,
        created: at("2024-03-01T12:00:00+00:00"),
        updated: at("2024-03-01T12:00:00+00:00"),
        removed_at: removed.then(|| at("2024-04-01T09:30:00+00:00")),
        removed_reason: removed.then_some(reason),
        id,
    }
}

/// Recorded dedup hits, or the error recorded in their place.
pub fn hits(v: &Value) -> Result<Vec<SimilarHit>, DedupError> {
    match v.get("raise").and_then(Value::as_str) {
        Some("KeyError") => Err(DedupError::MissingKey(cps("recorded"))),
        Some("TypeError") => Err(DedupError::NaiveAware),
        Some(other) => panic!("no recorded error {other}"),
        None => Ok(v.as_array().expect("hits").iter().map(hit).collect()),
    }
}

/// A row's context: its body, scopes, category, batch, flags and `pre`
/// lists.
pub fn context(row: &Value) -> GateContext {
    let category = row.get("cat").and_then(Value::as_str).unwrap_or("fact");
    let mut gc = GateContext::new(s(&row["body"]), texts(&row["scopes"]), cps(category));
    if let Some(batch) = row.get("batch").and_then(Value::as_str) {
        gc.capture = Some(CaptureBatch(Box::new(cps(batch))));
    }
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
            "related" => gc.related = items.iter().map(hit).collect(),
            "removed_related" => gc.removed_related = items.iter().map(hit).collect(),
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
        Err(GateError::Encode) => json!({"raise": "UnicodeEncodeError"}),
        Err(GateError::Dedup(e)) => json!({"raise": e.class()}),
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

/// Deps over a store, a home and a probe table that logs every path,
/// recorded dedup answers and a recorded undone set; the dedup and undone
/// reads log their names (`similar`, `tombs`, `undone`) on the store's log.
#[derive(Default)]
pub struct Deps {
    pub store: Recording,
    pub home: Option<PyStr>,
    pub folds: Vec<PyStr>,
    pub probes: Vec<PyStr>,
    pub similar: Vec<SimilarHit>,
    pub similar_raises: Option<DedupError>,
    pub tombs: Vec<SimilarHit>,
    pub tombs_raises: Option<DedupError>,
    pub undone: BTreeSet<String>,
    /// The body of the first match, for the refusal of a repeat.
    pub held: Option<PyStr>,
}

fn recorded(
    log: &mut Vec<String>,
    name: &str,
    hits: &[SimilarHit],
    raises: &Option<DedupError>,
) -> Result<Vec<SimilarHit>, GateError> {
    log.push(name.to_owned());
    match raises {
        Some(e) => Err(GateError::Dedup(e.clone())),
        None => Ok(hits.to_vec()),
    }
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

    fn find_similar(&mut self, _body: &[u32]) -> Result<Vec<SimilarHit>, GateError> {
        recorded(
            &mut self.store.log,
            "similar",
            &self.similar,
            &self.similar_raises,
        )
    }

    fn body_of(&mut self, _id: &[u32]) -> Result<Option<PyStr>, GateError> {
        Ok(self.held.clone())
    }

    fn find_similar_tombstones(&mut self, _body: &[u32]) -> Result<Vec<SimilarHit>, GateError> {
        recorded(
            &mut self.store.log,
            "tombs",
            &self.tombs,
            &self.tombs_raises,
        )
    }

    fn undone_hashes(&mut self) -> Result<BTreeSet<String>, GateError> {
        self.store.log.push("undone".to_owned());
        Ok(self.undone.clone())
    }

    fn capture_batch_id(&mut self, batch: &CaptureBatch) -> Result<PyStr, GateError> {
        batch
            .0
            .downcast_ref::<PyStr>()
            .cloned()
            .ok_or(GateError::Unbound("capture_batch_id"))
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
    if let Some(recorded) = row.get("deps") {
        match hits(&recorded["similar"]) {
            Ok(h) => d.similar = h,
            Err(e) => d.similar_raises = Some(e),
        }
        match hits(&recorded["tombs"]) {
            Ok(h) => d.tombs = h,
            Err(e) => d.tombs_raises = Some(e),
        }
        d.undone = recorded["undone"]
            .as_array()
            .expect("undone")
            .iter()
            .map(|h| h.as_str().expect("a hash").to_owned())
            .collect();
        d.held = recorded.get("held").map(s);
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

/// The generator's `_chain_ctx`: `_ctx` with the related lists' ids.
pub fn chain_ctx(gc: &GateContext) -> Value {
    let mut out = ctx_out(gc);
    let ids = |hits: &[SimilarHit]| hits.iter().map(|h| text(&h.id)).collect::<Vec<_>>();
    out["related"] = json!(ids(&gc.related));
    out["removed_related"] = json!(ids(&gc.removed_related));
    out
}

/// Runs a chain row: one gate of the five, or `apply_write_gates` over
/// the default chain (`"none"` when every gate passed).
pub fn run_chain(kind: &str, d: &mut Deps, gc: &mut GateContext) -> Value {
    let got = match kind {
        "chain" => match apply_write_gates(d, gc, &write_gates()) {
            Ok(None) => return json!("none"),
            Ok(Some(r)) => Ok(GateResult::Reject(r)),
            Err(e) => Err(e),
        },
        "user" => UserClaimGate.evaluate(d, gc),
        "active" => DedupActiveGate.evaluate(d, gc),
        "tomb" => DedupTombstoneGate.evaluate(d, gc),
        "rules" => CaptureRulesGate.evaluate(d, gc),
        "undone" => PreviouslyUndoneGate.evaluate(d, gc),
        other => panic!("no gate {other}"),
    };
    result_out(got)
}

/// Checks a hash row: a capture of the body against an undone set holding
/// only the recorded hash refuses; a recorded raise is the encode error.
fn check_hash(row: &Value) -> Vec<String> {
    let mut d = Deps::default();
    let mut gc = GateContext::new(s(&row["body"]), Vec::new(), cps("fact"));
    gc.capture = Some(CaptureBatch(Box::new(cps("b"))));
    let want = &row["r"];
    if let Some(hash) = want.as_str() {
        d.undone.insert(hash.to_owned());
    }
    let got = PreviouslyUndoneGate.evaluate(&mut d, &mut gc);
    let ok = match (&got, want.as_str()) {
        (Ok(GateResult::Reject(_)), Some(_)) => true,
        (Err(GateError::Encode), None) => want["raise"] == "UnicodeEncodeError",
        _ => false,
    };
    if ok {
        Vec::new()
    } else {
        vec![format!("hash: got {got:?}, want {want}")]
    }
}

/// Checks one row of `write_gates_chain*.jsonl`: the result, the
/// context's lists, the reads in order, and the paths probed (sorted).
pub fn check_chain(row: &Value) -> Vec<String> {
    let kind = row["k"].as_str().expect("a kind");
    if kind == "hash" {
        return check_hash(row);
    }
    let mut d = deps(row);
    let mut gc = context(row);
    let got = run_chain(kind, &mut d, &mut gc);
    let mut bad = Vec::new();
    let mut cmp = |what: &str, got: Value, want: &Value| {
        if &got != want {
            bad.push(format!("{what}: got {got}, want {want}"));
        }
    };
    cmp("r", got, &row["r"]);
    cmp("ctx", chain_ctx(&gc), &row["ctx"]);
    cmp("log", json!(d.store.log), &row["log"]);
    let mut probes = d.probes.clone();
    probes.sort();
    let probes = Value::Array(probes.iter().map(|p| text(p)).collect());
    cmp("probes", probes, row.get("probes").unwrap_or(&json!([])));
    bad
}
