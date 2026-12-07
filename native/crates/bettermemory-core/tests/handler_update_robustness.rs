//! Hostile inputs to memory_update's carried leaves: very many links,
//! scopes and allowed scopes, long and surrogate-holding content, integer
//! and float edges of the standing answer. No panic, and time linear in
//! the input.

mod common;
mod timing;

use bettermemory_core::handler_update::{
    check_update_request, dropped_supersedes, guarded_change, new_scopes, Change, UpdateRequest,
};
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::records::{Confidence, LinkType, MemoryLink};
use bettermemory_core::unicode::cps;
use common::handler_update::{record, Stub};

fn target(i: usize) -> PyStr {
    cps(&format!("01M8A{i:021}"))
}

fn sup(i: usize) -> MemoryLink {
    MemoryLink {
        link_type: LinkType::Supersedes,
        target_id: target(i),
        note: None,
    }
}

#[test]
fn many_supersedes_links_grow_linearly() {
    let run = |n: usize| {
        let m = record(
            "01M8A000000000000000000000",
            "b",
            &["global"],
            Confidence::High,
            (0..n).step_by(2).map(sup).collect(),
        );
        let links: Vec<MemoryLink> = (0..n).rev().map(sup).collect();
        let mut s = Stub {
            guarded: (0..n).step_by(3).map(target).collect(),
            has: (0..n).step_by(5).map(target).collect(),
            ..Stub::default()
        };
        move || {
            let c = Change {
                new_body: &m.fields.body,
                new_scopes: &m.fields.scopes,
                new_category: None,
                new_links: &links,
                standing_answer: Some(0.9),
            };
            let (out, rule_s) = guarded_change(&mut s, &m, &c).unwrap();
            let up = record(
                "01M8A000000000000000000000",
                "b",
                &["global"],
                Confidence::High,
                Vec::new(),
            );
            (out.len(), rule_s.len(), dropped_supersedes(&m, &up).len())
        }
    };
    let (out, _, dropped) = run(30)();
    // The added targets are the odd ones; the guarded among them are 3, 9, 15, 21 and 27.
    assert_eq!(out, 5);
    assert_eq!(dropped, 15);
    let mut small = run(2_000);
    let mut large = run(20_000);
    timing::grows_within(
        "handler_update supersedes",
        timing::TENFOLD,
        &mut || timing::once(&mut small),
        &mut || timing::once(&mut large),
    );
}

#[test]
fn many_scopes_against_a_long_allowed_list_grow_linearly() {
    let run = |n: usize| {
        let given: Vec<PyStr> = (0..n).map(|i| cps(&format!("s{i}"))).collect();
        let allowed: Vec<PyStr> = (0..n).map(|i| cps(&format!("a{i}"))).collect();
        let m = record(
            "01M8A000000000000000000000",
            "b",
            &["global"],
            Confidence::High,
            Vec::new(),
        );
        move || {
            new_scopes(&m, Some(&given), 0, &allowed)
                .unwrap_err()
                .text
                .len()
        }
    };
    assert!(run(3)() > 0);
    let mut small = run(2_000);
    let mut large = run(20_000);
    timing::grows_within(
        "handler_update scopes",
        timing::TENFOLD,
        &mut || timing::once(&mut small),
        &mut || timing::once(&mut large),
    );
}

fn req(content: Option<&[u32]>, standing: Option<&PyValue>) -> Result<bool, PyError> {
    let r = UpdateRequest {
        content,
        scopes: false,
        confidence: false,
        category: false,
        links: false,
        standing,
    };
    check_update_request(&r, 1_000_000, None)
        .map(|(m, _)| m)
        .map_err(|e| e.class)
}

#[test]
fn standing_edges_raise_the_reference_class() {
    let huge = PyValue::Int(format!("1{}", "0".repeat(400)));
    assert_eq!(req(None, Some(&huge)), Err(PyError::OverflowError));
    let big = PyValue::Int(format!("-{}", "9".repeat(5_000)));
    assert_eq!(req(None, Some(&big)), Err(PyError::OverflowError));
    for f in [f64::NAN, f64::INFINITY, -f64::MIN_POSITIVE, f64::MAX] {
        assert_eq!(
            req(None, Some(&PyValue::Float(f))),
            Err(PyError::ValueError)
        );
    }
    for f in [0.0, -0.0, f64::MIN_POSITIVE, 1.0] {
        assert_eq!(req(None, Some(&PyValue::Float(f))), Ok(true));
    }
}

#[test]
fn long_and_surrogate_content_is_measured_not_trusted() {
    let mut long = vec![0x20u32; 2_000_000];
    long.push(u32::from(b'x'));
    assert_eq!(req(Some(&long), None), Err(PyError::ValueError));
    let surrogates = vec![0xDC80u32; 100_000];
    assert_eq!(
        req(Some(&surrogates), None),
        Err(PyError::UnicodeEncodeError)
    );
    let blank = vec![0x3000u32; 1_000_000];
    assert_eq!(req(Some(&blank), None), Err(PyError::ValueError));
}
