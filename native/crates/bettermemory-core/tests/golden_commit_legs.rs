//! Every case of `commit_legs.jsonl` (not gated) against `commit_legs`:
//! the whys and their recommendation texts, `names_a_repository`,
//! `counted_at_caller` over a logging admission, `unchecked_recommendation`,
//! `unchecked_verdict` and `_AtHome`. No case holds a path, so every case
//! runs on every platform.

mod common;

use bettermemory_core::admission::DriftScope;
use bettermemory_core::commit_anchors::UNMAPPED_ANCHOR;
use bettermemory_core::commit_legs::{
    counted_at_caller, names_a_repository, unchecked_recommendation, unchecked_recommendations,
    unchecked_verdict, AtHome, CommitLegUnchecked, NO_HISTORY, NO_HOME, RECOMMENDATIONS,
    UNCONFIRMED,
};
use bettermemory_core::records::Origin;
use bettermemory_core::unicode::cps;
use common::commit_legs::{Counting, Log};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;

fn opt(v: &Value) -> Option<Vec<u32>> {
    v.as_str().map(cps)
}

fn run(case: &Value) -> Value {
    match case["f"].as_str().expect("f") {
        "const" => {
            let mut all: Vec<&str> = unchecked_recommendations().to_vec();
            all.sort_unstable();
            json!({
                "UNCONFIRMED": UNCONFIRMED,
                "NO_HISTORY": NO_HISTORY,
                "NO_HOME": NO_HOME,
                "UNMAPPED_ANCHOR": UNMAPPED_ANCHOR,
                "recommendations": RECOMMENDATIONS
                    .iter()
                    .map(|(why, text)| json!([why, text]))
                    .collect::<Vec<_>>(),
                "all": all,
            })
        }
        "nar" => {
            let a: Vec<Option<Vec<u32>>> = case["a"].as_array().unwrap().iter().map(opt).collect();
            json!(names_a_repository(
                a[0].as_deref(),
                a[1].as_deref(),
                a[2].as_deref()
            ))
        }
        "cac" => {
            let log: Log = Rc::new(RefCell::new(Vec::new()));
            let deny = case["deny"].as_array().unwrap();
            let mut admission = Counting {
                deny: deny
                    .iter()
                    .map(|d| d.as_str().unwrap().to_owned())
                    .collect(),
                log: log.clone(),
            };
            let caller = (!case["caller"].is_null()).then(|| Origin {
                cwd: opt(&case["caller"]["cwd"]),
                repo: opt(&case["caller"]["repo"]),
                ..Origin::default()
            });
            let repo = opt(&case["repo"]);
            let o = counted_at_caller("m1", repo.as_deref(), caller.as_ref(), &mut admission);
            let asked: Vec<Value> = log.borrow().clone();
            json!({"o": o, "log": asked})
        }
        "rec" => {
            let unchecked = CommitLegUnchecked {
                why: case["why"].as_str().unwrap().to_owned(),
                rule: case["rule"].as_str().unwrap().to_owned(),
            };
            match unchecked_recommendation(&unchecked) {
                Some(text) => json!(text),
                None => json!({"raise": "KeyError"}),
            }
        }
        "uv" => json!(unchecked_verdict(case["v"].as_str().unwrap())),
        "at_home" => {
            let ids: Vec<String> = case["ids"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i.as_str().unwrap().to_owned())
                .collect();
            let mut home = AtHome;
            home.prime(&ids);
            let counts: Vec<bool> = ids.iter().map(|i| home.drift_counts(i)).collect();
            json!({"prime": null, "counts": counts})
        }
        other => panic!("unknown case {other}"),
    }
}

fn want(case: &Value) -> Value {
    match case["f"].as_str().unwrap() {
        "cac" => json!({"o": case["o"], "log": case["log"]}),
        "at_home" => json!({"prime": case["prime"], "counts": case["counts"]}),
        _ => case["o"].clone(),
    }
}

#[test]
fn golden_commit_legs() {
    let file = "commit_legs.jsonl";
    let lines = common::jsonl(file);
    let header = &lines[0];
    assert_eq!(header["k"], "header");
    let count = header["count"].as_u64().expect("a count") as usize;
    let mut ledger = common::parity::Ledger::new("golden_commit_legs", file);
    let mut checked = 0;
    for (i, case) in lines[1..].iter().enumerate() {
        let got = run(case);
        let label = format!("line {}", i + 2);
        assert!(
            !ledger.differs_fatally(&label, got == want(case)),
            "{label} {case}: got {got}"
        );
        checked += 1;
    }
    assert!(checked > 0);
    assert_eq!(checked, count);
    ledger.finish(count);
}
