//! `request_caller`'s collaborators as `gen_request_caller` replaces them:
//! recorders that log each call in the generator's spelling.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use bettermemory_core::capture::location::Location;
use bettermemory_core::capture::State;
use bettermemory_core::location_resolve::{Caller, Policy, Request, FETCH_BUDGET};
use bettermemory_core::origin_model::CapturedOrigin;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::request_caller::{caller_anchoring, AnchoringError, RolledBack};
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Map, Value};

pub type Log = Rc<RefCell<Vec<Value>>>;

/// `writes_rolled_back` yielding `answer`, its entry and exit logged.
pub struct Rolled {
    pub answer: bool,
    pub log: Log,
}

impl RolledBack for Rolled {
    type Error = &'static str;
    fn writes_rolled_back<T>(&mut self, body: impl FnOnce(bool) -> T) -> Result<T, Self::Error> {
        self.log.borrow_mut().push(json!(["enter", self.answer]));
        let value = body(self.answer);
        self.log.borrow_mut().push(json!(["exit"]));
        Ok(value)
    }
}

/// The model a stand-in caller holds.
#[derive(Debug, PartialEq)]
pub struct Model(pub u32);

/// A location no test reads.
pub fn location() -> Location {
    Location {
        machine: cps("m"),
        cwd: cps("/w"),
        state: State::Repo,
        root: None,
        kind: None,
        git_dir: None,
        object_key: None,
        common_object_key: None,
        root_object_key: None,
        head: None,
        branch: None,
        ref_tips: Vec::new(),
        remote_keys: BTreeSet::new(),
        alias_keys: BTreeSet::new(),
        other_keys: BTreeSet::new(),
        shallow: false,
        token: None,
        token_written: None,
        token_status: cps("own"),
        stamps: Vec::new(),
        ticks: None,
        files: Vec::new(),
        file_tracked: None,
        evicted: false,
        detail: Vec::new(),
        manifest: None,
        session: None,
        main_tree: false,
    }
}

pub fn resolution(outcome: &str) -> Resolution {
    Resolution {
        outcome: cps(outcome),
        project: None,
        checkout: None,
        rule: cps("r"),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain: Vec::new(),
        tenant: None,
        lines: Vec::new(),
        rows: Vec::new(),
        remint_token: false,
    }
}

/// The stand-in caller `resolve_caller` answers.
pub fn stand_in() -> Caller<Model> {
    Caller {
        location: location(),
        history: None,
        resolution: resolution("silent"),
        model: Model(7),
    }
}

/// `text_field(name, text)`, or `name: null` for None.
pub fn put(map: &mut Map<String, Value>, name: &str, text: Option<&[u32]>) {
    match text {
        None => {
            map.insert(name.to_owned(), Value::Null);
        }
        Some(t) => match to_string(t) {
            Some(s) => {
                map.insert(name.to_owned(), json!(s));
            }
            None => {
                map.insert(format!("{name}_cps"), json!(t));
            }
        },
    }
}

/// A text the row holds under `name` (or `name_cps`), None for null.
pub fn field(row: &Value, name: &str) -> Option<PyStr> {
    if row.get(name).is_some_and(Value::is_null) {
        return None;
    }
    Some(super::text_field(row, name))
}

/// What one case did: the calls in order, then the answer as the
/// generator spells it.
pub fn replay(
    row: &Value,
    store_path: &[u32],
    request_of: impl Fn(&[u32], Policy, bool, Option<PyStr>, Option<PyStr>) -> Request,
) -> Value {
    let rolled_back = row["rolled_back"].as_bool().expect("rolled_back");
    let policy = Policy {
        write_token: row["write_token"].as_bool().expect("write_token"),
        strict: row["strict"].as_bool().expect("strict"),
    };
    let raises = row.get("raises").and_then(Value::as_bool).unwrap_or(false);
    let log: Log = Rc::default();
    let mut store = Rolled {
        answer: rolled_back,
        log: log.clone(),
    };
    let cwd = field(row, "cwd");
    let session = field(row, "session");
    let got = caller_anchoring(
        &mut store,
        store_path,
        policy,
        || {
            log.borrow_mut().push(json!(["origin"]));
            let mut origin = CapturedOrigin::default();
            origin.origin.cwd = cwd.clone();
            origin
        },
        || {
            log.borrow_mut().push(json!(["session"]));
            session.clone()
        },
        |req: &Request| {
            assert_eq!(req.store_path, store_path);
            assert!(req.identity.is_none());
            assert_eq!(req.budget, FETCH_BUDGET);
            let mut seen = Map::new();
            seen.insert("resolve".into(), json!(true));
            seen.insert("write_token".into(), json!(req.policy.write_token));
            seen.insert("strict".into(), json!(req.policy.strict));
            seen.insert("kwargs".into(), json!(["session"]));
            // The reference hands `resolve_caller` a copy of the config
            // where the block's writes are rolled back, the config itself
            // otherwise.
            seen.insert("same_config".into(), json!(!rolled_back));
            put(&mut seen, "cwd", req.cwd.as_deref());
            put(&mut seen, "session", req.session.as_deref());
            log.borrow_mut().push(Value::Object(seen));
            // Any other spelling of the request is a different one.
            let again = request_of(
                store_path,
                policy,
                rolled_back,
                cwd.clone(),
                session.clone(),
            );
            assert_eq!(format!("{again:?}"), format!("{req:?}"));
            if raises {
                Err("resolution")
            } else {
                Ok(stand_in())
            }
        },
        |caller: &Caller<Model>| {
            log.borrow_mut().push(json!([
                "anchoring",
                caller.model == Model(7),
                caller.resolution == resolution("silent")
            ]));
            "anchoring"
        },
    );
    let calls = log.borrow().clone();
    match got {
        Ok((anchoring, caller)) => json!({
            "calls": calls,
            "anchoring": anchoring == "anchoring",
            "caller": caller.model == Model(7),
        }),
        Err(AnchoringError::Resolve(e)) => json!({"calls": calls, "raised": e}),
        Err(AnchoringError::Store(e)) => json!({"calls": calls, "store": e}),
    }
}
