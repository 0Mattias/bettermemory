//! Cases a plausible wrong `handler_write` fails: Python's whitespace in
//! the token, a joined session of "" taken as joined, an empty `why`
//! read as unknown, the refusal row recorded before an unknown rule
//! raises and without `capture_batch` when no batch was found, the policy
//! row recorded before the refusal, a capture payload, empty claims and
//! supersedes never checked, `follow_unsettled` asked only of an origin,
//! the acknowledged lists empty without their flag, the hint replaced in
//! place, a tuple status holding a list or a dict raising `TypeError`,
//! a corroboration that raises leaving the reject alone, and a tuple or
//! a dict keyed by False or 0.0 as `matches` read as the reference reads
//! them, and a `write` row's raise dropped where the reference raises it.

use bettermemory_core::durability::TransientMatch;
use bettermemory_core::event_recorder::PyException;
use bettermemory_core::handler_write::*;
use bettermemory_core::identity::Actor;
use bettermemory_core::origin_model::CapturedOrigin;
use bettermemory_core::policy::{check_overrides_with, PolicyRefusal};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records;
use bettermemory_core::store::exception::StoreException;
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::tool_handlers::SqliteFailure;
use bettermemory_core::unicode::cps;
use bettermemory_core::write_gates::{GateContext, Reject};

#[derive(Debug)]
struct B(PyStr);

impl CaptureBatchId for B {
    fn batch(&self) -> PyStr {
        self.0.clone()
    }
}

#[derive(Default)]
struct D {
    batch: Option<&'static str>,
    why: Option<&'static str>,
    joined: Option<&'static str>,
    origin: bool,
    forbid_force: bool,
    bump: Option<Result<Option<i128>, &'static str>>,
    calls: Vec<String>,
    rows: Vec<PyValue>,
    /// What `record` raises after it keeps the row.
    raises: Option<StoreException>,
}

impl WriteDeps for D {
    type Batch = B;
    type Caller = ();
    fn record(&mut self, _kind: &str, fields: PyValue) -> Result<(), StoreException> {
        self.rows.push(fields);
        self.raises.clone().map_or(Ok(()), Err)
    }
    fn limits(&self) -> WriteLimits {
        WriteLimits {
            max_content_bytes: 1000,
            ..WriteLimits::default()
        }
    }
    fn check_overrides(
        &self,
        tool: &str,
        force: bool,
        ack: &dyn Fn(&str) -> bool,
    ) -> Result<(), PolicyRefusal> {
        check_overrides_with(self.forbid_force, &[], &|_| false, tool, force, ack)
    }
    fn batch_for_token(&mut self, _token: &[u32]) -> (Option<B>, Option<PyStr>) {
        self.calls.push("batch_for_token".into());
        (self.batch.map(|b| B(cps(b))), self.why.map(cps))
    }
    fn joined_by(&mut self, _b: &B, _h: Option<&[u32]>, _s: &[u32]) -> Option<PyStr> {
        self.calls.push("joined_by".into());
        self.joined.map(cps)
    }
    fn current_harness_session(&mut self) -> Option<PyStr> {
        self.calls.push("current_harness_session".into());
        None
    }
    fn current_actor(&mut self) -> Option<Actor> {
        self.calls.push("current_actor".into());
        None
    }
    fn capture_origin(&mut self) -> Option<CapturedOrigin> {
        self.calls.push("capture_origin".into());
        self.origin
            .then(|| CapturedOrigin::new(records::Origin::default()))
    }
    fn follow_unsettled(&mut self, _o: &CapturedOrigin) -> bool {
        self.calls.push("follow_unsettled".into());
        false
    }
    fn payload_caller(&mut self, _p: &mut Payload<B, ()>) -> Result<(), Failure> {
        self.calls.push("payload_caller".into());
        Ok(())
    }
    fn validate_declared_claims(
        &mut self,
        _c: &[PyStr],
        _r: Option<&[u32]>,
        _s: &str,
        _f: Option<&[u32]>,
    ) -> Result<Vec<PyStr>, Failure> {
        self.calls.push("claims".into());
        Ok(Vec::new())
    }
    fn validate_declared_supersedes(&mut self, _ids: &[PyStr]) -> Result<Vec<PyValue>, Failure> {
        self.calls.push("supersedes".into());
        Ok(Vec::new())
    }
    fn record_corroboration(&mut self, _id: &[u32], _s: &[u32]) -> Result<Option<PyValue>, PyStr> {
        self.calls.push("record_corroboration".into());
        match self.bump.expect("a scripted bump") {
            Ok(n) => Ok(n.map(PyValue::int)),
            Err(e) => Err(cps(e)),
        }
    }
}

fn dict(items: &[(&str, PyValue)]) -> PyValue {
    PyValue::Dict(
        items
            .iter()
            .map(|(k, v)| (PyValue::str(k), v.clone()))
            .collect(),
    )
}

fn keys(v: &PyValue) -> Vec<String> {
    let PyValue::Dict(items) = v else {
        panic!("a dict")
    };
    items
        .iter()
        .map(|(k, _)| match k {
            PyValue::Str(s) => {
                String::from_utf16_lossy(&s.iter().map(|&c| c as u16).collect::<Vec<_>>())
            }
            _ => panic!("a str key"),
        })
        .collect()
}

#[test]
fn the_token_is_stripped_of_python_s_whitespace() {
    assert_eq!(
        token_of(&cps("capture:\u{1f}\u{1c}tok\u{3000}\u{85}")),
        Some(cps("tok"))
    );
    assert_eq!(token_of(&cps("capture:")), Some(Vec::new()));
    assert_eq!(token_of(&cps("Capture:tok")), None);
    assert_eq!(token_of(&cps(" capture:tok")), None);
}

#[test]
fn a_join_answered_as_the_empty_text_is_a_join() {
    let mut d = D {
        batch: Some("b"),
        joined: Some(""),
        ..D::default()
    };
    let got = admit_capture(&mut d, &cps("s"), &cps("t"), &[]).unwrap();
    assert!(matches!(got, Admission::Joined(c) if c.joined_by.is_empty()));
    assert!(d.rows.is_empty());
}

#[test]
fn an_empty_why_is_the_unknown_token_and_no_batch_names_no_batch() {
    let mut d = D {
        why: Some(""),
        ..D::default()
    };
    let Admission::Refused(r) = admit_capture(&mut d, &cps("s"), &cps("t"), &[]).unwrap() else {
        panic!("refused")
    };
    assert_eq!(r.get("rule"), Some(&PyValue::str(TOKEN_UNKNOWN)));
    assert_eq!(
        keys(&d.rows[0]),
        ["status", "scopes", "forced", "capture_rule"]
    );
    assert_eq!(d.calls, ["batch_for_token", "current_harness_session"]);
}

#[test]
fn a_session_mismatch_names_the_batch_and_an_unknown_rule_raises_after_its_row() {
    let mut d = D {
        batch: Some("b-9"),
        why: Some(BATCH_CLOSED),
        ..D::default()
    };
    let Admission::Refused(r) = admit_capture(&mut d, &cps("s"), &cps("t"), &[]).unwrap() else {
        panic!("refused")
    };
    assert_eq!(r.get("rule"), Some(&PyValue::str(SESSION_MISMATCH)));
    assert_eq!(d.rows[0].get("capture_batch"), Some(&PyValue::str("b-9")));
    let mut d = D {
        why: Some("capture_other"),
        ..D::default()
    };
    let got = admit_capture(&mut d, &cps("s"), &cps("t"), &[]);
    assert_eq!(got.unwrap_err(), Failure::Other(cps("KeyError")));
    assert_eq!(d.rows.len(), 1);
}

#[test]
fn the_policy_row_is_recorded_before_the_refusal_is_raised() {
    let mut d = D {
        forbid_force: true,
        ..D::default()
    };
    let flags = Flags {
        force: true,
        ..Flags::default()
    };
    let Err(Failure::Value(text)) = check_write_policy(&mut d, flags) else {
        panic!("refused")
    };
    assert!(text.starts_with(&cps(
        "policy_refused: memory_write was called with force=True"
    )));
    assert_eq!(
        d.rows[0].get("status"),
        Some(&PyValue::str("policy_refused"))
    );
    assert!(check_write_policy(&mut d, Flags::default()).is_ok());
}

fn call<'a>(
    source: &'a [u32],
    scopes: &'a [PyStr],
    content: &'a [u32],
    words: &'a [u32],
) -> WriteCall<'a> {
    WriteCall {
        content,
        scopes,
        confidence: words,
        source,
        category: &[],
    }
}

#[test]
fn empty_claims_and_supersedes_are_not_checked_and_follow_asks_only_an_origin() {
    let (src, scopes, body, medium) = (
        cps("explicit-statement"),
        vec![cps("global")],
        cps("one two three"),
        cps("medium"),
    );
    let mut c = call(&src, &scopes, &body, &medium);
    let fact = cps("fact");
    c.category = &fact;
    let mut d = D::default();
    let p = write_payload(&mut d, c, None, Some(&[]), Some(&[])).unwrap();
    assert!(p.claims.is_none() && p.links.is_none());
    assert_eq!(d.calls, ["capture_origin", "current_actor"]);
    let mut d = D {
        origin: true,
        ..D::default()
    };
    write_payload(&mut d, c, None, Some(&[cps("x")]), None).unwrap();
    assert_eq!(
        d.calls,
        [
            "capture_origin",
            "follow_unsettled",
            "current_actor",
            "claims"
        ]
    );
}

#[test]
fn a_capture_source_passes_only_with_its_batch() {
    let (src, scopes, body, medium, fact) = (
        cps("capture:abc"),
        vec![cps("global")],
        cps("one two three"),
        cps("medium"),
        cps("fact"),
    );
    let mut c = call(&src, &scopes, &body, &medium);
    c.category = &fact;
    let mut d = D::default();
    assert!(matches!(
        write_payload(&mut d, c, None, None, None),
        Err(Failure::Value(_))
    ));
    assert!(d.calls.is_empty());
    let captured = CaptureWrite {
        batch: B(cps("b")),
        harness_session: None,
        server_session: None,
        joined_by: cps("bridge"),
        review: None,
    };
    let p = write_payload(&mut d, c, Some(captured), None, None).unwrap();
    assert_eq!(p.checked.source, records::Source::Inferred);
    assert!(p.capture.is_some());
}

#[test]
fn an_acknowledged_list_needs_both_its_flag_and_its_hits() {
    let mut gc = GateContext::new(cps("b"), Vec::new(), cps("fact"));
    let on = Flags {
        acknowledge_transient: true,
        force: true,
        ..Flags::default()
    };
    assert!(commit_args(&gc, on).acknowledged.is_empty());
    gc.transient_hits.push(TransientMatch {
        marker: cps("today"),
        snippet: cps("s"),
    });
    assert!(commit_args(&gc, Flags::default()).acknowledged.is_empty());
    let got = commit_args(&gc, on);
    assert_eq!(got.acknowledged, vec![cps("today")]);
    assert!(got.forced);
}

#[test]
fn the_capture_hint_replaces_in_place_or_appends() {
    let mut r = dict(&[
        ("hint", PyValue::str("x")),
        ("status", PyValue::str("duplicate")),
    ]);
    capture_refusal_hint(&mut r).unwrap();
    assert_eq!(keys(&r), ["hint", "status"]);
    assert_ne!(r.get("hint"), Some(&PyValue::str("x")));
    let mut r = dict(&[("status", PyValue::str("previously_removed"))]);
    capture_refusal_hint(&mut r).unwrap();
    assert_eq!(keys(&r), ["status", "hint"]);
    let mut r = dict(&[("status", PyValue::str("committed"))]);
    capture_refusal_hint(&mut r).unwrap();
    assert_eq!(keys(&r), ["status"]);
}

#[test]
fn a_tuple_status_raises_only_when_it_holds_a_list_or_a_dict() {
    let unhashable = [
        PyValue::Tuple(vec![PyValue::List(vec![])]),
        PyValue::Tuple(vec![PyValue::Dict(vec![])]),
        PyValue::Tuple(vec![
            PyValue::str("x"),
            PyValue::Tuple(vec![PyValue::int(1), PyValue::List(vec![])]),
        ]),
    ];
    for status in unhashable {
        let mut r = dict(&[("status", status), ("hint", PyValue::str("kept"))]);
        assert_eq!(
            capture_refusal_hint(&mut r),
            Err(Failure::Other(cps("TypeError")))
        );
    }
    let hashable = [
        PyValue::Tuple(vec![PyValue::str("duplicate")]),
        PyValue::Tuple(vec![
            PyValue::str("x"),
            PyValue::Tuple(vec![PyValue::str("y")]),
        ]),
        PyValue::Tuple(vec![]),
    ];
    for status in hashable {
        let mut r = dict(&[("status", status), ("hint", PyValue::str("kept"))]);
        let before = r.clone();
        capture_refusal_hint(&mut r).unwrap();
        assert_eq!(r, before);
    }
}

fn bumped(matches: PyValue) -> Option<PyValue> {
    let mut d = D {
        bump: Some(Ok(Some(3))),
        ..D::default()
    };
    let mut r = Reject {
        response: dict(&[("status", PyValue::str("duplicate")), ("matches", matches)]),
        event_kwargs: vec![("status", PyValue::str("duplicate"))],
    };
    assert_eq!(
        corroborate_duplicate(&mut d, &cps("s"), &mut r).unwrap(),
        None
    );
    r.event_kwargs
        .iter()
        .find(|(k, _)| *k == "corroborated_id")
        .map(|(_, v)| v.clone())
}

#[test]
fn every_shape_of_matches_reads_the_top_match_as_the_reference_does() {
    let top = |id: &str| dict(&[("id", PyValue::str(id))]);
    assert_eq!(
        bumped(PyValue::Tuple(vec![top("01T")])),
        Some(PyValue::str("01T"))
    );
    assert_eq!(
        bumped(PyValue::Dict(vec![(PyValue::Bool(false), top("01F"))])),
        Some(PyValue::str("01F"))
    );
    assert_eq!(
        bumped(PyValue::Dict(vec![(PyValue::Float(0.0), top("01Z"))])),
        Some(PyValue::str("01Z"))
    );
    assert_eq!(bumped(PyValue::Float(0.0)), None);
    assert_eq!(bumped(PyValue::Dict(vec![])), None);
}

fn reject() -> Reject {
    let m = PyValue::List(vec![dict(&[("id", PyValue::str("01A"))])]);
    Reject {
        response: dict(&[("status", PyValue::str("duplicate")), ("matches", m)]),
        event_kwargs: vec![("status", PyValue::str("duplicate"))],
    }
}

#[test]
fn a_bump_that_raises_leaves_the_reject_alone() {
    let mut d = D {
        bump: Some(Err("busy")),
        ..D::default()
    };
    let mut r = reject();
    let warning = corroborate_duplicate(&mut d, &cps("s"), &mut r).unwrap();
    assert_eq!(
        warning,
        Some(cps("corroboration bump for 01A failed: busy"))
    );
    assert_eq!(r, reject());
}

#[test]
fn a_session_that_counted_already_gets_only_the_false_mark() {
    let mut d = D {
        bump: Some(Ok(None)),
        ..D::default()
    };
    let mut r = reject();
    assert_eq!(
        corroborate_duplicate(&mut d, &cps("s"), &mut r).unwrap(),
        None
    );
    assert_eq!(
        keys(&r.response),
        ["status", "matches", "corroboration_recorded"]
    );
    assert_eq!(r.event_kwargs.len(), 1);
    let mut d = D {
        bump: Some(Ok(Some(4))),
        ..D::default()
    };
    let mut r = reject();
    corroborate_duplicate(&mut d, &cps("s"), &mut r).unwrap();
    assert_eq!(r.response.get("corroborations"), Some(&PyValue::int(4)));
    assert_eq!(r.event_kwargs[1], ("corroborated_id", PyValue::str("01A")));
}

#[test]
fn the_acknowledgeable_statuses_are_the_three() {
    assert_eq!(
        ACKNOWLEDGEABLE,
        ["scope_mismatch", "transient_warning", "user_claim_warning"]
    );
    assert!(!ACKNOWLEDGEABLE.contains(&"credential_warning"));
}

/// `database is locked` as the store raises it.
fn locked() -> StoreException {
    let mut e = StoreException::from(PyException {
        class: "OperationalError".into(),
        message: cps("database is locked"),
    });
    e.sqlite_code = Some(5);
    e
}

#[test]
fn a_write_row_that_raises_is_raised_in_place_of_the_refusal() {
    let busy = Err(Failure::Sqlite(SqliteFailure {
        code: Some(5),
        text: cps("database is locked"),
    }));
    // The capture's refusal row.
    let mut d = D {
        why: Some(BATCH_CLOSED),
        raises: Some(locked()),
        ..D::default()
    };
    let got = admit_capture(&mut d, &cps("s"), &cps("t"), &[]).map(|_| ());
    assert_eq!(got, busy);
    assert_eq!(d.rows.len(), 1);
    // The policy's refusal row: the store's raise, not the policy text.
    let mut d = D {
        forbid_force: true,
        raises: Some(locked()),
        ..D::default()
    };
    let flags = Flags {
        force: true,
        ..Flags::default()
    };
    assert_eq!(check_write_policy(&mut d, flags), busy);
    assert_eq!(d.rows.len(), 1);
    // A ValueError subclass the store raises is refused with its text.
    let mut d = D {
        forbid_force: true,
        raises: Some(StoreException::from(PyException {
            class: "StoreVersionError".into(),
            message: cps("a later writer"),
        })),
        ..D::default()
    };
    assert_eq!(
        check_write_policy(&mut d, flags),
        Err(Failure::Value(cps("a later writer")))
    );
}
