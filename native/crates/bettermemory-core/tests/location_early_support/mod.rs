//! Recording doubles for the `location_early` tests, as
//! `gen_location_early.py` writes them: the model's `checkouts()`,
//! `earliest_naming`, the pin store and `Membership(store, NO_MACHINE,
//! session=...)`, each logging its call. The pin store logs `put` with
//! the texts it is given ([`PinStore::put_text`]).

#![allow(dead_code)]

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::capture::location::{Location, ObjectKey};
use bettermemory_core::capture::{Capture, State};
use bettermemory_core::fsdata::{Flavour, MemFs};
use bettermemory_core::gitfile_rule::follow::PinPaths;
use bettermemory_core::gitfile_rule::gitdir::Failure;
use bettermemory_core::gitsystem::record::surrogateescape;
use bettermemory_core::location::leaves::PinStore;
use bettermemory_core::location_caller::Stand;
use bettermemory_core::location_early::{earlier_tree, machineless, view_path_live};
use bettermemory_core::location_probe::Declined;
use bettermemory_core::location_resolve::{CallerModel, Machineless, Process, RecordHome};
use bettermemory_core::machine::MachineIdentity;
use bettermemory_core::membership_records::records::{Checkout, View};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::store::caller::Resolution;
use bettermemory_core::unicode;
use serde_json::{json, Value};

pub type Log = Rc<RefCell<Vec<Value>>>;

/// A fixture text: a string, or `{"cps": [...]}`.
pub fn t(v: &Value) -> PyStr {
    match v {
        Value::String(s) => unicode::cps(s),
        Value::Object(o) => o["cps"]
            .as_array()
            .expect("code points")
            .iter()
            .map(|c| u32::try_from(c.as_u64().expect("a code point")).unwrap())
            .collect(),
        other => panic!("no text: {other}"),
    }
}

pub fn ot(v: &Value) -> Option<PyStr> {
    if v.is_null() {
        None
    } else {
        Some(t(v))
    }
}

/// A text as the fixture writes it.
pub fn tj(p: &[u32]) -> Value {
    match unicode::to_string(p) {
        Some(s) => json!(s),
        None => json!({ "cps": p }),
    }
}

pub fn otj(p: Option<&[u32]>) -> Value {
    p.map_or(Value::Null, tj)
}

/// A path as bytes, as the fixture writes the `str` it decodes to.
pub fn bj(p: &[u8]) -> Value {
    tj(&surrogateescape(p))
}

/// What the doubles raise, and what the port declines.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    Raised,
    Failure(Failure),
    Declined(Declined),
}

impl From<Failure> for Fail {
    fn from(f: Failure) -> Fail {
        Fail::Failure(f)
    }
}

impl From<Declined> for Fail {
    fn from(d: Declined) -> Fail {
        Fail::Declined(d)
    }
}

fn key(v: &Value) -> Option<ObjectKey> {
    let a = v.as_array()?;
    Some(ObjectKey {
        device: t(&a[0]),
        inode: t(&a[1]),
        birth: ot(&a[2]),
    })
}

pub fn checkout(i: usize, spec: &Value) -> Checkout {
    let id = unicode::cps(&format!("k{i}"));
    let views = spec["v"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| View {
            checkout: id.clone(),
            machine: t(&v[0]),
            path: t(&v[1]),
            first_seen: t(&v[2]),
            last_seen: t(&v[2]),
            order: v[3].as_i64().unwrap(),
        })
        .collect();
    Checkout {
        id,
        project: unicode::cps("p"),
        machine: unicode::cps("m1"),
        kind: unicode::cps("linked"),
        object_key: key(&spec["key"]),
        common_object_key: None,
        git_dir: Some(unicode::cps("/g")),
        token: None,
        token_status: unicode::cps("n/a"),
        stamps: Vec::new(),
        last_head: None,
        branch: None,
        remotes: Vec::new(),
        manifest: None,
        legacy: false,
        retired: false,
        registered: unicode::cps("2026-01-01T00:00:00+00:00"),
        views,
        sessions: Vec::new(),
        replaced_by: None,
        ticks: None,
    }
}

pub fn capture(spec: &Value) -> Capture {
    let mut cap = Capture::new(unicode::cps("/w"), State::Repo);
    cap.root = ot(&spec["root"]);
    cap.git_dir = ot(&spec["g"]);
    cap.object_key = spec["key"]
        .as_array()
        .map(|k| (t(&k[0]), t(&k[1]), ot(&k[2])));
    cap.tree_recorded = spec["tr"].as_bool().unwrap_or(true);
    cap
}

/// `gitdir_pin.recorded` and `put` answering the case's, logging calls.
pub struct Pins {
    pub log: Log,
    pub pin: Option<PinPaths>,
    pub put: bool,
}

impl PinStore for Pins {
    fn recorded(&self, git_dir: &[u8]) -> Result<Option<PinPaths>, Failure> {
        self.log.borrow_mut().push(json!(["recorded", bj(git_dir)]));
        Ok(self.pin.clone())
    }
    fn put(&self, git_dir: &[u8], tree: &[u8], previous: Option<&PinPaths>) -> bool {
        self.put_text(&surrogateescape(git_dir), &surrogateescape(tree), previous)
    }
    fn put_text(&self, git_dir: &[u32], tree: &[u32], previous: Option<&PinPaths>) -> bool {
        let prev = previous.map_or(Value::Null, |p| json!([tj(&p.git_dir), tj(&p.tree)]));
        self.log
            .borrow_mut()
            .push(json!(["put", tj(git_dir), tj(tree), prev]));
        self.put
    }
}

/// `_earlier_tree` over the case's doubles: its calls and answer.
pub fn run_earlier(c: &Value) -> Value {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let cap = capture(&c["cap"]);
    let pins = Pins {
        log: log.clone(),
        pin: c["pin"].as_array().map(|p| PinPaths {
            git_dir: t(&p[0]),
            tree: t(&p[1]),
        }),
        put: c["put"].as_bool().unwrap_or(false),
    };
    let l = log.clone();
    let checkouts = || {
        l.borrow_mut().push(json!(["checkouts"]));
        if c["raises"].as_bool() == Some(true) {
            return Err(Fail::Raised);
        }
        Ok(c["ks"]
            .as_array()
            .map(|ks| ks.iter().enumerate().map(|(i, k)| checkout(i, k)).collect())
            .unwrap_or_default())
    };
    let l = log.clone();
    let naming = |views: &[PyStr], tree: Option<&[u32]>, git_dir: &[u32]| {
        let vs: Vec<Value> = views.iter().map(|v| tj(v)).collect();
        l.borrow_mut()
            .push(json!(["naming", vs, otj(tree), tj(git_dir)]));
        Ok(ot(&c["nm"]))
    };
    let got: Result<bool, Fail> = earlier_tree(checkouts, &unicode::cps("m1"), &cap, naming, &pins);
    let a = match got {
        Ok(b) => json!(b),
        Err(Fail::Raised) => json!("raised"),
        Err(Fail::Failure(Failure::NotPorted)) => json!("declined"),
        Err(e) => panic!("unexpected {e:?}"),
    };
    let calls = log.borrow().clone();
    json!({"calls": calls, "a": a})
}

pub fn res(spec: &Value) -> Resolution {
    Resolution {
        outcome: t(&spec["o"]),
        project: ot(&spec["p"]),
        checkout: ot(&spec["c"]),
        rule: spec.get("rule").map_or_else(|| unicode::cps("r"), t),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain: Vec::new(),
        tenant: None,
        lines: spec["lines"]
            .as_array()
            .map(|a| a.iter().map(t).collect())
            .unwrap_or_default(),
        rows: Vec::new(),
        remint_token: false,
    }
}

pub fn res_json(r: &Resolution) -> Value {
    json!({
        "o": tj(&r.outcome),
        "p": otj(r.project.as_deref()),
        "c": otj(r.checkout.as_deref()),
        "rule": tj(&r.rule),
        "lines": r.lines.iter().map(|l| tj(l)).collect::<Vec<_>>(),
    })
}

pub fn loc_json(l: &Location) -> Value {
    json!({
        "machine": tj(&l.machine),
        "cwd": tj(&l.cwd),
        "state": l.state.as_str(),
        "root": otj(l.root.as_deref()),
        "kind": l.kind.map(|k| k.as_str()),
        "git_dir": otj(l.git_dir.as_deref()),
        "token_status": tj(&l.token_status),
        "detail": tj(&l.detail),
        "session": otj(l.session.as_deref()),
    })
}

/// A recording `Membership(store, NO_MACHINE, session=...)`.
pub struct Model {
    pub case: Value,
    pub log: Log,
}

impl CallerModel for Model {
    type Error = Fail;
    fn record_machine(&mut self, _: &MachineIdentity) -> Result<(), Fail> {
        panic!("a machineless model records no machine")
    }
    fn resolve(
        &mut self,
        loc: &Location,
        history: Option<&[u32]>,
        strict: bool,
    ) -> Result<Resolution, Fail> {
        assert!(history.is_none(), "a machineless location has no history");
        self.log
            .borrow_mut()
            .push(json!(["resolve", tj(&loc.cwd), tj(&loc.machine), strict]));
        let default = json!({"o": "indeterminate", "p": "prov"});
        Ok(res(self.case.get("res").unwrap_or(&default)))
    }
    fn session_resolution(
        &mut self,
        loc: &Location,
        stand: &Resolution,
        path: &[u32],
    ) -> Result<Option<Resolution>, Fail> {
        self.log.borrow_mut().push(json!([
            "sr",
            tj(&loc.cwd),
            otj(stand.checkout.as_deref()),
            tj(path)
        ]));
        Ok(self.case["sr"].as_object().map(|_| res(&self.case["sr"])))
    }
    fn unresolved_home(&mut self, _: &Location, _: Option<&[u32]>) -> Result<RecordHome, Fail> {
        panic!("not asked")
    }
    fn add_witness(
        &mut self,
        _: &[u32],
        _: &[u32],
        _: &[u32],
        _: Option<&[u32]>,
    ) -> Result<(), Fail> {
        panic!("not asked")
    }
}

/// `_machineless` over the case's doubles: its calls, location and
/// resolution, or `"raised"`.
pub fn run_machineless(c: &Value) -> Value {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let process = Process::default();
    let cwd = ot(&c["cwd"]);
    let session = ot(&c["session"]);
    let stand = c["stand"].as_array().map(|a| Stand {
        machine: unicode::cps("<no machine>"),
        path: t(&a[0]),
        resolution: res(&json!({"o": "silent", "p": "p", "c": a[1]})),
    });
    let l = log.clone();
    let view_path = move |p: &[u32]| {
        l.borrow_mut().push(json!(["vp", tj(p)]));
        Ok([unicode::cps("/real"), p.to_vec()].concat())
    };
    let (l, case) = (log.clone(), c.clone());
    let new = move |session: Option<&[u32]>| {
        l.borrow_mut()
            .push(json!(["model", "/s", "<no machine>", otj(session)]));
        if case["raises"].as_bool() == Some(true) {
            return Err(Fail::Raised);
        }
        Ok(Model {
            case: case.clone(),
            log: l.clone(),
        })
    };
    let given = Machineless {
        cwd: cwd.as_deref(),
        session: session.as_deref(),
        error: (),
        stand: stand.as_ref(),
    };
    let strict = c["strict"].as_bool().unwrap_or(false);
    let got = machineless(given, &t(&c["text"]), view_path, new, &process, strict);
    let calls = log.borrow().clone();
    match got {
        Ok(who) => json!({
            "calls": calls,
            "loc": loc_json(&who.location),
            "res": res_json(&who.resolution),
        }),
        Err(Fail::Raised) => json!({"calls": calls, "r": "raised"}),
        Err(e) => panic!("unexpected {e:?}"),
    }
}

/// The live `view_path` over an empty file system and no working
/// directory.
pub fn run_view_path(c: &Value) -> Value {
    let fs = MemFs::new(Flavour::Posix);
    tj(&view_path_live(&fs, Flavour::Posix, None, &t(&c["p"])).expect("an answer"))
}
