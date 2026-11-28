//! `recorded_caller` against the faults a plausible port makes: a tie
//! that the later view wins, a prefix match without the separator, the
//! alternate separator read, an empty canonical id kept, the missing
//! project's KeyError not caught (or a KeyError of `canonical` caught), a
//! length that is not code points, the host's flavour where the call
//! names another (and another where `recorded_caller` reads the host's),
//! case folded, the projects read before a view matched, and the order
//! compared before the length. Each test names the wrong answer.
//!
//! The models run over the recording fake of `gen_membership_core`
//! (`common::membership_core`), their rows built over the base rows the
//! golden file's header carries.

mod common;

use std::collections::BTreeMap;

use bettermemory_core::admission::{recorded_caller, recorded_caller_on};
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::membership::Error;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::cps;
use common::membership_core::model;
use common::membership_rows::{dec, field, lines};

const P: Flavour = Flavour::Posix;
const NT: Flavour = Flavour::Windows;

fn base(table: &str) -> Vec<(PyValue, PyValue)> {
    let header = &lines("admission_recorded.jsonl")[0];
    match &dec(field(field(header, "bases"), table)) {
        PyValue::Dict(items) => items.clone(),
        other => panic!("a base row: {other:?}"),
    }
}

fn row(table: &str, sets: &[(&str, PyValue)], drop: &[&str]) -> PyValue {
    let mut r = base(table);
    r.retain(|(k, _)| !drop.iter().any(|d| *k == PyValue::str(d)));
    for (k, v) in sets {
        match r.iter_mut().find(|(c, _)| *c == PyValue::str(k)) {
            Some(slot) => slot.1 = v.clone(),
            None => r.push((PyValue::str(k), v.clone())),
        }
    }
    PyValue::Dict(r)
}

fn st(t: &str) -> PyValue {
    PyValue::str(t)
}

/// A model of projects `(id, merged_into)`, checkouts `(id, project)` and
/// views `(checkout, path, order)`.
struct Spec<'a> {
    projects: &'a [(&'a str, Option<&'a str>)],
    checkouts: &'a [(&'a str, &'a str)],
    views: &'a [(&'a str, &'a str, i64)],
}

fn tables(spec: &Spec<'_>) -> BTreeMap<String, Vec<PyValue>> {
    let mut t = BTreeMap::new();
    t.insert(
        "projects".to_string(),
        spec.projects
            .iter()
            .map(|(id, m)| {
                let merged = m.map_or(PyValue::None, st);
                row("projects", &[("id", st(id)), ("merged_into", merged)], &[])
            })
            .collect(),
    );
    t.insert(
        "checkouts".to_string(),
        spec.checkouts
            .iter()
            .map(|(id, p)| row("checkouts", &[("id", st(id)), ("project", st(p))], &[]))
            .collect(),
    );
    t.insert(
        "checkout_views".to_string(),
        spec.views
            .iter()
            .map(|(k, path, order)| {
                row(
                    "checkout_views",
                    &[
                        ("checkout", st(k)),
                        ("path", st(path)),
                        ("seen_order", PyValue::int(i128::from(*order))),
                    ],
                    &[],
                )
            })
            .collect(),
    );
    t
}

fn init() -> PyValue {
    let header = &lines("admission_recorded.jsonl")[0];
    field(header, "init").clone()
}

fn ask_with(
    t: BTreeMap<String, Vec<PyValue>>,
    fail: Option<(String, usize)>,
    path: &str,
    flavour: Flavour,
) -> Result<Option<Resolution>, Error<PyStr>> {
    let mut m = model(&init(), t, fail, false);
    recorded_caller_on(&mut m, &cps(path), flavour)
}

fn ask(spec: &Spec<'_>, path: &str, flavour: Flavour) -> Option<Resolution> {
    ask_with(tables(spec), None, path, flavour).expect("no error")
}

fn checkout(r: &Option<Resolution>) -> Option<String> {
    r.as_ref().map(|r| {
        String::from_utf8(
            r.checkout
                .clone()
                .unwrap()
                .iter()
                .map(|&c| c as u8)
                .collect(),
        )
        .unwrap()
    })
}

#[test]
fn a_tie_keeps_the_first_view() {
    // Wrong (`>=`): K2.
    let spec = Spec {
        projects: &[("P1", None), ("P2", None)],
        checkouts: &[("K1", "P1"), ("K2", "P2")],
        views: &[("K1", "/t/r", 1), ("K2", "/t/r/", 1)],
    };
    for f in [P, NT] {
        let got = ask(&spec, "/t/r/x", f);
        assert_eq!(checkout(&got).as_deref(), Some("K1"));
        assert_eq!(got.unwrap().project, Some(cps("P1")));
    }
}

#[test]
fn a_higher_order_wins_a_tie_in_length() {
    // Wrong (the first match kept): K1.
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1"), ("K2", "P1")],
        views: &[("K1", "/t/r", 1), ("K2", "/t//r", 2)],
    };
    assert_eq!(checkout(&ask(&spec, "/t/r/x", P)).as_deref(), Some("K2"));
}

#[test]
fn a_longer_root_beats_a_higher_order() {
    // Wrong (the order compared first): K1.
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1"), ("K2", "P1")],
        views: &[("K1", "/a", 9), ("K2", "/a/b", 1)],
    };
    for f in [P, NT] {
        assert_eq!(checkout(&ask(&spec, "/a/b/c", f)).as_deref(), Some("K2"));
    }
}

#[test]
fn a_shared_prefix_is_not_a_parent() {
    // Wrong (a bare `startswith`): K1.
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1")],
        views: &[("K1", "/a/b", 1)],
    };
    for f in [P, NT] {
        assert_eq!(ask(&spec, "/a/bc", f), None);
        assert_eq!(checkout(&ask(&spec, "/a/b/c", f)).as_deref(), Some("K1"));
    }
}

#[test]
fn the_alternate_separator_is_not_read() {
    // Under posixpath a backslash is a character. Wrong (either slash read
    // as the separator): K1 for "/a/b\c", K2 for "/x/y/z".
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1"), ("K2", "P1")],
        views: &[("K1", "/a/b", 1), ("K2", "/x/y\\", 1)],
    };
    assert_eq!(ask(&spec, "/a/b\\c", P), None);
    assert_eq!(ask(&spec, "/x/y/z", P), None);
    assert_eq!(checkout(&ask(&spec, "/x/y\\/z", P)).as_deref(), Some("K2"));
    // Under ntpath normpath has made both separators one.
    assert_eq!(checkout(&ask(&spec, "/a/b\\c", NT)).as_deref(), Some("K1"));
}

#[test]
fn an_empty_canonical_falls_back_to_the_recorded_project() {
    // Wrong (the empty id kept): project "".
    let spec = Spec {
        projects: &[("P1", Some(""))],
        checkouts: &[("K1", "P1")],
        views: &[("K1", "/m", 1)],
    };
    let got = ask(&spec, "/m", P).unwrap();
    assert_eq!(got.project, Some(cps("P1")));
    assert!(
        got.chain.is_empty(),
        "the chain of an id merged into nothing"
    );
}

#[test]
fn a_merge_is_followed() {
    // Wrong (the recorded id kept): P2.
    let spec = Spec {
        projects: &[("P1", None), ("P2", Some("P1"))],
        checkouts: &[("K1", "P2")],
        views: &[("K1", "/m", 1)],
    };
    let got = ask(&spec, "/m", P).unwrap();
    assert_eq!(got.project, Some(cps("P1")));
    assert_eq!(got.chain, vec![cps("P1")]);
}

#[test]
fn a_missing_project_has_no_tenant() {
    // Wrong (the KeyError not caught): an error.
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "PZ")],
        views: &[("K1", "/m", 1)],
    };
    let got = ask(&spec, "/m", P).unwrap();
    assert_eq!(got.project, Some(cps("PZ")));
    assert_eq!(got.tenant, None);
    assert!(got.chain.is_empty());
}

#[test]
fn every_other_error_passes() {
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1")],
        views: &[("K1", "/f", 1)],
    };
    // The projects read fails after a match, in `canonical`. Wrong (the
    // error made None): Ok. A catch of every error at `project()` cannot
    // be seen: `canonical` has read the projects, which the model keeps.
    let got = ask_with(tables(&spec), Some(("rows".into(), 3)), "/f/x", P);
    assert_eq!(got, Err(Error::Store(cps("injected"))));
    // A project row without its tenant raises KeyError in `canonical`,
    // outside the reference's `try`. Wrong (every KeyError caught): Ok.
    let mut t = tables(&spec);
    t.insert(
        "projects".into(),
        vec![row("projects", &[("id", st("P1"))], &["tenant"])],
    );
    match ask_with(t, None, "/f", P) {
        Err(Error::Raised(r)) => {
            assert_eq!((r.class, r.message.as_str()), ("KeyError", "'tenant'"))
        }
        other => panic!("a KeyError, not {other:?}"),
    }
}

#[test]
fn the_projects_are_not_read_without_a_match() {
    // Wrong (the projects read first): the injected error.
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1")],
        views: &[("K1", "/f", 1)],
    };
    let got = ask_with(tables(&spec), Some(("rows".into(), 3)), "/g", P);
    assert_eq!(got, Ok(None));
}

#[test]
fn length_is_counted_in_code_points() {
    // `//` and a root of one astral character (two code points, three
    // UTF-16 units, five UTF-8 bytes) tie in length; the order decides.
    // Wrong (bytes or UTF-16 units): K2 and K3.
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1"), ("K2", "P1"), ("K3", "P1")],
        views: &[
            ("K1", "//", 5),
            ("K2", "/\u{1d11e}", 1),
            ("K3", "/\u{e9}", 1),
        ],
    };
    assert_eq!(
        checkout(&ask(&spec, "/\u{1d11e}/x", P)).as_deref(),
        Some("K1")
    );
    assert_eq!(checkout(&ask(&spec, "/\u{e9}/x", P)).as_deref(), Some("K1"));
}

#[test]
fn the_flavour_named_is_the_one_read() {
    // Wrong (the host's flavour): one of the two answers.
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1")],
        views: &[("K1", "C:\\w", 1)],
    };
    assert_eq!(ask(&spec, "C:\\w\\x", P), None);
    assert_eq!(checkout(&ask(&spec, "C:\\w\\x", NT)).as_deref(), Some("K1"));
    assert_eq!(checkout(&ask(&spec, "C:/w/x", NT)).as_deref(), Some("K1"));
}

#[test]
fn recorded_caller_reads_the_hosts_flavour() {
    // `recorded_caller` is `recorded_caller_on` with `Flavour::host()`,
    // Posix off Windows. A backslash after the root is a character of a
    // name under `posixpath` and a separator under `ntpath`. Wrong (the
    // other flavour): K1 off Windows, None on Windows.
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1")],
        views: &[("K1", "/a/b", 1)],
    };
    let host = |path: &str| {
        let mut m = model(&init(), tables(&spec), None, false);
        recorded_caller(&mut m, &cps(path)).expect("no error")
    };
    for path in ["/a/b\\c", "/a/b/c", "/a/bc", "/a/b"] {
        assert_eq!(host(path), ask(&spec, path, Flavour::host()), "{path}");
    }
    #[cfg(not(windows))]
    {
        assert_eq!(Flavour::host(), P);
        assert_eq!(host("/a/b\\c"), None);
    }
    #[cfg(windows)]
    {
        assert_eq!(Flavour::host(), NT);
        assert_eq!(checkout(&host("/a/b\\c")).as_deref(), Some("K1"));
    }
    assert_eq!(checkout(&host("/a/b/c")).as_deref(), Some("K1"));
}

#[test]
fn no_case_is_folded() {
    // Wrong (`normcase` read): K1.
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1")],
        views: &[("K1", "C:\\W", 1)],
    };
    assert_eq!(ask(&spec, "c:\\w\\x", NT), None);
    assert_eq!(ask(&spec, "C:\\w\\x", NT), None);
}

#[test]
fn every_other_field_is_its_default() {
    let spec = Spec {
        projects: &[("P1", None)],
        checkouts: &[("K1", "P1")],
        views: &[("K1", "/", 1)],
    };
    let got = ask(&spec, "/anything/at/all", P).unwrap();
    assert_eq!(got.outcome, cps("silent"));
    assert_eq!(got.rule, cps("recorded_view"));
    assert_eq!(got.checkout, Some(cps("K1")));
    assert_eq!(got.proposal, None);
    assert!(got.candidates.is_empty() && got.witnesses.is_empty());
    assert!(got.lines.is_empty() && got.rows.is_empty());
    assert!(!got.remint_token);
}
