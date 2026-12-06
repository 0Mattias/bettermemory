//! The cases of `membership_migrate::probe` that need no store, so they
//! run on every target, Windows included: `read_probe`'s decision (a path
//! below a repository's root read LIVE at the root, an error the OS could
//! not answer read as GONE, with the Windows codes of `path_gone`), and
//! `_probe_all`'s threads over a run whose model is the recording fake of
//! `gen_membership_core` (`common::membership_core`): every answer kept
//! and the first error in job order passed out, and a path holding a lone
//! surrogate kept apart on the board from a path spelling it, while both
//! reads are in flight at once.

mod common;
#[path = "common/membership_model.rs"]
mod membership_model;
#[path = "common/migrate_probe.rs"]
mod migrate_probe;
#[path = "common/migrate_run.rs"]
mod migrate_run;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use bettermemory_core::fsdata::PyErr;
use bettermemory_core::gitfile_rule::probe::{path_gone, Errno, Raised as StatError};
use bettermemory_core::membership::{Error, LivenessSeam, Membership, Options};
use bettermemory_core::membership_migrate::{read_probe, ProbeReads, Run};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::unicode::cps;
use common::membership_core::Fake;
use migrate_probe::{board, t, Machine, Reads, Tables};
use serde_json::{json, Value};

/// A run over an empty recording store at machine `M1`.
fn run() -> Run<Fake> {
    let now = common::written::instant("2026-01-02T03:04:05Z");
    let model = Membership::new(
        Fake::new(BTreeMap::new(), None, false),
        cps("M1"),
        Options {
            liveness: LivenessSeam::Given(Box::new(|_, _| cps("missing"))),
            token_writer: None,
            now: Box::new(move || now),
            session: None,
        },
    );
    Run::new(
        model,
        migrate_run::identity("M1"),
        Rc::new(move || now),
        false,
        false,
    )
    .unwrap_or_else(|_| panic!("the run"))
}

fn machine(case: &Value) -> Machine {
    Machine::of(case, Rc::new(RefCell::new(Vec::new())))
}

fn repo(root: &str) -> Value {
    json!({"s": "repo", "kind": "primary", "root": root, "common": format!("{root}/.git"),
           "ts": "skipped:policy"})
}

fn reads(capture: Value, real: &str) -> Reads {
    let mut tables = Tables::of(&json!({}));
    tables.capture.insert("/p".into(), capture);
    tables.realpath.insert("/p".into(), real.into());
    Reads {
        tables: Arc::new(tables),
        log: Arc::new(Mutex::new(Vec::new())),
    }
}

#[test]
fn a_path_below_the_root_is_replaced_at_the_root_only() {
    let below = reads(repo("/r"), "/r/p");
    let at = |at_root| {
        t(&read_probe(&below, &cps("/p"), at_root)
            .expect("probe")
            .state)
    };
    assert_eq!(at(true), "replaced");
    assert_eq!(at(false), "live");
    let linked = reads(repo("/r"), "/r");
    let p = read_probe(&linked, &cps("/p"), true).expect("probe");
    assert_eq!(t(&p.state), "live", "a link to the root is at the root");
    let folder = reads(
        json!({"s": "outside", "kind": "folder", "root": "/f"}),
        "/f",
    );
    assert_eq!(
        t(&read_probe(&folder, &cps("/p"), true).expect("probe").state),
        "live"
    );
    let bare = reads(json!({"s": "outside", "kind": "bare", "root": "/p"}), "/p");
    assert_eq!(
        t(&read_probe(&bare, &cps("/p"), true).expect("probe").state),
        "replaced"
    );
}

#[test]
fn gone_only_where_the_os_says_nothing_is_there() {
    let os = |class, errno, winerror| StatError::Os {
        class,
        errno,
        winerror,
    };
    struct One(StatError, Reads);
    impl ProbeReads for One {
        fn stat(&self, _: &[u32]) -> Result<(), StatError> {
            Err(self.0)
        }
        fn capture(
            &self,
            p: &[u32],
        ) -> Result<bettermemory_core::capture::Capture, bettermemory_core::membership_lines::Raised>
        {
            self.1.capture(p)
        }
        fn realpath(
            &self,
            p: &[u32],
        ) -> Result<PyStr, bettermemory_core::membership_lines::Raised> {
            self.1.realpath(p)
        }
    }
    for (e, gone) in [
        (os(PyErr::FileNotFound, Errno::Enoent, None), true),
        (os(PyErr::NotADirectory, Errno::Enotdir, None), true),
        (os(PyErr::Os, Errno::Eloop, None), true),
        (os(PyErr::Os, Errno::Enametoolong, None), true),
        (StatError::Value, true),
        (os(PyErr::Os, Errno::Other, None), false),
        (os(PyErr::Permission, Errno::Other, None), false),
        (os(PyErr::Timeout, Errno::Other, None), false),
        (os(PyErr::Os, Errno::Other, Some(3)), true),
        (os(PyErr::FileNotFound, Errno::Enoent, Some(5)), false),
    ] {
        assert_eq!(path_gone(e), gone, "{e:?}");
        let one = One(
            e,
            Reads {
                tables: Arc::new(Tables::of(&json!({}))),
                log: Arc::new(Mutex::new(Vec::new())),
            },
        );
        let p = read_probe(&one, &cps("/p"), true).expect("probe");
        assert_eq!(
            t(&p.state),
            if gone { "gone" } else { "unreachable" },
            "{e:?}"
        );
        assert!(p.capture.is_none());
    }
}

#[test]
fn a_batch_without_a_store_keeps_every_answer_and_passes_out_the_first_error() {
    let m = machine(&json!({
        "capture": {"/x": "raise_lookup", "/y": "raise", "/a": repo("/a")},
        "stat": {"/g": ["FileNotFoundError", "ENOENT"]},
    }));
    let (mut r, b) = (run(), board());
    let jobs: Vec<_> = ["/x", "/a/", "/y", "/c", "/g", "/a"]
        .into_iter()
        .map(|p| (cps(p), true))
        .collect();
    match r.probe_all(&b, &m, &jobs) {
        Err(Error::Raised(e)) => assert_eq!(e.class, "LookupError"),
        _ => panic!("the first error in job order"),
    }
    let kept: BTreeMap<String, String> = r
        .probed
        .iter()
        .map(|((p, _), probe)| (t(p), t(&probe.state)))
        .collect();
    let want: BTreeMap<String, String> = [("/a", "live"), ("/c", "replaced"), ("/g", "gone")]
        .into_iter()
        .map(|(p, s)| (p.to_owned(), s.to_owned()))
        .collect();
    assert_eq!(kept, want);
    assert_eq!(m.handed.borrow().len(), 5, "each normal form read once");
}

#[test]
fn a_lone_surrogate_and_its_spelling_are_read_apart_at_once() {
    // Both captures are held, so the two reads are in flight together
    // whichever thread takes which: two paths sharing a board key would
    // share one read and one answer.
    let surrogate = vec![u32::from('/'), 0xDC80];
    let spelled = cps("/\\x{dc80}");
    let m = machine(&json!({"capture": {
        t(&surrogate): {"s": "repo", "kind": "primary", "root": "/s", "hold_ms": 300},
        t(&spelled): {"s": "outside", "hold_ms": 300},
    }}));
    let (mut r, b) = (run(), board());
    r.probe_all(
        &b,
        &m,
        &[(surrogate.clone(), false), (spelled.clone(), false)],
    )
    .expect("probe_all");
    let state = |p: &PyStr| t(&r.probed.get(&(p.clone(), false)).expect("kept").state);
    assert_eq!(state(&surrogate), "live");
    assert_eq!(state(&spelled), "replaced");
    let captured: Vec<Value> = m
        .drain()
        .into_iter()
        .filter(|v| v[0] == "capture")
        .collect();
    assert_eq!(
        captured.len(),
        2,
        "each path read by its own read: {captured:?}"
    );
}
