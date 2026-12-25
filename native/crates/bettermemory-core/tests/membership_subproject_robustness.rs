//! Hostile input for the subprojects: 2,000 nested files minted in one
//! walk, 10,000 answered questions on one checkout read in linear time,
//! ids of 100,000 digits ordered by length, an evidence dir nested 2,000
//! deep (read) and 12,000 deep (`str()` past the crate's repr depth
//! raises RecursionError, as CPython does past its own limit, which
//! follows the release), and a megabyte path.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_sight_cases;
mod membership_subproject_cases;
#[path = "common/membership_rung.rs"]
mod rung;
mod timing;

use bettermemory_core::membership::Error;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::cps;
use common::membership_rows::{field, lines, list};
use membership_subproject_cases::{
    checkout, filed, location, model, project, question, s, sub_case,
};

const FILE: &str = "membership_subproject.jsonl";

fn k1() -> PyValue {
    let all = lines(FILE);
    let row = heal::expand(&all[1], field(&all[0], "base"));
    list(field(field(&row, "tables"), "checkouts"))[0].clone()
}

#[test]
fn two_thousand_nested_files_are_minted_in_one_walk() {
    let dirs: Vec<String> = (1..=2000)
        .rev()
        .map(|n| format!("/w/r{}", "/d".repeat(n)))
        .collect();
    let ids: Vec<String> = (1..=2000).rev().map(|n| format!("F{n}")).collect();
    let files: Vec<(&str, &str, &str, bool)> = dirs
        .iter()
        .zip(&ids)
        .map(|(d, i)| (i.as_str(), "", d.as_str(), false))
        .collect();
    let case = sub_case(
        &k1(),
        &files,
        vec![("projects", vec![project("P1", None, None)])],
    );
    let mut m = model(&case);
    let (parent, lines) = m
        .subproject(
            &location(&case),
            &checkout(&case),
            &cps("P1"),
            &filed(&case),
        )
        .expect("an answer");
    assert!(lines.is_empty());
    assert_eq!(parent, Some(cps("P2001")));
    assert_eq!(m.project(&cps("P2001")).unwrap().parent, Some(cps("P2000")));
}

fn answered(n: usize) -> PyValue {
    let qs = (0..n)
        .map(|i| {
            let dir = if i % 2 == 0 { "/w/r/a" } else { "/w/r/b" };
            question(
                &format!("Q{i:05}"),
                s(dir),
                "answered",
                Some(&format!("join:P{i}")),
            )
        })
        .collect();
    sub_case(&k1(), &[], vec![("proposals", qs)])
}

#[test]
fn ten_thousand_answered_questions_are_read_in_linear_time() {
    let (small, large) = (answered(1_000), answered(10_000));
    let mut m = model(&large);
    assert_eq!(
        m.nested_answer(&cps("K1"), &cps("/w/r/a")).unwrap(),
        Some(cps("P9998"))
    );
    timing::grows_within(
        "the latest answer over 1,000 and 10,000 questions",
        timing::TENFOLD,
        &mut || {
            let mut m = model(&small);
            timing::once(|| m.nested_answer(&cps("K1"), &cps("/w/r/a")))
        },
        &mut || {
            let mut m = model(&large);
            timing::once(|| m.nested_answer(&cps("K1"), &cps("/w/r/a")))
        },
    );
}

#[test]
fn ids_of_a_hundred_thousand_digits_are_ordered_by_length() {
    let long = format!("Q{}", "9".repeat(100_000));
    let longer = format!("Q1{}", "0".repeat(100_000));
    let case = sub_case(&k1(), &[], Vec::new());
    let mut m = model(&case);
    // Rows put in the store as they are: the file's spelling hashes a
    // text this long.
    m.store().inner.0.borrow_mut().tables.insert(
        "proposals".into(),
        vec![
            question(&longer, s("/w/r/a"), "answered", Some("join:LATER")),
            question(&long, s("/w/r/a"), "answered", Some("join:EARLIER")),
        ],
    );
    assert_eq!(
        m.nested_answer(&cps("K1"), &cps("/w/r/a")).unwrap(),
        Some(cps("LATER"))
    );
}

#[test]
fn an_evidence_dir_nested_deep_is_read_or_raises_without_a_panic() {
    // The harness's encoders recurse, so the case runs on a large stack.
    std::thread::Builder::new()
        .stack_size(512 << 20)
        .spawn(|| {
            for (depth, raises) in [(2_000, false), (12_000, true)] {
                let mut deep = PyValue::List(Vec::new());
                for _ in 0..depth {
                    deep = PyValue::List(vec![deep]);
                }
                let case = sub_case(
                    &k1(),
                    &[],
                    vec![(
                        "proposals",
                        vec![question("Q001", deep, "answered", Some("join:P3"))],
                    )],
                );
                let mut m = model(&case);
                match m.nested_answer(&cps("K1"), &cps("/w/r/a")) {
                    Err(Error::Raised(r)) if raises => assert_eq!(r.class, "RecursionError"),
                    Ok(None) if !raises => {}
                    other => panic!("{depth}: {other:?}"),
                }
            }
        })
        .expect("a thread")
        .join()
        .expect("no panic");
}

#[test]
fn a_megabyte_folder_is_minted_whole() {
    let dir = format!("/w/r/{}", "f".repeat(1 << 20));
    let case = sub_case(
        &k1(),
        &[("FA", "", dir.as_str(), false)],
        vec![("projects", vec![project("P1", None, None)])],
    );
    let mut m = model(&case);
    let (parent, _) = m
        .subproject(
            &location(&case),
            &checkout(&case),
            &cps("P1"),
            &filed(&case),
        )
        .expect("an answer");
    let p = m.project(&parent.expect("a part")).unwrap();
    assert_eq!(p.name.len(), 1 << 20);
}
