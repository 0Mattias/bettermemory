//! The migration run's probes, prefetch, resolutions and live root
//! against `membership_migrate_probe.jsonl`.
//!
//! A `read_probe` row replays the reads the reference made over a
//! scratch folder (`os.stat`, `location.capture`, `os.path.realpath`)
//! through `membership_migrate::read_probe` and compares the calls, in
//! order, and the probe. A run case opens a store as the fixture's are,
//! binds a `membership_migrate::Run` to it with the case's liveness, and
//! runs each step as `gen_membership_migrate_run._do_probe` runs it over
//! the case's machine, histories and ladder (`common/migrate_probe.rs`);
//! then compares its answer or the class it raised, the machine's reads
//! (sorted), the stubs' calls in order, the run's state, the clocks read,
//! the log rows it committed and, after `live_root`, the membership
//! tables. POSIX only, as the fixture is;
//! `membership_migrate_probe_not_posix.rs` records the gap elsewhere.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
#[path = "common/migrate_probe.rs"]
mod migrate_probe;
#[path = "common/migrate_run.rs"]
mod migrate_run;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bettermemory_core::membership_migrate::{read_probe, Live, Record, Run};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::unicode::cps;
use common::jsonl;
use common::opened::{differing, state};
use common::parity::Ledger;
use common::rows::Replay;
use common::written;
use membership_model::tables;
use migrate_probe::{
    board, class_of, live_rows, loc_spec, open_run, probe_spec, probed, run_state, t, Ladder,
    Machine, Reads, Tables,
};
use migrate_run::Marks;
use serde_json::{json, Value};

/// One `read_probe` row: the recorded reads replayed in order.
fn read_probe_row(row: &Value) -> Result<(), String> {
    let path = row["path"].as_str().expect("a path");
    let reads = row["reads"].as_array().expect("reads");
    let mut tables = Tables {
        stat: BTreeMap::new(),
        capture: BTreeMap::new(),
        realpath: BTreeMap::new(),
        hang: Duration::ZERO,
    };
    for r in reads {
        let p = r[1].as_str().expect("a path").to_owned();
        match r[0].as_str().expect("a read") {
            "stat" => {
                tables.stat.insert(p, r[2].clone());
            }
            "capture" => {
                tables.capture.insert(p, r[2].clone());
            }
            "realpath" => {
                tables
                    .realpath
                    .insert(p, r[2].as_str().expect("real").to_owned());
            }
            other => panic!("a read {other}"),
        }
    }
    let log = Arc::new(Mutex::new(Vec::new()));
    let replay = Reads {
        tables: Arc::new(tables),
        log: Arc::clone(&log),
    };
    let got = match read_probe(
        &replay,
        &cps(path),
        row["at_root"].as_bool().expect("at_root"),
    ) {
        Ok(p) => json!({"answer": probe_spec(&p)}),
        Err(e) => json!({"raised": e.class}),
    };
    let want_calls: Vec<Value> = reads.iter().map(|r| json!([r[0], r[1]])).collect();
    let calls = log.lock().expect("log").clone();
    if calls != want_calls {
        return Err(format!(
            "{path:?}: reads {calls:?}, the reference {want_calls:?}"
        ));
    }
    let want = row
        .get("answer")
        .map(|a| json!({"answer": a}))
        .unwrap_or_else(|| json!({"raised": row["raised"]}));
    if got != want {
        return Err(format!("{path:?}: got {got}, the reference {want}"));
    }
    Ok(())
}

fn text(v: &Value) -> Vec<u32> {
    cps(v.as_str().expect("a text"))
}

/// `_do_probe(run, store, op, marks)`.
fn step(
    r: &mut Run<MembershipBinding>,
    b: &MembershipBinding,
    machine: &Machine,
    ladder: &mut Ladder,
    probes: &bettermemory_core::membership_migrate::ProbeBoard,
    op: &Value,
    marks: &mut Marks,
) -> Result<Value, bettermemory_core::membership::Error<bettermemory_core::store::write::WriteError>>
{
    let at_root = || op["at_root"].as_bool().expect("at_root");
    Ok(match op["op"].as_str().expect("op") {
        "probe" => probe_spec(&r.probe(probes, machine, &text(&op["path"]), at_root())?),
        "probe_all" => {
            let jobs: Vec<_> = op["jobs"]
                .as_array()
                .expect("jobs")
                .iter()
                .map(|j| (text(&j[0]), j[1].as_bool().expect("at_root")))
                .collect();
            r.probe_all(probes, machine, &jobs)?;
            Value::Null
        }
        "prefetch" => {
            r.prefetch(probes, machine, ladder);
            Value::Null
        }
        "live_set" => {
            r.live_set(probes, machine)?;
            live_rows(r, machine)
        }
        "set_live" => {
            let k = text(&op["checkout"]);
            let live = Live {
                checkout: k.clone(),
                path: text(&op["path"]),
                main: Default::default(),
                remotes: Default::default(),
                history: None,
            };
            r.live.insert(k, live);
            Value::Null
        }
        "location" => {
            let p = r.probe(probes, machine, &text(&op["path"]), true)?;
            let (loc, h) = r.location(machine, p.capture.as_ref().expect("a capture"));
            loc_spec(&loc, h.is_some())
        }
        "resolve" => {
            let p = r.probe(probes, machine, &text(&op["path"]), true)?;
            match r.resolve(ladder, machine, p.capture.as_ref().expect("a capture"))? {
                None => Value::Null,
                Some(res) => json!([
                    res.project.as_deref().map(t),
                    res.checkout.as_deref().map(t),
                    t(&res.rule)
                ]),
            }
        }
        "live_project" => {
            let live = Live {
                checkout: text(&op["checkout"]),
                path: Vec::new(),
                main: Default::default(),
                remotes: Default::default(),
                history: None,
            };
            json!(t(&r.live_project(&live)?))
        }
        "live_root" => {
            let recs: Vec<Record> = op["records"]
                .as_array()
                .expect("records")
                .iter()
                .enumerate()
                .map(|(i, sets)| {
                    let mut rec = Record::new(
                        cps(&format!("R{i}")),
                        cps("memory"),
                        cps("memories"),
                        None,
                        Vec::new(),
                        Vec::new(),
                    );
                    rec.strong = sets[0]
                        .as_array()
                        .expect("strong")
                        .iter()
                        .map(text)
                        .collect();
                    rec.weak = sets[1].as_array().expect("weak").iter().map(text).collect();
                    rec
                })
                .collect();
            let root = text(&op["root"]);
            r.probe(probes, machine, &root, true)?;
            r.live_root(ladder, machine, &root, &recs)?;
            Value::Null
        }
        _ => match migrate_run::run(r, b, op, marks)? {
            PyValue::None => Value::Null,
            other => panic!("a setup op answered {other:?}"),
        },
    })
}

fn run_case(case: &Value, header: &Value) -> Result<usize, String> {
    let name = case["case"].as_str().expect("name");
    let store_id = header["store_id"].as_str().expect("id");
    let pragmas = header["pragmas"].as_array().expect("pragmas");
    let migrate_probe::Opened {
        at,
        clocks,
        binding,
        run: mut r,
    } = open_run(header, &format!("migrate-probe-{name}"), case);
    let parts = differing(
        &header["opened"],
        &state(&at.case, &at.root, store_id, pragmas),
    );
    if !parts.is_empty() {
        return Err(format!("{name}: the opened store differs in {parts:?}"));
    }
    let calls = Rc::new(RefCell::new(Vec::new()));
    let machine = Machine::of(case, Rc::clone(&calls));
    let mut ladder = Ladder {
        spec: case["ladder"].clone(),
        calls: Rc::clone(&calls),
    };
    let probes = board();
    let mut marks = Marks::default();
    let mut checked = 0;
    for s in case["steps"].as_array().expect("steps") {
        let label = format!("{name} step {}", s["step"]);
        *clocks.0.borrow_mut() = Replay::of(s);
        calls.borrow_mut().clear();
        machine.drain();
        let was = probed(&r);
        let before = written::last_seq(&at.file);
        let got = match step(
            &mut r,
            &binding,
            &machine,
            &mut ladder,
            &probes,
            &s["op"],
            &mut marks,
        ) {
            Ok(v) => json!({"answer": v}),
            Err(e) => json!({"raised": class_of(&e)}),
        };
        if got != s["outcome"] {
            return Err(format!(
                "{label}: got {got}, the reference {}",
                s["outcome"]
            ));
        }
        let reads = Value::Array(machine.drain());
        if reads != s["machine"] {
            return Err(format!(
                "{label}: the machine read {reads}, the reference {}",
                s["machine"]
            ));
        }
        let made = Value::Array(calls.borrow().clone());
        if made != s["calls"] {
            return Err(format!(
                "{label}: calls {made}\nthe reference {}",
                s["calls"]
            ));
        }
        let st = run_state(&r, &machine, &was);
        if st != s["state"] {
            return Err(format!("{label}: state {st}\nthe reference {}", s["state"]));
        }
        let replay = clocks.0.borrow();
        if !replay.drained() || s["reads"] != json!(replay.order) {
            return Err(format!(
                "{label}: clocks {:?}, the reference {}",
                replay.order, s["reads"]
            ));
        }
        drop(replay);
        let rows = written::log_rows(&at.file, before);
        if rows != s["rows"] {
            return Err(format!(
                "{label}: rows differ\nwant {}\ngot  {rows}",
                s["rows"]
            ));
        }
        if let Some(want) = s.get("tables") {
            let held = tables(&at.file);
            if held != *want {
                return Err(format!(
                    "{label}: the tables differ\nwant {want}\ngot  {held}"
                ));
            }
        }
        checked += 1;
    }
    drop(r);
    let parts = binding
        .into_parts()
        .map_err(|_| format!("{name}: the binding kept its store"))?;
    parts
        .store
        .close()
        .map_err(|e| format!("{name}: close: {e}"))?;
    Ok(checked)
}

#[test]
fn every_probe_and_run_step_answers_as_the_reference() {
    let mut lines = jsonl("membership_migrate_probe.jsonl");
    let header = lines.remove(0);
    assert_eq!(header["machine"], "M1");
    let (rows, cases): (Vec<Value>, Vec<Value>) =
        lines.into_iter().partition(|l| l["k"] == "read_probe");
    let mut failures = Vec::new();
    let mut rows_checked = 0;
    for row in &rows {
        match read_probe_row(row) {
            Ok(()) => rows_checked += 1,
            Err(e) => failures.push(e),
        }
    }
    let mut steps_checked = 0;
    for case in &cases {
        match run_case(case, &header) {
            Ok(n) => steps_checked += n,
            Err(e) => failures.push(e),
        }
    }
    let steps: usize = cases
        .iter()
        .map(|c| c["steps"].as_array().map_or(0, Vec::len))
        .sum();
    assert!(!rows.is_empty() && steps > 0, "the file holds no case");
    assert!(
        !failures.is_empty() || (steps_checked == steps && rows_checked == rows.len()),
        "{rows_checked} rows and {steps_checked} steps checked of {} and {steps}",
        rows.len()
    );
    eprintln!(
        "membership_migrate_probe.jsonl: {rows_checked} probes, {} cases, {steps_checked} steps checked",
        cases.len()
    );
    let ledger = Ledger::new(
        "every_probe_and_run_step_answers_as_the_reference",
        "membership_migrate_probe.jsonl",
    );
    ledger.settle(rows.len() + cases.len(), &failures);
}
