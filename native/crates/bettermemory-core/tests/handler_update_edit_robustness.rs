//! Hostile inputs to what an edit leaves: a megabyte body through the
//! five gates, 100,000 links, a link type nested deep and an integer past
//! `str`'s limit. No panic, and time linear in the input.

mod common;
mod timing;

use bettermemory_core::handler_update::Acknowledge;
use bettermemory_core::handler_update_edit::{gate_body_edit, new_links, parse_link};
use bettermemory_core::pyvalue::{PyError, PyValue};
use bettermemory_core::records::{Confidence, Memory};
use bettermemory_core::unicode::cps;
use common::handler_update::record;

const R: &str = "01M8A000000000000000000000";

fn mem(body: &str) -> Memory {
    record(R, body, &["global"], Confidence::High, Vec::new())
}

fn body(n: usize) -> String {
    let mut s = String::with_capacity(n + 64);
    while s.len() < n {
        s.push_str("The parser reads the header line by line. ");
    }
    s.push_str("It ends well.");
    s
}

#[test]
fn a_megabyte_body_passes_every_gate_in_linear_time() {
    let all = Acknowledge {
        credential: true,
        transient: true,
        user_claim: true,
        truncation: true,
    };
    let run = |n: usize| {
        let content = cps(&body(n));
        let m = mem(&body(2 * n));
        move || {
            let edit = gate_body_edit::<()>(&m, Some(&content), &[], None, all).unwrap();
            assert_eq!(edit.refusal, None);
            edit.body.len()
        }
    };
    assert_eq!(run(1_000_000)(), body(1_000_000).len() + 1);
    let mut small = run(20_000);
    let mut large = run(200_000);
    timing::grows_within(
        "handler_update_edit gates",
        timing::TENFOLD,
        &mut || timing::once(&mut small),
        &mut || timing::once(&mut large),
    );
}

#[test]
fn a_megabyte_body_cut_off_is_refused_with_sixty_code_points() {
    let content = cps(&format!("{} and then", body(1_000_000)));
    let m = mem(&body(2_000_000));
    let edit = gate_body_edit::<()>(&m, Some(&content), &[], None, Acknowledge::default()).unwrap();
    let Some(PyValue::Str(tail)) = edit.refusal.as_ref().and_then(|r| r.get("ends_with")) else {
        panic!("refused")
    };
    assert_eq!(tail.len(), 60);
}

fn sup(i: usize) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::str("type"), PyValue::str("supersedes")),
        (
            PyValue::str("target_id"),
            PyValue::str(&format!("01M8A{i:021}")),
        ),
        (PyValue::str("note"), PyValue::str("why it holds")),
    ])
}

#[test]
fn a_hundred_thousand_links_are_parsed_then_capped_in_linear_time() {
    let run = |n: usize| {
        let links: Vec<PyValue> = (1..=n).map(sup).collect();
        let m = mem("b");
        move || {
            let e = new_links(&cps(R), &m, Some(&links)).unwrap_err();
            e.text.len()
        }
    };
    assert!(run(100_000)() > 0);
    let mut small = run(10_000);
    let mut large = run(100_000);
    timing::grows_within(
        "handler_update_edit links",
        timing::TENFOLD,
        &mut || timing::once(&mut small),
        &mut || timing::once(&mut large),
    );
}

const INT_LIMIT: &str = "Exceeds the limit (4300 digits) for integer string conversion; use sys.set_int_max_str_digits() to increase the limit";
const RECURSION: &str = "maximum recursion depth exceeded while getting the repr of an object";

fn text(e: &bettermemory_core::handler_update::UpdateError) -> String {
    String::from_iter(e.text.iter().filter_map(|&c| char::from_u32(c)))
}

fn nest(levels: usize, wrap: fn(PyValue) -> PyValue) -> PyValue {
    let mut v = PyValue::Int("1".into());
    for _ in 0..levels {
        v = wrap(v);
    }
    v
}

fn in_list(v: PyValue) -> PyValue {
    PyValue::List(vec![v])
}

fn in_tuple(v: PyValue) -> PyValue {
    PyValue::Tuple(vec![v])
}

/// A key that is not text: `str(k)` past the `int` limit raises CPython's
/// ValueError, as `sorted(str(k) for k in entry ...)` does.
#[test]
fn a_key_past_the_int_limit_raises_cpython_s_text() {
    let entry = PyValue::Dict(vec![(
        PyValue::Int(format!("1{}", "0".repeat(5_000))),
        PyValue::Int("1".into()),
    )]);
    let e = parse_link(0, &entry).unwrap_err();
    assert_eq!(
        (e.class, text(&e).as_str()),
        (PyError::ValueError, INT_LIMIT)
    );
}

/// Where the recursion limit falls, measured against CPython 3.13.13 on
/// macOS (it follows the release, so no golden row holds it): an
/// f-string's `!r` of the type or the target spells 9,998 nested tuples or
/// lists around an int and raises at 9,999; `str(k)` of a key inside the
/// generator `sorted()` drains spells 9,996 nested tuples and raises at
/// 9,997.
#[test]
fn the_recursion_limit_falls_where_each_call_site_meets_it() {
    let link = |t: PyValue, target: PyValue| {
        PyValue::Dict(vec![
            (PyValue::str("type"), t),
            (PyValue::str("target_id"), target),
        ])
    };
    for wrap in [in_list as fn(PyValue) -> PyValue, in_tuple] {
        let e = parse_link(0, &link(PyValue::str("supersedes"), nest(9_998, wrap))).unwrap_err();
        assert_eq!(e.class, PyError::ValueError);
        assert!(text(&e).starts_with("links[0] invalid: key 'target_id': target_id must be"));
        let e = parse_link(0, &link(PyValue::str("supersedes"), nest(9_999, wrap))).unwrap_err();
        assert_eq!(
            (e.class, text(&e).as_str()),
            (PyError::RecursionError, RECURSION)
        );
    }
    let e = parse_link(0, &link(nest(9_998, in_tuple), PyValue::str(R))).unwrap_err();
    assert_eq!(e.class, PyError::ValueError);
    assert!(text(&e).starts_with("links[0] invalid: key 'type' is (((("));
    let e = parse_link(0, &link(nest(9_999, in_tuple), PyValue::str(R))).unwrap_err();
    assert_eq!(
        (e.class, text(&e).as_str()),
        (PyError::RecursionError, RECURSION)
    );
    let keyed =
        |levels: usize| PyValue::Dict(vec![(nest(levels, in_tuple), PyValue::Int("1".into()))]);
    let e = parse_link(0, &keyed(9_996)).unwrap_err();
    assert_eq!(e.class, PyError::ValueError);
    assert!(text(&e).starts_with("links[0] invalid: key '(((("));
    let e = parse_link(0, &keyed(9_997)).unwrap_err();
    assert_eq!(
        (e.class, text(&e).as_str()),
        (PyError::RecursionError, RECURSION)
    );
}

#[test]
fn a_link_type_nested_deep_or_past_the_int_limit_raises_without_a_panic() {
    let mut deep = PyValue::Int("1".into());
    for _ in 0..100_000 {
        deep = PyValue::Tuple(vec![deep]);
    }
    let entry = |t: PyValue| {
        PyValue::Dict(vec![
            (PyValue::str("type"), t),
            (PyValue::str("target_id"), PyValue::str(R)),
        ])
    };
    let e = parse_link(0, &entry(deep)).unwrap_err();
    assert_eq!(e.class, PyError::RecursionError);
    assert_eq!(text(&e), RECURSION);
    let e = parse_link(0, &entry(PyValue::Int("9".repeat(5_000)))).unwrap_err();
    assert_eq!(e.class, PyError::ValueError);
    assert_eq!(text(&e), INT_LIMIT);
    let target = |t: PyValue| {
        PyValue::Dict(vec![
            (PyValue::str("type"), PyValue::str("supersedes")),
            (PyValue::str("target_id"), t),
        ])
    };
    let big_in_list = PyValue::List(vec![
        PyValue::Int("1".into()),
        PyValue::Int(format!("1{}", "0".repeat(4_300))),
    ]);
    let e = parse_link(0, &target(big_in_list)).unwrap_err();
    assert_eq!(
        (e.class, text(&e).as_str()),
        (PyError::ValueError, INT_LIMIT)
    );
    let mut nested = PyValue::List(Vec::new());
    for _ in 0..100_000 {
        nested = PyValue::List(vec![nested]);
    }
    let e = parse_link(0, &entry(nested)).unwrap_err();
    assert_eq!(e.class, PyError::TypeError);
}
