//! Every row of `health_stats_acc.jsonl` against `health_stats`'s
//! `StatsAccumulator`: the walk of each log over a fresh `by_id`, its
//! rollups and every `MemoryStats` after, or the class raised and where;
//! and the sweep of drawn logs by count and digest, drawn here by the
//! generator's rule. `health_stats_acc_python.jsonl` (gated on the Python
//! release) holds the logs whose stamps 3.13.13 reads otherwise than 3.14.

mod common;

use std::collections::HashSet;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model::MemoryStats;
use bettermemory_core::health_stats::{AccumulatorRollups, OrderedCounts, StatsAccumulator};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::{self, cps};
use common::parity::Ledger;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

const NAME: &str = "health_stats_acc.jsonl";

/// A JSON value as `json.loads` gives it to the reference.
fn plain(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => PyValue::int(i128::from(i)),
            None => PyValue::Float(n.as_f64().expect("a float")),
        },
        Value::String(s) => PyValue::str(s),
        Value::Array(items) => PyValue::List(items.iter().map(plain).collect()),
        Value::Object(m) => {
            PyValue::Dict(m.iter().map(|(k, v)| (PyValue::str(k), plain(v))).collect())
        }
    }
}

fn text(s: &[u32]) -> Value {
    json!(unicode::to_string(s).expect("no surrogate"))
}

fn iso(dt: Option<&DateTime>) -> Value {
    dt.map_or(Value::Null, |d| json!(d.isoformat()))
}

fn dt(v: &Value) -> Option<DateTime> {
    v.as_str()
        .map(|t| DateTime::from_isoformat(&cps(t)).expect("an isoformat"))
}

const AT: &str = "2026-10-01T00:00:00+00:00";

/// The seed's `[key, counts, last_used_at, last_contradicted_at]` rows.
fn seed(rows: &Value) -> Vec<(PyStr, MemoryStats)> {
    let at = DateTime::from_isoformat(&cps(AT)).expect("an isoformat");
    rows.as_array()
        .expect("seed rows")
        .iter()
        .map(|row| {
            let key = cps(row[0].as_str().expect("a key"));
            let mut s = MemoryStats::new(key.clone(), vec![cps("global")], cps("s"), at, at);
            let n: Vec<i64> = row[1]
                .as_array()
                .expect("counts")
                .iter()
                .map(|c| c.as_i64().expect("a count"))
                .collect();
            [
                &mut s.retrieval_count,
                &mut s.show_count,
                &mut s.applied_count,
                &mut s.auto_applied_count,
                &mut s.explicit_applied_count,
                &mut s.hook_applied_count,
                &mut s.model_applied_count,
                &mut s.ignored_count,
                &mut s.contradicted_count,
                &mut s.corrected_count,
            ]
            .into_iter()
            .zip(&n)
            .for_each(|(slot, v)| *slot = *v);
            s.last_used_at = dt(&row[2]);
            s.last_contradicted_at = dt(&row[3]);
            (key, s)
        })
        .collect()
}

fn stats_json(by_id: &[(PyStr, MemoryStats)]) -> Value {
    Value::Array(
        by_id
            .iter()
            .map(|(k, s)| {
                json!([
                    text(k),
                    [
                        s.retrieval_count,
                        s.show_count,
                        s.applied_count,
                        s.auto_applied_count,
                        s.explicit_applied_count,
                        s.hook_applied_count,
                        s.model_applied_count,
                        s.ignored_count,
                        s.contradicted_count,
                        s.corrected_count
                    ],
                    iso(s.last_used_at.as_ref()),
                    iso(s.last_contradicted_at.as_ref())
                ])
            })
            .collect(),
    )
}

fn opt_text(s: Option<&PyStr>) -> Value {
    s.map_or(Value::Null, |s| text(s))
}

fn pairs(c: &OrderedCounts<PyStr>) -> Value {
    Value::Array(c.items().iter().map(|(k, n)| json!([text(k), n])).collect())
}

fn actor_pairs(c: &OrderedCounts<Option<PyStr>>) -> Value {
    Value::Array(
        c.items()
            .iter()
            .map(|(k, n)| json!([opt_text(k.as_ref()), n]))
            .collect(),
    )
}

/// A resolution entry: a dict of `str` keys and `str` or None values.
fn entry(v: &PyValue) -> Value {
    let PyValue::Dict(items) = v else {
        panic!("an entry is a dict")
    };
    let mut out = Map::new();
    for (k, v) in items {
        let PyValue::Str(k) = k else {
            panic!("a str key")
        };
        let v = match v {
            PyValue::Str(s) => text(s),
            PyValue::None => Value::Null,
            other => panic!("an entry value {other:?}"),
        };
        out.insert(unicode::to_string(k).expect("a key"), v);
    }
    Value::Object(out)
}

fn rollups_json(r: &AccumulatorRollups) -> Value {
    json!({
        "fires": pairs(&r.marker_fires),
        "overrides": pairs(&r.marker_overrides),
        "sessions": r.sessions.iter().map(|s| text(s)).collect::<Vec<_>>(),
        "actor_events": actor_pairs(&r.actor_events),
        "actor_searches": actor_pairs(&r.actor_searches),
        "actor_applies": actor_pairs(&r.actor_applies),
        "n": [r.total_events, r.orphan_use_events, r.hook_telemetry_events],
        "audited": r.silent_miss_audited.iter()
            .map(|(ts, v)| json!([iso(ts.as_ref()), opt_text(v.as_ref())]))
            .collect::<Vec<_>>(),
        "misses": r.silent_miss_events.iter()
            .map(|m| json!([
                iso(m.ts.as_ref()),
                opt_text(m.top_hit_id.as_ref()),
                opt_text(m.event_id.as_ref()),
                opt_text(m.query_preview.as_ref())
            ]))
            .collect::<Vec<_>>(),
        "cutoff": iso(r.latest_miss_cutoff.as_ref()),
        "acked": r.acknowledged_miss_event_ids.iter().map(|s| text(s)).collect::<Vec<_>>(),
        "resolution": r.resolution_events_by_id.iter()
            .map(|(k, v)| json!([text(k), v.iter().map(entry).collect::<Vec<_>>()]))
            .collect::<Vec<_>>(),
        "earliest": r.earliest_retrieval_by_id.items().iter()
            .map(|(k, v)| json!([text(k), iso(Some(v))]))
            .collect::<Vec<_>>(),
    })
}

/// The answer of one log, as the generator's `answer` writes it.
fn answer(seed_rows: &Value, tombstoned: &Value, events: &[PyValue]) -> Value {
    let tombstoned: HashSet<PyStr> = tombstoned
        .as_array()
        .expect("tombstoned")
        .iter()
        .map(|t| cps(t.as_str().expect("an id")))
        .collect();
    let mut acc = StatsAccumulator::new(seed(seed_rows), tombstoned);
    for (i, ev) in events.iter().enumerate() {
        if let Err(e) = acc.handle_event(ev) {
            return json!({"x": e.name(), "at": i});
        }
    }
    let (by_id, rollups) = acc.rollups();
    json!({"out": rollups_json(&rollups), "stats": stats_json(&by_id)})
}

fn expected(row: &Value) -> Value {
    let mut out = Map::new();
    for key in ["x", "at", "out", "stats"] {
        if let Some(v) = row.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    Value::Object(out)
}

/// Every `log` row of `name`, whose last `trailer` lines are not rows.
fn every_row(test: &str, name: &str, trailer: usize) {
    let lines = common::jsonl(name);
    let rows = &lines[1..lines.len() - trailer];
    assert_eq!(
        lines[0]["count"].as_u64().expect("count") as usize,
        rows.len()
    );
    let mut ledger = Ledger::new(test, name);
    let mut failures = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        assert_eq!(row["k"], "log");
        let events: Vec<PyValue> = row["events"]
            .as_array()
            .expect("events")
            .iter()
            .map(plain)
            .collect();
        let got = answer(&row["seed"], &row["tombstoned"], &events);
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
        "{name}: {} rows differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    ledger.finish(rows.len());
}

#[test]
fn health_stats_acc_every_row() {
    every_row("golden_health_stats_acc", NAME, 1);
}

/// The stamps whose reading follows the release, as 3.13.13 reads them
/// (gated on the Python release).
#[test]
fn health_stats_acc_python_every_row() {
    every_row(
        "golden_health_stats_acc_python",
        "health_stats_acc_python.jsonl",
        0,
    );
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

const S_KINDS: [&str; 13] = [
    "search",
    "show",
    "use",
    "use",
    "update",
    "verify",
    "write",
    "turn_audited",
    "search_miss",
    "miss_ack",
    "silent_miss_cutoff",
    "list",
    "other",
];
const S_IDS: [&str; 5] = ["a", "b", "c", "t", "z"];
const S_STAMPS: [&str; 6] = [
    "2026-10-01T00:00:00Z",
    "2026-10-04T12:00:00+00:00",
    "2026-10-04T14:00:00+02:00",
    "2026-10-08T00:00:00",
    "2026-10-12T00:00:00.500000Z",
    "bad",
];
const S_SESSIONS: [&str; 3] = ["s1", "s2", ""];
const S_CLIENTS: [&str; 3] = ["c1", "c2", ""];
const S_ATTRIBUTIONS: [&str; 3] = ["hook", "cli_x", "model"];
const S_OUTCOMES: [&str; 6] = [
    "applied",
    "applied",
    "ignored",
    "contradicted",
    "corrected",
    "x",
];
const S_NOTES: [&str; 3] = ["n", "n <|im_start|> m", ""];
const S_MARKERS: [&str; 4] = [
    "sha:874b0b0",
    "transient_warning",
    "duplicate",
    "sha:abcdef0",
];
const S_ACKS: [&str; 4] = ["e0", "e1", "e2", ""];
const S_PREVIEWS: [&str; 2] = ["p", "p <|endoftext|>"];
const LONG: &str = "find the thing in <|im_start|> please";

fn draw_ids(d: &mut Draw, n: usize) -> Value {
    let count = d.pick(n);
    Value::Array((0..count).map(|_| json!(S_IDS[d.pick(5)])).collect())
}

fn draw_markers(d: &mut Draw) -> Value {
    let count = d.pick(3);
    Value::Array((0..count).map(|_| json!(S_MARKERS[d.pick(4)])).collect())
}

/// The generator's `draw_event`. Python evaluates an assignment's value
/// before its subscript, so a drawn value comes before its drawn key.
fn draw_event(d: &mut Draw) -> Value {
    if d.pick(200) == 0 {
        return json!(["use"]);
    }
    let kind = S_KINDS[d.pick(S_KINDS.len())];
    let mut ev = Map::new();
    ev.insert("kind".into(), json!(kind));
    let s = d.pick(S_STAMPS.len() + 1);
    if s < S_STAMPS.len() {
        ev.insert("ts".into(), json!(S_STAMPS[s]));
    }
    match d.pick(5) {
        0 => _ = ev.insert("session".into(), json!(S_SESSIONS[d.pick(3)])),
        1 => _ = ev.insert("session_id".into(), json!(S_SESSIONS[d.pick(3)])),
        _ => {}
    }
    let a = d.pick(5);
    if a < 3 {
        ev.insert("attribution".into(), json!(S_ATTRIBUTIONS[a]));
    }
    let c = d.pick(5);
    if c < 3 {
        ev.insert("actor".into(), json!({"client": S_CLIENTS[c]}));
    } else if c == 3 {
        ev.insert("actor".into(), json!("c1"));
    }
    match kind {
        "search" | "list" => {
            let ids = draw_ids(d, 4);
            let key = ["returned", "memory_ids", "hit_ids"][d.pick(3)];
            ev.insert(key.into(), ids);
        }
        "show" | "update" | "verify" => {
            ev.insert("id".into(), json!(S_IDS[d.pick(5)]));
            if d.pick(3) == 0 {
                ev.insert("note".into(), json!(S_NOTES[d.pick(3)]));
            }
        }
        "use" => {
            ev.insert(
                "outcome".into(),
                json!(S_OUTCOMES[d.pick(S_OUTCOMES.len())]),
            );
            if d.pick(3) == 0 {
                ev.insert("auto".into(), json!(true));
            }
            if d.pick(4) == 0 {
                ev.insert("triggered_from".into(), json!("stop_hook"));
            }
            let ids = draw_ids(d, 4);
            let key = if d.pick(3) != 0 { "ids" } else { "memory_ids" };
            ev.insert(key.into(), ids);
            if d.pick(3) == 0 {
                ev.insert("note".into(), json!(S_NOTES[d.pick(3)]));
            }
        }
        "write" => {
            if d.pick(2) == 0 {
                ev.insert("status".into(), json!("duplicate"));
            }
            ev.insert("markers".into(), draw_markers(d));
            if d.pick(3) == 0 {
                ev.insert("markers_acknowledged".into(), draw_markers(d));
            }
        }
        "turn_audited" => {
            if d.pick(5) == 0 {
                ev.insert("repeat".into(), json!(true));
            }
            let v = d.pick(3);
            if v < 2 {
                ev.insert("verdict".into(), json!(["no_signal", "miss"][v]));
            }
            if d.pick(2) == 0 {
                ev.insert("triggered_from".into(), json!("stop_hook"));
            }
        }
        "search_miss" => {
            if d.pick(3) != 0 {
                ev.insert("top_hits".into(), json!([{"id": S_IDS[d.pick(5)]}]));
            }
            ev.insert("event_id".into(), json!(S_ACKS[d.pick(4)]));
            match d.pick(3) {
                0 => {
                    let p = S_PREVIEWS[d.pick(2)];
                    ev.insert("probe_query".into(), json!({ "preview": p }));
                }
                1 => _ = ev.insert("probe_query".into(), json!(LONG)),
                _ => {}
            }
        }
        "miss_ack" => {
            ev.insert("event_id".into(), json!(S_ACKS[d.pick(4)]));
        }
        "silent_miss_cutoff" => {
            ev.insert("cutoff_ts".into(), json!(S_STAMPS[d.pick(S_STAMPS.len())]));
        }
        _ => {}
    }
    Value::Object(ev)
}

#[test]
fn health_stats_acc_sweep() {
    let lines = common::jsonl(NAME);
    let sweep = lines.last().expect("the sweep");
    assert_eq!(sweep["k"], "sweep");
    let count = sweep["count"].as_u64().expect("count") as usize;
    assert_eq!(count, 2000);
    let mut d = Draw(sweep["seed"].as_u64().expect("seed"));
    let mut digest = Sha256::new();
    let mut drawn = 0;
    for _ in 0..count {
        let n = d.pick(40);
        let events: Vec<PyValue> = (0..n).map(|_| plain(&draw_event(&mut d))).collect();
        let out = answer(&sweep["seed_rows"], &sweep["tombstoned"], &events);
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
