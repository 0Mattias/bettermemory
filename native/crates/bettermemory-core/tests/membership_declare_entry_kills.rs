//! Cases a plausible wrong `declare` fails: the view read once, before
//! anything else and only for a directory; a view that fails reads
//! nothing; every part question's folder spelled, as the reference's
//! list is built in full; `_DIR_PATHS` reaching both `_declared_below`
//! and `_question_of`; a `said` that is empty still written; a proposal
//! of another checkout counted as answered; a part question offering
//! the target answered first; and the ValueError texts.

#[path = "common/membership_declare_answers.rs"]
mod answers;
mod common;
#[path = "common/membership_declare_entry.rs"]
mod entry;
#[path = "common/membership_declare_moves.rs"]
mod moves;

use std::collections::BTreeMap;

use bettermemory_core::fsdata::Flavour;
use bettermemory_core::membership::Error;
use bettermemory_core::membership_lines::Raised;
use bettermemory_core::membership_records::outcomes::{Declaration, Declared};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::unicode::cps;
use common::membership_rows::{lines, name};

fn c(text: &str) -> PyStr {
    cps(text)
}

fn world() -> BTreeMap<String, Vec<PyValue>> {
    let header = lines(entry::FILE).remove(0);
    answers::world(&header)
}

fn tables(qs: &[&str]) -> BTreeMap<String, Vec<PyValue>> {
    let qs: Vec<String> = qs.iter().map(|q| (*q).to_string()).collect();
    entry::tables_for(&world(), &qs)
}

fn decl(action: &str, checkout: Option<&str>) -> Declaration {
    let mut d = Declaration::new(c(action), c("user"));
    d.checkout = checkout.map(c);
    d
}

/// A proposal row of the pool, its id and evidence replaced.
fn proposal_like(
    tables: &BTreeMap<String, Vec<PyValue>>,
    of: &str,
    id: &str,
    evidence: PyValue,
) -> PyValue {
    let row = tables["proposals"]
        .iter()
        .find(|r| r.get("id").map(name).as_deref() == Some(of))
        .expect("the pool's row");
    let PyValue::Dict(items) = row else {
        panic!("a row")
    };
    PyValue::Dict(
        items
            .iter()
            .map(|(k, v)| match name(k).as_str() {
                "id" => (k.clone(), PyValue::str(id)),
                "evidence_json" => (k.clone(), evidence.clone()),
                _ => (k.clone(), v.clone()),
            })
            .collect(),
    )
}

fn identity(path: &[u32]) -> Result<PyStr, Error<PyStr>> {
    Ok(path.to_vec())
}

fn calls(m: &entry::Model) -> Vec<PyValue> {
    m.store().0.inner.0.borrow().log.clone()
}

fn writes(m: &entry::Model) -> Vec<String> {
    calls(m)
        .iter()
        .filter_map(|call| match &call {
            PyValue::List(v) if ["put", "record", "delete"].contains(&name(&v[0]).as_str()) => {
                Some(format!("{}:{}", name(&v[0]), name(&v[1])))
            }
            _ => None,
        })
        .collect()
}

fn raised(got: Result<Declared, Error<PyStr>>) -> Raised {
    match got {
        Err(Error::Raised(r)) => r,
        other => panic!("not a raise: {other:?}"),
    }
}

#[test]
fn a_view_that_fails_passes_out_with_nothing_read() {
    let (mut m, _) = entry::model_over(tables(&["QA1"]), false);
    let mut d = decl("init", Some("K1"));
    d.file_id = Some(c("FN"));
    d.directory = Some(c("/w/r"));
    let mut asked = 0;
    let mut view = |_: &[u32]| -> Result<PyStr, Error<PyStr>> {
        asked += 1;
        Err(Error::Raised(Raised {
            class: "NotPorted",
            message: "realpath".into(),
        }))
    };
    let r = raised(m.declare(&d, &mut view));
    assert_eq!(r.class, "NotPorted");
    assert_eq!(asked, 1);
    assert!(calls(&m).is_empty(), "read: {:?}", calls(&m));
}

#[test]
fn the_view_is_read_once_and_its_spelling_is_the_one_compared() {
    // The folder as given stands outside the checkout (`cannot tell
    // where`); its view is the checkout's root, so the file is bound at
    // the root and no part is minted.
    let (mut m, _) = entry::model_over(tables(&[]), false);
    let mut d = decl("init", Some("K1"));
    d.file_id = Some(c("FN"));
    d.directory = Some(c("/elsewhere"));
    let mut asked = Vec::new();
    let mut view = |p: &[u32]| -> Result<PyStr, Error<PyStr>> {
        asked.push(p.to_vec());
        Ok(c("/w/r"))
    };
    let got = m.declare(&d, &mut view).expect("declared");
    assert_eq!(got.project, Some(c("P1")));
    assert_eq!(asked, vec![c("/elsewhere")]);
    assert_eq!(
        writes(&m),
        vec![
            "put:project_file".to_string(),
            "record:project_file_bound".to_string()
        ]
    );
}

#[test]
fn every_part_question_folder_is_spelled_though_an_earlier_one_matched() {
    // The reference builds the list in full: a later part question whose
    // folder `str()` refuses (an int past 4,300 digits) raises ValueError
    // after an earlier one matched, and nothing is written.
    let mut t = tables(&["QS1"]);
    let digits = PyValue::Int(format!("1{}", "0".repeat(5000)));
    let bad = proposal_like(
        &world(),
        "QS1",
        "QBAD",
        PyValue::Dict(vec![(PyValue::str("dir"), digits)]),
    );
    t.get_mut("proposals").expect("proposals").push(bad);
    let (mut m, _) = entry::model_over(t, false);
    let mut d = decl("init_new", Some("K1"));
    d.file_id = Some(c("FN"));
    d.directory = Some(c("/w/r/sub"));
    let r = raised(m.declare(&d, &mut identity));
    assert_eq!(
        (r.class, r.message.as_str()),
        (
            "ValueError",
            "Exceeds the limit (4300 digits) for integer string conversion; use \
             sys.set_int_max_str_digits() to increase the limit"
        )
    );
    assert!(writes(&m).is_empty(), "wrote {:?}", writes(&m));
}

#[test]
fn the_dir_paths_flavour_reaches_the_declared_row() {
    // No question open, so `_declared` runs: under Windows'
    // `_DIR_PATHS` `/W/R/new` is below K1's root `/w/r`, a part is
    // minted and no `resolution_new` is written; under POSIX the folder
    // is outside the checkout and the declaration raises.
    let mut d = decl("init_new", Some("K1"));
    d.file_id = Some(c("FN"));
    d.directory = Some(c("/W/R/new"));
    let (mut win, _) = entry::model_over(tables(&[]), false);
    win.declare_in(Flavour::Windows, &d, &mut identity)
        .expect("declared");
    let wrote = writes(&win);
    assert!(
        wrote.contains(&"put:project".to_string()),
        "wrote {wrote:?}"
    );
    assert!(
        !wrote.contains(&"record:resolution_new".to_string()),
        "wrote {wrote:?}"
    );
    let (mut posix, _) = entry::model_over(tables(&[]), false);
    let r = raised(posix.declare_in(Flavour::Posix, &d, &mut identity));
    assert_eq!(r.class, "ValueError");
    assert!(r.message.contains("cannot tell where"), "{}", r.message);
}

#[test]
fn a_lone_surrogate_in_a_value_error_text_is_shown_as_u_fffd() {
    // A stated difference: `Raised.message` is a `String`, so where the
    // reference's text holds a lone surrogate the port's holds U+FFFD.
    let mut action = c("join");
    action.push(0xDC80);
    let d = Declaration::new(action, c("user"));
    let (mut m, _) = entry::model_over(tables(&[]), false);
    let r = raised(m.declare(&d, &mut identity));
    assert_eq!(r.message, "join\u{fffd} is made in a checkout");
}

#[test]
fn the_dir_paths_flavour_reaches_the_root_and_the_part_questions() {
    // Under Windows' `_DIR_PATHS` the folders fold case: the declaration
    // is below the root and answers the part question spelled upper case.
    let mut t = tables(&[]);
    let upper = proposal_like(
        &world(),
        "QS1",
        "QUP",
        PyValue::Dict(vec![(PyValue::str("dir"), PyValue::str("/W/R/SUB"))]),
    );
    t.get_mut("proposals").expect("proposals").push(upper);
    let mut d = decl("init_new", Some("K1"));
    d.file_id = Some(c("FN"));
    d.directory = Some(c("/w/r/sub"));
    let (mut win, _) = entry::model_over(t.clone(), false);
    let got = win
        .declare_in(Flavour::Windows, &d, &mut identity)
        .expect("declared");
    assert!(writes(&win).contains(&"put:proposal".to_string()));
    assert_eq!(got.project, Some(c("P010")));
    let (mut posix, _) = entry::model_over(t, false);
    posix
        .declare_in(Flavour::Posix, &d, &mut identity)
        .expect("declared");
    assert!(
        !writes(&posix).contains(&"put:proposal".to_string()),
        "the posix spelling differs in case: no question answered"
    );
}

#[test]
fn an_empty_said_is_still_written() {
    let (mut m, _) = entry::model_over(tables(&[]), false);
    let mut d = decl("join", Some("K1"));
    d.target = Some(c("P1"));
    d.said = Some(c(""));
    m.declare(&d, &mut identity).expect("declared");
    let row = calls(&m)
        .into_iter()
        .find(|call| {
            matches!(call, PyValue::List(v) if v.len() > 2 && name(&v[1]) == "resolution_joined")
        })
        .expect("the row");
    let PyValue::List(v) = &row else {
        unreachable!()
    };
    assert_eq!(v[2].get("said"), Some(&PyValue::str("")));
    assert_eq!(v[2].get("proposal"), Some(&PyValue::None));
}

#[test]
fn a_question_of_another_checkout_answered_writes_no_declared_row() {
    let (mut m, _) = entry::model_over(tables(&["QO", "QA1"]), false);
    let mut d = decl("join", Some("K1"));
    d.proposal = Some(c("QO"));
    d.target = Some(c("P2"));
    m.declare(&d, &mut identity).expect("declared");
    assert!(!writes(&m).contains(&"record:resolution_joined".to_string()));
}

#[test]
fn a_part_question_offering_the_target_is_answered_before_the_checkouts() {
    // ENG-295 as the reference has it: the part question comes first.
    let (mut m, _) = entry::model_over(tables(&["QS1", "QA1"]), false);
    let mut d = decl("join", Some("K1"));
    d.target = Some(c("P3"));
    m.declare(&d, &mut identity).expect("declared");
    let answered: Vec<PyValue> = calls(&m)
        .into_iter()
        .filter_map(|call| match &call {
            PyValue::List(v) if name(&v[0]) == "put" && name(&v[1]) == "proposal" => {
                v[2].get("id").cloned()
            }
            _ => None,
        })
        .collect();
    assert_eq!(answered, vec![PyValue::str("QS1")]);
    assert!(!writes(&m).contains(&"put:project".to_string()));
}

#[test]
fn the_value_error_texts_are_the_references() {
    let cases: Vec<(Declaration, &str)> = vec![
        (
            decl("move", None),
            "memory move names a record and a project",
        ),
        (decl("unjoin", None), "unjoin names a project"),
        (decl("frob", None), "frob is made in a checkout"),
        (decl("absorb", Some("K1")), "absorb names a project"),
        (decl("join", Some("K1")), "project join names a project"),
        (decl("init", Some("K1")), "init names the file id it wrote"),
        (decl("frob", Some("K1")), "unknown declaration 'frob'"),
        (decl("a'b\"c", Some("K1")), "unknown declaration 'a\\'b\"c'"),
        (decl("it's", Some("K1")), "unknown declaration \"it's\""),
    ];
    for (d, want) in cases {
        let (mut m, _) = entry::model_over(tables(&[]), false);
        let r = raised(m.declare(&d, &mut identity));
        assert_eq!((r.class, r.message.as_str()), ("ValueError", want));
    }
    let (mut m, _) = entry::model_over(tables(&["QX"]), false);
    let mut d = decl("join", Some("K1"));
    d.proposal = Some(c("QX"));
    let r = raised(m.declare(&d, &mut identity));
    assert_eq!(r.message, "proposal QX is already answered");
}

#[test]
fn the_rows_and_the_remint_are_read_inside_the_call() {
    let (mut m, w) = entry::model_over(tables(&[]), true);
    let d = decl("new", Some("K1"));
    let got = m.declare(&d, &mut identity).expect("declared");
    assert_eq!(got.remint_checkout, Some(c("K1")));
    assert_eq!(got.rows, m.rows().to_vec());
    assert_eq!(got.rows.len(), 5);
    assert_eq!(w.borrow().len(), 1);
}
