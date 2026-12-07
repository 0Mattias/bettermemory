//! Hostile input for the declared moves and merges: payloads nested past
//! the decoder's depth, integers and floats at and past their bounds,
//! cycles in the merge and parent links, long chains, a long rule, and
//! the growth of `parts_in` over the log's length. No input panics, in
//! debug or release.

mod common;
#[path = "common/membership_declare_moves.rs"]
mod moves;
mod timing;

use std::collections::BTreeMap;

use bettermemory_core::membership::Error;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::membership_rows::lines;

const FILE: &str = "membership_declare_moves.jsonl";

fn c(text: &str) -> PyStr {
    cps(text)
}

fn project(pid: &str, extra: &[(&str, PyValue)]) -> PyValue {
    let mut items: Vec<(PyValue, PyValue)> = [
        ("id", PyValue::str(pid)),
        ("name", PyValue::str(pid)),
        ("merged_into", PyValue::None),
        ("provisional", PyValue::None),
        ("parent", PyValue::None),
        ("tenant", PyValue::None),
        ("folder", PyValue::int(0)),
        ("boundary", PyValue::int(0)),
        ("minted", PyValue::str("2026-01-01T00:00:00")),
    ]
    .into_iter()
    .map(|(k, v)| (PyValue::str(k), v))
    .collect();
    for (k, v) in extra {
        let key = PyValue::str(k);
        let slot = items.iter_mut().find(|(a, _)| *a == key).expect("a column");
        slot.1 = v.clone();
    }
    PyValue::Dict(items)
}

fn world() -> (
    BTreeMap<String, Vec<PyValue>>,
    Vec<bettermemory_core::log::LogRow>,
) {
    let header = lines(FILE).remove(0);
    moves::world(&header)
}

#[test]
fn payloads_nested_past_the_decoder_depth_raise_and_do_not_overflow() {
    let (tables, _) = world();
    for payload in [
        "[".repeat(100_000),
        format!("{}{}", "[".repeat(100_000), "]".repeat(100_000)),
        "{\"a\": ".repeat(50_000),
        format!(
            "{{\"checkout\": \"K1\", \"file_id\": {}1{}}}",
            "[".repeat(5_000),
            "]".repeat(5_000)
        ),
    ] {
        let rows = vec![moves::log_row(1, "project_file_bound", payload)];
        let (mut m, _) = moves::model_over(tables.clone(), rows);
        match m.parts_in(&c("K1")) {
            Err(Error::Raised(r)) => assert!(
                ["RecursionError", "JSONDecodeError"].contains(&r.class),
                "{}",
                r.class
            ),
            // A nesting the decoder reads is a list as the file id: str()
            // of a deep list, bound to nothing.
            Ok(parts) => assert!(parts.is_empty()),
            Err(other) => panic!("{other:?}"),
        }
    }
}

#[test]
fn numbers_at_their_bounds_are_spelled_as_python_spells_them() {
    let (mut tables, _) = world();
    let spelled = [
        ("9223372036854775808", "9223372036854775808"),
        ("-9223372036854775809", "-9223372036854775809"),
        ("1e308", "1e+308"),
        ("1e400", "inf"),
        ("-1e400", "-inf"),
        ("NaN", "nan"),
        ("Infinity", "inf"),
        (
            "123456789012345678901234567890",
            "123456789012345678901234567890",
        ),
        ("0.1", "0.1"),
        ("1E-7", "1e-07"),
    ];
    let files = tables.entry("project_files".into()).or_default();
    for (_, as_str) in spelled {
        files.push(PyValue::Dict(vec![
            (PyValue::str("file_id"), PyValue::str(as_str)),
            (PyValue::str("project"), PyValue::str("P3")),
        ]));
    }
    for (raw, as_str) in spelled {
        let payload = format!("{{\"checkout\": \"K1\", \"file_id\": {raw}, \"dir\": {raw}}}");
        let rows = vec![moves::log_row(1, "project_file_bound", payload)];
        let (mut m, _) = moves::model_over(tables.clone(), rows);
        let parts = m.parts_in(&c("K1")).expect("parts");
        assert_eq!(parts.len(), 1, "{raw}");
        assert_eq!(parts[0].1, c(as_str), "{raw}");
        assert_eq!(parts[0].2, Some(c(as_str)), "{raw}");
    }
    // Falsy numbers name no file.
    for raw in ["0", "-0.0", "0e5", "false", "[]", "{}"] {
        let payload = format!("{{\"checkout\": \"K1\", \"file_id\": {raw}}}");
        let rows = vec![moves::log_row(1, "project_file_bound", payload)];
        let (mut m, _) = moves::model_over(tables.clone(), rows);
        assert!(m.parts_in(&c("K1")).expect("parts").is_empty(), "{raw}");
    }
}

#[test]
fn cycles_in_the_merge_and_parent_links_end() {
    let mut tables = BTreeMap::new();
    tables.insert(
        "projects".to_string(),
        vec![
            project("A", &[("merged_into", PyValue::str("B"))]),
            project("B", &[("merged_into", PyValue::str("A"))]),
            project(
                "C",
                &[("parent", PyValue::str("D")), ("tenant", PyValue::str("C"))],
            ),
            project(
                "D",
                &[("parent", PyValue::str("C")), ("tenant", PyValue::str("C"))],
            ),
            project(
                "E",
                &[("boundary", PyValue::int(1)), ("tenant", PyValue::str("E"))],
            ),
        ],
    );
    let (mut m, _) = moves::model_over(tables.clone(), Vec::new());
    m.merge(&c("A"), &c("E"), &c("ev")).expect("merged");
    let (mut m, _) = moves::model_over(tables.clone(), Vec::new());
    m.merge(&c("C"), &c("E"), &c("ev")).expect("merged");
    m.merge(&c("D"), &c("C"), &c("ev")).expect("merged");
    let (mut m, _) = moves::model_over(tables, Vec::new());
    let d = m.project(&c("D")).expect("D");
    assert_eq!(m.merging_projects(&d).expect("selected"), vec![c("C")]);
}

#[test]
fn a_long_parent_chain_is_carried_whole() {
    let n = 400;
    let mut rows = vec![project(
        "T",
        &[("boundary", PyValue::int(1)), ("tenant", PyValue::str("T"))],
    )];
    for i in 0..n {
        let parent = if i == 0 {
            "T".to_string()
        } else {
            format!("N{}", i - 1)
        };
        rows.push(project(
            &format!("N{i}"),
            &[
                ("parent", PyValue::str(&parent)),
                ("tenant", PyValue::str("T")),
            ],
        ));
    }
    rows.push(project(
        "Z",
        &[("boundary", PyValue::int(1)), ("tenant", PyValue::str("Z"))],
    ));
    let mut tables = BTreeMap::new();
    tables.insert("projects".to_string(), rows);
    let (mut m, _) = moves::model_over(tables, Vec::new());
    m.merge(&c("N0"), &c("Z"), &c("ev")).expect("merged");
    for i in 1..n {
        let p = m.project(&c(&format!("N{i}"))).expect("a project");
        assert_eq!(p.tenant, Some(c("Z")), "N{i}");
    }
}

#[test]
fn a_long_rule_is_extended_whole() {
    let (mut tables, _) = world();
    let rule = "r".repeat(1 << 20);
    tables.insert(
        "homes".into(),
        vec![PyValue::Dict(vec![
            (PyValue::str("record_id"), PyValue::str("R1")),
            (PyValue::str("checkout"), PyValue::str("K1")),
            (PyValue::str("project"), PyValue::str("P1")),
            (PyValue::str("rule"), PyValue::str(&rule)),
        ])],
    );
    let (mut m, _) = moves::model_over(tables, Vec::new());
    m.move_record(&c("R1"), &c("P2"), &c("by")).expect("moved");
    let homes = m.store().inner.0.borrow().tables["homes"].clone();
    let Some(PyValue::Str(got)) = homes[0].get("rule") else {
        panic!("a str")
    };
    assert_eq!(got.len(), (1 << 20) + "|by:move".len());
}

#[test]
fn parts_in_grows_with_the_log() {
    let (tables, _) = world();
    let run = |n: usize| {
        let rows: Vec<_> = (0..n)
            .map(|i| {
                let payload = if i % 3 == 0 {
                    format!("{{\"checkout\": \"K2\", \"file_id\": \"X{i}\"}}")
                } else {
                    format!("{{\"checkout\": \"K1\", \"file_id\": \"X{i}\", \"dir\": \"/d\"}}")
                };
                moves::log_row(i as i64 + 1, "project_file_bound", payload)
            })
            .collect();
        let (mut m, _) = moves::model_over(tables.clone(), rows);
        assert!(m.parts_in(&c("K1")).expect("parts").is_empty());
    };
    timing::grows_within(
        "parts_in: 1,000 and 10,000 log rows",
        timing::TENFOLD,
        &mut || timing::once(|| run(1_000)),
        &mut || timing::once(|| run(10_000)),
    );
}
