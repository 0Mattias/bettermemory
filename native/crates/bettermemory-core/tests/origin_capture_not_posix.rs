//! `origin_capture_posix.jsonl` has no Windows case: its rows spell
//! every path as the reference's `PosixPath` does, and a Windows host's
//! `Path` writes backslashes. `golden_origin_capture_posix.rs` runs on
//! POSIX only; here the gap is recorded, with what the Windows flavour
//! answers: the NUL guard before any read, a resolved path spelled by
//! `PureWindowsPath`, and the production `realpath`, which the Windows
//! flavour does not port (the crate's stated Windows gap), declining.
//! `origin_capture_kills.rs` and `origin_capture_robustness.rs` run
//! everywhere.

#![cfg(not(unix))]

mod common;

use std::sync::Mutex;

use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::githead::signature::{First, Signature};
use bettermemory_core::origin_cache::{CaptureSignature, OriginCache};
use bettermemory_core::origin_capture::{capture, host_realpath, CaptureReads, Error, Registry};
use bettermemory_core::origin_git::{Remote, Root};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;

#[test]
fn the_posix_origin_capture_fixture_has_no_case_here() {
    common::parity::record(
        "golden_origin_capture_posix",
        "origin_capture_posix.jsonl",
        "os",
        0,
        &["every row of the fixture".to_owned()],
        &[
            "the rows spell paths as PosixPath does, and realpath under the \
             Windows flavour is not ported"
                .to_owned(),
        ],
    );
}

/// Windows reads: `realpath` the production one, or a scripted answer.
struct Windows {
    real: Option<PyStr>,
    reads: Vec<&'static str>,
}

impl CaptureReads for Windows {
    fn declaration(&mut self) -> Result<Option<(PyStr, PyStr)>, Error> {
        self.reads.push("decl");
        Ok(None)
    }
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error> {
        self.reads.push("cwd");
        Ok(Some(cps("C:\\w\\proc")))
    }
    fn realpath(&mut self, path: &[u32]) -> Result<Option<PyStr>, Error> {
        self.reads.push("real");
        match &self.real {
            Some(answer) => Ok(Some(answer.clone())),
            None => host_realpath(&StdFs, Flavour::Windows, path, &mut || None),
        }
    }
    fn flavour(&self) -> Flavour {
        Flavour::Windows
    }
    fn monotonic(&mut self) -> f64 {
        0.0
    }
    fn wall(&mut self) -> f64 {
        0.0
    }
    fn signature(&mut self, _: &[u32], _: bool) -> Result<CaptureSignature, Error> {
        Ok(CaptureSignature {
            base: Signature {
                first: First::Outside,
                head: None,
                config: None,
                head_file: None,
                refs: None,
                packed: None,
                git_dir: None,
                git_work_tree: None,
                ceilings: None,
            },
            extra: None,
        })
    }
    fn unanswered(&mut self) -> u64 {
        0
    }
    fn probe_worktree_root(&mut self, _: &[u32]) -> Result<Root, Error> {
        Ok((None, false, None))
    }
    fn remote_url_and_alternates(&mut self, _: &[u32]) -> Result<Remote, Error> {
        Ok((None, Vec::new(), false))
    }
    fn branch(&mut self, _: &[u32]) -> Result<Option<PyStr>, Error> {
        Ok(None)
    }
}

struct Ignored;
impl Registry for Ignored {
    fn register(&self, _: PyStr, _: Vec<PyStr>) {}
}

#[test]
fn a_nul_answers_an_empty_origin_before_any_read() {
    let cache = Mutex::new(OriginCache::default());
    let mut reads = Windows {
        real: None,
        reads: Vec::new(),
    };
    let path = [cps("C:\\w\\a"), vec![0], cps("b")].concat();
    let found = capture(Some(&path), Some(cps("env")), &mut reads, &cache, &Ignored).unwrap();
    assert_eq!(found.origin.source, Some(cps("env")));
    assert_eq!(found.origin.cwd, None);
    assert!(reads.reads.is_empty());
}

#[test]
fn the_resolved_path_is_spelled_by_pure_windows_path() {
    let cache = Mutex::new(OriginCache::default());
    let mut reads = Windows {
        real: Some(cps("C:/w//a/")),
        reads: Vec::new(),
    };
    let found = capture(Some(&cps("C:\\w\\a")), None, &mut reads, &cache, &Ignored).unwrap();
    assert_eq!(found.origin.cwd, Some(cps("C:\\w\\a")));
}

#[test]
fn an_explicit_cwd_declines_through_the_production_realpath() {
    let cache = Mutex::new(OriginCache::default());
    let mut reads = Windows {
        real: None,
        reads: Vec::new(),
    };
    let found = capture(Some(&cps("C:\\w\\a")), None, &mut reads, &cache, &Ignored);
    assert!(matches!(found, Err(Error::NotPorted(_))), "{found:?}");
    assert_eq!(reads.reads, ["real"]);
}
