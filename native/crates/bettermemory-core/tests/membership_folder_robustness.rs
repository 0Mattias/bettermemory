//! Hostile input for a plain folder's resolution: a bound project with
//! thousands of folder checkouts, a log of tens of thousands of
//! declarations, a payload nested 100,000 deep that holds the file id,
//! and a file id and a payload half a megabyte long whose search would
//! be quadratic by a naive scan. No panic, the answers keep their size,
//! and the reads grow linearly with the log.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_folder_cases;
mod membership_sight_cases;
#[path = "common/membership_rung.rs"]
mod rung;
mod timing;

use bettermemory_core::pyvalue::PyValue;
use common::membership_rows::{dec, list, name};
use membership_folder_cases::run;
use membership_sight_cases::{l, s};

fn dict(cols: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(cols.into_iter().map(|(k, v)| (s(k), v)).collect())
}

fn project(id: &str) -> PyValue {
    dict(vec![
        ("id", s(id)),
        ("name", s("n")),
        ("merged_into", PyValue::None),
        ("provisional", PyValue::None),
        ("parent", PyValue::None),
        ("tenant", PyValue::None),
        ("folder", PyValue::int(1)),
        ("boundary", PyValue::int(0)),
        ("minted", s("t")),
    ])
}

fn checkout(id: &str, inode: &str) -> PyValue {
    let none = PyValue::None;
    dict(vec![
        ("id", s(id)),
        ("project", s("P1")),
        ("machine", s("M1")),
        ("kind", s("folder")),
        ("object_device", s("1")),
        ("object_inode", s(inode)),
        ("object_birth", none.clone()),
        ("common_device", none.clone()),
        ("common_inode", none.clone()),
        ("common_birth", none.clone()),
        ("git_dir", none.clone()),
        ("token", none.clone()),
        ("token_status", s("written")),
        ("stamps_json", l(Vec::new())),
        ("last_head", none.clone()),
        ("branch", none.clone()),
        ("remotes_json", l(Vec::new())),
        ("manifest_json", none.clone()),
        ("legacy", PyValue::int(0)),
        ("retired", PyValue::int(0)),
        ("registered", s("t")),
        ("unresolved_json", none),
    ])
}

fn view(k: &str, path: &str, order: i128) -> PyValue {
    dict(vec![
        ("checkout", s(k)),
        ("machine", s("M1")),
        ("path", s(path)),
        ("first_seen", s("t1")),
        ("last_seen", s("t2")),
        ("seen_order", PyValue::int(order)),
    ])
}

fn here(file_id: &str) -> PyValue {
    here_at("/w/f", file_id, "fold")
}

fn here_at(dir: &str, file_id: &str, file_name: &str) -> PyValue {
    dict(vec![
        ("kind", s("folder")),
        ("r", s(dir)),
        ("cwd", s(dir)),
        ("g", PyValue::None),
        ("o", l(vec![s("1"), s("50"), PyValue::None])),
        (
            "files",
            l(vec![l(vec![
                s(file_id),
                s(file_name),
                s(dir),
                PyValue::Bool(false),
                PyValue::None,
            ])]),
        ),
    ])
}

fn decl(file_id: &str, dir: &str) -> PyValue {
    let payload =
        format!(r#"{{"file_id": "{file_id}", "evidence": "declaration: init", "dir": "{dir}"}}"#);
    l(vec![s("project_file_bound"), s(&payload)])
}

fn dirs_case(file_id: &str, log: Vec<PyValue>) -> PyValue {
    dict(vec![
        ("f", s("dirs")),
        ("file", s(file_id)),
        ("log", l(log)),
        ("tables", PyValue::Dict(Vec::new())),
    ])
}

#[test]
fn a_bound_project_with_3000_folder_checkouts_asks_once_with_b_on_the_last() {
    let n = 3000;
    let ids: Vec<String> = (0..n).map(|i| format!("K{i:05}")).collect();
    let checkouts = ids.iter().map(|k| checkout(k, "77")).collect();
    let views = ids
        .iter()
        .enumerate()
        .map(|(i, k)| view(k, if i % 2 == 0 { "/w/f" } else { "/w/x" }, i as i128))
        .collect();
    let case = dict(vec![
        ("f", s("resolve")),
        ("loc", here("F1")),
        (
            "tables",
            dict(vec![
                ("projects", l(vec![project("P1")])),
                (
                    "project_files",
                    l(vec![dict(vec![
                        ("file_id", s("F1")),
                        ("project", s("P1")),
                        ("evidence", s("e")),
                    ])]),
                ),
                ("checkouts", l(checkouts)),
                ("checkout_views", l(views)),
            ]),
        ),
    ]);
    let (o, _) = run(&case);
    let o = dec(&o);
    assert_eq!(name(&list(&o)[3]), "rekeyed:B+F");
    assert_eq!(
        name(&list(&o)[2]),
        "K02998",
        "the last checkout at the path"
    );
}

#[test]
fn the_declarations_are_read_in_time_linear_in_the_log() {
    let log = |n: usize| -> PyValue {
        dirs_case(
            "F1",
            (0..n)
                .map(|i| {
                    if i % 3 == 0 {
                        decl("F1", &format!("/d/{i}"))
                    } else {
                        decl("F2", &format!("/d/{i}"))
                    }
                })
                .collect(),
        )
    };
    let (small, large) = (log(2000), log(20000));
    let (o, _) = run(&large);
    assert_eq!(list(&o).len(), 6667);
    timing::grows_within(
        "declared folders over 2,000 and 20,000 log rows",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}

#[test]
fn a_payload_nested_100000_deep_holding_the_id_raises_without_a_panic() {
    let deep = format!(
        r#"{{"file_id": "F1", "x": {}{}}}"#,
        "[".repeat(100_000),
        "]".repeat(100_000)
    );
    let (o, _) = run(&dirs_case(
        "F1",
        vec![l(vec![s("project_file_bound"), s(&deep)])],
    ));
    assert!(o.get("raised").is_some(), "{o:?}");
    let (o, _) = run(&dirs_case(
        "F2",
        vec![l(vec![s("project_file_bound"), s(&deep)])],
    ));
    assert_eq!(o, l(Vec::new()), "a payload without the id is never parsed");
}

#[test]
fn a_half_megabyte_id_is_searched_in_linear_time() {
    let id = "a".repeat(500_000);
    let mut near = "a".repeat(999_999);
    near.push('b');
    let case = |n: usize| {
        let mut text = "a".repeat(n - 1);
        text.push('b');
        dirs_case(
            &id[..n / 2],
            vec![l(vec![s("project_file_bound"), s(&text)])],
        )
    };
    let (small, large) = (case(100_000), case(1_000_000));
    timing::grows_within(
        "an id half the payload's length over 100,000 and 1,000,000 characters",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
    let (o, _) = run(&dirs_case(
        &id,
        vec![l(vec![s("project_file_bound"), s(&near)])],
    ));
    assert_eq!(
        name(&list(o.get("raised").expect("a raise"))[0]),
        "JSONDecodeError"
    );
}

#[test]
fn a_megabyte_folder_name_mints_its_project_whole() {
    let long = format!("/w/{}", "f".repeat(1 << 20));
    let loc = here_at(&long, "F1", "");
    let case = dict(vec![
        ("f", s("resolve")),
        ("loc", loc),
        ("tables", dict(vec![("projects", l(Vec::new()))])),
    ]);
    let (o, _) = run(&case);
    let o = dec(&o);
    assert_eq!(name(&list(&o)[3]), "new_folder");
}
