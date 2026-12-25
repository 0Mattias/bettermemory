//! The scripted store and admission of `response_objections.jsonl`, the
//! two runners and the sweep rule, as the generator writes them
//! (`tests/contract/gen_response_objections.py`). The store's use-event
//! reads answer their script too, for the unit that reads them.

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Memory, MemoryLink};
use bettermemory_core::response_links::candidate_link_rows;
use bettermemory_core::response_objections::{
    attach_link_annotations, contradicting_ids, AdmissionError, Admit, Edge, Fault, LinkBounds,
    LinkMap, ObjectionAdmission, ObjectionStore, ReadError,
};
use bettermemory_core::response_trust::Row;
use bettermemory_core::unicode;
use serde_json::{json, Value};

use super::response_leaf::{link_type, memory as leaf_memory};

pub type Log = Rc<RefCell<Vec<Value>>>;

pub fn cps(s: &str) -> PyStr {
    unicode::cps(s)
}

pub fn text(t: &[u32]) -> String {
    unicode::to_string(t).expect("text")
}

fn strs(v: &Value) -> Vec<PyStr> {
    v.as_array()
        .expect("a list")
        .iter()
        .map(|s| cps(s.as_str().expect("a str")))
        .collect()
}

fn spell_ids(ids: &[PyStr]) -> Value {
    Value::Array(ids.iter().map(|i| json!(text(i))).collect())
}

/// A memory from its spelling ``[id, scopes, body, links]``.
pub fn memory(spec: &Value) -> Memory {
    let mut m = leaf_memory(0, &[]);
    m.fields.id = cps(spec[0].as_str().expect("an id"));
    m.fields.scopes = strs(&spec[1]);
    m.fields.body = cps(spec[2].as_str().expect("a body"));
    m.links = spec[3]
        .as_array()
        .expect("links")
        .iter()
        .map(|l| MemoryLink {
            link_type: link_type(l[0].as_str().expect("a type")),
            target_id: cps(l[1].as_str().expect("a target")),
            note: l[2].as_str().map(cps),
        })
        .collect();
    m
}

fn edges(v: &Value) -> Vec<Edge> {
    v.as_array()
        .expect("edges")
        .iter()
        .map(|e| {
            (
                cps(e[0].as_str().expect("a type")),
                cps(e[1].as_str().expect("an id")),
                e[2].as_str().map(cps),
            )
        })
        .collect()
}

pub fn map_of(v: &Value) -> LinkMap {
    v.as_array()
        .expect("a map")
        .iter()
        .map(|r| {
            (
                cps(r[0].as_str().expect("an id")),
                (edges(&r[1]), edges(&r[2])),
            )
        })
        .collect()
}

pub fn spell_map(map: &LinkMap) -> Value {
    let e = |rows: &Vec<Edge>| {
        Value::Array(
            rows.iter()
                .map(|(t, o, n)| json!([text(t), text(o), n.as_ref().map(|n| text(n))]))
                .collect(),
        )
    };
    Value::Array(
        map.iter()
            .map(|(id, (o, i))| json!([text(id), e(o), e(i)]))
            .collect(),
    )
}

/// A JSON value as Python's `json` reads it.
pub fn py(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) => PyValue::int(i128::from(n.as_i64().expect("an int"))),
        Value::String(s) => PyValue::str(s),
        Value::Array(items) => PyValue::List(items.iter().map(py).collect()),
        Value::Object(m) => {
            PyValue::Dict(m.iter().map(|(k, v)| (PyValue::str(k), py(v))).collect())
        }
    }
}

/// An event row: a JSON object's pairs.
pub fn event_row(v: &Value) -> Row {
    v.as_object()
        .expect("an event is a dict")
        .iter()
        .map(|(k, v)| (PyValue::str(k), py(v)))
        .collect()
}

/// `_common.neutral` of the values these functions answer.
pub fn to_neutral(v: &PyValue) -> Value {
    match v {
        PyValue::None => json!({"t": "null"}),
        PyValue::Bool(b) => json!({"t": "bool", "v": b}),
        PyValue::Int(s) => json!({"t": "int", "v": s}),
        PyValue::Str(s) => json!({"t": "str", "v": text(s)}),
        PyValue::List(items) => {
            json!({"t": "list", "v": items.iter().map(to_neutral).collect::<Vec<_>>()})
        }
        PyValue::Dict(pairs) => json!({"t": "dict", "v": pairs
            .iter()
            .map(|(k, v)| json!([to_neutral(k), to_neutral(v)]))
            .collect::<Vec<_>>()}),
        other => panic!("no neutral form here for {other:?}"),
    }
}

pub fn read_error(key: &str) -> ReadError {
    match key {
        "nf" => ReadError::MemoryNotFound,
        "tomb" => ReadError::Tombstoned,
        "os" => ReadError::Os,
        "sql" => ReadError::Sqlite,
        other => ReadError::Other(other.to_string()),
    }
}

pub fn fault_key(f: &Fault) -> String {
    match f {
        Fault::Read(ReadError::MemoryNotFound) => "nf".into(),
        Fault::Read(ReadError::Tombstoned) => "tomb".into(),
        Fault::Read(ReadError::Os) => "os".into(),
        Fault::Read(ReadError::Sqlite) => "sql".into(),
        Fault::Read(ReadError::Other(s)) => s.clone(),
        Fault::Admission(AdmissionError(s)) => s.clone(),
    }
}

/// `_Gate`: refuses `no`, raises at the `pe`-th prime and at `ae`.
pub struct Gate {
    no: Vec<String>,
    pe: Vec<u64>,
    ae: Vec<String>,
    primes: u64,
    log: Log,
}

impl Gate {
    pub fn new(script: &Value, log: Log) -> Gate {
        let list = |k: &str| -> Vec<Value> {
            script
                .get(k)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        Gate {
            no: list("no")
                .iter()
                .map(|v| v.as_str().expect("id").to_string())
                .collect(),
            pe: list("pe")
                .iter()
                .map(|v| v.as_u64().expect("index"))
                .collect(),
            ae: list("ae")
                .iter()
                .map(|v| v.as_str().expect("id").to_string())
                .collect(),
            primes: 0,
            log,
        }
    }
}

impl ObjectionAdmission for Gate {
    fn prime(&mut self, ids: &[PyStr]) -> Result<(), AdmissionError> {
        self.log.borrow_mut().push(json!(["prime", spell_ids(ids)]));
        let n = self.primes;
        self.primes += 1;
        if self.pe.contains(&n) {
            return Err(AdmissionError("adm".into()));
        }
        Ok(())
    }

    fn admits_id(&mut self, id: &[u32]) -> Result<bool, AdmissionError> {
        let id = text(id);
        self.log.borrow_mut().push(json!(["admits", id]));
        if self.ae.contains(&id) {
            return Err(AdmissionError("adm".into()));
        }
        Ok(!self.no.contains(&id))
    }
}

/// `_Store`: each read answers its script and logs the call.
pub struct Store {
    pub s: Value,
    pub log: Log,
}

impl Store {
    fn answer(&self, name: &str) -> Result<Value, ReadError> {
        match self.s.get(name) {
            None => Ok(json!([])),
            Some(got) if got[0] == "err" => Err(read_error(got[1].as_str().expect("a key"))),
            Some(got) => Ok(got[1].clone()),
        }
    }

    fn events(&self, name: &str) -> Result<Vec<Row>, ReadError> {
        Ok(self
            .answer(name)?
            .as_array()
            .expect("events")
            .iter()
            .map(event_row)
            .collect())
    }
}

impl ObjectionStore for Store {
    fn open_conflict_pairs(&mut self) -> Result<Vec<(PyStr, PyStr, PyStr)>, ReadError> {
        self.log.borrow_mut().push(json!(["pairs"]));
        let word = |v: &Value| cps(v.as_str().expect("an id"));
        Ok(self
            .answer("pairs")?
            .as_array()
            .expect("pairs")
            .iter()
            .map(|p| (word(&p[0]), word(&p[1]), word(&p[2])))
            .collect())
    }

    fn links_for_many(&mut self, ids: &[PyStr]) -> Result<LinkMap, ReadError> {
        self.log.borrow_mut().push(json!(["links", spell_ids(ids)]));
        Ok(map_of(&self.answer("links")?))
    }

    fn load_one(&mut self, id: &[u32]) -> Result<Memory, ReadError> {
        let id = text(id);
        self.log.borrow_mut().push(json!(["load", id]));
        match self.s.get("load").and_then(|l| l.get(&id)) {
            None => Err(ReadError::MemoryNotFound),
            Some(Value::String(key)) => Err(read_error(key)),
            Some(spec) => Ok(memory(spec)),
        }
    }

    fn records_linking_to(
        &mut self,
        ids: &[PyStr],
        admit: Option<Admit<'_>>,
    ) -> Result<Vec<Memory>, ReadError> {
        self.log
            .borrow_mut()
            .push(json!(["lt", spell_ids(ids), admit.is_some()]));
        let records: Vec<Memory> = self
            .answer("lt")?
            .as_array()
            .expect("records")
            .iter()
            .map(memory)
            .collect();
        let Some(admit) = admit else {
            return Ok(records);
        };
        let names: Vec<PyStr> = records.iter().map(|m| m.fields.id.clone()).collect();
        let kept = admit(&names).map_err(|AdmissionError(e)| ReadError::Other(e))?;
        Ok(records
            .into_iter()
            .filter(|m| kept.contains(&m.fields.id))
            .collect())
    }

    fn scopes_for(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, Vec<PyStr>)>, ReadError> {
        self.log.borrow_mut().push(json!(["sc", spell_ids(ids)]));
        Ok(self
            .answer("sc")?
            .as_array()
            .expect("scopes")
            .iter()
            .map(|p| (cps(p[0].as_str().expect("an id")), strs(&p[1])))
            .filter(|(id, _)| ids.contains(id))
            .collect())
    }

    fn negative_uses(&mut self, since: &DateTime) -> Result<Vec<Row>, ReadError> {
        self.log
            .borrow_mut()
            .push(json!(["neg", since.isoformat()]));
        self.events("neg")
    }

    fn events_of_kinds(
        &mut self,
        kinds: &[&str],
        since: &DateTime,
        naming: Option<&[PyStr]>,
    ) -> Result<Vec<Row>, ReadError> {
        let naming = naming.map_or(Value::Null, spell_ids);
        self.log
            .borrow_mut()
            .push(json!(["uses", kinds, since.isoformat(), naming]));
        self.events("uses")
    }
}

fn rows(hits: &[PyStr], nout: usize, pre: bool) -> Vec<Row> {
    (0..nout)
        .map(|i| {
            let id = hits.get(i).map_or_else(
                || PyValue::str(&format!("x{i}")),
                |h| PyValue::Str(h.clone()),
            );
            if pre {
                vec![
                    (PyValue::str("contradicts"), PyValue::int(1)),
                    (PyValue::str("id"), id),
                    (PyValue::str("superseded_by"), PyValue::int(2)),
                ]
            } else {
                vec![(PyValue::str("id"), id)]
            }
        })
        .collect()
}

fn spell_rows(rows: &[Row]) -> Value {
    Value::Array(
        rows.iter()
            .map(|r| to_neutral(&PyValue::Dict(r.clone())))
            .collect(),
    )
}

fn parts(case: &Value) -> (Log, Store, Option<Gate>) {
    let log: Log = Rc::default();
    let store = Store {
        s: case.get("st").cloned().unwrap_or(json!({})),
        log: log.clone(),
    };
    let gate = case.get("adm").map(|a| Gate::new(a, log.clone()));
    (log, store, gate)
}

fn excluded(case: &Value) -> Vec<PyStr> {
    case.get("ex").map(strs).unwrap_or_default()
}

pub fn run_links(case: &Value) -> Value {
    let (log, mut store, mut gate) = parts(case);
    let hits = strs(&case["hits"]);
    let nout = case["nout"].as_u64().expect("nout") as usize;
    let mut out = rows(&hits, nout, case.get("pre").is_some_and(|p| p == true));
    let bounds = case
        .get("b")
        .map_or_else(LinkBounds::default, |b| LinkBounds {
            max_per_hit: b[0].as_i64().expect("an int"),
            max_total: b[1].as_i64().expect("an int"),
        });
    let mems: Vec<Memory> = case["mem"]
        .as_array()
        .expect("mem")
        .iter()
        .map(memory)
        .collect();
    let got = attach_link_annotations(
        &mut out,
        &hits,
        &mems,
        &mut store,
        gate.as_mut().map(|g| g as &mut dyn ObjectionAdmission),
        &excluded(case),
        bounds,
    );
    let mut answer = json!({"rows": spell_rows(&out)});
    match got {
        Ok(map) => answer["map"] = spell_map(&map),
        Err(f) => answer["raise"] = json!(fault_key(&f)),
    }
    answer["log"] = Value::Array(log.borrow().clone());
    answer
}

pub fn run_contra(case: &Value) -> Value {
    let (log, mut store, mut gate) = parts(case);
    let lm = case.get("lm").map(map_of);
    let got = contradicting_ids(
        &mut store,
        &strs(&case["ids"]),
        gate.as_mut().map(|g| g as &mut dyn ObjectionAdmission),
        &excluded(case),
        lm.as_ref(),
    );
    let mut answer = json!({});
    match got {
        Ok(r) => {
            answer["r"] = Value::Array(
                r.iter()
                    .map(|(id, others)| json!([text(id), spell_ids(others)]))
                    .collect(),
            )
        }
        Err(f) => answer["raise"] = json!(fault_key(&f)),
    }
    answer["log"] = Value::Array(log.borrow().clone());
    answer
}

/// `_Draw`: a 64-bit LCG.
pub struct Draw(pub u64);

impl Draw {
    pub fn next(&mut self, m: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % m
    }
}

const POOL: [&str; 6] = ["a", "b", "c", "d", "e", "f"];
const KINDS: [&str; 4] = ["supersedes", "contradicts", "extends", "depends_on"];
const LOAD_ERRORS: [&str; 5] = ["nf", "tomb", "os", "sql", "other"];

/// `_links_case`: one random graph, an attach and a contradicting_ids.
pub fn links_case(d: &mut Draw) -> Value {
    let mut mems: Vec<Value> = Vec::new();
    for mid in POOL {
        if d.next(4) == 0 {
            continue;
        }
        let n = d.next(4);
        let links: Vec<Value> = (0..n)
            .map(|_| {
                let k = KINDS[d.next(4) as usize];
                let o = POOL[d.next(6) as usize];
                let note = if d.next(2) == 0 {
                    Value::Null
                } else {
                    json!("n")
                };
                json!([k, o, note])
            })
            .collect();
        let scope = format!("s{}", d.next(2));
        mems.push(json!([mid, [scope], format!("B{mid}. more"), links]));
    }
    let nh = d.next(3) + 1;
    let hits: Vec<&str> = (0..nh).map(|_| POOL[d.next(6) as usize]).collect();
    let cands: Vec<Value> = mems.iter().filter(|_| d.next(2) == 0).cloned().collect();
    let mut load = serde_json::Map::new();
    for m in &mems {
        let v = if d.next(4) == 0 {
            json!(LOAD_ERRORS[d.next(5) as usize])
        } else {
            m.clone()
        };
        load.insert(m[0].as_str().expect("id").to_string(), v);
    }
    let links_ok = d.next(3) != 0;
    let lt_ok = d.next(4) != 0;
    let sc_ok = d.next(5) != 0;
    let mut adm: Option<Value> = None;
    if d.next(3) != 0 {
        let no: Vec<&str> = POOL.iter().copied().filter(|_| d.next(4) == 0).collect();
        let mut a = json!({ "no": no });
        if d.next(6) == 0 {
            a["pe"] = json!([d.next(2)]);
        }
        if d.next(8) == 0 {
            a["ae"] = json!([POOL[d.next(6) as usize]]);
        }
        adm = Some(a);
    }
    let ex: Vec<&str> = if d.next(3) == 0 { vec!["s1"] } else { vec![] };
    let bounds = d.next(4) == 0;
    let pass_map = d.next(2) == 0;
    let memories: Vec<Memory> = mems.iter().map(memory).collect();
    let hit_ids: Vec<PyStr> = hits.iter().map(|h| cps(h)).collect();
    let store_map: LinkMap = candidate_link_rows(memories.iter(), hit_ids.iter())
        .into_iter()
        .map(|(id, (o, i))| {
            let e = |r: Vec<bettermemory_core::response_links::Edge>| -> Vec<Edge> {
                r.into_iter().map(|(k, o, n)| (cps(k), o, n)).collect()
            };
            (id, (e(o), e(i)))
        })
        .collect();
    let st = json!({
        "links": if links_ok { json!(["ok", spell_map(&store_map)]) } else { json!(["err", "other"]) },
        "load": load,
        "lt": if lt_ok {
            json!(["ok", mems.iter().filter(|m| m[3].as_array().expect("links").iter()
                .any(|l| hits.contains(&l[1].as_str().expect("target")))).cloned().collect::<Vec<_>>()])
        } else { json!(["err", "os"]) },
        "sc": if sc_ok {
            json!(["ok", mems.iter().map(|m| json!([m[0], m[1]])).collect::<Vec<_>>()])
        } else { json!(["err", "sql"]) },
    });
    let mut links = json!({"mem": cands, "hits": hits, "nout": hits.len(), "st": st, "ex": ex});
    if let Some(a) = &adm {
        links["adm"] = a.clone();
    }
    if bounds {
        links["b"] = json!([1, 2]);
    }
    let answer = run_links(&links);
    let mut contra = json!({"ids": hits, "st": links["st"], "ex": ex});
    if let Some(a) = &adm {
        contra["adm"] = a.clone();
    }
    if pass_map && answer.get("map").is_some() {
        contra["lm"] = answer["map"].clone();
    }
    json!([answer, run_contra(&contra)])
}
