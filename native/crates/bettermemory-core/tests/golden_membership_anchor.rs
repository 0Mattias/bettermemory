//! Every case of `membership_anchor.jsonl` (not gated) against the
//! native `Membership::anchor` and `Membership::translate`
//! (`membership_queries.py` 359-449) over the generator's recording
//! store, a liveness that answers a state per view path and logs the
//! paths it read, and the working directory `/cwd`.

mod common;

use bettermemory_core::fsdata::PyErr;
use bettermemory_core::gitfile_rule::hostpath::text::Process;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::cps;
use common::membership_core::{raised, tables_of};
use common::membership_rows::{enc, field, lines, list, name, same};
use common::membership_views::Run;
use common::parity::Ledger;

struct Cwd;

impl Process for Cwd {
    fn getcwd(&self) -> Result<PyStr, PyErr> {
        Ok(cps("/cwd"))
    }
}

fn text(v: &PyValue) -> Option<PyStr> {
    match v {
        PyValue::Str(s) => Some(s.clone()),
        _ => None,
    }
}

/// The generator's `Resolution("resolved", project, checkout, "stamped")`.
fn caller(v: &PyValue) -> Option<Resolution> {
    let PyValue::List(who) = v else {
        return None;
    };
    Some(Resolution {
        outcome: cps("resolved"),
        project: text(&who[0]),
        checkout: text(&who[1]),
        rule: cps("stamped"),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain: Vec::new(),
        tenant: None,
        lines: Vec::new(),
        rows: Vec::new(),
        remint_token: false,
    })
}

fn pair(root: Option<PyStr>, rule: &str) -> PyValue {
    PyValue::List(vec![
        root.map_or(PyValue::None, PyValue::Str),
        PyValue::str(rule),
    ])
}

#[test]
fn membership_anchor_every_case() {
    let file = "membership_anchor.jsonl";
    let all = lines(file);
    let mut ledger = Ledger::new("membership_anchor_every_case", file);
    let mut total = 0usize;
    for l in &all {
        let case = name(field(l, "case"));
        let mut run = Run::new(tables_of(field(l, "tables")), field(l, "live"));
        for (i, st) in list(field(l, "steps")).iter().enumerate() {
            let a = field(st, "a");
            let who = caller(field(a, "caller"));
            let start = run.m.store().0.borrow().log.len();
            run.lv.borrow_mut().clear();
            let got = match name(field(st, "op")).as_str() {
                "anchor" => run
                    .m
                    .anchor(&text(field(a, "id")).expect("an id"), who.as_ref())
                    .map(|(root, rule)| pair(root, rule)),
                "translate" => run
                    .m
                    .translate(&text(field(a, "path")).expect("a path"), who.as_ref(), &Cwd)
                    .map(|(path, rule)| pair(Some(path), rule)),
                other => panic!("no op {other}"),
            };
            let o = match got {
                Ok(v) => enc(&v),
                Err(e) => raised(&e),
            };
            let log = enc(&PyValue::List(
                run.m.store().0.borrow().log[start..].to_vec(),
            ));
            let lv = PyValue::List(run.lv.borrow().clone());
            let label = format!("{case} step {i}");
            for (part, got) in [("o", &o), ("log", &log), ("lv", &lv)] {
                let want = field(st, part);
                total += 1;
                assert!(
                    !ledger.differs_fatally(format!("{label} {part}"), same(got, want)),
                    "{label} {part} {a:?}: got {got:?}, want {want:?}"
                );
            }
        }
    }
    assert!(total > 0);
    ledger.finish(total);
}
