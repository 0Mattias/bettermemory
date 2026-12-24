//! Hostile inputs to `doctor_store`: 100,000 orphans, a refusal's reason
//! of 2 MB, head seqs of 10,000 digits and at the integer bounds, a
//! schema version far below any release, key details of 100,000 pairs.
//! No panic in debug or release, and the store check grows linearly in
//! the orphans and in the reason's length.

mod timing;

use std::hint::black_box;
use std::path::PathBuf;

use bettermemory_core::doctor_model::{Context, Status};
use bettermemory_core::doctor_store::{
    check_store, head_finding, open_remedy, KeyView, OpenFailure, Opened,
};
use bettermemory_core::index_check::{CheckError, Found, IndexReport};
use bettermemory_core::log::Head;
use bettermemory_core::pyvalue::{PyStr, PyValue};

fn cps(s: &str) -> PyStr {
    s.chars().map(u32::from).collect()
}

fn opened(orphans: usize) -> Opened {
    Opened {
        store_id: cps("0123456789abcdef0123456789abcdef"),
        schema_version: PyValue::int(1),
        memories: i64::MAX,
        tombstones: i64::MIN,
        episodes: 0,
        log_rows: i64::MAX,
        size_bytes: u64::MAX,
        status_head_seq: None,
        orphans: (0..orphans)
            .map(|i| PathBuf::from(format!("/s/memory.sqlite.lost-{i}")))
            .collect(),
        key: KeyView {
            present: true,
            summary: cps("k"),
            remedy: None,
            details: Vec::new(),
        },
        keys_dir: PathBuf::from("/s/keys"),
        head_path: PathBuf::from("/s/keys/x.head"),
        head: None,
        tail: None,
        index: IndexReport {
            pages: Vec::new(),
            fts: None,
            tokenizer: None,
            memories: 0,
            seconds: f64::MAX,
        },
    }
}

fn store_with(o: Opened) -> Vec<bettermemory_core::doctor_model::Check> {
    let mut ctx = Context {
        directory: Some(PathBuf::from("/s")),
        ..Context::default()
    };
    check_store(
        &mut ctx,
        |_| Found::File,
        |_| false,
        |_| None,
        |_| false,
        |_| Ok(()),
        |()| -> Result<Opened, CheckError> { Ok(o) },
    )
    .expect("checks")
}

fn refused_with(why: String) -> Vec<bettermemory_core::doctor_model::Check> {
    let mut ctx = Context {
        directory: Some(PathBuf::from("/s")),
        ..Context::default()
    };
    check_store(
        &mut ctx,
        |_| Found::File,
        |_| false,
        |_| None,
        |_| false,
        |_| -> Result<(), OpenFailure> {
            Err(OpenFailure::Refused {
                why,
                timed_out: false,
                schema_unreadable: false,
            })
        },
        |()| -> Result<Opened, CheckError> { panic!("refused") },
    )
    .expect("checks")
}

#[test]
fn many_orphans_name_the_last_and_grow_linearly() {
    let checks = store_with(opened(100_000));
    assert_eq!(checks[0].status, Status::Warn);
    let summary: String = checks[0]
        .summary
        .iter()
        .map(|&c| char::from_u32(c).unwrap())
        .collect();
    assert!(summary.ends_with("memory.sqlite.lost-99999"));
    timing::grows_within(
        "orphans",
        30,
        &mut || {
            let o = opened(5_000);
            timing::once(|| black_box(store_with(o)))
        },
        &mut || {
            let o = opened(50_000);
            timing::once(|| black_box(store_with(o)))
        },
    );
}

#[test]
fn a_long_reason_grows_linearly() {
    let checks = refused_with("x".repeat(2 << 20));
    assert!(checks[0].summary.len() > 2 << 20);
    timing::grows_within(
        "reason",
        30,
        &mut || {
            let why = "schema cannot be read (".repeat(10_000);
            timing::once(|| black_box(refused_with(why)))
        },
        &mut || {
            let why = "schema cannot be read (".repeat(100_000);
            timing::once(|| black_box(refused_with(why)))
        },
    );
    // The cause read out of an unreadable schema's reason, however long.
    let failure = OpenFailure::Refused {
        why: format!("schema cannot be read ({})", "(".repeat(1 << 20)),
        timed_out: false,
        schema_unreadable: true,
    };
    assert!(!open_remedy(&cps("/s"), &failure).is_empty());
}

#[test]
fn head_seqs_at_and_past_every_bound() {
    let tails = [
        None,
        Some((i64::MIN, cps("m"))),
        Some((0, cps("m"))),
        Some((i64::MAX, cps("m"))),
    ];
    let seqs = [
        "9".repeat(10_000),
        format!("-{}", "9".repeat(10_000)),
        i64::MAX.to_string(),
        i64::MIN.to_string(),
        i128::MAX.to_string(),
        i128::MIN.to_string(),
        "0".to_owned(),
    ];
    for seq in &seqs {
        let head = Head {
            seq: PyValue::int_from_decimal(seq).expect("decimal"),
            mac: cps("m"),
        };
        for tail in &tails {
            black_box(head_finding(Some(&head), tail.as_ref(), &cps("/h")));
        }
    }
}

#[test]
fn odd_status_values_do_not_panic() {
    let mut o = opened(1);
    o.schema_version = PyValue::int_from_decimal(&format!("-{}", "9".repeat(5_000))).unwrap();
    o.status_head_seq = Some(PyValue::int_from_decimal(&"9".repeat(5_000)).unwrap());
    o.key.present = false;
    o.key.details = (0..100_000)
        .map(|i| (PyValue::str(&format!("k{i}")), PyValue::int(i)))
        .collect();
    let checks = store_with(o);
    assert_eq!(checks[0].status, Status::Warn);
    assert_eq!(checks[1].status, Status::Fail);
    assert_eq!(checks[1].details.len(), 100_002);
}
