//! What the commit legs tests share: the scripted passes, admission and
//! anchoring `gen_commit_legs.py` puts in place of `_DriftPass`, the
//! request's admission and `Anchoring`, each logging its calls as the
//! generator does, and the run of one `"legs"` case. A scripted pass
//! raises what its `raise` table names after it logs the call: `open`
//! out of the pass's constructor, and `lookup`, `timestamps`,
//! `history_applies` and `store` out of those calls.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use bettermemory_core::admission::DriftScope;
use bettermemory_core::attestation_paths::Record;
use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::commit_legs::{Admit, CommitLegs, Leg, LegAnchoring, LegError, Passes};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::fsdata::Flavour;
use bettermemory_core::git_read_budget::{Raise, ReadDeadline, Scope};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::records::Origin;
use bettermemory_core::response_history::Read;
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verdict::{Resolved, VerdictAnchoring, VerdictMemory};
use bettermemory_core::verify_anchoring::anchor::{ClaimAnchor, HoldsFn};
use bettermemory_core::verify_candidates::scan::UserHome;
use serde_json::{json, Value};

/// The generator's `SINCE`.
pub const SINCE: &str = "2026-01-02T03:04:05+00:00";
/// The generator's `$HOME`.
pub const HOME: &str = "/hd/u";

pub type Log = Rc<RefCell<Vec<Value>>>;

pub fn text(t: &[u32]) -> String {
    to_string(t).expect("text")
}

fn opt(v: &Value) -> Option<PyStr> {
    v.as_str().map(cps)
}

fn strs(v: &Value) -> Vec<PyStr> {
    v.as_array()
        .map(|a| a.iter().map(|s| cps(s.as_str().expect("text"))).collect())
        .unwrap_or_default()
}

pub fn since() -> DateTime {
    DateTime::from_isoformat(&cps(SINCE)).expect("a stamp")
}

/// A pass the scripted passes opened: its `str(cwd)`.
#[derive(Debug)]
pub struct Pass {
    pub cwd: PyStr,
}

/// `_ScriptedPass` over the case's `passes` table.
pub struct Scripted {
    pub table: Value,
    pub log: Log,
    raises: HashMap<String, HashMap<String, VecDeque<String>>>,
    /// What `path_host` answers.
    pub host: PathHost,
}

impl Scripted {
    pub fn new(table: &Value, log: Log) -> Scripted {
        let mut raises = HashMap::new();
        for (cwd, p) in table.as_object().into_iter().flatten() {
            let mut by: HashMap<String, VecDeque<String>> = HashMap::new();
            for (name, names) in p
                .get("raise")
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
            {
                let names = names.as_array().expect("names").iter();
                by.insert(
                    name.clone(),
                    names
                        .map(|n| n.as_str().expect("a name").to_owned())
                        .collect(),
                );
            }
            raises.insert(cwd.clone(), by);
        }
        Scripted {
            table: table.clone(),
            log,
            raises,
            host: PathHost {
                nt: false,
                cwd: Ok(cps("/w/cwd")),
            },
        }
    }

    fn of(&self, cwd: &[u32]) -> Value {
        self.table.get(text(cwd)).cloned().unwrap_or(json!({}))
    }

    fn raise_next(&mut self, cwd: &[u32], name: &str) -> Read<(), &'static str> {
        let next = self
            .raises
            .get_mut(&text(cwd))
            .and_then(|by| by.get_mut(name))
            .and_then(VecDeque::pop_front);
        match next.as_deref() {
            None => Ok(()),
            Some("ReadDeadline") => Err(Raise::Deadline(ReadDeadline)),
            Some("RuntimeError") => Err(Raise::Other("RuntimeError")),
            Some(other) => panic!("no exception {other}"),
        }
    }
}

/// The budget as a pass sees it: `[root, home]` or null, and whether one
/// is active.
pub fn budget(scope: &Scope) -> [Value; 2] {
    let root = match &scope.root {
        Some((root, home)) => json!([text(root), home]),
        None => Value::Null,
    };
    [root, json!(scope.active.is_some())]
}

impl Passes for Scripted {
    type Pass = Pass;
    type Error = &'static str;
    fn open(
        &mut self,
        _: &mut Scope,
        cwd: PyStr,
        caller_repo: &[u32],
        admit: Admit,
    ) -> Read<Pass, &'static str> {
        let (kind, at_home) = match admit {
            Admit::Caller => ("caller", false),
            Admit::AtHome => ("home", true),
        };
        self.log.borrow_mut().push(json!([
            "open",
            text(&cwd),
            text(caller_repo),
            kind,
            at_home
        ]));
        self.raise_next(&cwd, "open")?;
        Ok(Pass { cwd })
    }
    fn cwd(pass: &Pass) -> &[u32] {
        &pass.cwd
    }
    fn lookup(
        &mut self,
        pass: &mut Pass,
        scope: &mut Scope,
        m: &VerdictMemory,
        _since: &DateTime,
        resolve: bool,
        anchor_paths: &[PyStr],
    ) -> Read<(bool, Leg), &'static str> {
        let paths: Vec<String> = anchor_paths.iter().map(|p| text(p)).collect();
        let [root, active] = budget(scope);
        self.log.borrow_mut().push(json!([
            "lookup",
            text(&pass.cwd),
            m.id,
            resolve,
            paths,
            root,
            active
        ]));
        self.raise_next(&pass.cwd, "lookup")?;
        let answer = self.of(&pass.cwd)["look"]
            .get(&m.id)
            .cloned()
            .unwrap_or(json!("n"));
        Ok(match answer.as_str() {
            Some("u") => (false, Resolved::None),
            Some("n") => (true, Resolved::None),
            Some(other) => panic!("no answer {other}"),
            None => (true, leg_of(&answer)),
        })
    }
    fn timestamps(&mut self, pass: &mut Pass, scope: &mut Scope) -> Read<bool, &'static str> {
        let [root, active] = budget(scope);
        self.log
            .borrow_mut()
            .push(json!(["timestamps", text(&pass.cwd), root, active]));
        self.raise_next(&pass.cwd, "timestamps")?;
        Ok(!self.of(&pass.cwd)["ts"].is_null())
    }
    fn history_applies(&mut self, pass: &mut Pass, scope: &mut Scope) -> Read<bool, &'static str> {
        let [root, active] = budget(scope);
        self.log
            .borrow_mut()
            .push(json!(["applies", text(&pass.cwd), root, active]));
        self.raise_next(&pass.cwd, "history_applies")?;
        Ok(self
            .of(&pass.cwd)
            .get("ha")
            .and_then(Value::as_bool)
            .unwrap_or(true))
    }
    fn store(&mut self, pass: &mut Pass, _: &mut Scope) -> Read<bool, &'static str> {
        self.log
            .borrow_mut()
            .push(json!(["store", text(&pass.cwd)]));
        self.raise_next(&pass.cwd, "store")?;
        Ok(true)
    }
    fn home(&mut self) -> Option<PyStr> {
        Some(cps(HOME))
    }
    fn user_home(&mut self, _: &[u32]) -> UserHome {
        UserHome::Unknown
    }
    fn path_host(&mut self) -> PathHost {
        self.host.clone()
    }
}

/// A leg the fixture spells as an object.
pub fn leg_of(v: &Value) -> Leg {
    use bettermemory_core::origin_history::HistoryUnread;
    use bettermemory_core::verify::status::ResolvedCommitDrift;
    if let Some(n) = v.get("drift") {
        return Resolved::Drift(ResolvedCommitDrift::new(n.as_i64().expect("a count")));
    }
    let why = v["unread"].as_str().expect("a leg");
    Resolved::Unread(HistoryUnread::from_value(why).expect("a value"))
}

/// A leg as the generator's `_leg` spells it.
pub fn leg_value(leg: &Leg) -> Value {
    match leg {
        Resolved::None => Value::Null,
        Resolved::Drift(d) => json!({"drift": d.count}),
        Resolved::Unread(u) => json!({"unread": u.value()}),
        Resolved::Unchecked(u) => json!({"unchecked": [u.why, u.rule]}),
    }
}

/// `_Counting`: every id but `deny`'s counts.
pub struct Counting {
    pub deny: HashSet<String>,
    pub log: Log,
}

impl DriftScope for Counting {
    fn prime(&mut self, ids: &[String]) {
        self.log.borrow_mut().push(json!(["adm_prime", ids]));
    }
    fn drift_counts(&mut self, id: &str) -> bool {
        self.log.borrow_mut().push(json!(["admit", id]));
        !self.deny.contains(id)
    }
}

/// `_ScriptedAnchoring`: real anchors, their store reads scripted.
pub struct Anchors {
    pub table: Value,
    pub log: Log,
}

impl VerdictAnchoring for Anchors {
    type Anchor = ClaimAnchor;
    fn prime(&mut self, ids: &[String]) {
        self.log.borrow_mut().push(json!(["anc_prime", ids]));
    }
    fn for_record(&mut self, id: &str, origin_root: Option<&[u32]>) -> Option<ClaimAnchor> {
        self.log
            .borrow_mut()
            .push(json!(["for_record", id, origin_root.map(text)]));
        let a = self.table.get(id).filter(|a| !a.is_null())?;
        let held: HashSet<(String, String)> = a
            .get("held")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|p| {
                let s = |i: usize| p[i].as_str().expect("text").to_owned();
                (s(0), s(1))
            })
            .collect();
        let log = self.log.clone();
        let holds: HoldsFn = Rc::new(move |root: &str, sha: &str| {
            log.borrow_mut().push(json!(["holds", root, sha]));
            held.contains(&(root.to_owned(), sha.to_owned()))
        });
        let mut anchor = ClaimAnchor::new(
            a.get("root").and_then(Value::as_str).map(str::to_owned),
            a["rule"].as_str().expect("a rule"),
        );
        anchor.caller_root = a.get("cr").and_then(Value::as_str).map(str::to_owned);
        anchor.holds = Some(holds);
        anchor.origin_root = origin_root.map(<[u32]>::to_vec);
        anchor.recorded_roots = a
            .get("rr")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|r| r.as_str().expect("a root").to_owned())
            .collect();
        anchor.commit_standin = a.get("sb").and_then(Value::as_bool).unwrap_or(false);
        Some(anchor)
    }
}

impl LegAnchoring for Anchors {
    fn commit_root(
        &mut self,
        anchor: &ClaimAnchor,
        commit: Option<&str>,
    ) -> (Option<String>, String) {
        anchor.commit_root(commit, &|_, _| panic!("every anchor holds its own memo"))
    }
}

/// A record of `recs`, as `_record` builds it.
pub fn memory(id: &str, r: &Value) -> VerdictMemory {
    let origin = &r["origin"];
    VerdictMemory {
        id: id.to_owned(),
        body: cps(r.get("body").and_then(Value::as_str).unwrap_or("")),
        last_verified_at: None,
        worktree_root: opt(&origin["wr"]),
        record: Record {
            verified_paths: strs(&r["vp"]),
            ..Record::default()
        },
        origin_repo: opt(&origin["repo"]),
        claims: strs(&r["claims"]),
        verified_head: opt(&r["vh"]),
        verified_blobs: None,
    }
}

pub type Legs = CommitLegs<Scripted, Anchors, Counting>;

/// What `open` and `try_open` hand back: the legs of a case, the passes
/// they read and the log.
pub type Opened = (Legs, Scripted, Log);

/// The legs of a case, the passes they read and the log; the legs must
/// open.
pub fn open(case: &Value, scope: &mut Scope, flavour: Flavour) -> Opened {
    match try_open(case, scope, flavour) {
        Ok(opened) => opened,
        Err((e, _)) => panic!("the legs open: {e:?}"),
    }
}

/// The legs of a case, or what their constructor raised and the log.
pub fn try_open(
    case: &Value,
    scope: &mut Scope,
    flavour: Flavour,
) -> Result<Opened, (LegError<&'static str>, Log)> {
    let log: Log = Rc::new(RefCell::new(Vec::new()));
    let mut passes = Scripted::new(&case["passes"], log.clone());
    let admission = case["adm"].as_array().map(|deny| Counting {
        deny: deny
            .iter()
            .map(|d| d.as_str().expect("an id").to_owned())
            .collect(),
        log: log.clone(),
    });
    let anchoring = (!case["anc"].is_null()).then(|| Anchors {
        table: case["anc"].clone(),
        log: log.clone(),
    });
    let caller = (!case["caller"].is_null()).then(|| Origin {
        cwd: opt(&case["caller"]["cwd"]),
        repo: opt(&case["caller"]["repo"]),
        ..Origin::default()
    });
    let eager = case["eager"].as_bool().unwrap_or(false);
    match CommitLegs::new(
        &mut passes,
        scope,
        flavour,
        caller,
        admission,
        anchoring,
        eager,
    ) {
        Ok(legs) => Ok((legs, passes, log)),
        Err(e) => Err((e, log)),
    }
}

/// An error as the generator spells a raise: `{"raise": class name}`.
pub fn raised(e: LegError<&'static str>) -> Value {
    match e {
        LegError::Pass(name) => json!({"raise": name}),
        LegError::Deadline => json!({"raise": "ReadDeadline"}),
        other => panic!("no fixture raises {other:?}"),
    }
}

/// One step's answer, as the generator's `_step` spells it.
pub fn step(
    legs: &mut Legs,
    passes: &mut Scripted,
    scope: &mut Scope,
    recs: &Value,
    step: &Value,
) -> Value {
    let rec = |i: usize| {
        memory(
            step[i].as_str().expect("an id"),
            &recs[step[i].as_str().unwrap()],
        )
    };
    match step[0].as_str().expect("a step") {
        "lookup" => {
            let stamp = since();
            let stamped = step[3].as_bool().expect("stamped").then_some(&stamp);
            let resolve = step[2].as_bool().expect("resolve");
            match legs.lookup(passes, scope, &rec(1), stamped, resolve) {
                Ok((answered, leg)) => json!([answered, leg_value(&leg)]),
                Err(e) => raised(e),
            }
        }
        "read_root" => match legs.read_root(&rec(1)) {
            Ok(root) => json!(root.map(|r| text(&r))),
            Err(e) => raised(e),
        },
        "store" => match legs.store(passes, scope) {
            Ok(()) => Value::Null,
            Err(e) => raised(e),
        },
        "active" => json!(legs.active()),
        "prime" => {
            let ids: Vec<String> = step[1]
                .as_array()
                .expect("ids")
                .iter()
                .map(|i| i.as_str().expect("an id").to_owned())
                .collect();
            legs.prime(&ids);
            Value::Null
        }
        other => panic!("no step {other}"),
    }
}

/// A case run whole under `flavour`, as the generator's `_legs_case`
/// runs it: each step's answer (or what the constructor raised, and no
/// step) and the log. The budget's bindings are back as they were after
/// the constructor and after every step.
pub fn outcome(case: &Value, flavour: Flavour) -> (Value, Vec<Value>) {
    let mut scope = Scope::default();
    let clean = |scope: &Scope| {
        assert!(scope.root.is_none() && scope.active.is_none() && scope.owner.is_none());
    };
    let (mut legs, mut passes, log) = match try_open(case, &mut scope, flavour) {
        Ok(opened) => opened,
        Err((e, log)) => {
            clean(&scope);
            let log = log.borrow().clone();
            return (raised(e), log);
        }
    };
    clean(&scope);
    let mut out = Vec::new();
    for s in case["steps"].as_array().expect("steps") {
        out.push(step(&mut legs, &mut passes, &mut scope, &case["recs"], s));
        clean(&scope);
    }
    let log = log.borrow().clone();
    (Value::Array(out), log)
}

/// A case whose legs open, run whole under `flavour`: each step's answer
/// and the log.
pub fn run(case: &Value, flavour: Flavour) -> (Vec<Value>, Vec<Value>) {
    let (out, log) = outcome(case, flavour);
    match out {
        Value::Array(out) => (out, log),
        raise => panic!("the legs open: {raise}"),
    }
}
