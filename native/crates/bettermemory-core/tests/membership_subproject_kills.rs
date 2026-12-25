//! Cases a plausible wrong port of the subprojects fails: the walk taken
//! nearest first, Q999 read as later than Q1000, the first of equal ids
//! replaced, an answer that is not an accepted join counted, a second
//! question opened, the walk going on past a question, the parent
//! answered where it is the repository's own, the minted part's name,
//! parent or tenant taken from the wrong place, and the root's or an
//! outside file read as nested.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_sight_cases;
mod membership_subproject_cases;
#[path = "common/membership_rung.rs"]
mod rung;

use bettermemory_core::membership_subproject::nested_files;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::cps;
use common::membership_rows::{field, lines, list, name};
use membership_subproject_cases::{
    binding, calls, checkout, filed, location, model, project, question, s, sub_case,
};

const FILE: &str = "membership_subproject.jsonl";

/// The checkout K1 as the golden file spells it.
fn k1() -> PyValue {
    let all = lines(FILE);
    let row = heal::expand(&all[1], field(&all[0], "base"));
    list(field(field(&row, "tables"), "checkouts"))[0].clone()
}

fn projects() -> Vec<PyValue> {
    vec![
        project("P1", None, Some("T1")),
        project("P2", Some("P1"), None),
        project("P3", None, None),
    ]
}

fn a() -> (&'static str, &'static str, &'static str, bool) {
    ("FA", "a", "/w/r/a", false)
}

fn b() -> (&'static str, &'static str, &'static str, bool) {
    ("FB", "b", "/w/r/a/b", false)
}

/// `(parent, lines)` and the calls of `_subproject` over the case.
fn walk(case: &PyValue) -> (Option<String>, Vec<PyValue>) {
    let mut m = model(case);
    let (parent, _) = m
        .subproject(&location(case), &checkout(case), &cps("P1"), &filed(case))
        .expect("an answer");
    let parent = parent.map(|p| String::from_iter(p.iter().map(|c| char::from_u32(*c).unwrap())));
    (parent, calls(&m))
}

/// The rows put of `kind`, in order.
fn puts(calls: &[PyValue], kind: &str) -> Vec<PyValue> {
    calls
        .iter()
        .filter(|c| {
            let c = list(c);
            name(&c[0]) == "put" && name(&c[1]) == kind
        })
        .map(|c| list(c)[2].clone())
        .collect()
}

fn col(row: &PyValue, key: &str) -> PyValue {
    row.get(key).cloned().unwrap_or(PyValue::None)
}

#[test]
fn the_outermost_file_is_minted_first_and_parents_the_next() {
    let case = sub_case(&k1(), &[b(), a()], vec![("projects", projects())]);
    let (parent, calls) = walk(&case);
    let minted = puts(&calls, "project");
    assert_eq!(minted.len(), 2);
    assert_eq!(col(&minted[0], "name"), s("a"));
    assert_eq!(col(&minted[0], "parent"), s("P1"));
    assert_eq!(col(&minted[1], "name"), s("b"));
    assert_eq!(col(&minted[1], "parent"), col(&minted[0], "id"));
    assert_eq!(Some(name(&col(&minted[1], "id"))), parent);
}

#[test]
fn an_unnamed_file_takes_its_folder_s_basename_and_the_parent_s_tenant() {
    let case = sub_case(
        &k1(),
        &[("FA", "", "/w/r/alpha", false)],
        vec![("projects", projects())],
    );
    let (_, calls) = walk(&case);
    let minted = puts(&calls, "project");
    assert_eq!(col(&minted[0], "name"), s("alpha"));
    assert_eq!(col(&minted[0], "tenant"), s("T1"));
    let bound = puts(&calls, "project_file");
    assert_eq!(
        col(&bound[0], "evidence"),
        s("nested file /w/r/alpha/bettermemory.toml in checkout K1")
    );
}

#[test]
fn q1000_is_later_than_q999() {
    for order in [["Q999", "Q1000"], ["Q1000", "Q999"]] {
        let answers = |id: &str| if id == "Q1000" { "join:P3" } else { "join:P2" };
        let qs = order
            .iter()
            .map(|id| question(id, s("/w/r/a"), "answered", Some(answers(id))))
            .collect();
        let case = sub_case(
            &k1(),
            &[a()],
            vec![
                ("projects", projects()),
                ("project_files", vec![binding("FA", "P3")]),
                ("proposals", qs),
            ],
        );
        let (parent, calls) = walk(&case);
        assert_eq!(parent.as_deref(), Some("P3"), "{order:?}");
        assert!(
            puts(&calls, "proposal").is_empty(),
            "accepted, so not asked"
        );
    }
}

#[test]
fn the_first_of_two_equal_ids_is_kept() {
    let mut m = model(&sub_case(
        &k1(),
        &[a()],
        vec![
            ("projects", projects()),
            (
                "proposals",
                vec![
                    question("Q002", s("/w/r/a"), "answered", Some("join:P3")),
                    question("Q002", s("/w/r/a"), "answered", Some("join:P2")),
                ],
            ),
        ],
    ));
    assert_eq!(
        m.nested_answer(&cps("K1"), &cps("/w/r/a")).unwrap(),
        Some(cps("P3"))
    );
}

#[test]
fn only_an_answered_join_about_the_folder_counts() {
    for (dir, state, answer) in [
        (s("/w/r/b"), "answered", Some("join:P3")),
        (s("/w/r/a"), "open", Some("join:P3")),
        (s("/w/r/a"), "answered", Some("new")),
        (s("/w/r/a"), "answered", None),
        (PyValue::None, "answered", Some("join:P3")),
    ] {
        let mut m = model(&sub_case(
            &k1(),
            &[a()],
            vec![
                ("projects", projects()),
                (
                    "proposals",
                    vec![question("Q001", dir.clone(), state, answer)],
                ),
            ],
        ));
        assert_eq!(
            m.nested_answer(&cps("K1"), &cps("/w/r/a")).unwrap(),
            None,
            "{dir:?} {state}"
        );
    }
    let mut m = model(&sub_case(
        &k1(),
        &[a()],
        vec![(
            "proposals",
            vec![question("Q001", s("/w/r/a/"), "answered", Some("join:"))],
        )],
    ));
    assert_eq!(
        m.nested_answer(&cps("K1"), &cps("/w/r/a")).unwrap(),
        Some(Vec::new())
    );
}

#[test]
fn a_number_s_str_is_compared() {
    let mut m = model(&sub_case(
        &k1(),
        &[a()],
        vec![(
            "proposals",
            vec![question(
                "Q001",
                PyValue::Int("5".into()),
                "answered",
                Some("join:P3"),
            )],
        )],
    ));
    assert_eq!(
        m.nested_answer(&cps("K1"), &cps("5")).unwrap(),
        Some(cps("P3"))
    );
    let mut m = model(&sub_case(
        &k1(),
        &[a()],
        vec![(
            "proposals",
            vec![question(
                "Q001",
                PyValue::Bool(true),
                "answered",
                Some("join:P3"),
            )],
        )],
    ));
    assert_eq!(
        m.nested_answer(&cps("K1"), &cps("True")).unwrap(),
        Some(cps("P3"))
    );
}

#[test]
fn a_file_bound_outside_asks_once_and_stops_the_walk() {
    let tables = |qs: Vec<PyValue>| {
        vec![
            ("projects", projects()),
            ("project_files", vec![binding("FA", "P3")]),
            ("proposals", qs),
        ]
    };
    let (parent, calls) = walk(&sub_case(&k1(), &[b(), a()], tables(Vec::new())));
    assert_eq!(parent, None);
    let asked = puts(&calls, "proposal");
    assert_eq!(asked.len(), 1);
    assert!(puts(&calls, "project").is_empty(), "FB is never minted");
    let evidence = col(&asked[0], "evidence_json");
    let keys: Vec<String> = match &evidence {
        PyValue::Dict(items) => items.iter().map(|(k, _)| name(k)).collect(),
        other => panic!("{other:?}"),
    };
    assert_eq!(keys, ["file", "dir", "path", "parent", "name"]);
    let open = question("Q001", s("/w/r/a"), "open", None);
    let (_, calls) = walk(&sub_case(&k1(), &[b(), a()], tables(vec![open])));
    assert!(puts(&calls, "proposal").is_empty());
}

#[test]
fn a_binding_in_the_chain_is_flagged_not_asked() {
    let case = sub_case(
        &k1(),
        &[a()],
        vec![
            ("projects", projects()),
            ("project_files", vec![binding("FA", "P2")]),
        ],
    );
    let (parent, calls) = walk(&case);
    assert_eq!(parent.as_deref(), Some("P2"));
    assert!(puts(&calls, "proposal").is_empty());
    assert!(puts(&calls, "project").is_empty());
}

#[test]
fn the_repository_s_own_project_is_no_parent() {
    let case = sub_case(
        &k1(),
        &[a()],
        vec![
            ("projects", projects()),
            ("project_files", vec![binding("FA", "P1")]),
        ],
    );
    assert_eq!(walk(&case).0, None);
}

#[test]
fn the_root_and_files_outside_it_are_not_nested() {
    let case = sub_case(
        &k1(),
        &[
            ("FT", "t", "/w/rr", false),
            b(),
            a(),
            ("FW", "w", "/w", false),
        ],
        Vec::new(),
    );
    let loc = location(&case);
    let ids: Vec<String> = nested_files(&loc)
        .iter()
        .map(|f| String::from_iter(f.id.iter().map(|c| char::from_u32(*c).unwrap())))
        .collect();
    assert_eq!(ids, ["FB", "FA"]);
}

#[test]
fn one_proposals_read_per_file() {
    let case = sub_case(&k1(), &[b(), a()], vec![("projects", projects())]);
    let (_, calls) = walk(&case);
    let reads = calls
        .iter()
        .filter(|c| {
            let c = list(c);
            name(&c[0]) == "rows" && name(&c[1]) == "proposals"
        })
        .count();
    assert_eq!(reads, 2);
}
