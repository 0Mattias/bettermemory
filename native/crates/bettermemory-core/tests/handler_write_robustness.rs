//! Hostile input to `handler_write`'s leaves: a token of millions of
//! whitespace code points, a million scopes on a refusal row, a hundred
//! thousand hits on each list of the commit, a dict of a hundred thousand
//! keys for the hint and a match list of a million entries; no panic, and
//! time that grows with the input, not faster.

mod timing;

use bettermemory_core::durability::TransientMatch;
use bettermemory_core::handler_write::*;
use bettermemory_core::identity::Actor;
use bettermemory_core::origin_model::CapturedOrigin;
use bettermemory_core::policy::PolicyRefusal;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::cps;
use bettermemory_core::write_gates::{GateContext, Reject};

struct B;

impl CaptureBatchId for B {
    fn batch(&self) -> PyStr {
        cps("b")
    }
}

struct D(usize);

impl WriteDeps for D {
    type Batch = B;
    type Caller = ();
    fn record(
        &mut self,
        _kind: &str,
        _fields: PyValue,
    ) -> Result<(), bettermemory_core::store::exception::StoreException> {
        self.0 += 1;
        Ok(())
    }
    fn limits(&self) -> WriteLimits {
        WriteLimits::default()
    }
    fn check_overrides(
        &self,
        _t: &str,
        _f: bool,
        _a: &dyn Fn(&str) -> bool,
    ) -> Result<(), PolicyRefusal> {
        Ok(())
    }
    fn batch_for_token(&mut self, _token: &[u32]) -> (Option<B>, Option<PyStr>) {
        (Some(B), None)
    }
    fn joined_by(&mut self, _b: &B, _h: Option<&[u32]>, _s: &[u32]) -> Option<PyStr> {
        None
    }
    fn current_harness_session(&mut self) -> Option<PyStr> {
        None
    }
    fn current_actor(&mut self) -> Option<Actor> {
        None
    }
    fn capture_origin(&mut self) -> Option<CapturedOrigin> {
        None
    }
    fn follow_unsettled(&mut self, _o: &CapturedOrigin) -> bool {
        false
    }
    fn payload_caller(&mut self, _p: &mut Payload<B, ()>) -> Result<(), Failure> {
        Ok(())
    }
    fn validate_declared_claims(
        &mut self,
        c: &[PyStr],
        _r: Option<&[u32]>,
        _s: &str,
        _f: Option<&[u32]>,
    ) -> Result<Vec<PyStr>, Failure> {
        Ok(c.to_vec())
    }
    fn validate_declared_supersedes(&mut self, _ids: &[PyStr]) -> Result<Vec<PyValue>, Failure> {
        Ok(Vec::new())
    }
    fn record_corroboration(&mut self, _id: &[u32], _s: &[u32]) -> Result<Option<PyValue>, PyStr> {
        Ok(Some(PyValue::Int(
            "170141183460469231731687303715884105727".into(),
        )))
    }
}

#[test]
fn a_token_of_millions_of_spaces_strips_in_linear_time() {
    let token = |n: usize| {
        let mut s = cps("capture:");
        s.extend(std::iter::repeat_n(0x3000, n));
        s.push(u32::from(b'x'));
        s.extend(std::iter::repeat_n(0x1f, n));
        s
    };
    assert_eq!(token_of(&token(3_000_000)), Some(cps("x")));
    let (small, large) = (token(100_000), token(1_000_000));
    timing::grows_within(
        "token_of: 100,000 and 1,000,000 spaces",
        timing::TENFOLD,
        &mut || timing::once(|| token_of(&small)),
        &mut || timing::once(|| token_of(&large)),
    );
}

#[test]
fn a_refusal_row_carries_a_million_scopes() {
    let scopes: Vec<PyStr> = (0..1_000_000).map(|i| cps(&format!("s{i}"))).collect();
    let mut d = D(0);
    let got = admit_capture(&mut d, &cps("s"), &cps("t"), &scopes).unwrap();
    assert!(matches!(got, Admission::Refused(_)));
    assert_eq!(d.0, 1);
}

#[test]
fn the_commit_lists_grow_linearly() {
    let gc = |n: usize| {
        let mut gc = GateContext::new(cps("b"), Vec::new(), cps("fact"));
        gc.transient_hits = (0..n)
            .map(|i| TransientMatch {
                marker: cps(&format!("m{i}")),
                snippet: cps("s"),
            })
            .collect();
        gc
    };
    let on = Flags {
        acknowledge_transient: true,
        ..Flags::default()
    };
    let (small, large) = (gc(10_000), gc(100_000));
    assert_eq!(commit_args(&large, on).acknowledged.len(), 100_000);
    timing::grows_within(
        "commit_args: 10,000 and 100,000 hits",
        timing::TENFOLD,
        &mut || timing::once(|| commit_args(&small, on)),
        &mut || timing::once(|| commit_args(&large, on)),
    );
}

#[test]
fn a_hint_lookup_over_a_wide_dict_and_a_long_match_list() {
    let mut items: Vec<(PyValue, PyValue)> = (0..100_000)
        .map(|i| (PyValue::str(&format!("k{i}")), PyValue::None))
        .collect();
    items.push((PyValue::str("status"), PyValue::str("duplicate")));
    let mut r = PyValue::Dict(items);
    capture_refusal_hint(&mut r).unwrap();
    assert!(r.get("hint").is_some());
    let matches = PyValue::List(
        std::iter::once(PyValue::Dict(vec![(
            PyValue::str("id"),
            PyValue::str("01A"),
        )]))
        .chain(std::iter::repeat_n(PyValue::None, 1_000_000))
        .collect(),
    );
    let mut reject = Reject {
        response: PyValue::Dict(vec![(PyValue::str("matches"), matches)]),
        event_kwargs: Vec::new(),
    };
    corroborate_duplicate(&mut D(0), &cps("s"), &mut reject).unwrap();
    assert_eq!(reject.event_kwargs.len(), 1);
    let deep = (0..100_000).fold(PyValue::None, |v, _| PyValue::List(vec![v]));
    let mut nested = Reject {
        response: PyValue::Dict(vec![(PyValue::str("matches"), deep)]),
        event_kwargs: Vec::new(),
    };
    assert_eq!(
        corroborate_duplicate(&mut D(0), &cps("s"), &mut nested).unwrap(),
        None
    );
}
