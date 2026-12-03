//! Every case of `response_rejections.jsonl` (not gated) against the
//! native `response_rejections`. The spelling is the generator's
//! (`tests/contract/gen_response_rejections.py`). The unit states no
//! difference; a row that carried one would have to be named in the
//! header's `stated_differences`.

mod common;

use common::parity::Ledger;
use common::response_objections::Draw;
use common::response_rejections::{neg_case, run_neg, run_rej};
use serde_json::Value;
use sha2::{Digest, Sha256};

fn sweep(case: &Value) -> bool {
    let n = case["n"].as_u64().expect("n");
    let mut draw = Draw(case["seed"].as_u64().expect("seed"));
    let lines: Vec<String> = (0..n)
        .map(|_| serde_json::to_string(&neg_case(&mut draw)).expect("json"))
        .collect();
    let sha = common::hex(&Sha256::digest(lines.join("\n").as_bytes()));
    n > 0 && sha == case["sha"]
}

fn run(kind: &str, case: &Value) -> Value {
    match kind {
        "neg" => run_neg(case),
        "rej" => run_rej(case),
        other => panic!("unknown kind {other}"),
    }
}

#[test]
fn every_case() {
    let file = "response_rejections.jsonl";
    let cases = common::jsonl(file);
    let header = &cases[0];
    assert_eq!(header["k"], "header");
    let in_file = header["count"].as_u64().expect("count") as usize;
    assert_eq!(in_file, cases.len() - 1, "{file}: header count");
    let none = serde_json::Map::new();
    let stated = match header.get("stated_differences") {
        Some(v) => v.as_object().expect("stated_differences"),
        None => &none,
    };
    let mut ledger = Ledger::new("golden_response_rejections", file);
    let mut count = 0;
    let mut differing = 0;
    for (i, case) in cases.iter().enumerate().skip(1) {
        let kind = case["k"].as_str().expect("a kind");
        let label = format!("{kind} #{i}");
        if let Some(id) = case.get("difference") {
            let id = id.as_str().expect("a difference id");
            assert!(
                stated.contains_key(id),
                "{label}: {id} is not in the header"
            );
            differing += 1;
        }
        let same = if kind == "sweep_neg" {
            sweep(case)
        } else {
            let got = run(kind, case);
            let same = got == case["o"];
            if !same && ledger.strict() {
                eprintln!("{label}: got\n{got}\nwant\n{}", case["o"]);
            }
            same
        };
        assert!(!ledger.differs_fatally(&label, same), "{label} differs");
        count += 1;
    }
    assert!(
        stated.is_empty() || differing > 0,
        "the header names a difference and no row carries one"
    );
    ledger.finish(count);
}
