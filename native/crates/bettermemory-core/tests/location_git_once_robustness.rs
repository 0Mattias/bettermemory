//! Hostile input for `location_git`'s unit locgitonce: git answering a
//! very long name or a flood of line feeds, every exit code, and a million
//! reads of the sources held; no panic, linear time.

mod common;
mod timing;

use std::time::Duration;

use bettermemory_core::git_run::{Completed, Out};
use bettermemory_core::gitconfig::tree::Branch;
use bettermemory_core::location_git::{asked_branch, SourcesOnce};
use bettermemory_core::unicode::cps;

fn answer(out: &[u8], rc: i64) -> Branch {
    asked_branch(&cps("/g"), |_| {
        Ok(Some(Completed {
            args: vec![],
            returncode: rc,
            stdout: Out::Bytes(out.to_vec()),
            stderr: Out::Bytes(vec![]),
        }))
    })
    .unwrap()
}

fn flood(n: usize) -> Vec<u8> {
    let mut out = b"refs/heads/".to_vec();
    out.extend(std::iter::repeat_n(b'x', n));
    out.extend(std::iter::repeat_n(b'\n', n));
    out
}

#[test]
fn a_long_name_and_a_flood_of_line_feeds_grow_linearly() {
    let (small, large) = (flood(200_000), flood(2_000_000));
    assert_eq!(answer(&small, 0), Branch::Name(vec![b'x'; 200_000]));
    assert_eq!(answer(&vec![b'\n'; 1_000_000], 0), Branch::Elsewhere);
    let time = |o: &[u8]| -> Duration {
        timing::once(|| {
            std::hint::black_box(answer(o, 0));
        })
    };
    timing::grows_within(
        "asked branch",
        timing::TENFOLD,
        &mut || time(&small),
        &mut || time(&large),
    );
}

#[test]
fn every_exit_code_at_the_edges() {
    for rc in [i64::MIN, -1, 0, 1, 2, 255, 256, i64::MAX] {
        let got = answer(b"refs/heads/m", rc);
        let want = match rc {
            0 => Branch::Name(b"m".to_vec()),
            1 => Branch::Elsewhere,
            _ => Branch::Unsettled,
        };
        assert_eq!(got, want, "{rc}");
    }
}

#[test]
fn a_million_reads_ask_once() {
    let mut asks = 0u32;
    let mut once = SourcesOnce::new(|| -> Result<Vec<u8>, ()> {
        asks += 1;
        Ok(vec![0; 1024])
    });
    for _ in 0..1_000_000 {
        assert_eq!(once.sources().unwrap().len(), 1024);
    }
    drop(once);
    assert_eq!(asks, 1);
}
