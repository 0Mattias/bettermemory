//! Hostile input for the first sighting: thousands of projects naming the
//! remote (one weak witness each, then two strong ones each), a content
//! answer of 100,000 projects, a project name and a root a megabyte long,
//! and a join whose tally holds 10,000 projects. No panic, the answers
//! keep their size, and the choice grows linearly with the projects.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_sight_cases;
#[path = "common/membership_rung.rs"]
mod rung;
mod timing;

use bettermemory_core::pyvalue::PyValue;
use common::membership_rows::{dec, int, list, name};
use membership_sight_cases::{l, run, s};

fn project(id: &str, name_: &str) -> PyValue {
    PyValue::Dict(
        [
            ("id", s(id)),
            ("name", s(name_)),
            ("merged_into", PyValue::None),
            ("provisional", PyValue::None),
            ("parent", PyValue::None),
            ("tenant", PyValue::None),
            ("folder", PyValue::int(0)),
            ("boundary", PyValue::int(0)),
            ("minted", s("t")),
        ]
        .into_iter()
        .map(|(k, v)| (s(k), v))
        .collect(),
    )
}

fn row(cols: &[(&str, &str)]) -> PyValue {
    PyValue::Dict(cols.iter().map(|(k, v)| (s(k), s(v))).collect())
}

/// `n` projects, each naming the remote `up` (and declaring it when
/// `declared`, which makes each one strong on a shallow clone).
fn many(n: usize, declared: bool) -> PyValue {
    let ids: Vec<String> = (0..n).map(|i| format!("P{i:06}")).collect();
    let projects = ids.iter().map(|p| project(p, &p.to_lowercase())).collect();
    let remotes = ids
        .iter()
        .map(|p| row(&[("project", p), ("remote_key", "up")]))
        .collect::<Vec<_>>();
    let mut tables = vec![
        (s("projects"), l(projects)),
        (s("project_remotes"), l(remotes.clone())),
    ];
    if declared {
        tables.push((s("declared_remotes"), l(remotes)));
    }
    PyValue::Dict(vec![
        (s("f"), s("first")),
        (s("tables"), PyValue::Dict(tables)),
        (s("keys"), l(vec![s("up")])),
        (s("shallow"), PyValue::Bool(declared)),
        (s("loc"), PyValue::Dict(Vec::new())),
    ])
}

/// The `ask` call as the file spells it (a text past 256 characters is
/// its length and digest).
fn ask_of(calls: &PyValue) -> PyValue {
    list(calls)
        .iter()
        .find(|c| list(c).first() == Some(&s("ask")))
        .cloned()
        .expect("an ask")
}

/// The length of a text as the file spells it.
fn length(v: &PyValue) -> usize {
    match v.get("$h") {
        Some(h) => int(&list(h)[0]) as usize,
        None => name(v).chars().count(),
    }
}

#[test]
fn thousands_of_weak_projects_are_asked_together() {
    let (o, calls) = run(&many(3000, false));
    assert_eq!(name(&list(&dec(&o))[3]), "ask:one_witness");
    let ask = ask_of(&calls);
    assert_eq!(list(&list(&ask)[1]).len(), 3000);
    assert_eq!(list(&list(&ask)[2]).len(), 3000);
}

#[test]
fn thousands_of_strong_projects_are_one_question() {
    let (o, calls) = run(&many(3000, true));
    assert_eq!(name(&list(&dec(&o))[3]), "ask:several_projects");
    // "p000000" (P000000): names a remote you declared for it, names its remote
    // and "; " between two.
    let one = "\"p000000\" (P000000): ".len()
        + "names a remote you declared for it, names its remote".len()
        + "; ".len();
    assert_eq!(length(&list(&ask_of(&calls))[4]), 3000 * one - 2);
}

#[test]
fn the_choice_grows_linearly_with_the_projects() {
    let (small, large) = (many(300, true), many(3000, true));
    timing::grows_within(
        "first sighting over 300 and 3,000 strong projects",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
    let (small, large) = (many(300, false), many(3000, false));
    timing::grows_within(
        "first sighting over 300 and 3,000 weak projects",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}

#[test]
fn a_content_answer_of_100000_projects_is_crowded_out() {
    let content: Vec<PyValue> = (0..100_000).map(|i| s(&format!("P{i}"))).collect();
    let case = PyValue::Dict(vec![
        (s("f"), s("first")),
        (s("tables"), PyValue::Dict(Vec::new())),
        (s("content"), l(content)),
    ]);
    let (o, calls) = run(&case);
    assert_eq!(name(&list(&dec(&o))[3]), "new");
    let calls = dec(&calls);
    let new = list(&calls)
        .iter()
        .find(|c| name(&list(c)[0]) == "new")
        .expect("new");
    let line = name(&list(&list(new)[3])[0]);
    assert!(line.contains(" of 100000 commit-less projects"), "{line}");
}

#[test]
fn a_megabyte_name_and_root_pass_through() {
    let big = "n".repeat(1 << 20);
    let root = format!("/{}", "r".repeat(1 << 20));
    let case = PyValue::Dict(vec![
        (s("f"), s("first")),
        (
            s("tables"),
            PyValue::Dict(vec![(s("projects"), l(vec![project("P", &big)]))]),
        ),
        (s("content"), l(vec![s("P"), s("P")])),
        (
            s("loc"),
            PyValue::Dict(vec![(s("r"), s(&root)), (s("cwd"), s(&root))]),
        ),
    ]);
    let (o, calls) = run(&case);
    assert_eq!(name(&list(&dec(&o))[3]), "ask:content_only");
    let evidence = length(&list(&ask_of(&calls))[4]);
    assert!(evidence > 2 << 20, "{evidence}");
}

#[test]
fn a_join_over_a_tally_of_10000_projects_sorts_its_candidates() {
    let cands: Vec<PyValue> = (0..10_000)
        .rev()
        .map(|i| l(vec![s(&format!("P{i:05}")), l(vec![s("R")])]))
        .collect();
    let case = PyValue::Dict(vec![
        (s("f"), s("join")),
        (
            s("tables"),
            PyValue::Dict(vec![(s("projects"), l(vec![project("P00000", "p")]))]),
        ),
        (s("pid"), s("P00000")),
        (s("cands"), l(cands)),
        (s("witnesses"), l(Vec::new())),
        (s("loc"), PyValue::Dict(vec![(s("h"), s("h"))])),
    ]);
    let (o, calls) = run(&case);
    assert_eq!(name(&list(&dec(&o))[3]), "join:R");
    let calls = dec(&calls);
    let caller = list(&calls)
        .iter()
        .find(|c| name(&list(c)[0]) == "caller")
        .expect("caller");
    let candidates: Vec<String> = list(&list(caller)[8]).iter().map(name).collect();
    assert_eq!(candidates.len(), 10_000);
    assert!(candidates.windows(2).all(|w| w[0] < w[1]));
}
