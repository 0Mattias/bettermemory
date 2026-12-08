//! Hostile input for `location_early`: many checkouts and views, long and
//! odd paths, a long error text; no panic, and time that grows with the
//! input as the reference's does (a sort of the views, one pass over a
//! path).

mod common;
mod location_early_support;
mod timing;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use bettermemory_core::fsdata::{Flavour, MemFs};
use bettermemory_core::location_early::{earlier_tree, machineless, view_path_live};
use bettermemory_core::location_probe::Declined;
use bettermemory_core::location_resolve::{Machineless, Process};
use bettermemory_core::membership_records::records::Checkout;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use location_early_support::{capture, checkout, Fail, Log, Model, Pins};
use serde_json::json;

fn held(n: usize) -> Vec<Checkout> {
    (0..n)
        .map(|i| {
            let views: Vec<_> = (0..10)
                .map(|j| {
                    json!([
                        "m1",
                        format!("/v{i}-{j}"),
                        format!("2026-{:06}", (i * 7919 + j) % 100_000),
                        j
                    ])
                })
                .collect();
            checkout(i, &json!({"key": ["9", "100", null], "v": views}))
        })
        .collect()
}

fn earlier(ks: &[Checkout]) -> usize {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let pins = Pins {
        log,
        pin: None,
        put: true,
    };
    let cap = capture(&json!({"tr": true, "g": "/g", "key": ["5", "100", "77"], "root": "/w"}));
    let mut given = 0;
    let got: Result<bool, Fail> = earlier_tree(
        || Ok(ks.to_vec()),
        &cps("m1"),
        &cap,
        |views: &[PyStr], _: Option<&[u32]>, _: &[u32]| {
            given = views.len();
            Ok(views.last().cloned())
        },
        &pins,
    );
    assert_eq!(got, Ok(true));
    given
}

#[test]
fn many_views_sort_in_n_log_n() {
    let (small, large) = (held(200), held(2000));
    assert_eq!(earlier(&small), 2000);
    assert_eq!(earlier(&large), 20_000);
    let time = |ks: &[Checkout]| -> Duration {
        timing::once(|| {
            std::hint::black_box(earlier(ks));
        })
    };
    timing::grows_within(
        "earlier tree views",
        timing::TENFOLD,
        &mut || time(&small),
        &mut || time(&large),
    );
}

fn odd_path(n: usize) -> PyStr {
    let mut p = Vec::with_capacity(n * 4);
    for i in 0..n {
        p.push(u32::from(b'/'));
        p.push(match i % 4 {
            0 => 0xd800,
            1 => u32::from(b'.'),
            2 => 0x10ffff,
            _ => 0xdcff,
        });
        if i % 9 == 0 {
            p.extend(cps("/.."));
        }
    }
    p
}

#[test]
fn long_paths_that_do_not_encode_grow_linearly() {
    let fs = MemFs::new(Flavour::Posix);
    let (small, large) = (odd_path(10_000), odd_path(100_000));
    for p in [&small, &large] {
        let got = view_path_live(&fs, Flavour::Posix, Some(b"/c"), p).unwrap();
        assert!(got.len() <= p.len());
    }
    let time = |p: &PyStr| -> Duration {
        timing::once(|| {
            std::hint::black_box(view_path_live(&fs, Flavour::Posix, None, p).unwrap());
        })
    };
    timing::grows_within(
        "view path text",
        timing::TENFOLD,
        &mut || time(&small),
        &mut || time(&large),
    );
}

#[test]
fn a_long_error_text_and_odd_session() {
    let process = Process::default();
    let error: PyStr = (0..200_000u32)
        .map(|i| [0, 0xd800, 0x85, 0x10ffff][i as usize % 4])
        .collect();
    let session = vec![0xdfff, 0];
    let given = Machineless {
        cwd: Some(&[47, 0xd800][..]),
        session: Some(&session[..]),
        error: (),
        stand: None,
    };
    let got = machineless(
        given,
        &error,
        |p: &[u32]| -> Result<PyStr, Declined> { Ok(p.to_vec()) },
        |_: Option<&[u32]>| {
            Ok(Model {
                case: json!({}),
                log: Rc::new(RefCell::new(Vec::new())),
            })
        },
        &process,
        false,
    )
    .unwrap();
    assert_eq!(got.location.detail.len(), 52 + error.len());
    assert_eq!(got.location.session, Some(session));
}
