//! `scope_match::detect` on hostile input: ten thousand scopes and roots,
//! bodies of a million code points, names past the engine's arena,
//! candidates the boundaries refuse at every position, group counts at
//! the integer bound, bodies of every code point. No panic in debug or
//! release, and time within the reference's growth family
//! (`tests/timing`):
//!
//! - pass 1 walks the body once per undeclared scope (the lookarounds read
//!   once per body), so its time is linear in the scopes for a fixed body
//!   and linear in the body for fixed scopes, as the reference's
//!   `finditer` per scope is; both held to `TENFOLD`; a name of 10,000
//!   code points over a million is held to ten times the reference's time
//!   in release;
//! - the lookarounds' classes cost the same for every code point (each
//!   class compiled once per process), so a body's time does not grow
//!   with its alphabet: bodies of every code point and of 20,000 distinct
//!   ideographs are held to ten times the reference's time in release;
//! - pass 2 walks each root's occurrences once (unit 1's
//!   Knuth-Morris-Pratt walk), linear in the roots and in the body;
//! - the collectors and the digest read count each record or group once,
//!   linear in them.

#![cfg(unix)]

mod timing;

use std::time::Duration;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::records::{Confidence, Memory, Origin, RecordFields, Source};
use bettermemory_core::scope_match::detect::{
    collect_project_roots, collect_project_scopes, detect_scope_mismatch, mask_by_engine, mask_of,
    name_pattern, project_scopes_and_roots, ComputedScopes, ScopeGroup, ScopeMemoKey, ScopeStore,
};
use bettermemory_core::scope_match::{ScopeError, MAX_MATCHES};

fn cps(t: &str) -> PyStr {
    t.chars().map(u32::from).collect()
}

fn never(_: &[u32]) -> Result<bool, ScopeError> {
    Ok(false)
}

const HOME: &str = "/hd/u";

fn home() -> PyStr {
    cps(HOME)
}

/// `n` project scopes whose names the body does not cite.
fn scopes(n: usize) -> Vec<PyStr> {
    (0..n).map(|i| cps(&format!("projects:name-{i}"))).collect()
}

/// `n` roots the body does not cite.
fn roots(n: usize) -> Vec<(PyStr, PyStr)> {
    (0..n)
        .map(|i| {
            (
                cps(&format!("projects:r{i}")),
                cps(&format!("/w/r{i}/tree")),
            )
        })
        .collect()
}

/// About `n` code points of prose holding `name` where the boundaries
/// refuse it: `xname`, `name_`, `.name`, `name.x`.
fn refused(name: &str, n: usize) -> PyStr {
    let unit = format!("x{name} {name}_ .{name} {name}.x ");
    let mut body = Vec::with_capacity(n + unit.len());
    let unit = cps(&unit);
    while body.len() < n {
        body.extend_from_slice(&unit);
    }
    body.truncate(n);
    body
}

#[test]
fn ten_thousand_scopes_and_roots() {
    let body = refused("name-1", 2_000);
    let got = detect_scope_mismatch(
        &body,
        &[],
        &scopes(10_000),
        &roots(10_000),
        Some(&home()),
        &mut never,
    )
    .expect("an answer");
    assert!(got.matches.is_empty());
    // Every name cited: the cap holds at five.
    let cited: PyStr = cps(&(0..10_000)
        .map(|i| format!("name-{i} "))
        .collect::<String>());
    let got = detect_scope_mismatch(&cited, &[], &scopes(10_000), &[], Some(&home()), &mut never)
        .expect("an answer");
    assert_eq!(got.matches.len(), MAX_MATCHES);
}

#[test]
fn pass_one_is_linear_in_the_scopes() {
    let body = refused("name-1", 2_000);
    let (small, large) = (scopes(300), scopes(3_000));
    let h = home();
    let run = |s: &[PyStr]| {
        timing::once(|| detect_scope_mismatch(&body, &[], s, &[], Some(&h), &mut never))
    };
    timing::grows_within(
        "pass 1, scopes",
        timing::TENFOLD,
        &mut || run(&small),
        &mut || run(&large),
    );
}

#[test]
fn pass_one_is_linear_in_the_body() {
    let s = [cps("projects:name-1"), cps("projects:other")];
    let (small, large) = (refused("name-1", 50_000), refused("name-1", 500_000));
    let h = home();
    let run =
        |b: &[u32]| timing::once(|| detect_scope_mismatch(b, &[], &s, &[], Some(&h), &mut never));
    timing::grows_within(
        "pass 1, body",
        timing::TENFOLD,
        &mut || run(&small),
        &mut || run(&large),
    );
}

#[test]
fn a_body_of_a_million_code_points() {
    let mut body = refused("name-1", 1_000_000);
    body.extend(cps(" name-1 /w/r7/tree/x"));
    let got = detect_scope_mismatch(
        &body,
        &[],
        &scopes(3),
        &roots(10),
        Some(&home()),
        &mut never,
    )
    .expect("an answer");
    assert_eq!(got.matches.len(), 2);
}

#[test]
fn pass_two_is_linear_in_the_roots_and_the_body() {
    let body = cps(&"see /w/r/tree and /w/q ".repeat(100));
    let h = home();
    let (small, large) = (roots(1_000), roots(10_000));
    let run = |r: &[(PyStr, PyStr)]| {
        timing::once(|| detect_scope_mismatch(&body, &[], &[], r, Some(&h), &mut never))
    };
    timing::grows_within(
        "pass 2, roots",
        timing::TENFOLD,
        &mut || run(&small),
        &mut || run(&large),
    );
    let r = roots(5);
    let (small, large) = (
        cps(&"/w/r0/treex ".repeat(5_000)),
        cps(&"/w/r0/treex ".repeat(50_000)),
    );
    let run =
        |b: &[u32]| timing::once(|| detect_scope_mismatch(b, &[], &[], &r, Some(&h), &mut never));
    timing::grows_within(
        "pass 2, body",
        timing::TENFOLD,
        &mut || run(&small),
        &mut || run(&large),
    );
}

#[test]
fn a_name_past_the_engines_arena_is_answered() {
    // The engine holds patterns of up to `pyre::lower::MAX_NODES` nodes, one
    // per code point of the name; the walk reads any name, as the reference
    // builds any.
    let long = "a".repeat(100_000);
    assert!(matches!(
        name_pattern(&cps(&long)),
        Err(ScopeError::Regex(_))
    ));
    let scope = cps(&format!("projects:{long}"));
    let body = cps(&format!("x {long} y"));
    let got = detect_scope_mismatch(
        &body,
        &[],
        std::slice::from_ref(&scope),
        &[],
        Some(&home()),
        &mut never,
    )
    .expect("an answer");
    assert_eq!(got.suggested_scopes, vec![scope.clone()]);
    // Beside a short scope the body cites, the long one takes nothing away.
    let got = detect_scope_mismatch(
        &cps("see foo"),
        &[],
        &[scope, cps("projects:foo")],
        &[],
        Some(&home()),
        &mut never,
    )
    .expect("an answer");
    assert_eq!(got.suggested_scopes, vec![cps("projects:foo")]);
    // A long name in a run of its first letters: every start is tried, as
    // `_sre` tries it (the pattern has no literal prefix), and the
    // lookbehind refuses each but the first.
    let name = "a".repeat(500);
    let got = detect_scope_mismatch(
        &cps(&"a".repeat(20_000)),
        &[],
        &[cps(&format!("projects:{name}"))],
        &[],
        Some(&home()),
        &mut never,
    )
    .expect("an answer");
    assert!(got.matches.is_empty());
}

/// A name of 10,000 code points (`ab-` repeated, then `a`) over a body of
/// 1,010,106: a hundred near misses, each the name upper-cased with `_` for
/// each `-` and its last code point wrong, so every one is walked to its
/// end, then the citation itself. The reference (CPython 3.13.13, Apple
/// M-series, best of five) takes 0.012 s; a release build is held to ten
/// times that. A debug build, run beside the crate's other tests, is held
/// only to a loose bound against a hang.
#[test]
fn a_name_of_ten_thousand_over_a_million_code_points() {
    let name = format!("{}a", "ab-".repeat(3_333));
    let cited = name.to_uppercase().replace('-', "_");
    let near = format!("{}Z", &cited[..cited.len() - 1]);
    let body = cps(&format!("{} {cited}. end", format!(" {near}").repeat(100)));
    assert_eq!((name.len(), body.len()), (10_000, 1_010_106));
    let scope = [cps(&format!("projects:{name}"))];
    let h = home();
    let run = || detect_scope_mismatch(&body, &[], &scope, &[], Some(&h), &mut never);
    let got = run().expect("an answer");
    assert_eq!(got.matches.len(), 1);
    assert_eq!(got.matches[0].evidence.len(), 10_032);
    let bound = Duration::from_millis(if cfg!(debug_assertions) { 30_000 } else { 120 });
    timing::ends_within(
        "a name of 10,000 code points over a million",
        bound,
        &mut || timing::wall(run),
    );
}

/// Each code point's classes (the lookarounds' two classes, `\.`, `\S`,
/// `[-_.]`) read by the compiled classes' own test are what the engine
/// answers matching each class as a whole pattern against that code point
/// alone, for every code point, surrogates included.
#[test]
fn the_class_masks_answer_as_the_engine_for_every_code_point() {
    let wrong: Vec<u32> = (0..=0x10_FFFF_u32)
        .filter(|&c| mask_of(c) != mask_by_engine(c))
        .take(10)
        .collect();
    assert!(wrong.is_empty(), "masks differ at {wrong:x?}");
}

/// Bodies of many distinct code points past ASCII, each then citing
/// ` foo `, against `projects:foo`. The reference (CPython 3.13.13, Apple
/// M-series, best of runs): every code point, 0.0127 s; every code point
/// from U+0080, 0.0197 s; 20,000 distinct ideographs, 0.0003 s. A release
/// build is held to ten times each (and 2 ms for the shortest, below the
/// timer's reach of a loaded machine); a debug build only to a loose bound
/// against a hang. The cost of a code point does not depend on how many
/// distinct ones the body holds.
#[test]
fn bodies_of_many_distinct_code_points_past_ascii() {
    let cited = cps(" foo ");
    let ideographs: PyStr = (0..20_000u32)
        .map(|i| 0x4E00 + (i * 7919) % 20_000)
        .collect();
    let cases: [(&str, PyStr, u64, u64); 3] = [
        ("every code point", (0..0x11_0000).collect(), 127, 20_000),
        (
            "every code point from U+0080",
            (0x80..0x11_0000).collect(),
            197,
            20_000,
        ),
        ("20,000 distinct ideographs", ideographs, 3, 2_000),
    ];
    let scope = [cps("projects:foo")];
    let h = home();
    for (name, mut body, release_ms, debug_ms) in cases {
        body.extend(&cited);
        let run = || detect_scope_mismatch(&body, &[], &scope, &[], Some(&h), &mut never);
        let got = run().expect("an answer");
        assert_eq!(got.matches.len(), 1, "{name}");
        assert_eq!(got.suggested_scopes, [cps("projects:foo")], "{name}");
        let bound = Duration::from_millis(if cfg!(debug_assertions) {
            debug_ms
        } else {
            release_ms
        });
        timing::ends_within(name, bound, &mut || timing::wall(run));
    }
}

fn record(i: usize) -> Memory {
    let at = DateTime::from_isoformat(&cps("2024-03-01T12:00:00+00:00")).expect("an isoformat");
    Memory {
        fields: RecordFields {
            id: cps("01J00000000000000000000000"),
            created: at,
            updated: at,
            scopes: vec![cps(&format!("projects:s{}", i % 97)), cps("projects:all")],
            confidence: Confidence::MEMBERS[0].1,
            source: Source::MEMBERS[0].1,
            body: cps("b"),
            origin: Some(Origin {
                cwd: Some(cps(&format!("/w/d{}", i % 13))),
                repo: None,
                branch: None,
                worktree_root: None,
                source: None,
            }),
            actor: None,
            last_verified_at: None,
            category: None,
            verified_paths: Vec::new(),
            verified_commits: Vec::new(),
            verified_versions: Vec::new(),
            verified_absent_paths: Vec::new(),
            verified_path_targets: None,
            verified_absent_path_targets: None,
            claims: Vec::new(),
            verified_head: None,
            verified_blobs: None,
            valid_until: None,
        },
        links: Vec::new(),
        corroborations: "0".to_owned(),
        last_corroborated: None,
    }
}

#[test]
fn the_collectors_are_linear_in_the_records() {
    let (small, large): (Vec<Memory>, Vec<Memory>) = (
        (0..5_000).map(record).collect(),
        (0..50_000).map(record).collect(),
    );
    let h = home();
    let run = |r: &[Memory]| {
        timing::once(|| {
            (
                collect_project_scopes(r),
                collect_project_roots(r, Some(&h), &mut never),
            )
        })
    };
    timing::grows_within(
        "collectors",
        timing::TENFOLD,
        &mut || run(&small),
        &mut || run(&large),
    );
    assert_eq!(collect_project_scopes(&large).len(), 98);
}

/// A digest of `groups`, kept by nothing.
struct Groups(Vec<ScopeGroup>);

impl ScopeStore for Groups {
    fn digest_scope_groups(&mut self) -> Option<Vec<ScopeGroup>> {
        Some(self.0.clone())
    }

    fn digest_memo(
        &mut self,
        _key: &ScopeMemoKey,
        compute: &mut dyn FnMut(&mut Self) -> ComputedScopes,
    ) -> ComputedScopes {
        compute(self)
    }

    fn load_all(&mut self) -> Vec<Memory> {
        Vec::new()
    }
}

#[test]
fn group_counts_at_the_integer_bound() {
    let g = |cwd: &str, n: u64| (vec![cps("projects:a")], cps(cwd), n);
    let mut store = Groups(vec![
        g("/w/x", u64::MAX),
        g("/w/y", u64::MAX),
        g("/w/x", u64::MAX),
        g("/w/z", 0),
    ]);
    let (scopes, roots) =
        project_scopes_and_roots(&mut store, Some(&home()), &mut never).expect("an answer");
    assert_eq!(scopes.len(), 1);
    assert_eq!(roots, vec![(cps("projects:a"), cps("/w/x"))]);
}

#[test]
fn the_digest_read_is_linear_in_the_groups() {
    let groups = |n: usize| -> Vec<ScopeGroup> {
        (0..n)
            .map(|i| {
                (
                    vec![cps(&format!("projects:s{}", i % 101)), cps("t")],
                    cps(&format!("/w/d{}", i % 17)),
                    1 + (i % 5) as u64,
                )
            })
            .collect()
    };
    let h = home();
    let (mut a, mut b) = (Groups(groups(5_000)), Groups(groups(50_000)));
    timing::grows_within(
        "digest read",
        timing::TENFOLD,
        &mut || timing::once(|| project_scopes_and_roots(&mut a, Some(&h), &mut never)),
        &mut || timing::once(|| project_scopes_and_roots(&mut b, Some(&h), &mut never)),
    );
}
