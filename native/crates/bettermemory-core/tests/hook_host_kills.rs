//! Plausible wrong builds of `hook_host` that the golden rows could miss:
//! the published caller not passed to the recorder's closures, the
//! worktree root of another capture, a raise swallowed by `record`, a
//! row written after a kept raise, a measurement failure raised,
//! suppression ignored, a raise lost with the recorder that kept it, and
//! `settle_shown`, `settle_unused` and `review_unanswered` going on after
//! a failed row.

mod common;

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use bettermemory_core::event_hook::HookScope;
use bettermemory_core::event_recorder::{EventActor, EventSink, PyException};
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::githead::signature::{First, Signature};
use bettermemory_core::hook_host::{capture_root_over, origin_for_over, HookRecorder, Kept};
use bettermemory_core::identity::{Caller, Published, Workspace};
use bettermemory_core::origin_cache::CaptureSignature;
use bettermemory_core::origin_capture::{clear_origin_cache, CaptureReads, Error};
use bettermemory_core::origin_git::{Remote, Root};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall_settle::{
    self as rs, Key, Recorder, RecorderSpec, Sessions, SettleError, Shown,
};
use bettermemory_core::unicode::cps;
use common::settle::{dt, Fakes, Proxy, REPLY, T};
use serde_json::json;

/// Reads with a declaration and a process directory; every root is the
/// directory probed.
struct Reads {
    decl: Option<PyStr>,
}

impl CaptureReads for Reads {
    fn declaration(&mut self) -> Result<Option<(PyStr, PyStr)>, Error> {
        Ok(self.decl.clone().map(|d| (d, cps("env"))))
    }
    fn process_cwd(&mut self) -> Result<Option<PyStr>, Error> {
        Ok(Some(cps("/k/proc")))
    }
    fn realpath(&mut self, path: &[u32]) -> Result<Option<PyStr>, Error> {
        Ok(Some(path.to_vec()))
    }
    fn flavour(&self) -> Flavour {
        Flavour::Posix
    }
    fn monotonic(&mut self) -> f64 {
        1.0
    }
    fn wall(&mut self) -> f64 {
        1.0
    }
    fn signature(&mut self, _: &[u32], _: bool) -> Result<CaptureSignature, Error> {
        Ok(CaptureSignature {
            base: Signature {
                first: First::GitDir(b"k".to_vec()),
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
    fn probe_worktree_root(&mut self, cwd: &[u32]) -> Result<Root, Error> {
        Ok((Some(cwd.to_vec()), false, None))
    }
    fn remote_url_and_alternates(&mut self, _: &[u32]) -> Result<Remote, Error> {
        Ok((None, Vec::new(), false))
    }
    fn branch(&mut self, _: &[u32]) -> Result<Option<PyStr>, Error> {
        Ok(None)
    }
}

/// The rows a recorder holds: each kind with its payload.
type RowList = Rc<RefCell<Vec<(PyStr, Option<PyValue>)>>>;

/// The kinds and roots of the rows written; the `fail`th call raising.
#[derive(Clone, Default)]
struct Rows(RowList, usize);

impl EventSink for Rows {
    fn record_event(
        &mut self,
        kind: &[u32],
        _: PyValue,
        _: EventActor,
        _: Option<bool>,
        _: Option<u32>,
        _: Option<f64>,
        fields: Vec<(PyStr, PyValue)>,
    ) -> Result<(), PyException> {
        let root = fields
            .into_iter()
            .find(|(k, _)| *k == cps("worktree_root"))
            .map(|(_, v)| v);
        self.0.borrow_mut().push((kind.to_vec(), root));
        if self.0.borrow().len() == self.1 {
            return Err(PyException {
                class: "OperationalError".into(),
                message: cps("database is locked"),
            });
        }
        Ok(())
    }
}

type Capture = Box<dyn FnMut(&Published) -> Result<Option<PyStr>, PyException>>;

fn spec<'a>(sid: &'a [u32], own: Option<&'a [u32]>) -> RecorderSpec<'a> {
    RecorderSpec {
        session_id: sid,
        enabled: true,
        worktree_root: own,
        triggered_from: &[],
    }
}

/// A recorder over `rows` whose declaration is the published caller's
/// and whose capture answers the published caller's path.
fn recorder<'a>(
    rows: Rows,
    published: &'a Published,
    scope: HookScope,
    kept: Kept,
    said: Rc<RefCell<Vec<PyStr>>>,
) -> HookRecorder<'a, Rows, Capture> {
    let decl = |p: &Published| p.current().and_then(|c| c.workspace.path.clone());
    HookRecorder::new(
        &spec(&cps("S"), Some(&cps("/k/own"))),
        rows,
        Box::new(move |p: &Published| Ok(decl(p).map(|d| (d, cps("header"))))),
        Box::new(move |p: &Published| {
            Ok(decl(p).map(|mut d| {
                d.extend(cps("/root"));
                d
            }))
        }),
        scope,
        published,
        Box::new(move |m| {
            said.borrow_mut().push(m);
            Ok(())
        }),
        kept,
    )
}

fn declaring(path: &str) -> Published {
    let mut published = Published::default();
    let _ = published.publish(Caller {
        workspace: Workspace {
            path: Some(cps(path)),
            source: cps("header"),
        },
        ..Caller::default()
    });
    published
}

fn use_row() -> Vec<(PyValue, PyValue)> {
    vec![(PyValue::str("ids"), PyValue::List(vec![PyValue::str("m1")]))]
}

#[test]
fn the_published_caller_reaches_the_declaration_and_the_capture() {
    let rows = Rows::default();
    let declared = declaring("/k/ws");
    let mut r = recorder(
        rows.clone(),
        &declared,
        HookScope::new(),
        Kept::new(),
        Rc::default(),
    );
    r.try_record("use", use_row()).unwrap();
    let plain = Published::default();
    let mut r = recorder(
        rows.clone(),
        &plain,
        HookScope::new(),
        Kept::new(),
        Rc::default(),
    );
    r.try_record("use", use_row()).unwrap();
    let roots: Vec<_> = rows.0.borrow().iter().map(|(_, r)| r.clone()).collect();
    assert_eq!(
        roots,
        [
            Some(PyValue::str("/k/ws/root")),
            Some(PyValue::str("/k/own"))
        ]
    );
}

#[test]
fn a_posted_cwd_is_the_root_captured_not_the_declaration_or_the_process() {
    clear_origin_cache();
    let mut reads = Reads {
        decl: Some(cps("/k/ws")),
    };
    let posted = cps("/k/posted");
    assert_eq!(
        capture_root_over(Some(&posted), &mut reads),
        Ok(Some(posted.clone()))
    );
    assert_eq!(capture_root_over(None, &mut reads), Ok(Some(cps("/k/ws"))));
    let found = origin_for_over(Some(&posted), &mut reads).unwrap();
    assert_eq!(found.origin.source, Some(cps("process-cwd")));
    let mut none = Reads { decl: None };
    assert_eq!(capture_root_over(None, &mut none), Ok(Some(cps("/k/proc"))));
    clear_origin_cache();
}

#[test]
fn record_keeps_the_raise_and_writes_nothing_after_it() {
    let rows = Rows(Rc::default(), 2);
    let published = Published::default();
    let kept = Kept::new();
    let said = Rc::default();
    let mut r = recorder(
        rows.clone(),
        &published,
        HookScope::new(),
        kept.clone(),
        said,
    );
    r.record("use", use_row());
    r.record("use", use_row());
    r.record("use", use_row());
    assert_eq!(rows.0.borrow().len(), 2, "no row after the raise");
    let again = r.try_record("turn_audited", vec![]).unwrap_err();
    assert_eq!(again.class, "OperationalError");
    assert_eq!(
        rows.0.borrow().len(),
        2,
        "try_record after the raise writes nothing"
    );
    let e = r.take_error().expect("the raise is kept");
    assert_eq!(
        (e.class.as_str(), e.message),
        ("OperationalError", cps("database is locked"))
    );
    assert!(r.take_error().is_none(), "taken once");
    assert!(kept.take().is_none(), "the slot is the recorder's");
}

#[test]
fn the_raise_outlives_the_recorder_that_kept_it() {
    let kept = Kept::new();
    let published = Published::default();
    {
        let mut r = recorder(
            Rows(Rc::default(), 1),
            &published,
            HookScope::new(),
            kept.clone(),
            Rc::default(),
        );
        r.record("use", use_row());
    }
    assert_eq!(
        kept.take().map(|e| e.class),
        Some("OperationalError".into())
    );
}

#[test]
fn a_measurement_row_failure_is_warned_and_swallowed() {
    let rows = Rows(Rc::default(), 1);
    let published = Published::default();
    let said: Rc<RefCell<Vec<PyStr>>> = Rc::default();
    let mut r = recorder(
        rows.clone(),
        &published,
        HookScope::new(),
        Kept::new(),
        said.clone(),
    );
    assert_eq!(r.try_record("tool_latency", vec![]), Ok(()));
    assert!(r.take_error().is_none());
    r.try_record("use", use_row()).unwrap();
    assert_eq!(
        rows.0.borrow().len(),
        2,
        "the state row after it is written"
    );
    assert_eq!(
        *said.borrow(),
        [cps("event tool_latency not recorded: database is locked")]
    );
}

#[test]
fn a_state_row_failure_is_warned_then_raised() {
    let published = Published::default();
    let said: Rc<RefCell<Vec<PyStr>>> = Rc::default();
    let mut r = recorder(
        Rows(Rc::default(), 1),
        &published,
        HookScope::new(),
        Kept::new(),
        said.clone(),
    );
    assert!(r.try_record("use", use_row()).is_err());
    assert_eq!(
        *said.borrow(),
        [cps(
            "state row use not recorded, the call fails: OperationalError: database is locked"
        )]
    );
}

#[test]
fn a_failing_logger_raises_what_it_raised() {
    let published = Published::default();
    let mut r = HookRecorder::new(
        &spec(&cps("S"), None),
        Rows(Rc::default(), 1),
        Box::new(|_: &Published| Ok(None)),
        |_: &Published| -> Result<Option<PyStr>, PyException> { Ok(None) },
        HookScope::new(),
        &published,
        Box::new(|_| {
            Err(PyException {
                class: "RuntimeError".into(),
                message: cps("the handler"),
            })
        }),
        Kept::new(),
    );
    let e = r.try_record("tool_latency", vec![]).unwrap_err();
    assert_eq!(
        (e.class.as_str(), e.message),
        ("RuntimeError", cps("the handler"))
    );
}

#[test]
fn suppression_writes_nothing_and_reads_no_declaration() {
    let rows = Rows::default();
    let published = Published::default();
    let scope = HookScope::new().suppressed(|s| *s);
    let mut r = HookRecorder::new(
        &spec(&cps("S"), None),
        rows.clone(),
        Box::new(|_: &Published| panic!("the declaration is not read")),
        |_: &Published| -> Result<Option<PyStr>, PyException> { panic!("no capture") },
        scope,
        &published,
        Box::new(|_| Ok(())),
        Kept::new(),
    );
    assert!(r.suppressed());
    assert_eq!(r.try_record("use", use_row()), Ok(()));
    r.record("tool_latency", vec![]);
    assert!(rows.0.borrow().is_empty());
    // A keyword bound twice raises before the switch is read.
    let e = r
        .try_record("use", vec![(PyValue::str("kind"), PyValue::None)])
        .unwrap_err();
    assert_eq!(e.class, "TypeError");
    let e = r
        .try_record("use", vec![(PyValue::int(1), PyValue::None)])
        .unwrap_err();
    assert_eq!(e.class, "TypeError", "the first raise again");
}

fn shown_case() -> serde_json::Value {
    let body = "Run the integration suite with pytest fixtures for the database setup.";
    json!({
        "seg": {"at": T, "n": 4, "by": {"m1": ["brief", "E1"], "m2": ["recall", null]}},
        "bodies": {"m1": body, "m2": body},
        "closed": {"at": T, "n": 2, "by": {"m1": ["brief", "E1"], "m2": ["recall", null]}},
        "ev": [{"kind": "review_issued", "ts": "2026-01-01T12:00:05.000Z", "session": "S",
                "review_id": "01HZZZZZZZZZZZZZZZZZZZZZZA"}],
    })
}

fn logged(shared: &RefCell<Fakes<'_>>, what: &str) -> usize {
    shared
        .borrow()
        .log
        .iter()
        .filter(|e| matches!(e, PyValue::List(items) if items.first() == Some(&PyValue::str(what))))
        .count()
}

#[test]
fn settle_shown_stops_at_a_failed_use_row() {
    let case = shown_case();
    let shared = RefCell::new(Fakes::new(&case));
    let rows = Rows(Rc::default(), 1);
    let published = Published::default();
    let kept = Kept::new();
    let mut r = recorder(
        rows.clone(),
        &published,
        HookScope::new(),
        kept.clone(),
        Rc::default(),
    );
    let (sid, reply, now) = (cps("S"), cps(REPLY), dt(T));
    let answer = rs::settle_shown(
        &mut Proxy(&shared),
        &mut r,
        &mut Proxy(&shared),
        &Shown {
            session_id: &sid,
            assistant_response: &reply,
            sessions: &[],
            harness: None,
            exclude: &[],
            prompt_id: None,
            client_model: None,
            now: &now,
        },
    );
    assert_eq!(answer, Err(SettleError::Recorded));
    assert_eq!(rows.0.borrow().len(), 1, "no use row after the failed one");
    assert_eq!(logged(&shared, "settled"), 0, "nothing noted settled");
    assert_eq!(
        kept.take().map(|e| e.class),
        Some("OperationalError".into())
    );
}

struct NoJoins;

impl Sessions for NoJoins {
    fn joined_sessions(&mut self, _: &[PyValue], _: &[u32], _: Option<&[u32]>) -> BTreeSet<PyStr> {
        BTreeSet::new()
    }
}

#[test]
fn settle_unused_stops_at_a_failed_row_and_its_raise_survives() {
    let case = shown_case();
    let shared = RefCell::new(Fakes::new(&case));
    let rows = Rows(Rc::default(), 1);
    let published = Published::default();
    let kept = Kept::new();
    let key: Key = (cps("claude-code"), cps("S"));
    let answer = rs::settle_unused(
        &mut Proxy(&shared),
        &mut Proxy(&shared),
        &mut NoJoins,
        &key,
        &dt(T),
        None,
        &cps("stop_hook"),
        true,
        |_| {
            recorder(
                rows.clone(),
                &published,
                HookScope::new(),
                kept.clone(),
                Rc::default(),
            )
        },
    );
    assert_eq!(answer, Err(SettleError::Recorded));
    assert_eq!(rows.0.borrow().len(), 1);
    assert!(
        kept.take().is_some(),
        "the recorder was dropped, its raise was not"
    );
}

#[test]
fn review_unanswered_notes_no_roots_after_a_failed_row() {
    let case = shown_case();
    let shared = RefCell::new(Fakes::new(&case));
    let published = Published::default();
    let mut r = recorder(
        Rows(Rc::default(), 1),
        &published,
        HookScope::new(),
        Kept::new(),
        Rc::default(),
    );
    let sessions: BTreeSet<PyStr> = [cps("S")].into_iter().collect();
    let answer = rs::review_unanswered(
        &mut Proxy(&shared),
        &mut r,
        &mut Proxy(&shared),
        &cps("S"),
        &sessions,
        &dt(T),
        None,
        &dt(T),
        |_| (true, false),
    );
    assert_eq!(answer, Err(SettleError::Recorded));
    assert_eq!(logged(&shared, "roots"), 0);
    assert_eq!(
        r.take_error().map(|e| e.class),
        Some("OperationalError".into())
    );
}
