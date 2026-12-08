//! Cases a plausible wrong locgitonce fails: the sources asked once and a
//! raise not kept, git asked exactly `symbolic-ref -q HEAD` in the git
//! directory within `FETCH_BUDGET` for bytes, the branch read only from an
//! exit of 0, and `_ABOVE` emptied by the registry and by
//! `location_cache::forget`.

mod common;
mod location_git_once_support;

use std::cell::Cell;

use bettermemory_core::caches;
use bettermemory_core::git_calls::RunRaised;
use bettermemory_core::git_run::{Completed, Out};
use bettermemory_core::gitconfig::tree::Branch;
use bettermemory_core::gitsystem::record::Sources;
use bettermemory_core::gitsystem::sources::Fault;
use bettermemory_core::location_git::{
    above, asked_branch, clear_above, GitSources, SourcesOnce, CLEAR_ABOVE_KEY, SYMBOLIC_HEAD,
};
use bettermemory_core::location_resolve::FETCH_BUDGET;
use bettermemory_core::unicode::cps;
use location_git_once_support::put_above;

#[test]
fn the_live_sources_type_is_gitsystems() {
    let asks = Cell::new(0);
    let mut once: GitSources<_> = SourcesOnce::new(|| -> Result<Sources, Fault> {
        asks.set(asks.get() + 1);
        Ok(Sources {
            own: vec![cps("/etc/gitconfig")],
            ..Sources::default()
        })
    });
    assert!(once.held().is_none());
    let first = once.sources().unwrap().clone();
    assert_eq!(once.sources().unwrap(), &first);
    assert_eq!(once.held(), Some(&first));
    assert_eq!(asks.get(), 1);
}

#[test]
fn a_raise_is_asked_again_and_an_answer_never() {
    let asks = Cell::new(0u32);
    let mut once = SourcesOnce::new(|| {
        asks.set(asks.get() + 1);
        if asks.get() < 3 {
            Err(asks.get())
        } else {
            Ok(asks.get() * 10)
        }
    });
    assert_eq!(once.sources(), Err(1));
    assert!(once.held().is_none());
    assert_eq!(once.sources(), Err(2));
    assert_eq!(once.sources(), Ok(&30));
    assert_eq!(once.sources(), Ok(&30));
    assert_eq!(asks.get(), 3);
}

fn done(rc: i64, out: &[u8]) -> Completed {
    Completed {
        args: vec![],
        returncode: rc,
        stdout: Out::Bytes(out.to_vec()),
        stderr: Out::Bytes(b"refs/heads/err".to_vec()),
    }
}

#[test]
fn git_is_asked_symbolic_ref_in_the_git_directory() {
    let got = asked_branch(&cps("/r/.git"), |call| {
        let args: Vec<_> = call.args.to_vec();
        let want: Vec<_> = SYMBOLIC_HEAD.iter().map(|a| cps(a)).collect();
        assert_eq!(args, want);
        assert_eq!(call.git_dir, Some(cps("/r/.git").as_slice()));
        assert_eq!(call.cwd, None);
        assert_eq!(call.stdin, None);
        assert_eq!(call.timeout, FETCH_BUDGET);
        assert!(!call.text);
        assert!(call.env.is_empty() && call.unset.is_empty());
        Ok(Some(done(0, b"refs/heads/main\n")))
    });
    assert_eq!(got, Ok(Branch::Name(b"main".to_vec())));
}

#[test]
fn only_an_exit_of_zero_names_a_branch() {
    for (rc, want) in [
        (1, Branch::Elsewhere),
        (128, Branch::Unsettled),
        (-15, Branch::Unsettled),
        (2, Branch::Unsettled),
    ] {
        let got = asked_branch(&cps("/g"), |_| Ok(Some(done(rc, b"refs/heads/main\n"))));
        assert_eq!(got, Ok(want), "{rc}");
    }
    assert_eq!(
        asked_branch(&cps("/g"), |_| Ok(None)),
        Ok(Branch::Unsettled)
    );
    assert_eq!(
        asked_branch(&cps("/g"), |_| Err(RunRaised::ReadDeadline)),
        Err(RunRaised::ReadDeadline)
    );
}

#[test]
fn only_trailing_line_feeds_are_stripped() {
    for (out, want) in [
        (&b"refs/heads/a\n\n"[..], Branch::Name(b"a".to_vec())),
        (b"refs/heads/a\r\n", Branch::Name(b"a\r".to_vec())),
        (b"refs/heads/a \n", Branch::Name(b"a ".to_vec())),
        (b"refs/heads/a\n\tb\n", Branch::Name(b"a\n\tb".to_vec())),
        (b"refs/heads/\n", Branch::Name(vec![])),
        (b"refs/heads\n", Branch::Elsewhere),
        (b"\nrefs/heads/a", Branch::Elsewhere),
    ] {
        assert_eq!(
            asked_branch(&cps("/g"), |_| Ok(Some(done(0, out)))),
            Ok(want)
        );
    }
    // Text from a runner asked otherwise reads as its UTF-8 bytes.
    let text = Completed {
        args: vec![],
        returncode: 0,
        stdout: Out::Text(cps("refs/heads/\u{e9}\n")),
        stderr: Out::Text(vec![]),
    };
    assert_eq!(
        asked_branch(&cps("/g"), |_| Ok(Some(text))),
        Ok(Branch::Name("\u{e9}".as_bytes().to_vec()))
    );
    // Text that does not encode names no branch and settles nothing (the
    // reference, asking for bytes, never meets it).
    let unencodable = Completed {
        args: vec![],
        returncode: 0,
        stdout: Out::Text([cps("refs/heads/"), vec![0xd800]].concat()),
        stderr: Out::Text(vec![]),
    };
    assert_eq!(
        asked_branch(&cps("/g"), |_| Ok(Some(unencodable))),
        Ok(Branch::Unsettled)
    );
}

#[test]
fn above_is_emptied_by_the_registry_and_by_forget() {
    clear_above();
    put_above(&cps("/a"));
    put_above(&cps("/b"));
    assert_eq!(above().keys(), vec![cps("/a"), cps("/b")]);
    assert!(caches::keys().contains(&CLEAR_ABOVE_KEY));
    caches::clear_all();
    assert!(above().keys().is_empty());
    put_above(&cps("/c"));
    let mut cache = bettermemory_core::location_cache::Cache::default();
    bettermemory_core::location_cache::forget(&mut cache, Some(b"/c"), &mut clear_above);
    assert_eq!(above().keys(), vec![cps("/c")]);
    bettermemory_core::location_cache::forget(&mut cache, None, &mut clear_above);
    assert!(above().keys().is_empty());
    // The static holds `CACHE_CAP` keys, oldest out first.
    for i in 0..300 {
        put_above(&cps(&format!("/k{i}")));
    }
    let keys = above().keys();
    assert_eq!(keys.len(), bettermemory_core::location::capture::CACHE_CAP);
    assert_eq!(keys[0], cps("/k44"));
    clear_above();
}
