//! Every row of `health_scopes.jsonl` against `health_stats::scopes`: the
//! typo check of each pair of scopes, and the scopes `rare_scopes` gives.

mod common;

use bettermemory_core::health_stats::scopes::{rare_scopes, scope_typo_neighbor};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use serde_json::Value;

const NAME: &str = "health_scopes.jsonl";

fn texts(v: &Value) -> Vec<PyStr> {
    let of = |s: &Value| cps(s.as_str().expect("a scope"));
    v.as_array().expect("a list").iter().map(of).collect()
}

#[test]
fn every_scope_is_judged_as_the_reference_judges_it() {
    let rows = common::jsonl(NAME);
    let (header, rows) = rows.split_first().expect("a header");
    let (table, rare) = rows.split_first().expect("the pairs");
    let scopes = texts(&table["scopes"]);
    for (a, row) in scopes.iter().zip(table["pairs"].as_array().unwrap()) {
        let judged: String = scopes
            .iter()
            .map(|b| if scope_typo_neighbor(a, b) { '1' } else { '0' })
            .collect();
        assert_eq!(
            judged,
            row.as_str().unwrap(),
            "{}",
            String::from_iter(a.iter().filter_map(|c| char::from_u32(*c)))
        );
    }
    for (n, row) in rare.iter().enumerate() {
        let counts: Vec<(PyStr, i64)> = row["counts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (cps(c[0].as_str().unwrap()), c[1].as_i64().unwrap()))
            .collect();
        let got = rare_scopes(&counts, &texts(&row["exempt"]));
        assert_eq!(got, texts(&row["out"]), "row {n}");
    }
    let count = header["rows"].as_u64().expect("a count");
    common::assert_count(NAME, rows.len(), usize::try_from(count).unwrap());
}
