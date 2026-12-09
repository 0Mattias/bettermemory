//! Cases a plausible wrong rung 5 or 6 fails: a legacy live checkout read
//! as live, the liveness read past the first live checkout, the own-path
//! rule reading only this machine's views or the root where it is empty,
//! the score's bound read as strict, two empty trees of one name read as
//! no match, a merged project's checkout looked up under its own id, the
//! root file's binding read with the projects forgotten, the evidence's
//! codes left unsorted or the caller's sorted, the candidates left
//! uncanonical, the mint's reason taken from the question, an unknown
//! candidate raising before the writes, the new line given the unwritten
//! text where the reference gives the status, the previous checkouts read
//! after the mint, an unresolved previous checkout counted, the new line
//! placed before `_observe`'s, the signature's remote keys unsorted, and
//! a nameless root file named.

mod common;
#[path = "common/membership_shared_heal.rs"]
mod heal;
#[path = "common/membership_ladder.rs"]
mod ladder;
mod membership_ask_cases;
mod membership_sight_cases;
#[path = "common/membership_rung.rs"]
mod rung;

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

fn project(id: &str, merged_into: Option<&str>) -> PyValue {
    dict(vec![
        ("id", s(id)),
        ("name", s(&id.to_lowercase())),
        ("merged_into", merged_into.map_or(PyValue::None, s)),
        ("provisional", PyValue::None),
        ("parent", PyValue::None),
        ("tenant", PyValue::None),
        ("folder", int(0)),
        ("boundary", int(0)),
        ("minted", s("t")),
    ])
}

fn projects() -> Vec<PyValue> {
    ["P", "Q", "S"]
        .into_iter()
        .map(|p| project(p, None))
        .collect()
}

fn manifest(n: usize, name_: &str) -> PyValue {
    let entries = (0..n)
        .map(|i| l(vec![s(&format!("f{i}")), int(i as i128)]))
        .collect();
    dict(vec![("name", s(name_)), ("entries", l(entries))])
}

fn stamp(name_: &str) -> PyValue {
    l(vec![s(name_), int(1), int(2), int(3), int(4)])
}

/// A checkout row with the columns the ladder's base gives.
fn checkout(id: &str, project: &str, extra: Vec<(&str, PyValue)>) -> PyValue {
    let mut cols = vec![
        ("id", s(id)),
        ("project", s(project)),
        ("machine", s("M1")),
        ("kind", s("primary")),
        ("object_device", s("16777220")),
        ("object_inode", s("123")),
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
        match cols.iter_mut().find(|(c, _)| *c == k) {
            Some(slot) => slot.1 = v,
            None => cols.push((k, v)),
        }
    }
    dict(cols)
}

fn view(checkout: &str, path: &str, order: i128, machine: &str) -> PyValue {
    dict(vec![
        ("checkout", s(checkout)),
        ("machine", s(machine)),
        ("path", s(path)),
        ("first_seen", s("t1")),
        ("last_seen", s("t2")),
        ("seen_order", int(order)),
    ])
}

fn mine(n: usize) -> PyValue {
    let PyValue::Dict(ref m) = manifest(n, "r") else {
        unreachable!()
    };
    l(vec![m[0].1.clone(), m[1].1.clone()])
}

fn case(f: &str, tables: Vec<(&str, Vec<PyValue>)>, rest: Vec<(&str, PyValue)>) -> PyValue {
    let mut items = vec![
        ("f", s(f)),
        (
            "tables",
            dict(tables.into_iter().map(|(t, rows)| (t, l(rows))).collect()),
        ),
    ];
    items.extend(rest);
    dict(items)
}

/// The answer decoded and the calls as logged (not spelled: a long line
/// stays whole).
fn go(c: &PyValue) -> (PyValue, Vec<PyValue>) {
    let mut m = model(c);
    let o = answer(&mut m, c);
    let calls = m.store().inner.0.borrow().log.clone();
    (dec(&o), calls)
}

fn names(v: &PyValue) -> Vec<String> {
    list(v).iter().map(name).collect()
}

fn kind(c: &PyValue) -> String {
    name(&list(c)[0])
}

fn called<'a>(calls: &'a [PyValue], what: &str) -> Vec<&'a PyValue> {
    calls.iter().filter(|c| kind(c) == what).collect()
}

fn put<'a>(calls: &'a [PyValue], table: &str) -> &'a PyValue {
    let c = calls
        .iter()
        .find(|c| kind(c) == "put" && name(&list(c)[1]) == table)
        .unwrap_or_else(|| panic!("no put of {table}"));
    &list(c)[2]
}

fn record<'a>(calls: &'a [PyValue], event: &str) -> &'a PyValue {
    let c = calls
        .iter()
        .find(|c| kind(c) == "record" && name(&list(c)[1]) == event)
        .unwrap_or_else(|| panic!("no {event} row"));
    &list(c)[2]
}

fn at(calls: &[PyValue], what: &str, arg: &str) -> usize {
    calls
        .iter()
        .position(|c| kind(c) == what && list(c).get(1).is_some_and(|a| *a == s(arg)))
        .unwrap_or_else(|| panic!("no {what} {arg}"))
}

/// One checkout K7 of P at `path` with a manifest of `n` entries.
fn content(n_loc: usize, k: PyValue, views: Vec<PyValue>, loc: Vec<(&str, PyValue)>) -> PyValue {
    let mut spec = vec![("me", mine(n_loc))];
    spec.extend(loc);
    case(
        "content",
        vec![
            ("projects", projects()),
            ("checkouts", vec![k]),
            ("checkout_views", views),
        ],
        vec![("loc", dict(spec))],
    )
}

fn k7(n: usize, extra: Vec<(&str, PyValue)>) -> PyValue {
    let mut cols = vec![("manifest_json", manifest(n, "r"))];
    cols.extend(extra);
    checkout("K7", "P", cols)
}

#[test]
fn a_legacy_live_checkout_is_not_live_for_the_content_witness() {
    let mut c = content(2, k7(2, vec![]), vec![view("K7", "/w/o", 1, "M1")], vec![]);
    if let PyValue::Dict(items) = &mut c {
        items.push((s("states"), dict(vec![("/w/o", s("live_legacy"))])));
    }
    assert_eq!(names(&go(&c).0), ["P"]);
}

#[test]
fn the_liveness_stops_at_the_first_live_checkout() {
    let c = case(
        "content",
        vec![
            ("projects", projects()),
            (
                "checkouts",
                vec![
                    checkout("K7", "P", vec![("manifest_json", manifest(2, "r"))]),
                    checkout("K8", "P", vec![("manifest_json", manifest(2, "r"))]),
                ],
            ),
            (
                "checkout_views",
                vec![view("K7", "/w/a", 1, "M1"), view("K8", "/w/b", 2, "M1")],
            ),
        ],
        vec![
            ("loc", dict(vec![("me", mine(2))])),
            ("states", dict(vec![("/w/a", s("live"))])),
        ],
    );
    let (o, calls) = go(&c);
    assert!(names(&o).is_empty());
    assert_eq!(called(&calls, "liveness").len(), 1);
}

#[test]
fn the_own_path_rule_reads_every_machine_s_view_and_an_empty_root_as_cwd() {
    let k = k7(2, vec![("stamps_json", l(vec![stamp("description")]))]);
    let other = vec![view("K7", "/w/o", 1, "M1"), view("K7", "/w/r", 2, "M2")];
    let disjoint = ("s", l(vec![stamp("exclude")]));
    let (o, _) = go(&content(2, k.clone(), other, vec![disjoint.clone()]));
    assert!(
        names(&o).is_empty(),
        "another machine's view is at the path"
    );
    let here = vec![view("K7", "/w/c", 1, "M1")];
    let empty_root = vec![disjoint.clone(), ("r", s("")), ("cwd", s("/w/c"))];
    let (o, _) = go(&content(2, k.clone(), here.clone(), empty_root));
    assert!(names(&o).is_empty(), "an empty root reads cwd");
    let (o, _) = go(&content(2, k, here, vec![disjoint]));
    assert_eq!(names(&o), ["P"], "elsewhere the stamps are not compared");
}

#[test]
fn the_score_s_bound_is_inclusive_and_two_empty_trees_of_one_name_match() {
    let at = go(&content(
        10,
        k7(9, vec![]),
        vec![view("K7", "/w/o", 1, "M1")],
        vec![],
    ))
    .0;
    assert_eq!(names(&at), ["P"]);
    let under = go(&content(
        9,
        k7(8, vec![]),
        vec![view("K7", "/w/o", 1, "M1")],
        vec![],
    ))
    .0;
    assert!(names(&under).is_empty());
    let empty = go(&content(
        0,
        k7(0, vec![]),
        vec![view("K7", "/w/o", 1, "M1")],
        vec![],
    ))
    .0;
    assert_eq!(names(&empty), ["P"]);
    let other = checkout("K7", "P", vec![("manifest_json", manifest(0, "s"))]);
    let named = go(&content(
        0,
        other,
        vec![view("K7", "/w/o", 1, "M1")],
        vec![],
    ))
    .0;
    assert!(names(&named).is_empty());
}

#[test]
fn a_merged_project_s_checkout_counts_for_the_project_it_is_in() {
    let mut c = content(
        2,
        checkout("K7", "M", vec![("manifest_json", manifest(2, "r"))]),
        vec![view("K7", "/w/o", 1, "M1")],
        vec![],
    );
    if let PyValue::Dict(items) = &mut c {
        let mut ps = projects();
        ps.push(project("M", Some("P")));
        items[1].1 = dict(vec![
            ("projects", l(ps)),
            (
                "checkouts",
                l(vec![checkout(
                    "K7",
                    "M",
                    vec![("manifest_json", manifest(2, "r"))],
                )]),
            ),
            ("checkout_views", l(vec![view("K7", "/w/o", 1, "M1")])),
        ]);
    }
    assert_eq!(names(&go(&c).0), ["P"]);
}

fn ask(tables: Vec<(&str, Vec<PyValue>)>, rest: Vec<(&str, PyValue)>) -> PyValue {
    let mut t = vec![("projects", projects())];
    t.extend(tables);
    let mut r = vec![
        ("loc", dict(Vec::new())),
        ("pids", l(vec![s("Q"), s("P")])),
        (
            "witnesses",
            l(vec![
                l(vec![s("Q"), l(vec![s("R"), s("H"), s("D")])]),
                l(vec![s("P"), l(vec![s("C")])]),
            ]),
        ),
        ("reason", s("one_witness")),
        ("evidence", s("ev")),
        ("enclosing", l(Vec::new())),
        ("lines", l(vec![s("l0")])),
    ];
    for (k, v) in rest {
        match r.iter_mut().find(|(c, _)| *c == k) {
            Some(slot) => slot.1 = v,
            None => r.push((k, v)),
        }
    }
    case("ask", t, r)
}

fn file_row(project: &str) -> PyValue {
    dict(vec![
        ("file_id", s("F1")),
        ("project", s(project)),
        ("evidence", s("e")),
    ])
}

fn with_file() -> (&'static str, PyValue) {
    (
        "loc",
        dict(vec![(
            "files",
            l(vec![l(vec![
                s("F1"),
                s("proj"),
                s("/w/r"),
                PyValue::Bool(false),
                PyValue::None,
            ])]),
        )]),
    )
}

#[test]
fn the_root_file_s_binding_is_read_without_forgetting_the_projects() {
    let (o, calls) = go(&ask(
        vec![("project_files", vec![file_row("Q")])],
        vec![with_file()],
    ));
    assert_eq!(name(&list(&o)[3]), "ask:one_witness");
    let after = at(&calls, "rows", "project_files");
    assert!(
        !calls[after..]
            .iter()
            .any(|c| kind(c) == "rows" && name(&list(c)[1]) == "projects"),
        "the projects are read again"
    );
    let line = name(put(&calls, "proposal").get("line").expect("a line"));
    assert!(line.contains("project init --new"), "{line}");
}

#[test]
fn the_evidence_is_sorted_and_the_caller_s_witnesses_are_not() {
    let (_, calls) = go(&ask(Vec::new(), Vec::new()));
    let evidence = record(&calls, "proposal_opened")
        .get("evidence")
        .expect("evidence");
    assert_eq!(
        names(evidence.get("Q").expect("Q's codes")),
        ["D", "H", "R"]
    );
    let caller = called(&calls, "caller")[0];
    let witnesses = &list(caller)[9];
    assert_eq!(names(&list(&list(witnesses)[0])[1]), ["R", "H", "D"]);
}

#[test]
fn a_project_given_twice_is_collapsed_once_for_the_evidence_and_the_caller() {
    // The reference's witnesses are a mapping: Q keeps its first place and
    // its last codes, in the proposal's evidence and in `_caller` alike.
    let twice = l(vec![
        l(vec![s("Q"), l(vec![s("H")])]),
        l(vec![s("P"), l(vec![s("C")])]),
        l(vec![s("Q"), l(vec![s("D"), s("B"), s("R")])]),
    ]);
    let (_, calls) = go(&ask(Vec::new(), vec![("witnesses", twice)]));
    for evidence in [
        record(&calls, "proposal_opened").get("evidence"),
        put(&calls, "proposal").get("evidence_json"),
    ] {
        let Some(PyValue::Dict(items)) = evidence else {
            panic!("the evidence is a mapping: {evidence:?}")
        };
        let keys: Vec<String> = items.iter().map(|(k, _)| name(k)).collect();
        assert_eq!(keys, ["Q", "P"]);
        assert_eq!(names(&items[0].1), ["B", "D", "R"]);
    }
    let caller = called(&calls, "caller")[0];
    let witnesses = list(&list(caller)[9]);
    assert_eq!(witnesses.len(), 2, "{witnesses:?}");
    assert_eq!(name(&list(&witnesses[0])[0]), "Q");
    assert_eq!(names(&list(&witnesses[0])[1]), ["D", "B", "R"]);
    assert_eq!(name(&list(&witnesses[1])[0]), "P");
}

#[test]
fn the_candidates_are_canonical_and_the_mint_is_pending() {
    let mut ps = projects();
    ps.push(project("M", Some("P")));
    let c = ask(
        vec![("projects", ps)],
        vec![("pids", l(vec![s("M"), s("Q")]))],
    );
    let (_, calls) = go(&c);
    let caller = called(&calls, "caller")[0];
    assert_eq!(names(&list(caller)[8]), ["P", "Q"]);
    let minted = record(&calls, "project_minted");
    assert_eq!(name(minted.get("reason").expect("a reason")), "pending");
}

#[test]
fn an_unknown_candidate_raises_after_the_checkout_is_registered() {
    let (o, calls) = go(&ask(Vec::new(), vec![("pids", l(vec![s("Z")]))]));
    assert_eq!(names(o.get("raised").expect("a raise"))[0], "KeyError");
    assert_eq!(called(&calls, "observe").len(), 1);
    assert!(called(&calls, "caller").is_empty());
    assert!(!calls
        .iter()
        .any(|c| kind(c) == "put" && name(&list(c)[1]) == "proposal"));
}

#[test]
fn the_signature_holds_the_remote_keys_sorted() {
    let loc = dict(vec![
        ("h", s("abc")),
        ("rk", l(vec![s("k2"), s("k1")])),
        ("w", s("T8")),
    ]);
    let (_, calls) = go(&ask(Vec::new(), vec![("loc", loc)]));
    let sig = list(
        put(&calls, "proposal")
            .get("signature_json")
            .expect("a signature"),
    );
    assert_eq!(name(&sig[0]), "abc");
    assert_eq!(names(&sig[1]), ["k1", "k2"]);
    assert_eq!(sig[2], PyValue::None);
    assert_eq!(name(&sig[3]), "T8");
    assert_eq!(sig[4], PyValue::Bool(false));
}

fn new_case(tables: Vec<(&str, Vec<PyValue>)>, loc: Vec<(&str, PyValue)>) -> PyValue {
    let mut t = vec![("projects", projects())];
    t.extend(tables);
    case(
        "new",
        t,
        vec![
            ("loc", dict(loc)),
            ("enclosing", l(Vec::new())),
            ("lines", l(vec![s("l0")])),
        ],
    )
}

fn last_line(calls: &[PyValue]) -> Vec<String> {
    names(&list(called(calls, "caller")[0])[6])
}

#[test]
fn the_new_line_names_the_token_status_after_observe_s_lines() {
    let (_, calls) = go(&new_case(Vec::new(), vec![("ts", s("failed: denied"))]));
    let lines = last_line(&calls);
    assert_eq!(lines[0], "l0");
    assert_eq!(lines[1], "observed K001");
    assert!(
        lines[2].ends_with("; could not write its token (failed: denied)"),
        "{}",
        lines[2]
    );
}

#[test]
fn the_previous_checkouts_are_read_first_and_an_unresolved_one_is_not_one() {
    let seen = vec![
        checkout("K7", "Q", vec![]),
        checkout("K8", "S", vec![("kind", s("unresolved"))]),
    ];
    let views = vec![view("K7", "/w/r", 1, "M1"), view("K8", "/w/r", 2, "M1")];
    let (o, calls) = go(&new_case(
        vec![("checkouts", seen), ("checkout_views", views)],
        Vec::new(),
    ));
    assert_eq!(name(&list(&o)[3]), "new:reused_path");
    assert!(at(&calls, "rows", "checkout_views") < at(&calls, "next_id", "projects"));
    let line = last_line(&calls).pop().expect("a line");
    assert!(line.contains("checkout K7 of \"q\" (Q)"), "{line}");
    assert!(!line.contains("K8"), "{line}");
    let only = vec![checkout("K8", "S", vec![("kind", s("unresolved"))])];
    let (o, _) = go(&new_case(
        vec![
            ("checkouts", only),
            ("checkout_views", vec![view("K8", "/w/r", 1, "M1")]),
        ],
        Vec::new(),
    ));
    assert_eq!(name(&list(&o)[3]), "new");
}

#[test]
fn a_nameless_root_file_gives_the_folder_s_name() {
    let loc = dict(vec![(
        "files",
        l(vec![l(vec![
            s("F1"),
            s(""),
            s("/w/r"),
            PyValue::Bool(false),
            PyValue::None,
        ])]),
    )]);
    let c = case("name", Vec::new(), vec![("loc", loc)]);
    assert_eq!(name(&go(&c).0), "r");
}
