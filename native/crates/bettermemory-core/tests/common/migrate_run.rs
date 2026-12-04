//! The ops of `membership_migrate_run.jsonl`
//! (`tests/contract/gen_membership_migrate_run.py`, `_do`) run against the
//! native `membership_migrate::Run` over the native writing store, and
//! the run the fixture builds: machine `M1`, every view `missing`, `now`
//! pinned.

#![allow(dead_code)]

use std::rc::Rc;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::machine::{MachineFacts, MachineIdentity};
use bettermemory_core::membership::{Error, LivenessSeam};
use bettermemory_core::membership_migrate::{Decision, Record, Run};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::session::OrderedMap;
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::store::write::WriteError;
use bettermemory_core::unicode::{self, cps};
use rusqlite::types::Value as Sql;
use serde_json::Value;

use super::common::written;

pub type MigrateRun = Run<MembershipBinding>;
pub type Failed = Error<WriteError>;

/// `gen_membership_migrate_run.RECORDS` and `COUNTED`.
pub const RECORDS: [&str; 3] = ["memories", "tombstones", "episodes"];
pub const COUNTED: [&str; 5] = [
    "projects",
    "checkouts",
    "checkout_views",
    "project_witnesses",
    "proposals",
];

/// The mark a `mark` op keeps: the digests, the counts and the seq.
#[derive(Default)]
pub struct Marks {
    pub before: OrderedMap<PyStr, String>,
    pub counts: OrderedMap<PyStr, i64>,
    pub seq: i64,
}

/// `MachineIdentity("M1", MachineFacts(None, None, None), ...)`.
pub fn identity(id: &str) -> MachineIdentity {
    MachineIdentity {
        id: cps(id),
        facts: MachineFacts {
            hardware: None,
            hostname: None,
            id_file: None,
        },
        predecessor: None,
        minted: false,
        cloned: false,
        facts_updated: false,
        recorded: None,
    }
}

/// The fixture's run over `binding`.
pub fn open(binding: &MembershipBinding, now: DateTime) -> MigrateRun {
    Run::open(
        binding.clone(),
        identity("M1"),
        Rc::new(move || now),
        LivenessSeam::Given(Box::new(|_, _| cps("missing"))),
        false,
        false,
    )
    .unwrap_or_else(|_| panic!("the run"))
}

fn text(v: &Value) -> PyStr {
    cps(v.as_str().expect("a text"))
}

fn arg(v: &Value) -> PyValue {
    written::payload(&serde_json::to_string(v).expect("json"))
}

fn int(n: i64) -> PyValue {
    PyValue::int(i128::from(n))
}

fn strs<'a>(items: impl IntoIterator<Item = &'a PyStr>) -> PyValue {
    PyValue::List(items.into_iter().cloned().map(PyValue::Str).collect())
}

/// `_record(rec)`.
pub fn record(r: &Record) -> PyValue {
    PyValue::List(vec![
        PyValue::Str(r.id.clone()),
        PyValue::Str(r.kind.clone()),
        PyValue::Str(r.table.clone()),
        r.origin.clone().map_or(PyValue::None, PyValue::Dict),
        PyValue::Str(r.first.clone()),
        PyValue::Str(r.last.clone()),
        strs(&r.strong),
        strs(&r.weak),
    ])
}

fn counter(c: &OrderedMap<PyStr, i64>) -> PyValue {
    PyValue::List(
        c.iter()
            .map(|(k, n)| PyValue::List(vec![PyValue::Str(k.clone()), int(*n)]))
            .collect(),
    )
}

fn param(v: &Value) -> Sql {
    match v {
        Value::Null => Sql::Null,
        Value::String(t) => Sql::Text(t.clone()),
        Value::Number(n) if n.is_i64() => Sql::Integer(n.as_i64().expect("an int")),
        Value::Number(n) => Sql::Real(n.as_f64().expect("a float")),
        Value::Object(o) if o.contains_key("$float") => {
            let repr = o["$float"].as_str().expect("a float's repr");
            Sql::Real(repr.parse().expect("a float"))
        }
        Value::Object(o) => {
            let hex = o["$blob"].as_str().expect("a blob");
            Sql::Blob(
                (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
                    .collect(),
            )
        }
        other => panic!("a parameter {other}"),
    }
}

fn counts_of(v: &PyValue) -> OrderedMap<PyStr, i64> {
    let PyValue::Dict(items) = v else {
        panic!("counts")
    };
    let mut out = OrderedMap::default();
    for (k, n) in items {
        let (PyValue::Str(k), PyValue::Int(n)) = (k, n) else {
            panic!("a count")
        };
        out.insert(k.clone(), n.parse().expect("an i64"));
    }
    out
}

/// `_do(run, store, op, marks)`.
pub fn run(
    r: &mut MigrateRun,
    b: &MembershipBinding,
    op: &Value,
    marks: &mut Marks,
) -> Result<PyValue, Failed> {
    let what = op["op"].as_str().expect("op");
    Ok(match what {
        "sql" => {
            for statement in op["statements"].as_array().expect("statements") {
                let params: Vec<Sql> = statement[1]
                    .as_array()
                    .expect("params")
                    .iter()
                    .map(param)
                    .collect();
                b.with_connection(|c| {
                    c.execute(
                        statement[0].as_str().expect("sql"),
                        rusqlite::params_from_iter(params),
                    )
                })
                .expect("sql");
            }
            PyValue::None
        }
        "put" => {
            r.put(op["kind"].as_str().expect("kind"), &arg(&op["row"]))?;
            PyValue::None
        }
        "event" => {
            let payload = arg(&op["payload"]);
            let PyValue::Dict(items) = &payload else {
                panic!("a payload")
            };
            let names: Vec<String> = items
                .iter()
                .map(|(k, _)| match k {
                    PyValue::Str(k) => unicode::to_string(k).expect("a name"),
                    other => panic!("a key {other:?}"),
                })
                .collect();
            let given = names
                .iter()
                .zip(items)
                .map(|(k, (_, v))| (k.as_str(), v.clone()))
                .collect();
            r.event(op["kind"].as_str().expect("kind"), given)?;
            PyValue::None
        }
        "home" => {
            let rec = &op["record"];
            let made = Record::new(
                text(&rec[0]),
                text(&rec[1]),
                text(&rec[2]),
                None,
                Vec::new(),
                Vec::new(),
            );
            let checkout = op["checkout"].as_str().map(cps);
            r.home(
                &made,
                &text(&op["project"]),
                checkout.as_deref(),
                &text(&op["rule"]),
            )?;
            PyValue::None
        }
        "unhomed" => PyValue::List(r.unhomed()?.iter().map(record).collect()),
        "evidence" => {
            let mut records = r.unhomed()?;
            r.evidence(&mut records)?;
            PyValue::List(records.iter().map(record).collect())
        }
        "moves" => PyValue::List(
            r.moves()?
                .iter()
                .map(|((a, b), n)| {
                    PyValue::List(vec![
                        PyValue::List(vec![PyValue::Str(a.clone()), PyValue::Str(b.clone())]),
                        int(*n),
                    ])
                })
                .collect(),
        ),
        "prior" => PyValue::List(
            r.prior()?
                .iter()
                .map(|(k, d)| PyValue::List(vec![PyValue::Str(k.clone()), d.clone()]))
                .collect(),
        ),
        "known_view" => match r.known_view(&text(&op["path"]))? {
            Some(k) => PyValue::List(vec![PyValue::Str(k.id), PyValue::Str(k.kind)]),
            None => PyValue::None,
        },
        "remotes" => PyValue::List(
            r.remotes()?
                .iter()
                .map(|(p, keys)| PyValue::List(vec![PyValue::Str(p.clone()), strs(keys)]))
                .collect(),
        ),
        "name" => PyValue::Str(r.name(&text(&op["project"]))?),
        "canon" => PyValue::Str(r.canon(&text(&op["project"]))?),
        "count" => int(r.count(op["table"].as_str().expect("table"))?),
        "last_seq" => int(r.last_seq()?),
        "mark" => {
            let mut before = OrderedMap::default();
            for t in RECORDS {
                before.insert(cps(t), r.digest(t)?);
            }
            let mut counts = OrderedMap::default();
            for t in COUNTED {
                counts.insert(cps(t), r.count(t)?);
            }
            *marks = Marks {
                before,
                counts,
                seq: r.last_seq()?,
            };
            PyValue::List(vec![
                PyValue::Dict(
                    marks
                        .counts
                        .iter()
                        .map(|(k, n)| (PyValue::Str(k.clone()), int(*n)))
                        .collect(),
                ),
                int(marks.seq),
            ])
        }
        "same" => {
            let mut out = Vec::new();
            for t in RECORDS {
                out.push(PyValue::Bool(
                    Some(&r.digest(t)?) == marks.before.get(&cps(t)),
                ));
            }
            PyValue::List(out)
        }
        "totals" => {
            let counts = op.get("counts").map(|c| counts_of(&arg(c)));
            let seq = op
                .get("seq")
                .map_or(marks.seq, |q| q.as_i64().expect("seq"));
            r.totals(&marks.before, counts.as_ref().unwrap_or(&marks.counts), seq)?
                .to_dict()
        }
        "decide" => {
            let mut d = Decision::new(
                text(&op["path"]),
                text(&op["state"]),
                text(&op["project"]),
                op["checkout"].as_str().map(cps),
                text(&op["rule"]),
            );
            d.recorded = op["recorded"].as_i64().expect("recorded");
            for pair in op["held"].as_array().expect("held") {
                d.held
                    .insert(text(&pair[0]), pair[1].as_i64().expect("held"));
            }
            r.decided.insert(text(&op["path"]), d);
            PyValue::None
        }
        "tally" => {
            let n = op["n"].as_i64().expect("n");
            let key = text(&op["key"]);
            match op["counter"].as_str().expect("counter") {
                "homed" => r.homed.insert(key, n),
                "homes_by_rule" => r.homes_by_rule.insert(key, n),
                "per_root" => {
                    let root = text(&op["root"]);
                    let mut c = r.per_root.get(&root).cloned().unwrap_or_default();
                    c.insert(key, n);
                    r.per_root.insert(root, c);
                }
                other => panic!("counter {other}"),
            }
            PyValue::None
        }
        "report" => r.root_report(&text(&op["root"]))?.to_dict(),
        "state" => PyValue::List(vec![
            counter(&r.homes_by_rule),
            counter(&r.homed),
            PyValue::List(
                r.per_root
                    .iter()
                    .map(|(k, c)| PyValue::List(vec![PyValue::Str(k.clone()), counter(c)]))
                    .collect(),
            ),
            int(r.model.rows().len() as i64),
        ]),
        other => panic!("op {other} is not run here"),
    })
}
