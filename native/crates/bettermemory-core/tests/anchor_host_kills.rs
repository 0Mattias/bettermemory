//! Cases a plausible wrong binding of `anchor_host` fails: a kept raise
//! dropped, a read made after a kept raise, the second raise kept instead
//! of the first, the skip memo not kept across calls, `isdir` raising
//! where `os.path.isdir` answers False, a citation error dropped, the
//! verdict closure's error not kept, the cwd of `_resolves_under` taken
//! from the root, a read answered under the Windows flavour, and the
//! bytes `expanduser` the sparse-checkout reading is given.
#![cfg(unix)]

mod common;

use std::cell::Cell;

use bettermemory_core::anchor_host::{
    citations_with, expanduser_bytes, ClaimRead, HostDrift, HostReads, Kept,
};
use bettermemory_core::attestation_paths::{Kind, PathRefs, Raised};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitfile_rule::discovery::Rule;
use bettermemory_core::gitfile_rule::follow::NoRecords;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::Env;
use bettermemory_core::verify::anchors::AnchorError;
use bettermemory_core::verify_anchoring::anchor::ClaimAnchor;
use bettermemory_core::verify_anchoring::detect::DriftReads;
use bettermemory_core::verify_anchoring::passes::{ClaimReads, ReadAnchor};
use bettermemory_core::verify_anchoring::report::PathDriftReport;
use bettermemory_core::verify_anchoring::skip::SkipMemo;
use bettermemory_core::verify_candidates::scan::UserHome;
use common::anchor_host::{class, cps, detect, nobody, world, NoPaths, World, GIT};

fn tree() -> World {
    let lines = common::jsonl("anchor_host_posix.jsonl");
    world(&lines[1]["t"], "kills")
}

/// Refuses every name holding `bad` (a `ValueError` of `getpwnam`).
fn refusing(name: &[u32]) -> UserHome {
    if String::from_iter(name.iter().filter_map(|&c| char::from_u32(c))).contains("bad") {
        UserHome::Refused
    } else {
        UserHome::Unknown
    }
}

/// `f` over a fresh `HostReads` of the tree, `cwd` its working directory.
fn with_reads<T>(
    cwd: &str,
    flavour: Flavour,
    kept: &Kept,
    f: impl FnOnce(&mut HostReads<'_, StdFs, StdFs, NoRecords>) -> T,
) -> T {
    let ctx = Ctx {
        fs: &StdFs,
        flavour,
        cwd: cwd.as_bytes(),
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
    let home = cps("/nonexistent-home");
    let mut reads = HostReads {
        rule: &rule,
        env: &env,
        home: Some(&home),
        lookup: &refusing,
        cwd: cwd.as_bytes(),
        memo: &mut memo,
        kept,
    };
    f(&mut reads)
}

fn at(root: &str, s: &str) -> Vec<u32> {
    cps(&s.replace('@', root))
}

fn anchored(root: &str, rule: &str) -> ClaimAnchor {
    ClaimAnchor::new(Some(root.to_owned()), rule)
}

#[test]
fn the_kept_raise_is_raised_after_the_read() {
    let w = tree();
    let anchor = anchored("~nosuchuser/w", "checkout");
    let read = ClaimRead {
        anchor: &anchor,
        paths: &NoPaths,
    };
    let mut memo = SkipMemo::new();
    let got = detect(
        Flavour::Posix,
        &w.root,
        Some(&w.root),
        &mut memo,
        "",
        &["src/x.py".to_owned()],
        &[],
        None,
        Some(&read as &dyn ReadAnchor),
    );
    assert_eq!(class(&got.unwrap_err()), "RuntimeError");
}

#[test]
fn nothing_is_read_after_a_kept_raise() {
    let w = tree();
    let r = w.root.as_str();
    let fresh = Kept::default();
    with_reads(r, Flavour::Posix, &fresh, |reads| {
        assert!(reads.path_exists(&at(r, "@/w/src/ok.py")));
        assert!(reads.isdir(&at(r, "@/w")));
        assert_eq!(
            reads.key(&at(r, "@/link/src/ok.py")),
            at(r, "@/w/src/ok.py")
        );
        assert_eq!(
            reads.resolves_under(&at(r, "@/w/src/ok.py"), &at(r, "@/w")),
            Ok(true)
        );
        assert_eq!(reads.root_is_live(&at(r, "@/w")), Ok(true));
        assert!(reads.routelike(&cps("/api/v1/users")));
        assert!(reads.absent_by_sparsity(&at(r, "@/sp/gone/b.py")));
    });
    assert!(fresh.take().is_none());
    let kept = Kept::default();
    kept.keep(Raised::Value(Vec::new()).into());
    with_reads(r, Flavour::Posix, &kept, |reads| {
        assert!(!reads.path_exists(&at(r, "@/w/src/ok.py")));
        assert!(!reads.isdir(&at(r, "@/w")));
        assert_eq!(
            reads.key(&at(r, "@/link/src/ok.py")),
            at(r, "@/link/src/ok.py")
        );
        assert_eq!(
            reads.resolves_under(&at(r, "@/w/src/ok.py"), &at(r, "@/w")),
            Ok(false)
        );
        assert_eq!(reads.root_is_live(&at(r, "@/w")), Ok(false));
        assert!(!reads.routelike(&cps("/api/v1/users")));
        assert!(!reads.absent_by_sparsity(&at(r, "@/sp/gone/b.py")));
    });
    assert_eq!(class(&kept.take().unwrap()), "ValueError");
}

#[test]
fn the_first_raise_is_kept() {
    let w = tree();
    let kept = Kept::default();
    with_reads(&w.root, Flavour::Posix, &kept, |reads| {
        assert!(!reads.path_exists(&cps("~nosuchuser/x.py")));
        assert_eq!(reads.key(&cps("~bad/x.py")), cps("~bad/x.py"));
        assert!(!reads.absent_by_sparsity(&cps("~bad/x.py")));
    });
    assert_eq!(class(&kept.take().unwrap()), "RuntimeError");
    let kept = Kept::default();
    with_reads(&w.root, Flavour::Posix, &kept, |reads| {
        assert_eq!(reads.key(&cps("~bad/x.py")), cps("~bad/x.py"));
        assert!(!reads.path_exists(&cps("~nosuchuser/x.py")));
    });
    assert_eq!(class(&kept.take().unwrap()), "ValueError");
    let kept = Kept::default();
    kept.keep(Raised::Other("MemoryError".into()).into());
    kept.keep(Raised::Value(Vec::new()).into());
    assert_eq!(class(&kept.take().unwrap()), "MemoryError");
    assert!(kept.take().is_none());
}

#[test]
fn the_sparsity_raises_are_kept() {
    let w = tree();
    let kept = Kept::default();
    with_reads(&w.root, Flavour::Posix, &kept, |reads| {
        assert!(!reads.absent_by_sparsity(&cps("~bad/x.py")));
    });
    assert_eq!(class(&kept.take().unwrap()), "ValueError");
    let kept = Kept::default();
    with_reads(&w.root, Flavour::Posix, &kept, |reads| {
        let mut p = at(&w.root, "@/sp/gone/");
        p.push(0xD800);
        assert!(!reads.absent_by_sparsity(&p));
    });
    assert_eq!(class(&kept.take().unwrap()), "UnicodeEncodeError");
    let kept = Kept::default();
    with_reads(&w.root, Flavour::Posix, &kept, |reads| {
        let mut p = at(&w.root, "@/w/src/");
        p.push(0xD800);
        assert!(!reads.absent_by_sparsity(&p));
    });
    assert!(kept.take().is_none());
}

#[test]
fn the_skip_memo_lives_with_the_binder() {
    let w = tree();
    let anchor = anchored(&format!("{}/sp", w.root), "home_checkout");
    let read = ClaimRead {
        anchor: &anchor,
        paths: &NoPaths,
    };
    let mut memo = SkipMemo::new();
    for _ in 0..2 {
        let got = detect(
            Flavour::Posix,
            &w.root,
            None,
            &mut memo,
            "",
            &[format!("{}/sp/gone/b.py", w.root)],
            &[],
            None,
            Some(&read as &dyn ReadAnchor),
        )
        .unwrap();
        assert_eq!(got.unconfirmed_reasons, vec!["sparse_checkout".to_owned()]);
        assert_eq!(memo.len(), 1);
    }
    let key = format!("{}/sp/.git/index", w.root);
    assert_eq!(memo.keys(), vec![key.as_bytes()]);
}

#[test]
fn isdir_answers_false_on_what_raises() {
    let w = tree();
    let kept = Kept::default();
    with_reads(&w.root, Flavour::Posix, &kept, |reads| {
        let mut nul = at(&w.root, "@/w");
        nul.extend([0, u32::from('x')]);
        assert!(!reads.isdir(&nul));
        let mut lone = at(&w.root, "@/w/");
        lone.push(0xD800);
        assert!(!reads.isdir(&lone));
        assert!(!reads.isdir(&at(&w.root, "@/w/src/ok.py")));
        assert!(reads.isdir(&at(&w.root, "@/link")));
    });
    assert!(kept.take().is_none());
}

#[test]
fn a_citation_error_is_kept_and_nothing_is_matched_after_it() {
    let kept = Kept::default();
    let asked = Cell::new(0);
    let fail = citations_with(&kept, |_| {
        asked.set(asked.get() + 1);
        Err(AnchorError::Memory)
    });
    assert!(fail(&cps("src/a.py")).is_empty());
    assert!(fail(&cps("src/a.py")).is_empty());
    assert_eq!(asked.get(), 1);
    assert_eq!(class(&kept.take().unwrap()), "MemoryError");
    let kept = Kept::default();
    let find = citations_with(&kept, |_| Ok(vec![(0, 8)]));
    assert_eq!(find(&cps("src/a.py")), vec![(0, 8)]);
    assert!(kept.take().is_none());
}

#[test]
fn the_verdict_closure_keeps_its_first_error() {
    let w = tree();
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
    let home = cps(&w.root);
    let mut drift = HostDrift::new(
        &rule,
        &env,
        Some(&home),
        &nobody,
        w.root.as_bytes(),
        &mut memo,
        &NoPaths,
    );
    let src = cps("src/x.py");
    let vp = PathRefs {
        kind: Kind::Plain,
        items: vec![&src[..]],
    };
    let none = PathRefs {
        kind: Kind::Plain,
        items: vec![],
    };
    let bad = anchored("~nosuchuser/w", "checkout");
    let body = cps(&format!("See {}/w/src/gone.py now.", w.root));
    let mut closure =
        |b: &Vec<u32>,
         v: &PathRefs<'_>,
         a: &PathRefs<'_>,
         r: Option<&[u32]>,
         c: Option<&ClaimAnchor>| { drift.verdict_drift(b, v, a, r, c) };
    assert_eq!(
        closure(&cps(""), &vp, &none, None, Some(&bad)),
        PathDriftReport::default()
    );
    assert_eq!(
        closure(&body, &none, &none, None, None),
        PathDriftReport::default()
    );
    assert_eq!(class(&drift.take_error().unwrap()), "RuntimeError");
    assert!(drift.take_error().is_none());
    let report = drift.verdict_drift(&body, &none, &none, None, None);
    assert_eq!(report.missing, vec![format!("{}/w/src/gone.py", w.root)]);
    assert!(drift.take_error().is_none());
}

#[test]
fn resolves_under_reads_the_given_cwd() {
    let w = tree();
    let kept = Kept::default();
    with_reads(&w.root, Flavour::Posix, &kept, |reads| {
        assert_eq!(
            reads.resolves_under(&at(&w.root, "@/w/src/ok.py"), &cps("w")),
            Ok(true)
        );
    });
    with_reads("/", Flavour::Posix, &kept, |reads| {
        assert_eq!(
            reads.resolves_under(&at(&w.root, "@/w/src/ok.py"), &cps("w")),
            Ok(false)
        );
    });
    assert!(kept.take().is_none());
}

#[test]
fn the_windows_flavour_declines() {
    let w = tree();
    let kept = Kept::default();
    with_reads(&w.root, Flavour::Windows, &kept, |reads| {
        assert!(!reads.path_exists(&at(&w.root, "@/w/src/ok.py")));
        assert!(!reads.isdir(&at(&w.root, "@/w")));
    });
    assert_eq!(kept.take(), Some(Raised::NotPorted.into()));
    let mut memo = SkipMemo::new();
    let got = detect(
        Flavour::Windows,
        &w.root,
        None,
        &mut memo,
        &format!("Edit {}/w/src/ok.py now.", w.root),
        &[],
        &[],
        None,
        None,
    );
    assert_eq!(class(&got.unwrap_err()), "NotPorted");
}

#[test]
fn the_bytes_expanduser_is_posixpaths() {
    let home = cps("/h/me/");
    let found = |n: &[u32]| {
        if n == cps("u").as_slice() {
            UserHome::Found(cps("/u/home"))
        } else {
            UserHome::Unknown
        }
    };
    assert_eq!(expanduser_bytes(b"~", Some(&home), &found), b"/h/me");
    assert_eq!(expanduser_bytes(b"~/x", Some(&home), &found), b"/h/me/x");
    assert_eq!(expanduser_bytes(b"~u/x", Some(&home), &found), b"/u/home/x");
    assert_eq!(expanduser_bytes(b"~v/x", Some(&home), &found), b"~v/x");
    assert_eq!(expanduser_bytes(b"~/x", None, &found), b"~/x");
    assert_eq!(expanduser_bytes(b"/a/~", Some(&home), &found), b"/a/~");
    assert_eq!(expanduser_bytes(b"~", Some(&cps("/")), &found), b"/");
    assert_eq!(expanduser_bytes(b"~/x", Some(&cps("//")), &found), b"/x");
    let byte = |n: &[u32]| {
        if n == [0xDCFF] {
            UserHome::Found(cps("/b"))
        } else {
            UserHome::Unknown
        }
    };
    assert_eq!(expanduser_bytes(b"~\xff/x", None, &byte), b"/b/x");
}
