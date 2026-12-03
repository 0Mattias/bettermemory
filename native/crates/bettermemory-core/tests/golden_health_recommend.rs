//! Every row of `health_recommend.jsonl` against unit health_recommend-1:
//! the recommendations of each case's report, whole (kind, summary and
//! action texts, count, ids, scope), a row whose answer holds a count past
//! `i64` declined (`NotPorted`); the header's caps, kinds and
//! `_UNREAD_REMEDIES`; and the two sweeps by count, declines and digest,
//! drawn here by the generator's rules (`draw_report` of
//! `common::health_report`, and `draw_buckets` below).

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::health_model as hm;
use bettermemory_core::health_recommend::{compute_recommendations, Error, UNREAD_REMEDIES};
use bettermemory_core::json::{self, DumpOptions};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode;
use common::health_report::{draw_count, draw_report, texts, Draw, CAUSES};
use common::{assert_count, jsonl, text_field};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

const NAME: &str = "health_recommend.jsonl";

fn d1() -> DateTime {
    DateTime::new(2026, 3, 1, 12, 0, 0, 0, Some(0)).expect("a datetime")
}

fn cps(s: &str) -> PyStr {
    unicode::cps(s)
}

// ---------------------------------------------------------------------------
// The case's report, as the generator's `_report` builds it.
// ---------------------------------------------------------------------------

fn ids(v: Option<&Value>) -> Vec<PyStr> {
    v.map_or_else(Vec::new, |v| {
        let items = v.as_array().expect("texts").iter();
        items.map(|t| text_field(t, "v")).collect()
    })
}

fn int(i: &Value, name: &str) -> i64 {
    i.get(name).map_or(0, |v| v.as_i64().expect("an i64"))
}

fn pairs(v: Option<&Value>) -> Vec<(PyStr, i64)> {
    v.map_or_else(Vec::new, |v| {
        let items = v.as_array().expect("pairs").iter();
        items
            .map(|p| (text_field(&p[0], "v"), p[1].as_i64().expect("an i64")))
            .collect()
    })
}

fn memories(v: Option<&Value>) -> Vec<hm::MemoryStats> {
    let rows = ids(v).into_iter();
    rows.map(|id| hm::MemoryStats::new(id, vec![], vec![], d1(), d1()))
        .collect()
}

/// The rows and unread fields `_debt_fields` sets, for a debt or a group.
struct Debt {
    rows: Vec<hm::CommitDriftRow>,
    total_drifted: i64,
    unread: i64,
    unread_causes: Vec<(PyStr, i64)>,
    unread_ids: Vec<PyStr>,
}

fn debt_of(c: &Value) -> Debt {
    let rows = ids(c.get("rows")).into_iter();
    Debt {
        rows: rows
            .map(|id| hm::CommitDriftRow::new(id, vec![], vec![], None, 0))
            .collect(),
        total_drifted: int(c, "total_drifted"),
        unread: int(c, "unread"),
        unread_causes: pairs(c.get("unread_causes")),
        unread_ids: ids(c.get("unread_ids")),
    }
}

fn report_of(c: &Value) -> hm::HealthReport {
    for k in c.as_object().expect("fields").keys() {
        let known = [
            "dead_weight",
            "contradicted",
            "cold",
            "drift",
            "cross",
            "provenance",
            "rare_scopes",
        ];
        assert!(known.contains(&k.as_str()), "unknown field {k}");
    }
    let mut r = hm::HealthReport::new(d1(), 30, 0, 0, 0);
    r.dead_weight = memories(c.get("dead_weight"));
    r.contradicted = memories(c.get("contradicted"));
    if let Some(cold) = c.get("cold") {
        let mut x = hm::ColdEndorsementMemories::new(int(cold, "min_retrievals"));
        x.rows = memories(cold.get("rows"));
        x.total = int(cold, "total");
        r.cold_endorsement_memories = x;
    }
    if let Some(d) = c.get("drift") {
        let debt = debt_of(d);
        let mut x = hm::CommitDriftDebt::new(Some(cps("github.com/a/b")), Some(cps("/w/b")));
        x.rows = debt.rows;
        x.total_drifted = debt.total_drifted;
        x.unread = debt.unread;
        x.unread_causes = debt.unread_causes;
        x.unread_ids = debt.unread_ids;
        r.commit_drift_debt = Some(x);
    }
    if let Some(groups) = c.get("cross") {
        let groups = groups.as_array().expect("groups").iter().enumerate();
        let groups = groups.map(|(j, g)| {
            let debt = debt_of(g);
            let mut x =
                hm::CrossRepoDriftGroup::new(cps(&format!("r{j}")), cps(&format!("/w/{j}")));
            x.rows = debt.rows;
            x.total_drifted = debt.total_drifted;
            x.unread = debt.unread;
            x.unread_causes = debt.unread_causes;
            x.unread_ids = debt.unread_ids;
            x
        });
        r.cross_repo_drift = Some(hm::CrossRepoDrift {
            groups: groups.collect(),
            ..Default::default()
        });
    }
    if let Some(p) = c.get("provenance") {
        let mut x = hm::ProvenanceDebt::new(vec![], int(p, "unaccounted_total"));
        x.unaccounted = ids(p.get("unaccounted"))
            .into_iter()
            .map(|id| hm::ProvenanceRow {
                id,
                scopes: vec![],
                summary: vec![],
                created: d1(),
            })
            .collect();
        r.provenance = Some(x);
    }
    r.rare_scopes = ids(c.get("rare_scopes"));
    r
}

// ---------------------------------------------------------------------------
// The answer, in the generator's spelling (`_rec_out`).
// ---------------------------------------------------------------------------

/// `_common.text_field(name, text)` into `out`.
fn put_text(out: &mut Map<String, Value>, name: &str, text: &[u32]) {
    match unicode::to_string(text) {
        Some(s) => out.insert(name.to_owned(), json!(s)),
        None => out.insert(format!("{name}_cps"), json!(text)),
    };
}

fn spelled(text: &[u32]) -> Value {
    let mut out = Map::new();
    put_text(&mut out, "v", text);
    Value::Object(out)
}

fn rec_out(r: &hm::Recommendation) -> Value {
    let mut out = Map::new();
    put_text(&mut out, "kind", &r.kind);
    put_text(&mut out, "summary", &r.summary);
    put_text(&mut out, "action", &r.action);
    out.insert("count".into(), json!(r.count.to_string()));
    let ids: Vec<Value> = r.memory_ids.iter().map(|id| spelled(id)).collect();
    out.insert("memory_ids".into(), json!(ids));
    match &r.scope {
        Some(s) => put_text(&mut out, "scope", s),
        None => {
            out.insert("scope".into(), Value::Null);
        }
    }
    Value::Object(out)
}

/// Whether the reference's answer holds a count the port's `i64` cannot.
fn past_i64(answer: &Value) -> bool {
    let recs = answer.as_array().expect("recommendations").iter();
    recs.map(|r| r["count"].as_str().expect("decimal"))
        .any(|n| n.parse::<i64>().is_err())
}

// ---------------------------------------------------------------------------
// The sweeps.
// ---------------------------------------------------------------------------

fn ascii(text: &[u32]) -> String {
    text.iter()
        .map(|&c| char::from_u32(c).filter(char::is_ascii).expect("ASCII"))
        .collect()
}

/// `_line`: the `json.dumps` of the answers' `to_dict`, or `NotPorted`.
fn line(report: &hm::HealthReport) -> String {
    match compute_recommendations(report) {
        Ok(recs) => {
            let v = PyValue::List(recs.iter().map(hm::Recommendation::to_dict).collect());
            ascii(&json::dumps(&v, DumpOptions::DEFAULT).expect("dumps"))
        }
        Err(e) => e.name().to_owned(),
    }
}

struct Pools {
    texts: Vec<PyStr>,
    ids: Vec<PyStr>,
    causes: Vec<PyStr>,
}

fn pools() -> Pools {
    let t = texts();
    let mut ids = t.clone();
    ids.extend((0..12).map(|j| cps(&format!("m{j}"))));
    let mut causes: Vec<PyStr> = CAUSES.iter().map(|c| cps(c)).collect();
    causes.extend([
        cps(""),
        cps("zz"),
        vec![0xE9, 0xD800],
        cps("\u{ffff}"),
        cps("\u{1f600}"),
    ]);
    Pools {
        texts: t,
        ids,
        causes,
    }
}

/// `_draw_size`.
fn draw_size(d: &mut Draw) -> i64 {
    if d.pick(2) != 0 {
        return d.pick_i(6);
    }
    draw_count(d)
}

/// `_draw_ids`, spelled.
fn draw_ids(d: &mut Draw, p: &Pools) -> Value {
    let n = d.pick(14);
    let ids: Vec<Value> = (0..n)
        .map(|_| spelled(&p.ids[d.pick_u(p.ids.len())]))
        .collect();
    json!(ids)
}

/// `_draw_debt`, spelled.
fn draw_debt(d: &mut Draw, p: &Pools) -> Value {
    let total = draw_size(d);
    let rows = draw_ids(d, p);
    let unread = draw_size(d);
    let n = d.pick_u(4);
    let start = d.pick_u(p.causes.len());
    let causes: Vec<Value> = (0..n)
        .map(|j| {
            let cause = spelled(&p.causes[(start + j) % p.causes.len()]);
            json!([cause, draw_size(d)])
        })
        .collect();
    let ids = draw_ids(d, p);
    json!({
        "total_drifted": total,
        "rows": rows,
        "unread": unread,
        "unread_causes": causes,
        "unread_ids": ids,
    })
}

/// The generator's `draw_buckets`, spelled as a row's `in`.
fn draw_buckets(d: &mut Draw, p: &Pools) -> Value {
    let mut c = Map::new();
    c.insert("dead_weight".into(), draw_ids(d, p));
    let contradicted = if d.pick(2) != 0 {
        draw_ids(d, p)
    } else {
        json!([])
    };
    c.insert("contradicted".into(), contradicted);
    let min_retrievals = draw_count(d);
    let total = draw_size(d);
    let rows = draw_ids(d, p);
    c.insert(
        "cold".into(),
        json!({"min_retrievals": min_retrievals, "total": total, "rows": rows}),
    );
    if d.pick(2) != 0 {
        c.insert("drift".into(), draw_debt(d, p));
    }
    if d.pick(2) != 0 {
        let n = d.pick(4);
        let groups: Vec<Value> = (0..n).map(|_| draw_debt(d, p)).collect();
        c.insert("cross".into(), json!(groups));
    }
    if d.pick(2) != 0 {
        let unaccounted = draw_size(d);
        let rows = draw_ids(d, p);
        c.insert(
            "provenance".into(),
            json!({"unaccounted_total": unaccounted, "unaccounted": rows}),
        );
    }
    if d.pick(2) != 0 {
        let n = d.pick(14);
        let scopes: Vec<Value> = (0..n)
            .map(|_| spelled(&p.texts[d.pick_u(p.texts.len())]))
            .collect();
        c.insert("rare_scopes".into(), json!(scopes));
    }
    Value::Object(c)
}

/// The sweep's digest and the number of lines declined.
fn sweep(kind: &str, seed: u64, count: usize) -> (String, usize) {
    let p = pools();
    let mut d = Draw(seed);
    let mut lines = Vec::with_capacity(count);
    for i in 0..count {
        let report = match kind {
            "report" => draw_report(&mut d, i, &p.texts),
            "buckets" => report_of(&draw_buckets(&mut d, &p)),
            other => panic!("unknown sweep {other}"),
        };
        lines.push(line(&report));
    }
    let declined = lines
        .iter()
        .filter(|l| *l == Error::NotPorted.name())
        .count();
    let h = Sha256::digest(lines.join("\n").as_bytes());
    (h.iter().map(|b| format!("{b:02x}")).collect(), declined)
}

#[test]
fn health_recommend_every_row() {
    let lines = jsonl(NAME);
    let header = &lines[0];
    let count = header["count"].as_u64().expect("count") as usize;
    assert_eq!(lines.len(), count + 3, "{NAME}: header, rows, two sweeps");
    let caps = &header["caps"];
    assert_eq!(
        caps["recommendation_row"],
        json!(hm::RECOMMENDATION_ROW_CAP)
    );
    assert_eq!(
        caps["recommendation_size_floor"],
        json!(hm::RECOMMENDATION_SIZE_FLOOR)
    );
    assert_eq!(header["kinds"], json!(hm::RECOMMENDATION_KINDS));
    assert_eq!(header["remedies"], json!(UNREAD_REMEDIES));
    let mut failures = Vec::new();
    let mut checked = 0;
    let mut declined = 0;
    let mut kinds_seen = std::collections::BTreeSet::new();
    for (n, row) in lines[1..=count].iter().enumerate() {
        assert_eq!(row["k"], "rec");
        let want = &row["r"];
        let got = compute_recommendations(&report_of(&row["in"]));
        let ok = if past_i64(want) {
            declined += 1;
            got == Err(Error::NotPorted)
        } else {
            match &got {
                Ok(recs) => {
                    kinds_seen.extend(recs.iter().map(|r| r.kind.clone()));
                    json!(recs.iter().map(rec_out).collect::<Vec<_>>()) == *want
                }
                Err(_) => false,
            }
        };
        if !ok {
            let got = got.map(|recs| recs.iter().map(rec_out).collect::<Vec<_>>());
            failures.push(format!("row {n}: {row}\n got {got:?}"));
        }
        checked += 1;
    }
    assert!(
        failures.is_empty(),
        "{} rows differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(declined > 0, "the file pins a total past i64");
    assert_eq!(
        kinds_seen.len(),
        hm::RECOMMENDATION_KINDS.len(),
        "every kind is answered by some row"
    );
    assert_count(NAME, checked, count);
}

fn check_sweep(kind: &str, at: usize) {
    let lines = jsonl(NAME);
    let count = lines[0]["count"].as_u64().expect("count") as usize;
    let s = &lines[count + at];
    assert_eq!(s["k"], kind);
    let n = s["count"].as_u64().expect("count") as usize;
    assert!(n > 0, "an empty sweep");
    let (got, declined) = sweep(kind, s["seed"].as_u64().expect("seed"), n);
    assert_eq!(declined as u64, s["declined"].as_u64().expect("declined"));
    assert!(
        declined > 0 && declined < n,
        "the sweep declines on some draws"
    );
    assert_eq!(got, s["sha256"].as_str().expect("sha256"), "sweep {s}");
}

#[test]
fn health_recommend_report_sweep() {
    check_sweep("report", 1);
}

#[test]
fn health_recommend_buckets_sweep() {
    check_sweep("buckets", 2);
}
