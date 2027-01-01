//! Hostile input for rungs 5 and 6: a question over 10,000 candidates
//! and as many witnesses (one project named 10,000 times among them),
//! manifests of 100,000 files, 20,000 init stamps on each side at the
//! checkout's own path, a megabyte root and project file name, and 2,000
//! checkouts seen at the path before. No panic, the answers keep their
//! size, and the question, the score and the stamp rule grow linearly.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_ask_cases;
mod membership_sight_cases;
#[path = "common/membership_rung.rs"]
mod rung;
mod timing;

use bettermemory_core::pyvalue::PyValue;
use common::membership_rows::{dec, list, name};
use membership_ask_cases::{answer, model};
use membership_sight_cases::{l, s};

fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(items.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn int(n: i128) -> PyValue {
    PyValue::int(n)
}

fn project(id: &str, name_: &str) -> PyValue {
    dict(vec![
        ("id", s(id)),
        ("name", s(name_)),
        ("merged_into", PyValue::None),
        ("provisional", PyValue::None),
        ("parent", PyValue::None),
        ("tenant", PyValue::None),
        ("folder", int(0)),
        ("boundary", int(0)),
        ("minted", s("t")),
    ])
}

fn checkout(id: &str, project: &str, extra: Vec<(&str, PyValue)>) -> PyValue {
    let mut cols = vec![
        ("id", s(id)),
        ("project", s(project)),
        ("machine", s("M1")),
        ("kind", s("primary")),
        ("object_device", s("1")),
        ("object_inode", s("2")),
        ("object_birth", PyValue::None),
        ("common_device", PyValue::None),
        ("common_inode", PyValue::None),
        ("common_birth", PyValue::None),
        ("git_dir", PyValue::None),
        ("token", PyValue::None),
        ("token_status", s("written")),
        ("stamps_json", l(Vec::new())),
        ("last_head", PyValue::None),
        ("branch", PyValue::None),
        ("remotes_json", l(Vec::new())),
        ("manifest_json", PyValue::None),
        ("legacy", int(0)),
        ("retired", int(0)),
        ("registered", s("t")),
        ("unresolved_json", PyValue::None),
    ];
    for (k, v) in extra {
        if let Some(slot) = cols.iter_mut().find(|(c, _)| *c == k) {
            slot.1 = v;
        }
    }
    dict(cols)
}

fn view(checkout: &str, path: &str, order: i128) -> PyValue {
    dict(vec![
        ("checkout", s(checkout)),
        ("machine", s("M1")),
        ("path", s(path)),
        ("first_seen", s("t1")),
        ("last_seen", s("t2")),
        ("seen_order", int(order)),
    ])
}

fn tables(t: Vec<(&str, Vec<PyValue>)>) -> PyValue {
    dict(t.into_iter().map(|(k, rows)| (k, l(rows))).collect())
}

/// The answer decoded and the calls as logged.
fn go(c: &PyValue) -> (PyValue, Vec<PyValue>) {
    let mut m = model(c);
    let o = answer(&mut m, c);
    let calls = m.store().inner.0.borrow().log.clone();
    (dec(&o), calls)
}

fn calls_of<'a>(calls: &'a [PyValue], what: &str) -> Vec<&'a PyValue> {
    calls.iter().filter(|c| name(&list(c)[0]) == what).collect()
}

/// A question over `n` candidates, each with a witness of three codes.
fn asked(n: usize) -> PyValue {
    let ids: Vec<String> = (0..n).map(|i| format!("P{i:06}")).collect();
    let projects = ids.iter().map(|p| project(p, &p.to_lowercase())).collect();
    let witnesses = ids
        .iter()
        .map(|p| l(vec![s(p), l(vec![s("R"), s("H"), s("D")])]))
        .collect();
    dict(vec![
        ("f", s("ask")),
        ("tables", tables(vec![("projects", projects)])),
        ("loc", dict(Vec::new())),
        ("pids", l(ids.iter().map(|p| s(p)).collect())),
        ("witnesses", l(witnesses)),
        ("reason", s("several_projects")),
        ("evidence", s("e")),
        ("enclosing", l(Vec::new())),
        ("lines", l(Vec::new())),
    ])
}

#[test]
fn a_question_over_10000_candidates_names_them_all() {
    let (o, calls) = go(&asked(10_000));
    assert_eq!(name(&list(&o)[3]), "ask:several_projects");
    let caller = calls_of(&calls, "caller")[0];
    assert_eq!(list(&list(caller)[7]).len(), 10_000);
    let put = calls_of(&calls, "put")
        .into_iter()
        .find(|c| name(&list(c)[1]) == "proposal")
        .expect("the proposal");
    let line = name(list(put)[2].get("line").expect("a line"));
    assert_eq!(line.matches(" | ").count(), 9_999);
}

#[test]
fn the_question_grows_linearly_with_the_candidates() {
    let (small, large) = (asked(1_000), asked(10_000));
    timing::grows_within(
        "a first-sight question over 1,000 and 10,000 candidates",
        timing::TENFOLD,
        &mut || timing::once(|| go(&small)),
        &mut || timing::once(|| go(&large)),
    );
}

#[test]
fn one_project_named_10000_times_is_one_evidence_entry() {
    let mut c = asked(1);
    let witnesses: Vec<PyValue> = (0..10_000)
        .map(|i| l(vec![s("P000000"), l(vec![s(&format!("C{i}"))])]))
        .collect();
    if let PyValue::Dict(items) = &mut c {
        let slot = items
            .iter_mut()
            .find(|(k, _)| *k == s("witnesses"))
            .expect("witnesses");
        slot.1 = l(witnesses);
    }
    let (_, calls) = go(&c);
    let opened = calls_of(&calls, "record")
        .into_iter()
        .find(|r| name(&list(r)[1]) == "proposal_opened")
        .expect("opened");
    let PyValue::Dict(evidence) = list(opened)[2].get("evidence").expect("evidence") else {
        panic!("a dict")
    };
    assert_eq!(evidence.len(), 1);
    assert_eq!(list(&evidence[0].1).len(), 1);
    assert_eq!(name(&list(&evidence[0].1)[0]), "C9999");
}

fn manifest(n: usize, shift: usize) -> PyValue {
    let entries = (0..n)
        .map(|i| l(vec![s(&format!("f{}", i + shift)), int(1)]))
        .collect();
    dict(vec![("name", s("r")), ("entries", l(entries))])
}

fn stamps(n: usize, prefix: &str) -> PyValue {
    l((0..n)
        .map(|i| {
            l(vec![
                s(&format!("{prefix}{i}")),
                int(1),
                int(2),
                int(3),
                int(4),
            ])
        })
        .collect())
}

/// One checkout of P with `files` files (one shifted from the
/// location's), recorded at the location's path, with `n` stamps each
/// side, none shared.
fn content(files: usize, n: usize) -> PyValue {
    let m = manifest(files, 1);
    let PyValue::Dict(ref mine) = manifest(files, 0) else {
        unreachable!()
    };
    let loc = dict(vec![
        ("me", l(vec![mine[0].1.clone(), mine[1].1.clone()])),
        ("s", stamps(n, "a")),
    ]);
    let k = checkout(
        "K7",
        "P",
        vec![("manifest_json", m), ("stamps_json", stamps(n, "b"))],
    );
    dict(vec![
        ("f", s("content")),
        (
            "tables",
            tables(vec![
                ("projects", vec![project("P", "p")]),
                ("checkouts", vec![k]),
                ("checkout_views", vec![view("K7", "/w/r", 1)]),
            ]),
        ),
        ("loc", loc),
    ])
}

#[test]
fn manifests_of_100000_files_are_scored() {
    let (o, _) = go(&content(100_000, 0));
    // 99,999 of 100,001 files in common.
    assert_eq!(list(&o).len(), 1);
    timing::grows_within(
        "the content score over 10,000 and 100,000 files",
        timing::TENFOLD,
        &mut || {
            let c = content(10_000, 0);
            timing::once(|| go(&c))
        },
        &mut || {
            let c = content(100_000, 0);
            timing::once(|| go(&c))
        },
    );
}

#[test]
fn twenty_thousand_stamps_a_side_are_compared_in_linear_time() {
    let (o, _) = go(&content(2, 20_000));
    assert!(list(&o).is_empty(), "no stamp in common at its own path");
    let (small, large) = (content(2, 2_000), content(2, 20_000));
    timing::grows_within(
        "the own-path stamp rule over 2,000 and 20,000 stamps a side",
        timing::TENFOLD,
        &mut || timing::once(|| go(&small)),
        &mut || timing::once(|| go(&large)),
    );
}

#[test]
fn a_megabyte_root_and_file_name_pass_through_new() {
    let root = format!("/{}", "r".repeat(1 << 20));
    let big = "n".repeat(1 << 20);
    let file = l(vec![s("F1"), s(&big), s(&root), PyValue::None]);
    let c = dict(vec![
        ("f", s("new")),
        (
            "tables",
            tables(vec![("projects", vec![project("P", "p")])]),
        ),
        (
            "loc",
            dict(vec![
                ("r", s(&root)),
                ("cwd", s(&root)),
                ("files", l(vec![file])),
            ]),
        ),
        ("enclosing", l(Vec::new())),
        ("lines", l(Vec::new())),
    ]);
    let (o, calls) = go(&c);
    assert_eq!(name(&list(&o)[3]), "new");
    let caller = calls_of(&calls, "caller")[0];
    let line = name(list(&list(caller)[5]).last().expect("the new line"));
    assert!(line.len() > 2 << 20, "{}", line.len());
}

#[test]
fn of_two_thousand_checkouts_seen_at_the_path_the_last_two_are_named() {
    let n = 2_000;
    let ks = (0..n)
        .map(|i| checkout(&format!("K{i:05}"), "P", vec![]))
        .collect();
    let vs = (0..n)
        .map(|i| view(&format!("K{i:05}"), "/w/r", i as i128 + 1))
        .collect();
    let c = dict(vec![
        ("f", s("new")),
        (
            "tables",
            tables(vec![
                ("projects", vec![project("P", "p")]),
                ("checkouts", ks),
                ("checkout_views", vs),
            ]),
        ),
        ("loc", dict(Vec::new())),
        ("enclosing", l(Vec::new())),
        ("lines", l(Vec::new())),
    ]);
    let (o, calls) = go(&c);
    assert_eq!(name(&list(&o)[3]), "new:reused_path");
    let caller = calls_of(&calls, "caller")[0];
    let line = name(list(&list(caller)[5]).last().expect("the new line"));
    assert_eq!(line.matches("bettermemory project join P").count(), 2);
    assert!(
        line.contains("; 1998 earlier and checkout K01998 of ")
            && line.contains(", checkout K01999 of "),
        "{line}"
    );
    assert!(line.len() < 1_000, "{}", line.len());
}
