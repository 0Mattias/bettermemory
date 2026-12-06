//! Cases a plausible wrong `request_caller` fails: the checkout token's
//! write left on in a rolled-back block, `strict` moved with it, the
//! origin or the session read outside the block, the anchoring built
//! inside it or after a failed resolution, the store's own failure taken
//! for the resolution's.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::location_resolve::{Caller, Policy, Request, FETCH_BUDGET};
use bettermemory_core::origin_model::CapturedOrigin;
use bettermemory_core::request_caller::{
    caller_anchoring, request, request_cwd, AnchoringError, RolledBack,
};
use bettermemory_core::unicode::cps;
use common::request_caller::{replay, stand_in, Log, Model, Rolled};
use serde_json::{json, Value};

const PATH: &str = "/s/memory.sqlite";

#[test]
fn a_rolled_back_block_never_writes_the_checkout_token() {
    for strict in [false, true] {
        for write_token in [false, true] {
            let policy = Policy {
                write_token,
                strict,
            };
            let rolled = request(&cps(PATH), policy, true, None, None);
            assert!(!rolled.policy.write_token, "{policy:?}");
            assert_eq!(rolled.policy.strict, strict);
            let plain = request(&cps(PATH), policy, false, None, None);
            assert_eq!(plain.policy, policy);
        }
    }
}

#[test]
fn the_request_carries_the_path_cwd_session_and_defaults() {
    let req = request(
        &cps(PATH),
        Policy {
            write_token: true,
            strict: false,
        },
        false,
        Some(cps("/w/a")),
        Some(cps("s-1")),
    );
    assert_eq!(req.store_path, cps(PATH));
    assert_eq!(req.cwd, Some(cps("/w/a")));
    assert_eq!(req.session, Some(cps("s-1")));
    assert!(req.identity.is_none());
    assert_eq!(req.budget, FETCH_BUDGET);
    assert_eq!(FETCH_BUDGET, 0.3);
}

/// A request builder that leaves the token's write on: the replay's
/// cross-check refuses it, as the golden rows do.
#[test]
fn a_builder_that_keeps_the_token_on_is_told_apart() {
    let row = json!({
        "rolled_back": true, "write_token": true, "strict": false,
        "cwd": "/w/a", "session": null,
    });
    let good = replay(&row, &cps(PATH), request);
    assert_eq!(good["calls"][3]["write_token"], false);
    let wrong = std::panic::catch_unwind(|| {
        replay(&row, &cps(PATH), |p, policy, _, cwd, session| {
            request(p, policy, false, cwd, session)
        })
    });
    assert!(wrong.is_err());
}

#[test]
fn the_origin_and_session_are_read_in_the_block_and_the_anchoring_after_it() {
    for rolled in [true, false] {
        let row = json!({
            "rolled_back": rolled, "write_token": true, "strict": true,
            "cwd": "/w", "session": "s",
        });
        let got = replay(&row, &cps(PATH), request);
        let calls: Vec<Value> = got["calls"].as_array().unwrap().clone();
        let heads: Vec<&str> = calls
            .iter()
            .map(|c| c.get(0).and_then(Value::as_str).unwrap_or("resolve"))
            .collect();
        assert_eq!(
            heads,
            ["enter", "origin", "session", "resolve", "exit", "anchoring"]
        );
        assert_eq!(got["anchoring"], true);
        assert_eq!(got["caller"], true);
    }
}

#[test]
fn a_failed_resolution_builds_no_anchoring_and_leaves_the_block() {
    let row = json!({
        "rolled_back": true, "write_token": true, "strict": true,
        "cwd": "/w", "session": null, "raises": true,
    });
    let got = replay(&row, &cps(PATH), request);
    assert_eq!(got["raised"], "resolution");
    let last = got["calls"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last, json!(["exit"]));
}

struct Refusing(Log);

impl RolledBack for Refusing {
    type Error = &'static str;
    fn writes_rolled_back<T>(&mut self, _: impl FnOnce(bool) -> T) -> Result<T, &'static str> {
        self.0.borrow_mut().push(json!(["refused"]));
        Err("query_only")
    }
}

#[test]
fn the_stores_failure_is_the_stores_and_nothing_else_runs() {
    let log: Log = Rc::default();
    let ran = RefCell::new(Vec::new());
    let got = caller_anchoring(
        &mut Refusing(log.clone()),
        &cps(PATH),
        Policy {
            write_token: true,
            strict: false,
        },
        || {
            ran.borrow_mut().push("origin");
            CapturedOrigin::default()
        },
        || {
            ran.borrow_mut().push("session");
            None
        },
        |_: &Request| -> Result<Caller<Model>, ()> {
            ran.borrow_mut().push("resolve");
            Ok(stand_in())
        },
        |_: &Caller<Model>| ran.borrow_mut().push("anchoring"),
    );
    assert!(matches!(got, Err(AnchoringError::Store("query_only"))));
    assert!(ran.borrow().is_empty());
}

#[test]
fn request_cwd_is_the_origins_cwd_as_it_is() {
    for cwd in [None, Some(cps("")), Some(vec![0xdcff]), Some(cps("C:\\w"))] {
        let got = request_cwd(|| {
            let mut o = CapturedOrigin::default();
            o.origin.cwd = cwd.clone();
            o
        });
        assert_eq!(got, cwd);
    }
}

#[test]
fn the_rolled_back_answer_reaches_the_request_once() {
    let log: Log = Rc::default();
    let mut store = Rolled {
        answer: true,
        log: log.clone(),
    };
    let seen = RefCell::new(None);
    let got = caller_anchoring(
        &mut store,
        &cps(PATH),
        Policy {
            write_token: true,
            strict: true,
        },
        CapturedOrigin::default,
        || None,
        |req: &Request| -> Result<Caller<Model>, ()> {
            *seen.borrow_mut() = Some(req.policy);
            Ok(stand_in())
        },
        |c: &Caller<Model>| c.model.0,
    )
    .expect("resolved");
    assert_eq!(got.0, 7);
    assert_eq!(
        *seen.borrow(),
        Some(Policy {
            write_token: false,
            strict: true
        })
    );
    assert_eq!(log.borrow().len(), 2);
}
