//! Hostile input to the admission handle: 100,000 ids primed and decided
//! in linear time, each repeated, through clones and `on`; an id of a
//! million bytes, an empty id, a NUL; a scope list of 100,000 scopes; a
//! chain of 100,000 projects; a home of 100,000 chain entries and names
//! decided again and again; reads that fail every time. No panic, and
//! growth claims through `tests/timing`.

mod common;
mod timing;

use bettermemory_core::admission_handle::pool_admission;
use bettermemory_core::in_force::RecordView;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::store::caller::{Surface, Val};
use bettermemory_core::unicode::cps;
use common::admission_table::{alpha, caller, handle, row, rows};

fn many(
    n: usize,
) -> (
    Vec<String>,
    Vec<bettermemory_core::membership::queries::HomeRow>,
) {
    let ids: Vec<String> = (0..n).map(|i| format!("R{i}")).collect();
    let projects = ["P001", "P002", "P003", "P006", "global", "PX"];
    let rows = ids
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 7 != 0)
        .map(|(i, id)| {
            let p = projects[i % projects.len()];
            let named: &[&str] = if i % 2 == 0 && p == "global" {
                &["P001"]
            } else {
                &[]
            };
            row(id, p, named)
        })
        .collect();
    (ids, rows)
}

fn decide(n: usize) -> usize {
    let (ids, rows) = many(n);
    let (a, reads) = handle(Surface::SearchUnscoped, Some(alpha()), rows);
    let twice: Vec<String> = ids.iter().chain(ids.iter()).cloned().collect();
    a.try_prime(&twice).expect("the read");
    let b = a.on(Surface::SessionBrief);
    let admitted = a.admitted_ids(&twice).expect("admitted").len();
    let counted = b.clone().counted(&ids).expect("counted").ids.len();
    assert_eq!(reads.borrow().asked.len(), 1);
    assert_eq!(reads.borrow().asked[0].len(), n);
    admitted + counted
}

#[test]
fn a_hundred_thousand_ids_are_read_once_and_decided() {
    let got = decide(100_000);
    assert!(got > 0);
}

#[test]
fn priming_and_deciding_is_linear() {
    timing::grows_within(
        "prime and decide: 10,000 and 100,000 ids",
        timing::TENFOLD,
        &mut || timing::once(|| decide(10_000)),
        &mut || timing::once(|| decide(100_000)),
    );
}

#[test]
fn priming_in_many_small_reads_is_linear() {
    let run = |n: usize| {
        let (ids, rows) = many(n);
        let (a, reads) = handle(Surface::Links, Some(alpha()), rows);
        for chunk in ids.chunks(10) {
            a.try_prime(chunk).expect("the read");
            a.try_prime(&ids[..1]).expect("nothing to read");
        }
        assert_eq!(reads.borrow().asked.len(), n / 10);
    };
    timing::grows_within(
        "prime by tens: 5,000 and 50,000 ids",
        timing::TENFOLD,
        &mut || timing::once(|| run(5_000)),
        &mut || timing::once(|| run(50_000)),
    );
}

#[test]
fn odd_ids_are_ids() {
    let huge = "x".repeat(1_000_000);
    let odd = vec![
        String::new(),
        "\0".to_owned(),
        huge.clone(),
        "R\u{10FFFF}".to_owned(),
    ];
    let mut table = rows();
    table.push(row(&huge, "P001", &[]));
    table.push(row("", "global", &[]));
    let (mut a, reads) = handle(Surface::SearchUnscoped, Some(alpha()), table);
    RecordView::prime(&mut a, &odd);
    assert!(RecordView::admits_id(&mut a, &huge));
    assert!(RecordView::admits_id(&mut a, ""));
    assert!(!RecordView::admits_id(&mut a, "\0"));
    assert!(!RecordView::admits_id(&mut a, "R\u{10FFFF}"));
    assert_eq!(a.error(), None);
    assert_eq!(reads.borrow().asked.len(), 1);
}

#[test]
fn a_hundred_thousand_scopes_and_a_long_chain() {
    let (a, _) = handle(Surface::SessionBrief, Some(alpha()), rows());
    let scopes: Vec<PyStr> = (0..100_000)
        .map(|i| cps(&format!("projects:n{i}")))
        .chain([cps("projects:alpha")])
        .collect();
    assert!(a.admits_row(&scopes, Some(&cps("global"))).unwrap());
    assert!(a.admits_row(&scopes, Some(&cps("global"))).unwrap());
    let lists: Vec<Vec<String>> = (0..2_000).map(|i| vec![format!("projects:n{i}")]).collect();
    let table = pool_admission(&a, &[], &lists).unwrap();
    assert_eq!(table.global_rows.len(), 2_000);
    let chain: Vec<String> = (0..100_000).map(|i| format!("C{i}")).collect();
    let refs: Vec<&str> = chain.iter().map(String::as_str).collect();
    let deep = caller(Some("C0"), &refs, "silent");
    let mut far = row("RX", "C99999", &[]);
    far.home.chain = chain.iter().rev().map(|c| cps(c)).collect();
    far.home.project = Val::Text(cps("C99999"));
    let (d, _) = handle(Surface::SearchUnscoped, Some(deep), vec![far]);
    assert!(d.same_project("RX").unwrap());
}

#[test]
fn reads_that_always_fail_end_the_request_after_one_read() {
    let (ids, rows) = many(1_000);
    let (mut a, reads) = handle(Surface::SearchUnscoped, Some(alpha()), rows);
    reads.borrow_mut().fail_at = (1..=2_000).collect();
    RecordView::prime(&mut a, &ids);
    let mut links = a.on(Surface::Links);
    for id in &ids {
        assert!(!RecordView::admits_id(&mut a, id));
        assert!(!RecordView::admits_id(&mut links, id));
    }
    assert!(a.error().is_some());
    assert_eq!(a.checked(|_| ()), Err(a.error().unwrap()));
    assert_eq!(reads.borrow().asked.len(), 1);
}

/// A home of `n` chain entries and `n` names, decided `calls` times.
fn decide_large_home(n: usize, calls: usize) -> usize {
    let (a, _) = handle(Surface::SearchUnscoped, Some(alpha()), rows());
    let mut big = row("RX", "global", &[]).home;
    big.chain = (0..n).map(|i| cps(&format!("C{i}"))).collect();
    big.named = (0..n).map(|i| Val::Text(cps(&format!("N{i}")))).collect();
    (0..calls).filter(|_| a.admits(Some(&big))).count()
}

#[test]
fn deciding_a_large_home_again_is_linear() {
    assert_eq!(decide_large_home(100_000, 100), 100);
    timing::grows_within(
        "a home of 10,000 and 100,000 names, decided 100 times",
        timing::TENFOLD,
        &mut || timing::once(|| decide_large_home(10_000, 100)),
        &mut || timing::once(|| decide_large_home(100_000, 100)),
    );
}
