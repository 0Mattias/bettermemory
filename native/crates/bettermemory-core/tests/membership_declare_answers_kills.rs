//! Cases a plausible wrong port of the declaration answers fails: a
//! shallow remote declared per character or for a question that rested
//! on history too, the codes looked up by the target as named instead of
//! its canonical id, the signature's last item read by presence, a
//! remote list holding a number written (the stated difference D1), a
//! duplicate's first record retired into a project it is not in, the
//! part questions closed outside the chain, the subproject's parent taken
//! from `global` or an unknown target, the command map read before the
//! mint, a directory None spelled empty, the ValueError worded otherwise,
//! the token given to the checkout read anew, the folder flag lost, and
//! a subproject question's evidence name or folder spelled where the
//! reference leaves it unread (before the declared name or the mint).

#[path = "common/membership_declare_answers.rs"]
mod answers;
mod common;
#[path = "common/membership_declare_moves.rs"]
mod moves;

use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::unicode::to_string;
use common::membership_rows::{field, lines, name, same};

fn header() -> PyValue {
    lines(answers::FILE).remove(0)
}

fn sv(text: &str) -> PyValue {
    PyValue::str(text)
}

fn case(f: &str, k: &str, pr: Option<&str>, decl: &[(&str, PyValue)]) -> PyValue {
    let mut items = vec![(sv("f"), sv(f)), (sv("k"), sv(k))];
    if let Some(q) = pr {
        items.push((sv("pr"), sv(q)));
    }
    items.push((
        sv("decl"),
        PyValue::Dict(decl.iter().map(|(a, b)| (sv(a), b.clone())).collect()),
    ));
    PyValue::Dict(items)
}

fn run(f: &str, k: &str, pr: Option<&str>, decl: &[(&str, PyValue)]) -> answers::Gave {
    let h = header();
    answers::run_over(&case(f, k, pr, decl), answers::world(&h))
}

fn text(v: &PyValue) -> String {
    match v {
        PyValue::Str(s) => to_string(s).expect("text"),
        PyValue::None => "None".into(),
        other => format!("{other:?}"),
    }
}

/// The writes made, as `(method, kind, row)` with the row decoded from
/// its `$d` spelling.
fn writes(g: &answers::Gave) -> Vec<(String, String, PyValue)> {
    match &g.calls {
        PyValue::List(calls) => calls
            .iter()
            .filter_map(|c| match c {
                PyValue::List(v) if matches!(name(&v[0]).as_str(), "put" | "record") => Some((
                    name(&v[0]),
                    name(&v[1]),
                    common::membership_rows::dec(&v[2]),
                )),
                _ => None,
            })
            .collect(),
        _ => panic!("no calls"),
    }
}

fn of_kind(g: &answers::Gave, kind: &str) -> Vec<PyValue> {
    writes(g)
        .into_iter()
        .filter(|(_, k, _)| k == kind)
        .map(|(_, _, r)| r)
        .collect()
}

fn raised(g: &answers::Gave) -> Option<String> {
    g.o.get("raised").map(|r| match r {
        PyValue::List(v) => name(&v[0]),
        _ => panic!("a raise"),
    })
}

#[test]
fn shallow_remote_is_declared_once_per_remote_key_in_order() {
    for q in ["QG1", "QG2", "QG11", "QG12", "QG20"] {
        let g = run("join", "K1", Some(q), &[]);
        let keys: Vec<String> = of_kind(&g, "declared_remote")
            .iter()
            .map(|r| text(r.get("remote_key").expect("a key")))
            .collect();
        assert_eq!(keys, ["origin", "fork"], "{q}");
        let events: Vec<String> = of_kind(&g, "remote_declared")
            .iter()
            .map(|r| text(r.get("project").expect("a project")))
            .collect();
        assert_eq!(events, ["P3", "P3"], "{q}");
    }
}

#[test]
fn history_or_a_file_beside_the_remote_declares_nothing() {
    // H, Hf, Hb, F; no R; a deep clone (None, empty, falsy last item); a
    // code string holding H; another kind.
    for q in [
        "QG3", "QG4", "QG5", "QG6", "QG16", "QG7", "QG8", "QG9", "QG10", "QG19",
    ] {
        let g = run("join", "K1", Some(q), &[]);
        assert!(of_kind(&g, "declared_remote").is_empty(), "{q}");
        assert_eq!(of_kind(&g, "project_merged").len(), 1, "{q}");
    }
    // A changed remote's question answered with a third project moves the
    // one checkout; its project is a settled one, which nothing merges.
    let g = run("join", "K1", Some("QR11"), &[]);
    assert!(of_kind(&g, "declared_remote").is_empty());
    assert!(of_kind(&g, "project_merged").is_empty());
}

#[test]
fn codes_are_read_under_the_canonical_target() {
    // P9 is merged into P3: the codes are those under P3.
    assert!(of_kind(&run("join", "K1", Some("QG17"), &[]), "declared_remote").is_empty());
    assert_eq!(
        of_kind(&run("join", "K1", Some("QG18"), &[]), "declared_remote").len(),
        2
    );
}

#[test]
fn an_unhashable_or_scalar_code_raises_before_any_write() {
    for q in ["QG13", "QG14"] {
        let g = run("join", "K1", Some(q), &[]);
        assert_eq!(raised(&g).as_deref(), Some("TypeError"), "{q}");
        assert!(writes(&g).is_empty(), "{q}");
    }
}

#[test]
fn remotes_are_added_sorted_once_and_by_code_point_for_a_str() {
    let keys = |q: &str| -> Vec<String> {
        of_kind(&run("join", "K1", Some(q), &[]), "project_remote")
            .iter()
            .map(|r| text(r.get("remote_key").expect("a key")))
            .collect()
    };
    assert_eq!(keys("QR1"), ["a", "b"]);
    assert_eq!(keys("QR2"), ["a", "b"]);
    assert_eq!(keys("QR3"), ["x", "y"]);
    assert!(keys("QR5").is_empty());
    for q in ["QR4", "QR8", "QR9", "QR10"] {
        let g = run("join", "K1", Some(q), &[]);
        assert_eq!(raised(&g).as_deref(), Some("TypeError"), "{q}");
    }
}

#[test]
fn d1_a_remote_that_is_not_a_str_raises_before_any_write() {
    for q in ["QR6", "QR7", "QR12"] {
        let g = run("join", "K1", Some(q), &[]);
        assert_eq!(raised(&g).as_deref(), Some("TypeError"), "{q}");
        assert!(writes(&g).is_empty(), "{q}");
        let read_remotes = match &g.calls {
            PyValue::List(calls) => calls.iter().any(|c| match c {
                PyValue::List(v) => name(&v[0]) == "rows" && name(&v[1]) == "project_remotes",
                _ => false,
            }),
            _ => false,
        };
        assert!(!read_remotes, "{q}");
    }
}

#[test]
fn every_stated_difference_row_differs_from_the_reference() {
    let all = lines(answers::FILE);
    let h = &all[0];
    let world = answers::world(h);
    let mut n = 0;
    for raw in all.iter().skip(1) {
        let case = answers::expand(raw, h);
        let Some(reference) = case.get("reference") else {
            continue;
        };
        let g = answers::run_over(&case, world.clone());
        assert!(
            !(same(&g.o, field(reference, "o"))
                && same(&g.calls, field(reference, "calls"))
                && same(&g.rows, field(reference, "rows"))),
            "the port answers as the reference on a stated difference"
        );
        n += 1;
    }
    assert_eq!(n, 3);
}

#[test]
fn a_duplicate_first_record_is_retired_only_into_its_own_project() {
    let retired = |q: &str, decl: &[(&str, PyValue)]| -> bool {
        let g = run("join", "K1", Some(q), decl);
        of_kind(&g, "checkout").iter().any(|r| {
            r.get("id").map(text).as_deref() != Some("K1")
                && matches!(r.get("retired"), Some(PyValue::Int(t)) if t == "1")
        })
    };
    assert!(retired("QD3", &[]));
    assert!(retired("QD9", &[]));
    assert!(retired("QD10", &[("target", sv("P2"))]));
    assert!(!retired("QD4", &[]));
    assert!(!retired("QD10", &[]));
    assert!(!retired("QD3", &[("target", sv("P2"))]));
    assert_eq!(
        raised(&run("join", "K1", Some("QD2"), &[])).as_deref(),
        Some("KeyError")
    );
    // Joining its own project writes nothing but the answer.
    let own = run("join", "K1", Some("QD5"), &[]);
    let kinds: Vec<String> = writes(&own).into_iter().map(|(_, k, _)| k).collect();
    assert_eq!(kinds, ["proposal", "proposal_answered"]);
}

#[test]
fn part_questions_close_only_inside_the_chain() {
    let g = run("settle", "K8", None, &[]);
    let closed: Vec<(String, String, String)> = of_kind(&g, "proposal")
        .iter()
        .map(|r| {
            (
                text(r.get("id").expect("id")),
                text(r.get("answer").expect("answer")),
                text(r.get("answered_by").expect("by")),
            )
        })
        .collect();
    let want = |id: &str, a: &str| {
        (
            id.to_string(),
            a.to_string(),
            "rule:subproject_joined".into(),
        )
    };
    assert_eq!(
        closed,
        [
            want("QP4", "join:P2"),
            want("QP8", "join:P2"),
            want("QP9", "join:PB")
        ]
    );
    assert!(of_kind(&run("settle", "K10", None, &[]), "proposal").is_empty());
    assert_eq!(
        of_kind(&run("settle", "K11", None, &[]), "proposal").len(),
        1
    );
}

fn minted(g: &answers::Gave) -> PyValue {
    of_kind(g, "project").remove(0)
}

#[test]
fn a_subproject_parent_falls_back_to_the_checkouts_project() {
    let file = ("file_id", sv("FN"));
    for target in ["global", "P404", ""] {
        let g = run(
            "sub",
            "K1",
            None,
            &[("action", sv("init")), file.clone(), ("target", sv(target))],
        );
        assert_eq!(
            text(minted(&g).get("parent").expect("parent")),
            "P1",
            "{target}"
        );
    }
    let g = run(
        "sub",
        "K1",
        None,
        &[("action", sv("init")), file.clone(), ("target", sv("P11"))],
    );
    assert_eq!(text(minted(&g).get("parent").expect("parent")), "P2");
    let g = run(
        "sub",
        "K1",
        None,
        &[("action", sv("init")), file.clone(), ("target", sv("P4"))],
    );
    let p = minted(&g);
    assert_eq!(text(p.get("tenant").expect("tenant")), "P5");
    let g = run("sub", "K7", None, &[("action", sv("init")), file]);
    let p = minted(&g);
    assert!(matches!(p.get("folder"), Some(PyValue::Int(t)) if t == "1"));
    assert_eq!(text(p.get("name").expect("name")), "f");
}

#[test]
fn the_command_is_read_after_the_mint_and_none_is_spelled() {
    let g = run(
        "sub",
        "K1",
        None,
        &[("action", sv("join")), ("file_id", sv("FN"))],
    );
    assert_eq!(raised(&g).as_deref(), Some("KeyError"));
    assert_eq!(of_kind(&g, "project").len(), 1);
    let g = run(
        "sub",
        "K1",
        None,
        &[("action", sv("init_new")), ("file_id", sv("FN"))],
    );
    let bound = of_kind(&g, "project_file").remove(0);
    assert_eq!(
        text(bound.get("evidence").expect("evidence")),
        "declaration:user: bettermemory project init --new in None"
    );
    let g = run(
        "below",
        "K1",
        None,
        &[
            ("action", sv("init_rebind")),
            ("file_id", sv("FN")),
            ("replaced", sv("F1")),
        ],
    );
    let bound = of_kind(&g, "project_file").remove(0);
    assert_eq!(
        text(bound.get("evidence").expect("evidence")),
        "declaration:user: bettermemory project init --rebind in None"
    );
}

#[test]
fn a_rebind_lifts_the_parts_boundary_unless_the_file_keeps_it() {
    let rebind = |boundary: bool| {
        run(
            "below",
            "K1",
            None,
            &[
                ("action", sv("init_rebind")),
                ("file_id", sv("FN")),
                ("replaced", sv("FB")),
                ("directory", sv("/w/r/sub")),
                ("boundary", PyValue::Bool(boundary)),
            ],
        )
    };
    let lifted = rebind(false);
    assert!(of_kind(&lifted, "project")
        .iter()
        .any(|p| matches!(p.get("boundary"), Some(PyValue::Int(t)) if t == "0")));
    assert!(of_kind(&rebind(true), "project")
        .iter()
        .all(|p| !matches!(p.get("boundary"), Some(PyValue::Int(t)) if t == "0")));
}

#[test]
fn the_separate_answer_without_a_file_id_is_worded_as_the_reference() {
    let h = header();
    let mut m = answers::model_over(answers::world(&h)).0;
    let pr = m
        .proposal(&bettermemory_core::unicode::cps("QS1"))
        .expect("QS1");
    let k = m
        .checkout(&bettermemory_core::unicode::cps("K1"))
        .expect("K1");
    let decl = answers::declaration(None);
    let by = bettermemory_core::unicode::cps(answers::BY);
    match m.answer_new(&pr, &k, &decl, &by) {
        Err(bettermemory_core::membership::Error::Raised(r)) => {
            assert_eq!(r.class, "ValueError");
            assert_eq!(r.message, "project init --new names the file id it wrote");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_provisional_project_is_settled_and_the_checkout_as_given_gets_a_token() {
    let g = run("new", "K4", Some("QN1"), &[]);
    let p = of_kind(&g, "project").remove(0);
    assert_eq!(p.get("provisional"), Some(&PyValue::None));
    assert_eq!(text(p.get("id").expect("id")), "P6");
    assert!(same(
        &g.w,
        &PyValue::List(vec![PyValue::List(vec![sv("K4"), sv("P6"), sv("written")])])
    ));
    let settled = run("new", "K1", Some("QG1"), &[]);
    assert!(of_kind(&settled, "project").is_empty());
    assert!(same(&settled.w, &PyValue::List(Vec::new())));
}

#[test]
fn a_subproject_question_names_its_part_from_the_evidence() {
    let g = run("new", "K1", Some("QS4"), &[("file_id", sv("FN"))]);
    let p = minted(&g);
    assert_eq!(text(p.get("parent").expect("parent")), "P1");
    assert_eq!(text(p.get("name").expect("name")), "5");
    let bound = of_kind(&g, "project_file_bound").remove(0);
    assert_eq!(text(bound.get("dir").expect("dir")), "5");
    let g = run("new", "K1", Some("QS3"), &[("file_id", sv("FN"))]);
    let bound = of_kind(&g, "project_file_bound").remove(0);
    assert!(bound.get("dir").is_none());
    assert!(text(bound.get("evidence").expect("evidence")).ends_with(" in None"));
}

/// QS1 of K1 with the given evidence, answered `new` with file id FN
/// and the given name: the answer (or the raise's class) and the kinds
/// written, in order.
fn subproject_new(
    evidence: Vec<(&str, PyValue)>,
    named: Option<&str>,
) -> (Result<String, &'static str>, Vec<String>) {
    use bettermemory_core::unicode::cps;
    let h = header();
    let mut m = answers::model_over(answers::world(&h)).0;
    let mut pr = m.proposal(&cps("QS1")).expect("QS1");
    let k = m.checkout(&cps("K1")).expect("K1");
    pr.evidence = PyValue::Dict(evidence.into_iter().map(|(a, b)| (sv(a), b)).collect());
    let mut decl = answers::declaration(None);
    decl.file_id = Some(cps("FN"));
    decl.name = named.map(cps);
    let got = match m.answer_new(&pr, &k, &decl, &cps(answers::BY)) {
        Ok(id) => Ok(to_string(&id).expect("an id")),
        Err(bettermemory_core::membership::Error::Raised(r)) => Err(r.class),
        Err(other) => panic!("{other:?}"),
    };
    let kinds: Vec<String> = m
        .store()
        .0
        .inner
        .0
        .borrow()
        .log
        .iter()
        .filter_map(|c| match c {
            PyValue::List(v) if matches!(name(&v[0]).as_str(), "put" | "record") => {
                Some(name(&v[1]))
            }
            _ => None,
        })
        .collect();
    assert_eq!(m.rows().len(), kinds.len());
    (got, kinds)
}

fn nested_deep(depth: usize) -> PyValue {
    let mut v = sv("R");
    for _ in 0..depth {
        v = PyValue::List(vec![v]);
    }
    v
}

const ANSWERED: [&str; 6] = [
    "project",
    "project_minted",
    "project_file",
    "project_file_bound",
    "proposal",
    "proposal_answered",
];

#[test]
fn a_declared_name_leaves_the_evidence_name_unread() {
    // The reference (3.13.13) reads `evidence["name"]` only when the
    // declaration names none. With a 4,301-digit name it answers P012
    // with its six rows. With the name nested 100,000 deep it writes the
    // same first four rows, then the proposal row's `_jsonable` copy
    // (`membership_rows.py`) raises RecursionError at the interpreter's
    // recursion limit; the port, held to T3 there and not to CPython's
    // recursion limits, writes all six. No decoded row holds either.
    let huge = PyValue::Int(format!("7{}", "0".repeat(4300)));
    for bad in [huge, nested_deep(100_000)] {
        let (got, kinds) = subproject_new(
            vec![("parent", sv("P2")), ("name", bad), ("dir", sv("/w/r/sub"))],
            Some("given"),
        );
        assert_eq!(got.as_deref(), Ok("P012"));
        assert_eq!(kinds, ANSWERED);
    }
}

#[test]
fn an_evidence_dir_str_cannot_spell_raises_after_the_mint() {
    // With a name to hand, the reference spells `dir` only for the file's
    // evidence: the project is minted, then `str()` raises.
    let huge = PyValue::Int(format!("7{}", "0".repeat(4300)));
    for (bad, class) in [
        (huge, "ValueError"),
        (nested_deep(100_000), "RecursionError"),
    ] {
        let (got, kinds) = subproject_new(
            vec![("parent", sv("P2")), ("name", sv("part")), ("dir", bad)],
            None,
        );
        assert_eq!(got, Err(class));
        assert_eq!(kinds, ["project", "project_minted"]);
    }
}
