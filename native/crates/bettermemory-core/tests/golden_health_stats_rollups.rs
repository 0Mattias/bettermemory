//! Every row of `health_stats_rollups.jsonl` against `health_stats`'
//! units 1b and 3: `build_actor_slices`, `count_post_cutoff`,
//! `silent_miss_stats`, `recent_silent_misses` and `provenance_debt`, each
//! answer as its `to_dict` with every dict as ordered pairs; and the sweep
//! of drawn inputs by count and digest, drawn here by the generator's rule.

mod common;

use std::collections::{BTreeSet, HashSet};

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model::RECENT_SILENT_MISSES_CAP;
use bettermemory_core::health_stats::{
    build_actor_slices, count_post_cutoff, provenance_debt, recent_silent_misses,
    silent_miss_stats, ActorCensus, InsertionMap, OrderedCounts, ProvenanceStore, SilentMissEvent,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Confidence, Memory, RecordFields, Source};
use bettermemory_core::unicode::{self, cps};
use common::parity::Ledger;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

const NAME: &str = "health_stats_rollups.jsonl";

/// A `to_dict` answer as the generator's `ordered` writes it.
fn ordered(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(t) => json!(t.parse::<i64>().expect("an i64")),
        PyValue::Str(s) => json!(unicode::to_string(s).expect("no surrogate")),
        PyValue::List(items) => Value::Array(items.iter().map(ordered).collect()),
        PyValue::Dict(items) => Value::Array(
            items
                .iter()
                .map(|(k, v)| json!([ordered(k), ordered(v)]))
                .collect(),
        ),
        other => panic!("no answer holds {other:?}"),
    }
}

fn s(v: &Value) -> PyStr {
    cps(v.as_str().expect("a string"))
}

fn opt_s(v: &Value) -> Option<PyStr> {
    v.as_str().map(cps)
}

fn dt(v: &Value) -> Option<DateTime> {
    v.as_str()
        .map(|t| DateTime::from_isoformat(&cps(t)).expect("an isoformat"))
}

fn arr(v: &Value) -> &Vec<Value> {
    v.as_array().expect("a list")
}

fn counter(v: &Value) -> OrderedCounts<Option<PyStr>> {
    let mut out = InsertionMap::default();
    for pair in arr(v) {
        out.insert(opt_s(&pair[0]), pair[1].as_i64().expect("a count"));
    }
    out
}

fn census(v: &Value) -> InsertionMap<Option<PyStr>, OrderedCounts<PyStr>> {
    let mut out = InsertionMap::default();
    for row in arr(v) {
        let mut inner = InsertionMap::default();
        for pair in arr(&row[1]) {
            inner.insert(s(&pair[0]), pair[1].as_i64().expect("a count"));
        }
        out.insert(opt_s(&row[0]), inner);
    }
    out
}

fn misses(v: &Value) -> Vec<SilentMissEvent> {
    arr(v)
        .iter()
        .map(|m| SilentMissEvent {
            ts: dt(&m[0]),
            top_hit_id: opt_s(&m[1]),
            event_id: opt_s(&m[2]),
            query_preview: opt_s(&m[3]),
        })
        .collect()
}

fn id_set(v: &Value) -> HashSet<PyStr> {
    arr(v).iter().map(s).collect()
}

fn id_tree(v: &Value) -> BTreeSet<PyStr> {
    arr(v).iter().map(s).collect()
}

fn outcome<T>(
    r: Result<T, bettermemory_core::health_stats::HealthStatsError>,
    f: impl FnOnce(T) -> Value,
) -> Value {
    match r {
        Ok(v) => json!({"out": f(v)}),
        Err(e) => json!({"x": e.name()}),
    }
}

fn answer_actors(c: &Value) -> Value {
    let memories = counter(&c["memories"]);
    let in_window = counter(&c["in_window"]);
    let models = census(&c["models"]);
    let principals = census(&c["principals"]);
    let events = counter(&c["events"]);
    let searches = counter(&c["searches"]);
    let applies = counter(&c["applies"]);
    let slices = build_actor_slices(&ActorCensus {
        memories: &memories,
        memories_in_window: &in_window,
        models: &models,
        principals: &principals,
        events: &events,
        searches: &searches,
        applies: &applies,
    });
    json!({"out": ordered(&slices.to_dict())})
}

fn answer_post(stamps: &[Option<DateTime>], cutoff: &Value) -> Value {
    outcome(count_post_cutoff(stamps, dt(cutoff).as_ref()), |n| json!(n))
}

fn answer_silent(c: &Value) -> Value {
    let audited: Vec<(Option<DateTime>, Option<PyStr>)> = arr(&c["audited"])
        .iter()
        .map(|a| (dt(&a[0]), opt_s(&a[1])))
        .collect();
    let acked = (!c["acked"].is_null()).then(|| id_tree(&c["acked"]));
    outcome(
        silent_miss_stats(
            &audited,
            &misses(&c["misses"]),
            dt(&c["cutoff"]).as_ref(),
            &id_set(&c["tombstoned"]),
            acked.as_ref(),
        ),
        |st| ordered(&st.to_dict()),
    )
}

fn answer_recent(c: &Value, acked: &Value) -> Value {
    let cap = c["cap"].as_i64().unwrap_or(RECENT_SILENT_MISSES_CAP as i64);
    let acked = if acked.is_null() {
        BTreeSet::new()
    } else {
        id_tree(acked)
    };
    outcome(
        recent_silent_misses(
            &misses(&c["misses"]),
            dt(&c["cutoff"]).as_ref(),
            &id_set(&c["tombstoned"]),
            &acked,
            cap,
        ),
        |rows| Value::Array(rows.iter().map(|r| ordered(&r.to_dict())).collect()),
    )
}

/// The generator's `_Store`.
struct Store {
    has_key: bool,
    counts: Vec<(PyStr, i64)>,
    ids: Vec<PyStr>,
}

impl ProvenanceStore for Store {
    type Error = ();
    fn has_key(&mut self) -> bool {
        self.has_key
    }
    fn provenance_counts(&mut self) -> Result<Vec<(PyStr, i64)>, ()> {
        Ok(self.counts.clone())
    }
    fn unaccounted_ids(&mut self) -> Result<Vec<PyStr>, ()> {
        Ok(self.ids.clone())
    }
}

fn memory(row: &Value) -> Memory {
    let created = dt(&row[3]).expect("created");
    Memory {
        fields: RecordFields {
            id: s(&row[0]),
            created,
            updated: created,
            scopes: arr(&row[1]).iter().map(s).collect(),
            confidence: Confidence::MEMBERS[0].1,
            source: Source::MEMBERS[0].1,
            body: s(&row[2]),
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
        links: Vec::new(),
        corroborations: "0".to_owned(),
        last_corroborated: None,
    }
}

fn answer_provenance(c: &Value) -> Value {
    let mut store = Store {
        has_key: c["has_key"].as_bool().expect("has_key"),
        counts: arr(&c["counts"])
            .iter()
            .map(|p| (s(&p[0]), p[1].as_i64().expect("a count")))
            .collect(),
        ids: arr(&c["ids"]).iter().map(s).collect(),
    };
    let memories: Vec<Memory> = arr(&c["memories"]).iter().map(memory).collect();
    let debt = provenance_debt(&mut store, &memories).expect("no read fails");
    json!({"out": debt.map_or(Value::Null, |d| ordered(&d.to_dict()))})
}

fn answer(row: &Value) -> Value {
    match row["k"].as_str().expect("a kind") {
        "actors" => answer_actors(row),
        "post" => {
            let stamps: Vec<Option<DateTime>> = arr(&row["stamps"]).iter().map(dt).collect();
            answer_post(&stamps, &row["cutoff"])
        }
        "silent" => answer_silent(row),
        "recent" => answer_recent(row, &row["acked"]),
        "provenance" => answer_provenance(row),
        other => panic!("no kind {other}"),
    }
}

fn expected(row: &Value) -> Value {
    let mut out = Map::new();
    for key in ["x", "out"] {
        if let Some(v) = row.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    Value::Object(out)
}

#[test]
fn health_stats_rollups_every_row() {
    let lines = common::jsonl(NAME);
    let rows = &lines[1..lines.len() - 1];
    assert_eq!(
        lines[0]["count"].as_u64().expect("count") as usize,
        rows.len()
    );
    let mut ledger = Ledger::new("golden_health_stats_rollups", NAME);
    let mut failures = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let got = answer(row);
        let want = expected(row);
        if ledger.differs_fatally(format!("row {i}"), got == want) {
            failures.push(format!(
                "row {i} {}\n native    {got}\n reference {want}",
                row["name"]
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{NAME}: {} rows differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    ledger.finish(rows.len());
}

// ---------------------------------------------------------------------------
// the sweep, drawn by the generator's rule
// ---------------------------------------------------------------------------

struct Draw(u64);

impl Draw {
    fn nxt(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn pick(&mut self, n: usize) -> usize {
        (self.nxt() % n as u64) as usize
    }
}

const S_STAMPS: [&str; 5] = [
    "2026-10-01T00:00:00+00:00",
    "2026-10-04T12:00:00+00:00",
    "2026-10-04T14:00:00+02:00",
    "2026-10-08T00:00:00.500000+00:00",
    "2026-10-08T00:00:00+00:00",
];
const S_NAIVE: &str = "2026-10-05T00:00:00";
const S_IDS: [&str; 4] = ["a", "b", "c", "t"];
const S_EIDS: [&str; 3] = ["e0", "e1", "e2"];
const S_VERDICTS: [Option<&str>; 3] = [None, Some("no_signal"), Some("miss")];
const S_PREVIEWS: [Option<&str>; 3] = [None, Some("q"), Some("p <|endoftext|>")];
const S_CLIENTS: [Option<&str>; 5] = [None, Some("c1"), Some("c2"), Some("C3"), Some("")];
const S_MODELS: [&str; 3] = ["m1", "m2", "m3"];

fn stamp(d: &mut Draw) -> Value {
    if d.pick(30) == 0 {
        return json!(S_NAIVE);
    }
    let i = d.pick(S_STAMPS.len() + 1);
    S_STAMPS.get(i).map_or(Value::Null, |t| json!(t))
}

fn opt(d: &mut Draw, items: &[&str]) -> Value {
    let i = d.pick(items.len() + 1);
    items.get(i).map_or(Value::Null, |t| json!(t))
}

/// `[[key, value], ...]` of a dict built by assignment, in its order.
fn assign(out: &mut Vec<(Value, Value)>, key: Value, value: Value) {
    match out.iter_mut().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = value,
        None => out.push((key, value)),
    }
}

fn pairs_value(items: Vec<(Value, Value)>) -> Value {
    Value::Array(items.into_iter().map(|(k, v)| json!([k, v])).collect())
}

fn draw_pairs(d: &mut Draw) -> Value {
    let mut out = Vec::new();
    for _ in 0..d.pick(4) {
        let key = json!(S_CLIENTS[d.pick(S_CLIENTS.len())]);
        let n = d.pick(5);
        assign(&mut out, key, json!(n));
    }
    pairs_value(out)
}

fn draw_nested(d: &mut Draw) -> Value {
    let mut out: Vec<(Value, Vec<(Value, Value)>)> = Vec::new();
    for _ in 0..d.pick(3) {
        let key = json!(S_CLIENTS[d.pick(S_CLIENTS.len())]);
        let at = match out.iter().position(|(k, _)| *k == key) {
            Some(i) => i,
            None => {
                out.push((key, Vec::new()));
                out.len() - 1
            }
        };
        for _ in 0..d.pick(3) {
            let name = json!(S_MODELS[d.pick(S_MODELS.len())]);
            let n = d.pick(4) + 1;
            assign(&mut out[at].1, name, json!(n));
        }
    }
    Value::Array(
        out.into_iter()
            .map(|(k, v)| json!([k, pairs_value(v)]))
            .collect(),
    )
}

/// The generator's `draw_case`, step for step.
fn draw_case(d: &mut Draw) -> Value {
    let audited: Vec<Value> = (0..d.pick(6))
        .map(|_| {
            let ts = stamp(d);
            json!([ts, S_VERDICTS[d.pick(3)]])
        })
        .collect();
    let misses: Vec<Value> = (0..d.pick(8))
        .map(|_| {
            let ts = stamp(d);
            let top = opt(d, &S_IDS);
            let eid = opt(d, &S_EIDS);
            json!([ts, top, eid, S_PREVIEWS[d.pick(3)]])
        })
        .collect();
    let cutoff = if d.pick(2) == 0 {
        stamp(d)
    } else {
        Value::Null
    };
    let tombstoned: Vec<&str> = S_IDS.iter().copied().filter(|_| d.pick(3) == 0).collect();
    let acked = if d.pick(3) == 0 {
        Value::Null
    } else {
        json!(S_EIDS
            .iter()
            .copied()
            .filter(|_| d.pick(2) == 0)
            .collect::<Vec<_>>())
    };
    let cap = d.pick(14) as i64 - 3;
    let memories = draw_pairs(d);
    let in_window = draw_pairs(d);
    let models = draw_nested(d);
    let principals = draw_nested(d);
    let events = draw_pairs(d);
    let searches = draw_pairs(d);
    let applies = draw_pairs(d);
    json!({
        "audited": audited,
        "misses": misses,
        "cutoff": cutoff,
        "tombstoned": tombstoned,
        "acked": acked,
        "cap": cap,
        "memories": memories,
        "in_window": in_window,
        "models": models,
        "principals": principals,
        "events": events,
        "searches": searches,
        "applies": applies,
    })
}

fn answer_drawn(c: &Value) -> Value {
    let stamps: Vec<Option<DateTime>> = arr(&c["misses"]).iter().map(|m| dt(&m[0])).collect();
    json!({
        "actors": answer_actors(c),
        "post": answer_post(&stamps, &c["cutoff"]),
        "silent": answer_silent(c),
        "recent": answer_recent(c, &c["acked"]),
    })
}

#[test]
fn health_stats_rollups_sweep() {
    let lines = common::jsonl(NAME);
    let sweep = lines.last().expect("the sweep");
    assert_eq!(sweep["k"], "sweep");
    let count = sweep["count"].as_u64().expect("count") as usize;
    assert_eq!(count, 2000);
    let mut d = Draw(sweep["seed"].as_u64().expect("seed"));
    let mut digest = Sha256::new();
    let mut drawn = 0;
    for _ in 0..count {
        let out = answer_drawn(&draw_case(&mut d));
        let line = serde_json::to_string(&out).expect("json");
        assert!(line.is_ascii());
        digest.update(line.as_bytes());
        digest.update(b"\n");
        drawn += 1;
    }
    common::assert_count(NAME, drawn, count);
    let got: String = digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        got,
        sweep["sha256"].as_str().expect("sha256"),
        "sweep digest"
    );
}
