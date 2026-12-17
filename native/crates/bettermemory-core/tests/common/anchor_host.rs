//! The scratch tree of `anchor_host_posix.jsonl` and one drift read over
//! it through `anchor_host::HostDrift`, for the unit's tests.
#![allow(dead_code)]

use std::path::PathBuf;

use bettermemory_core::anchor_host::HostDrift;
use bettermemory_core::attestation_paths::{Kind, Paths, Raised};
use bettermemory_core::fsdata::{Flavour, StdFs};
use bettermemory_core::gitfile_rule::discovery::Rule;
use bettermemory_core::gitfile_rule::follow::NoRecords;
use bettermemory_core::gitfile_rule::format::GitFacts;
use bettermemory_core::gitfile_rule::gitdir::Ctx;
use bettermemory_core::githead::discovery::Env;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::search::hit::Drift;
use bettermemory_core::verify_anchoring::anchor::AnchorPaths;
use bettermemory_core::verify_anchoring::detect::DriftError;
use bettermemory_core::verify_anchoring::passes::ReadAnchor;
use bettermemory_core::verify_anchoring::report::PathDriftReport;
use bettermemory_core::verify_anchoring::skip::SkipMemo;
use bettermemory_core::verify_candidates::scan::{ScanError, UserHome};
use serde_json::{json, Value};

use super::verify_anchoring_detect::report_json;

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// The scratch tree, removed when dropped.
pub struct World {
    top: PathBuf,
    /// The tree's resolved root, the fixture's `@`.
    pub root: String,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.top);
    }
}

/// The tree a fixture's first row describes, built under the system's
/// temporary folder (outside any repository).
pub fn world(entries: &Value, tag: &str) -> World {
    use std::os::unix::fs::symlink;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static MADE: AtomicUsize = AtomicUsize::new(0);
    let n = MADE.fetch_add(1, Ordering::SeqCst);
    let top = std::env::temp_dir().join(format!("bm-anchorhost-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&top);
    std::fs::create_dir_all(&top).unwrap();
    let top = top.canonicalize().unwrap();
    let base = top.join("R");
    std::fs::create_dir(&base).unwrap();
    let root = base.to_str().unwrap().to_owned();
    for e in entries.as_array().unwrap() {
        let (kind, rel, text) = (
            e[0].as_str().unwrap(),
            e[1].as_str().unwrap(),
            e[2].as_str().unwrap(),
        );
        let path = base.join(rel);
        match kind {
            "d" => std::fs::create_dir(&path).unwrap(),
            "f" => std::fs::write(&path, text).unwrap(),
            "x" => std::fs::write(&path, unhex(text)).unwrap(),
            "l" => symlink(text.replace('@', &root), &path).unwrap(),
            k => panic!("unknown tree entry {k}"),
        }
    }
    World { top, root }
}

/// No translation is read: every anchor here is built without one.
pub struct NoPaths;

impl AnchorPaths for NoPaths {
    fn expected_home(&self, _: &str, _: &[PyStr]) -> bool {
        false
    }
    fn relative_under(&self, _: &str, _: Option<&str>) -> Option<String> {
        None
    }
    fn inside(&self, _: &str, _: &str) -> bool {
        false
    }
}

pub fn cps(s: &str) -> PyStr {
    s.chars().map(u32::from).collect()
}

pub fn plain(items: &[String]) -> Paths {
    Paths {
        kind: Kind::Plain,
        items: items.iter().map(|s| cps(s)).collect(),
    }
}

/// No user is known by name.
pub fn nobody(_: &[u32]) -> UserHome {
    UserHome::Unknown
}

pub const GIT: GitFacts = GitFacts {
    release: Some((2, 54)),
    reads_compat: Some(true),
};

/// One `detect_path_drift` over the host, `cwd` the working directory.
#[allow(clippy::too_many_arguments)]
pub fn detect(
    flavour: Flavour,
    cwd: &str,
    home: Option<&str>,
    memo: &mut SkipMemo,
    body: &str,
    vp: &[String],
    ap: &[String],
    root: Option<&str>,
    anchor: Option<&dyn ReadAnchor>,
) -> Result<PathDriftReport, DriftError> {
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
    let home = home.map(cps);
    let mut drift = HostDrift::new(
        &rule,
        &env,
        home.as_deref(),
        &nobody,
        cwd.as_bytes(),
        memo,
        &NoPaths,
    );
    drift.detect(
        &cps(body),
        &plain(vp),
        &plain(ap),
        root.map(cps).as_deref(),
        anchor,
    )
}

/// The class a drift read raised, as the fixture names it.
pub fn class(e: &DriftError) -> String {
    match e {
        DriftError::Raised(Raised::Value(_)) => "ValueError".into(),
        DriftError::Raised(Raised::Os(_)) => "OSError".into(),
        DriftError::Raised(Raised::Index) => "IndexError".into(),
        DriftError::Raised(Raised::Other(name)) => name.clone(),
        DriftError::Raised(Raised::NotPorted) => "NotPorted".into(),
        DriftError::Scan(ScanError::Home(_)) => "RuntimeError".into(),
        DriftError::Scan(ScanError::Index(_)) => "IndexError".into(),
        DriftError::Scan(ScanError::NotPorted) => "NotPorted".into(),
    }
}

fn placed(v: Value, root: &str) -> Value {
    match v {
        Value::String(s) => Value::String(s.replace(root, "@")),
        Value::Array(a) => Value::Array(a.into_iter().map(|x| placed(x, root)).collect()),
        Value::Object(m) => {
            Value::Object(m.into_iter().map(|(k, x)| (k, placed(x, root))).collect())
        }
        other => other,
    }
}

/// The outcome as a row's `o`: the report with the root spelled `@`, or
/// the class raised.
pub fn outcome(r: &Result<PathDriftReport, DriftError>, root: &str) -> Value {
    match r {
        Ok(report) => placed(report_json(report), root),
        Err(e) => json!({ "raised": class(e) }),
    }
}
