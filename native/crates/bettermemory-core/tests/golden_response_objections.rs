//! Every case of `response_objections.jsonl` (not gated) and
//! `response_objections_unicode.jsonl` (gated on the Unicode version)
//! against the native `response_objections`. The spelling is the
//! generator's (`tests/contract/gen_response_objections.py`).

mod common;

use common::parity::Ledger;
use common::response_objections::{links_case, run_contra, run_links, Draw};
use serde_json::Value;
use sha2::{Digest, Sha256};

fn sweep(case: &Value, rule: fn(&mut Draw) -> Value) -> bool {
    let n = case["n"].as_u64().expect("n");
    let mut draw = Draw(case["seed"].as_u64().expect("seed"));
    let lines: Vec<String> = (0..n)
        .map(|_| serde_json::to_string(&rule(&mut draw)).expect("json"))
        .collect();
    let sha = common::hex(&Sha256::digest(lines.join("\n").as_bytes()));
    n > 0 && sha == case["sha"]
}

fn check(test: &str, file: &str) {
    let cases = common::jsonl(file);
    let header = &cases[0];
    assert_eq!(header["k"], "header");
    let in_file = header["count"].as_u64().expect("count") as usize;
    assert_eq!(in_file, cases.len() - 1, "{file}: header count");
    let mut ledger = Ledger::new(test, file);
    let mut count = 0;
    for (i, case) in cases.iter().enumerate().skip(1) {
        let kind = case["k"].as_str().expect("a kind");
        let label = format!("{kind} #{i}");
        let same = match kind {
            "links" => run_links(case) == case["o"],
            "contra" => run_contra(case) == case["o"],
            "sweep_links" => sweep(case, links_case),
            other => panic!("unknown kind {other}"),
        };
        if !same && ledger.strict() && !kind.starts_with("sweep") {
            eprintln!(
                "{label}: got\n{}",
                serde_json::to_string(&match kind {
                    "links" => run_links(case),
                    _ => run_contra(case),
                })
                .expect("json")
            );
            eprintln!("want\n{}", case["o"]);
        }
        assert!(!ledger.differs_fatally(&label, same), "{label} differs");
        count += 1;
    }
    ledger.finish(count);
}

#[test]
fn every_case() {
    check("golden_response_objections", "response_objections.jsonl");
}

#[test]
fn every_unicode_case() {
    check(
        "golden_response_objections",
        "response_objections_unicode.jsonl",
    );
}
