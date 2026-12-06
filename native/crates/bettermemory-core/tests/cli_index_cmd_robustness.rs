//! Hostile inputs to `index rebuild`'s reports: a store path of a million
//! code points (a lone surrogate among them), fingerprints far past 16
//! code points, counts and seqs at their integer bounds, and seconds at
//! every float edge write a report without a panic; the reports grow
//! linearly with the path.

mod common;
mod timing;

use bettermemory_core::cli::index_cmd::{report_json, report_text};
use bettermemory_core::store::respell::IndexRebuild;
use bettermemory_core::unicode::cps;

fn report(seconds: f64) -> IndexRebuild {
    IndexRebuild {
        reason: "repair".to_owned(),
        old_fingerprint: Some(vec![0xd800; 100_000]),
        new_fingerprint: "\u{10ffff}".repeat(100_000),
        memories: u64::MAX,
        respelled: u64::MAX,
        seq: i64::MIN,
        seconds,
    }
}

#[test]
fn float_and_integer_edges_write_a_report() {
    let path: Vec<u32> = [cps("/s/"), vec![0xdcff, 0, 0x0a]].concat();
    for seconds in [
        0.0,
        -0.0,
        f64::MIN_POSITIVE,
        5e-324,
        f64::MAX,
        f64::MIN,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.0000005,
        1e15 + 0.5,
    ] {
        let r = report(seconds);
        let t = report_text(&path, &r);
        assert!(t.ends_with(&cps(" s under the write lock\n")[..]));
        let j = report_json(&path, &r);
        assert_eq!(j.last(), Some(&u32::from('\n')));
        assert!(j.iter().all(|&c| c < 0x80), "json.dumps escapes past ASCII");
    }
}

#[test]
fn the_reports_grow_linearly_with_the_path() {
    let r = IndexRebuild {
        old_fingerprint: None,
        new_fingerprint: "a".repeat(64),
        ..report(1.0)
    };
    let small: Vec<u32> = vec![0xe9; 100_000];
    let large: Vec<u32> = vec![0xe9; 1_000_000];
    timing::grows_within(
        "index reports: 100,000 and 1,000,000 code points of path",
        timing::TENFOLD,
        &mut || timing::once(|| (report_text(&small, &r), report_json(&small, &r))),
        &mut || timing::once(|| (report_text(&large, &r), report_json(&large, &r))),
    );
}
