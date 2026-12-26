//! Every case of `scope_match_detect_posix.jsonl` and
//! `scope_match_detect_unicode.jsonl` against `scope_match::detect`: the
//! two passes, `detect_scope_mismatch`, the collectors over records and
//! `project_scopes_and_roots` over a recording store. The home is the
//! row's and the probe a table (the row's `folds`); every path probed is
//! compared too, sorted as the generator sorts it. The sweep's draws are
//! made again by the generator's rule and compared by count and digest.
//!
//! The fixtures follow `os.sep`, `os.altsep` and `PosixPath`, so they
//! exist on POSIX only (`scope_match_detect_not_posix`).

#![cfg(unix)]

mod common;

use std::collections::BTreeSet;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::records::{Confidence, Memory, Origin, RecordFields, Source};
use bettermemory_core::scope_match::detect::{
    collect_project_roots, collect_project_scopes, detect_scope_mismatch, name_spans,
    name_spans_by_engine, project_name_matches, project_root_matches, project_scopes_and_roots,
    ComputedScopes, Found, ScopeGroup, ScopeMemoKey, ScopeStore, ScopesAndRoots,
};
use bettermemory_core::scope_match::{
    EntryKind, Probe, ScopeError, ScopeMismatchEntry, ScopeMismatchReport,
};
use common::parity::Ledger;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// A text of the fixture: a string, `{"cps": [...]}`, or `{"runs":
/// [[piece, count], ...]}` (each piece repeated count times, in order).
fn s(v: &Value) -> PyStr {
    match v {
        Value::String(t) => t.chars().map(u32::from).collect(),
        Value::Object(o) if o.contains_key("runs") => cps(&runs(&o["runs"])),
        Value::Object(o) => o["cps"]
            .as_array()
            .expect("cps")
            .iter()
            .map(|c| u32::try_from(c.as_u64().expect("code point")).expect("u32"))
            .collect(),
        other => panic!("not a text: {other}"),
    }
}

/// The text a `{"runs": ...}` stands for.
fn runs(v: &Value) -> String {
    v.as_array()
        .expect("runs")
        .iter()
        .map(|run| run[0].as_str().expect("a piece").repeat(idx(&run[1])))
        .collect()
}

/// `v` with each `{"runs": ...}` written out as the string it stands for,
/// as [`text`] writes an answer.
fn expand(v: &Value) -> Value {
    match v {
        Value::Object(o) if o.len() == 1 && o.contains_key("runs") => {
            Value::String(runs(&o["runs"]))
        }
        Value::Object(o) => Value::Object(o.iter().map(|(k, x)| (k.clone(), expand(x))).collect()),
        Value::Array(a) => Value::Array(a.iter().map(expand).collect()),
        other => other.clone(),
    }
}

/// The generator's `_s` for a text under 1,000 code points; a longer one
/// is written out here and in the expected answer ([`expand`]).
fn text(t: &[u32]) -> Value {
    let plain: Option<String> = t.iter().map(|&c| char::from_u32(c)).collect();
    match plain {
        Some(p) if !p.contains("\\\\") => Value::String(p),
        _ => json!({ "cps": t }),
    }
}

fn texts(v: &Value) -> Vec<PyStr> {
    v.as_array().expect("texts").iter().map(s).collect()
}

fn texts_out<'a>(t: impl IntoIterator<Item = &'a PyStr>) -> Value {
    Value::Array(t.into_iter().map(|x| text(x)).collect())
}

fn pairs(v: &Value) -> Vec<(PyStr, PyStr)> {
    v.as_array()
        .expect("pairs")
        .iter()
        .map(|p| (s(&p[0]), s(&p[1])))
        .collect()
}

fn pairs_out(p: &[(PyStr, PyStr)]) -> Value {
    Value::Array(p.iter().map(|(a, b)| json!([text(a), text(b)])).collect())
}

fn idx(v: &Value) -> usize {
    usize::try_from(v.as_u64().expect("index")).expect("usize")
}

fn cps(t: &str) -> PyStr {
    t.chars().map(u32::from).collect()
}

fn raised(e: &ScopeError) -> Value {
    match e {
        ScopeError::Home(_) => json!({"raise": "RuntimeError"}),
        ScopeError::Index => json!({"raise": "IndexError"}),
        other => panic!("not an answer of the reference: {other:?}"),
    }
}

fn kind(k: EntryKind) -> Value {
    Value::String(k.as_str().to_owned())
}

fn entries_out(matches: &[ScopeMismatchEntry]) -> Value {
    Value::Array(
        matches
            .iter()
            .map(|m| json!([kind(m.kind), text(&m.evidence), text(&m.suggested_scope)]))
            .collect(),
    )
}

/// `_report`: the matches and the suggested scopes, or the class raised.
fn report_out(got: Result<ScopeMismatchReport, ScopeError>) -> Value {
    match got {
        Ok(r) => {
            json!({"matches": entries_out(&r.matches), "suggested": texts_out(&r.suggested_scopes)})
        }
        Err(e) => raised(&e),
    }
}

fn found_out(got: Result<(), ScopeError>, found: &Found) -> Value {
    match got {
        Ok(()) => {
            json!({"matches": entries_out(&found.matches), "suggested": texts_out(&found.suggested)})
        }
        Err(e) => raised(&e),
    }
}

fn answer_out(got: Result<ScopesAndRoots, ScopeError>) -> Value {
    match got {
        Ok((scopes, roots)) => json!({"scopes": texts_out(&scopes), "roots": pairs_out(&roots)}),
        Err(e) => raised(&e),
    }
}

/// Runs `f` with the table probe: True for the paths in `folds`; answers
/// `f`'s value and every path probed, sorted.
fn tabled<T>(folds: &[PyStr], f: impl FnOnce(&mut Probe<'_>) -> T) -> (T, Vec<PyStr>) {
    let mut log = Vec::new();
    let got = {
        let mut probe = |p: &[u32]| {
            log.push(p.to_vec());
            Ok::<bool, ScopeError>(folds.iter().any(|x| x == p))
        };
        f(&mut probe)
    };
    log.sort();
    (got, log)
}

/// A record the collectors read: `[scopes]` (no origin), `[scopes, null]`
/// (no cwd) or `[scopes, cwd]`; the other fields are a fixed record's.
fn memory(rec: &Value) -> Memory {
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
            verified_blobs: None,
            valid_until: None,
        },
        links: Vec::new(),
        corroborations: "0".to_owned(),
        last_corroborated: None,
    }
}

fn memories(v: &Value) -> Vec<Memory> {
    v.as_array().expect("records").iter().map(memory).collect()
}

/// The generator's `_Store`: logs each call; keeps every answer but None
/// while `mark` holds, none without it.
struct Recording {
    groups: Option<Vec<ScopeGroup>>,
    records: Vec<Memory>,
    mark: bool,
    held: Vec<(ScopeMemoKey, ScopesAndRoots)>,
    log: Vec<String>,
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

fn groups(v: &Value) -> Option<Vec<ScopeGroup>> {
    v.as_array().map(|gs| {
        gs.iter()
            .map(|g| (texts(&g[0]), s(&g[1]), g[2].as_u64().expect("count")))
            .collect()
    })
}

fn found_in(row: &Value) -> Found {
    Found {
        matches: row["found"]
            .as_array()
            .expect("found")
            .iter()
            .map(|e| ScopeMismatchEntry {
                kind: match e[0].as_str().expect("kind") {
                    "project_name" => EntryKind::ProjectName,
                    _ => EntryKind::ProjectRoot,
                },
                evidence: s(&e[1]),
                suggested_scope: s(&e[2]),
            })
            .collect(),
        suggested: texts(&row["suggested_in"])
            .into_iter()
            .collect::<BTreeSet<_>>(),
    }
}

/// One row: its answer, the paths probed and, for the store, its log.
fn run_row(row: &Value) -> (Value, Vec<PyStr>, Option<Value>) {
    let home = match &row["home"] {
        Value::Null => None,
        v => Some(s(v)),
    };
    let home = home.as_deref();
    let folds = texts(&row["folds"]);
    let body = row.get("body").map(s).unwrap_or_default();
    let declared = row.get("declared").map(texts).unwrap_or_default();
    let roots = row.get("roots").map(pairs).unwrap_or_default();
    match row["f"].as_str().expect("f") {
        "detect" => {
            let scopes = texts(&row["scopes"]);
            let (got, log) = tabled(&folds, |p| {
                detect_scope_mismatch(&body, &declared, &scopes, &roots, home, p)
            });
            (report_out(got), log, None)
        }
        "names" => {
            let scopes = texts(&row["scopes"]);
            let mut found = found_in(row);
            let (got, log) = tabled(&folds, |p| {
                project_name_matches(&body, &declared, &scopes, &roots, &mut found, home, p)
            });
            (found_out(got, &found), log, None)
        }
        "rootpass" => {
            let mut found = found_in(row);
            let (got, log) = tabled(&folds, |p| {
                project_root_matches(&body, &declared, &roots, &mut found, home, p)
            });
            (found_out(got, &found), log, None)
        }
        "collect" => {
            let records = memories(&row["records"]);
            let scopes = collect_project_scopes(&records);
            let (got, log) = tabled(&folds, |p| collect_project_roots(&records, home, p));
            let roots = match got {
                Ok(r) => pairs_out(&r),
                Err(e) => raised(&e),
            };
            (
                json!({"scopes": texts_out(&scopes), "roots": roots}),
                log,
                None,
            )
        }
        "store" => {
            let mut store = Recording {
                groups: groups(&row["groups"]),
                records: memories(&row["records"]),
                mark: row["mark"].as_bool().expect("mark"),
                held: Vec::new(),
                log: Vec::new(),
            };
            let calls = idx(&row["calls"]);
            let (got, log) = tabled(&folds, |p| {
                (0..calls)
                    .map(|_| answer_out(project_scopes_and_roots(&mut store, home, p)))
                    .collect::<Vec<_>>()
            });
            (Value::Array(got), log, Some(json!(store.log)))
        }
        other => panic!("unknown case {other}"),
    }
}

fn every_case(test: &str, file: &str) {
    let rows = common::jsonl(file);
    let cases = idx(&rows[0]["cases"]);
    assert!(
        cases > 0 && cases == rows.len() - 1,
        "{file}: {cases} cases"
    );
    let mut ledger = Ledger::new(test, file);
    for (i, row) in rows[1..].iter().enumerate() {
        if row["f"] == "sweep" {
            let (n, digest) = sweep(row["seed"].as_u64().expect("seed"), idx(&row["count"]));
            ledger.case(format!("line {} (the sweep)", i + 2), || {
                assert_eq!(n, idx(&row["count"]));
                assert_eq!(digest, row["sha256"].as_str().expect("sha256"), "the sweep");
            });
            continue;
        }
        let (got, probes, log) = run_row(row);
        ledger.case(format!("line {}", i + 2), || {
            assert_eq!(got, expand(&row["r"]), "{row}");
            assert_eq!(
                texts_out(&probes),
                expand(&row["probes"]),
                "probes of {row}"
            );
            if let Some(log) = log {
                assert_eq!(log, row["log"], "the store's calls of {row}");
            }
        });
    }
    ledger.finish(cases);
}

#[test]
fn scope_match_detect_posix_every_case() {
    every_case(
        "scope_match_detect_posix_every_case",
        "scope_match_detect_posix.jsonl",
    );
}

#[test]
fn scope_match_detect_unicode_every_case() {
    every_case(
        "scope_match_detect_unicode_every_case",
        "scope_match_detect_unicode.jsonl",
    );
}

// -- the sweep (the generator's `_sweep`) -------------------------------------

const SWEEP_HOME: &str = "/hd/u";
const SWEEP_SCOPES: [&str; 8] = [
    "projects:foo",
    "projects:foo-bar",
    "projects:bar",
    "projects:ab",
    "projects:docs",
    "projects:abc-d",
    "projects:q1",
    "tools:foo",
];
const SWEEP_ROOTS: [&str; 8] = [
    "/w/foo",
    "/w/foo/bar",
    "/w/bar",
    "/hd/u/foo",
    "/W/FOO",
    "/hd/u/bar",
    "/w/abc_d",
    "",
];
const SWEEP_PIECES: [&str; 28] = [
    "foo",
    "Foo",
    "FOO",
    "foo-bar",
    "foo_bar",
    "foo.bar",
    "bar",
    "ab",
    "docs",
    "abc-d",
    "abc_d",
    "q1",
    "/w/foo",
    "/w/foo/bar",
    "/W/FOO",
    "~/foo",
    "~/bar",
    "/hd/u/foo",
    "/w/bar",
    "/w/abc_d",
    " ",
    " ",
    ".",
    "-",
    "_",
    "x",
    "\n",
    "/",
];

/// `gen_scope_match._Rng`: xorshift64*.
struct Rng(u64);

impl Rng {
    fn next(&mut self, bound: u64) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D) % bound
    }

    fn pick<'a>(&mut self, pieces: &[&'a str]) -> &'a str {
        pieces[self.next(pieces.len() as u64) as usize]
    }
}

/// One draw of `_sweep_draw`, in its order.
struct Draw {
    body: PyStr,
    declared: Vec<PyStr>,
    scopes: Vec<PyStr>,
    roots: Vec<(PyStr, PyStr)>,
    home: Option<PyStr>,
    folds: Vec<PyStr>,
}

fn draw(rng: &mut Rng) -> Draw {
    let len = rng.next(16);
    let body: String = (0..len).map(|_| rng.pick(&SWEEP_PIECES)).collect();
    let k = rng.next(6);
    let scopes = (0..k).map(|_| cps(rng.pick(&SWEEP_SCOPES))).collect();
    let r = rng.next(5);
    let roots = (0..r)
        .map(|_| {
            let scope = cps(rng.pick(&SWEEP_SCOPES));
            (scope, cps(rng.pick(&SWEEP_ROOTS)))
        })
        .collect();
    let declared_mask = rng.next(1 << SWEEP_SCOPES.len());
    let declared = (0..SWEEP_SCOPES.len())
        .filter(|i| declared_mask >> i & 1 == 1)
        .map(|i| cps(SWEEP_SCOPES[i]))
        .collect();
    let folds_mask = rng.next(1 << SWEEP_ROOTS.len());
    let folds = (0..SWEEP_ROOTS.len())
        .filter(|i| folds_mask >> i & 1 == 1)
        .map(|i| cps(SWEEP_ROOTS[i]))
        .collect();
    let home = (rng.next(16) != 0).then(|| cps(SWEEP_HOME));
    Draw {
        body: cps(&body),
        declared,
        scopes,
        roots,
        home,
        folds,
    }
}

fn sweep(seed: u64, count: usize) -> (usize, String) {
    let mut rng = Rng(seed);
    let mut digest = Sha256::new();
    let mut n = 0;
    for _ in 0..count {
        let d = draw(&mut rng);
        let (got, probes) = tabled(&d.folds, |p| {
            detect_scope_mismatch(
                &d.body,
                &d.declared,
                &d.scopes,
                &d.roots,
                d.home.as_deref(),
                p,
            )
        });
        let line =
            serde_json::to_string(&json!([report_out(got), texts_out(&probes)])).expect("json");
        digest.update(line.as_bytes());
        digest.update(b"\n");
        n += 1;
    }
    (n, common::hex(&digest.finalize()))
}

/// The walk of a name's items yields what the engine's `finditer` of the
/// name's pattern yields, over every draw of the sweep: each project
/// scope's name with three code points or more against the body, the body
/// twice over and the body less its first code point.
#[test]
fn the_name_walk_answers_as_finditer_over_the_sweep() {
    let rows = common::jsonl("scope_match_detect_posix.jsonl");
    let row = rows
        .iter()
        .find(|row| row["f"] == "sweep")
        .expect("the sweep's row");
    let count = idx(&row["count"]);
    let mut rng = Rng(row["seed"].as_u64().expect("seed"));
    let mut compared = 0usize;
    for _ in 0..count {
        let d = draw(&mut rng);
        let mut twice = d.body.clone();
        twice.extend_from_slice(&d.body);
        let hays = [
            d.body.clone(),
            twice,
            d.body.get(1..).unwrap_or(&[]).to_vec(),
        ];
        for scope in SWEEP_SCOPES {
            let name = cps(&scope[scope.find(':').expect("a colon") + 1..]);
            for hay in &hays {
                let by_engine = name_spans_by_engine(&name, hay).expect("built");
                assert_eq!(name_spans(&name, hay), by_engine, "{scope} in {hay:?}");
                compared += 1;
            }
        }
    }
    assert_eq!(compared, count * SWEEP_SCOPES.len() * 3);
}
