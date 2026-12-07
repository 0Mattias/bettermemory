//! The migration's gone roots, mints, legacy checkouts and prior views
//! against `membership_migrate_roots.jsonl`.
//!
//! A case opens a store as the fixture's are, binds a
//! `membership_migrate::Run` to it with the case's liveness, and runs each
//! step as `gen_membership_migrate_run._do_roots` runs it over the case's
//! machine and histories (`common/migrate_probe.rs`, `common/
//! migrate_roots.rs`); then compares its answer or the class it raised
//! (a `gone_root` answers the decision it set, `held` and `asks`
//! included), the machine's reads, the histories' calls in order, the
//! run's state (`live` and `decided` in order), the clocks read, the log
//! rows it committed and, after a write that committed one, the
//! membership tables. POSIX only, as the fixture is;
//! `membership_migrate_roots_not_posix.rs` records the gap elsewhere.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
#[path = "common/migrate_probe.rs"]
mod migrate_probe;
#[path = "common/migrate_roots.rs"]
mod migrate_roots;
#[path = "common/migrate_run.rs"]
mod migrate_run;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::pyvalue::PyValue;
use common::jsonl;
use common::opened::{differing, state};
use common::parity::Ledger;
use common::rows::Replay;
use common::written;
use membership_model::tables;
use migrate_probe::{board, class_of, open_run, probed, run_state, Machine};
use migrate_roots::{gone, roots_op};
use migrate_run::Marks;
use serde_json::{json, Value};

fn run_case(case: &Value, header: &Value) -> Result<usize, String> {
    let name = case["case"].as_str().expect("name");
    let store_id = header["store_id"].as_str().expect("id");
    let pragmas = header["pragmas"].as_array().expect("pragmas");
    let migrate_probe::Opened {
        at,
        clocks,
        binding,
        run: mut r,
    } = open_run(header, &format!("migrate-roots-{name}"), case);
    let parts = differing(
        &header["opened"],
        &state(&at.case, &at.root, store_id, pragmas),
    );
    if !parts.is_empty() {
        return Err(format!("{name}: the opened store differs in {parts:?}"));
    }
    let calls = Rc::new(RefCell::new(Vec::new()));
    let machine = Machine::of(case, Rc::clone(&calls));
    let probes = board();
    let at_machine = gone(&probes, &machine);
    let mut marks = Marks::default();
    let mut checked = 0;
    for s in case["steps"].as_array().expect("steps") {
        let label = format!("{name} step {}", s["step"]);
        *clocks.0.borrow_mut() = Replay::of(s);
        calls.borrow_mut().clear();
        machine.drain();
        let was = probed(&r);
        let before = written::last_seq(&at.file);
        let op = &s["op"];
        let got = match roots_op(&mut r, &at_machine, op) {
            Some(Ok(v)) => json!({"answer": v}),
            Some(Err(e)) => json!({"raised": class_of(&e)}),
            None => match migrate_run::run(&mut r, &binding, op, &mut marks) {
                Ok(PyValue::None) => json!({"answer": null}),
                Ok(other) => panic!("a setup op answered {other:?}"),
                Err(e) => json!({"raised": class_of(&e)}),
            },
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
fn every_gone_root_and_writer_step_answers_as_the_reference() {
    let mut cases = jsonl("membership_migrate_roots.jsonl");
    let header = cases.remove(0);
    assert_eq!(header["machine"], "M1");
    let mut failures = Vec::new();
    let mut checked = 0;
    for case in &cases {
        match run_case(case, &header) {
            Ok(n) => checked += n,
            Err(e) => failures.push(e),
        }
    }
    let steps: usize = cases
        .iter()
        .map(|c| c["steps"].as_array().map_or(0, Vec::len))
        .sum();
    let gone_roots = cases
        .iter()
        .flat_map(|c| c["steps"].as_array().into_iter().flatten())
        .filter(|s| s["op"]["op"] == "gone_root")
        .count();
    assert!(steps > 0 && gone_roots > 0, "the file holds no case");
    assert!(
        !failures.is_empty() || checked == steps,
        "{checked} steps checked of {steps}"
    );
    eprintln!(
        "membership_migrate_roots.jsonl: {} cases, {checked} steps ({gone_roots} gone roots) checked",
        cases.len()
    );
    let ledger = Ledger::new(
        "every_gone_root_and_writer_step_answers_as_the_reference",
        "membership_migrate_roots.jsonl",
    );
    ledger.settle(cases.len(), &failures);
}
