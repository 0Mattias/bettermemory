//! Hostile input through `anchor_host`: a body citing 100,000 paths, a
//! path of 1,000,000 code points and one 2,000 components deep through
//! every read, NUL and lone
//! surrogates, and time linear in the number of attestations.
#![cfg(unix)]

mod common;
mod timing;

use bettermemory_core::anchor_host::{HostReads, Kept};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitfile_rule::discovery::Rule;
use bettermemory_core::gitfile_rule::follow::NoRecords;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::Env;
use bettermemory_core::verify_anchoring::detect::DriftReads;
use bettermemory_core::verify_anchoring::passes::ClaimReads;
use bettermemory_core::verify_anchoring::skip::SkipMemo;
use bettermemory_core::verify_candidates::{MAX_ANCHORED_CITATION_STATS, MAX_PATHS_PER_BODY};
use common::anchor_host::{cps, detect, nobody, world, World, GIT};

fn tree() -> World {
    let lines = common::jsonl("anchor_host_posix.jsonl");
    world(&lines[1]["t"], "robust")
}

#[test]
fn a_body_citing_100000_paths() {
    let w = tree();
    let mut body = String::new();
    for i in 0..100_000 {
        body.push_str(&format!("{}/w/src/f{i}.py src/g{i}.py ", w.root));
    }
    let mut memo = SkipMemo::new();
    let got = detect(
        Flavour::Posix,
        &w.root,
        Some(&w.root),
        &mut memo,
        &body,
        &[],
        &[],
        Some(&format!("{}/w", w.root)),
        None,
    )
    .unwrap();
    assert!(!got.checked.is_empty());
    assert!(got.checked.len() <= MAX_PATHS_PER_BODY + MAX_ANCHORED_CITATION_STATS);
}

#[test]
fn a_path_of_a_million_code_points() {
    let w = tree();
    let mut long = cps(&format!("{}/w/", w.root));
    long.extend(std::iter::repeat_n(u32::from('a'), 1_000_000));
    let mut deep = cps(&format!("{}/w", w.root));
    for _ in 0..2_000 {
        deep.extend(cps("/ab"));
    }
    let mut nul = long.clone();
    nul.push(0);
    let mut lone = long.clone();
    lone.push(0xD800);
    let ctx = Ctx {
        fs: &StdFs,
        flavour: Flavour::Posix,
        cwd: w.root.as_bytes(),
    };
    let rule = Rule {
        ctx: &ctx,
        answers: &StdFs,
        records: &NoRecords,
        env: None,
        git: &GIT,
    };
    let env = Env::default();
    let mut memo = SkipMemo::new();
    let root = cps(&format!("{}/w", w.root));
    for p in [&long, &deep, &nul, &lone] {
        let kept = Kept::default();
        let mut reads = HostReads {
            rule: &rule,
            env: &env,
            home: None,
            lookup: &nobody,
            cwd: w.root.as_bytes(),
            memo: &mut memo,
            kept: &kept,
        };
        assert!(!reads.path_exists(p));
        let _ = reads.once_here(p);
        let _ = reads.key(p);
        assert_eq!(reads.routelike(p), std::ptr::eq(p, &deep));
        let _ = reads.resolves_under(p, &root);
        let _ = reads.root_is_live(p);
        let _ = reads.absent_by_sparsity(p);
        let _ = kept.take();
    }
}

#[test]
fn time_is_linear_in_the_attestations() {
    let w = tree();
    let list = |n: usize| -> Vec<String> {
        (0..n)
            .map(|i| format!("{}/w/src/d{}/f{i}.py", w.root, i % 7))
            .collect()
    };
    let (small, large) = (list(300), list(3_000));
    let root = format!("{}/w", w.root);
    let run = |vp: &[String]| {
        let mut memo = SkipMemo::new();
        detect(
            Flavour::Posix,
            &w.root,
            None,
            &mut memo,
            "",
            vp,
            &[],
            Some(&root),
            None,
        )
        .unwrap()
    };
    timing::grows_within(
        "anchor_host attestations",
        timing::TENFOLD,
        &mut || timing::once(|| run(&small)),
        &mut || timing::once(|| run(&large)),
    );
}
