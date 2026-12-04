//! The migration run's state, store reads, homes and report against
//! `membership_migrate_run.jsonl`: each case's store made and opened as
//! the fixture's (the opened state compared), a `membership_migrate::Run`
//! bound to it (`store::membership_binding`) at machine `M1` with `now`
//! pinned (its stamp compared), and each step's op run as
//! `gen_membership_migrate_run._do` runs it, with the step's clocks and
//! mints; then its answer or the class it raised, the clocks read and in
//! what order, the log rows it committed and, after a write, the
//! membership tables. POSIX only, as the fixture is;
//! `membership_migrate_run_not_posix.rs` records the gap elsewhere.

#![cfg(unix)]

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
#[path = "common/migrate_run.rs"]
mod migrate_run;

use bettermemory_core::store::membership_binding::MembershipBinding;
use bettermemory_core::unicode::to_string;
use common::jsonl;
use common::opened::{differing, state};
use common::parity::Ledger;
use common::rows::Replay;
use common::written;
use membership_model::{answer, class, created, tables, Shared};
use migrate_run::{open, run, Marks};
use serde_json::{json, Value};

fn run_case(case: &Value, header: &Value) -> Result<usize, String> {
    let name = case["case"].as_str().expect("name");
    let store_id = header["store_id"].as_str().expect("id");
    let pragmas = header["pragmas"].as_array().expect("pragmas");
    assert_eq!(header["machine"], "M1");
    let now = written::instant(header["now"].as_str().expect("now"));
    let (at, store) = created(header, "migrate-run");
    let parts = differing(
        &header["opened"],
        &state(&at.case, &at.root, store_id, pragmas),
    );
    if !parts.is_empty() {
        return Err(format!("{name}: the opened store differs in {parts:?}"));
    }
    let clocks = Shared::new();
    let binding = MembershipBinding::new(store, Box::new(clocks.clone()));
    let mut r = open(&binding, now);
    if json!(to_string(&r.stamp)) != header["stamp"] {
        return Err(format!("{name}: the stamp {:?}", to_string(&r.stamp)));
    }
    let mut marks = Marks::default();
    let mut checked = 0;
    for step in case["steps"].as_array().expect("steps") {
        let label = format!("{name} step {}", step["step"]);
        *clocks.0.borrow_mut() = Replay::of(step);
        let before = written::last_seq(&at.file);
        let got = match run(&mut r, &binding, &step["op"], &mut marks) {
            Ok(v) => json!({"answer": answer(&v)}),
            Err(e) => json!({"raised": class(&e)}),
        };
        if got != step["outcome"] {
            return Err(format!(
                "{label}: got {got}, the reference {}",
                step["outcome"]
            ));
        }
        let replay = clocks.0.borrow();
        if !replay.drained() || step["reads"] != json!(replay.order) {
            return Err(format!(
                "{label}: reads {:?}, the reference {}",
                replay.order, step["reads"]
            ));
        }
        drop(replay);
        let rows = written::log_rows(&at.file, before);
        if rows != step["rows"] {
            return Err(format!(
                "{label}: rows differ\nwant {}\ngot  {rows}",
                step["rows"]
            ));
        }
        if let Some(want) = step.get("tables") {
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
fn every_run_step_over_the_store_answers_as_the_reference() {
    let mut cases = jsonl("membership_migrate_run.jsonl");
    let header = cases.remove(0);
    let mut failures = Vec::new();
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
    assert!(steps > 0, "the file holds no step");
    assert!(
        !failures.is_empty() || steps_checked == steps,
        "{steps_checked} steps checked of the file's {steps}"
    );
    eprintln!(
        "membership_migrate_run.jsonl: {} cases, {steps_checked} steps checked",
        cases.len()
    );
    let ledger = Ledger::new(
        "every_run_step_over_the_store_answers_as_the_reference",
        "membership_migrate_run.jsonl",
    );
    ledger.settle(cases.len(), &failures);
}
