//! Every case of `admission_handle.jsonl` (not gated) against
//! `admission_handle::AdmissionHandle` over the recording store of
//! `gen_membership_core`: each step's answer, the homes reads it made
//! (one read per id across clones and `on`), and the search pool's table
//! `pool_admission` gives on `pool_prefilter`.

mod common;

use bettermemory_core::admission_handle::pool_admission;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::caller::Surface;
use common::admission_handle::{answer, homes_reads, log_len, raised, world};
use common::membership_rows::{field, lines, list, name, same};
use common::parity::Ledger;

const FILE: &str = "admission_handle.jsonl";

#[test]
fn every_case_answers_as_the_reference() {
    let all = lines(FILE);
    let header = &all[0];
    assert_eq!(name(field(header, "case")), "header");
    let every = field(header, "every");
    let mut ledger = Ledger::new("every_case_answers_as_the_reference", FILE);
    let mut total = 0usize;
    let mut cases = 0usize;
    for case in &all[1..] {
        let label = name(field(case, "case"));
        let (first, m) = world(header, case);
        let mut handles = vec![first];
        for (i, st) in list(field(case, "steps")).iter().enumerate() {
            let op = name(field(st, "op"));
            let h = common::membership_rows::int(field(st, "h")) as usize;
            let a = match st.get("a") {
                Some(PyValue::Str(t)) if *t == bettermemory_core::unicode::cps("*") => {
                    field(every, &op).clone()
                }
                Some(a) => a.clone(),
                None => PyValue::None,
            };
            let start = log_len(&m);
            let got = answer(&mut handles, h, &op, &a).unwrap_or_else(|e| raised(&e));
            let reads = homes_reads(&m, start);
            let want_reads = st.get("log").cloned().unwrap_or(PyValue::List(Vec::new()));
            let at = format!("{label} step {i} {op}");
            total += 2;
            assert!(
                !ledger.differs_fatally(&at, same(&got, field(st, "o"))),
                "{at}: got {got:?}, want {:?}",
                field(st, "o")
            );
            assert!(
                !ledger.differs_fatally(format!("{at} log"), same(&reads, &want_reads)),
                "{at} log: got {reads:?}, want {want_reads:?}"
            );
        }
        let pool = handles[0].on(Surface::PoolPrefilter);
        let projects: Vec<String> = list(field(header, "homes_projects"))
            .iter()
            .map(name)
            .collect();
        let lists: Vec<Vec<String>> = list(field(header, "scope_lists"))
            .iter()
            .map(|l| list(l).iter().map(name).collect())
            .collect();
        let table = pool_admission(&pool, &projects, &lists).expect("the pool's table");
        let want = field(case, "pool");
        for (p, w) in projects.iter().zip(list(field(want, "projects"))) {
            total += 1;
            let got = PyValue::Bool(table.projects[p]);
            assert!(
                !ledger.differs_fatally(format!("{label} pool {p}"), &got == w),
                "{label} pool {p}: got {got:?}, want {w:?}"
            );
        }
        for (l, w) in lists.iter().zip(list(field(want, "global_rows"))) {
            total += 1;
            let got = PyValue::Bool(table.global_rows[l]);
            assert!(
                !ledger.differs_fatally(format!("{label} pool {l:?}"), &got == w),
                "{label} pool {l:?}: got {got:?}, want {w:?}"
            );
            assert_eq!(
                table.admits_row(l, Some("global")),
                got == PyValue::Bool(true)
            );
        }
        cases += 1;
    }
    assert!(total > 0);
    assert_eq!(cases, all.len() - 1);
    assert_eq!(
        cases,
        common::membership_rows::int(field(header, "cases")) as usize
    );
    ledger.finish(total);
}
