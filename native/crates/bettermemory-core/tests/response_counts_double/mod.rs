//! A scripted `HitLegs` for the `response_counts` tests: each record's
//! root and leg by its tag (the record's body), one call that fails, and
//! the read budget's owner; every call logged in order, as the
//! generator's double logs it.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use bettermemory_core::commit_legs::Leg;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::git_read_budget::{ReadBudget, Shared};
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::response_counts::HitLegs;
use bettermemory_core::unicode;
use bettermemory_core::verdict::{Resolved, VerdictMemory};
use serde_json::{json, Value};

pub type Log = Rc<RefCell<Vec<Value>>>;

pub struct Script {
    pub active: bool,
    pub roots: HashMap<String, String>,
    pub legs: HashMap<String, Leg>,
    pub fail: Option<String>,
    pub owner: Option<Shared>,
    pub log: Log,
}

impl Script {
    pub fn new(log: &Log) -> Script {
        Script {
            active: true,
            roots: HashMap::new(),
            legs: HashMap::new(),
            fail: None,
            owner: None,
            log: Rc::clone(log),
        }
    }

    /// An owner whose resume point is `root`, `after`.
    pub fn resume(&mut self, root: &str, after: bool) {
        let budget = ReadBudget {
            resume: Some((unicode::cps(root), after)),
            ..ReadBudget::default()
        };
        self.owner = Some(Rc::new(RefCell::new(budget)));
    }

    fn check(&self, call: String) -> Result<(), String> {
        if self.fail.as_deref() == Some(call.as_str()) {
            return Err(call);
        }
        Ok(())
    }
}

/// A record's tag: its body.
pub fn tag(record: &VerdictMemory) -> String {
    unicode::to_string(&record.body).expect("a tag")
}

/// A record with an id and a tag.
pub fn record(id: &str, tag: &str) -> VerdictMemory {
    VerdictMemory {
        id: id.to_owned(),
        body: unicode::cps(tag),
        ..VerdictMemory::default()
    }
}

/// The double the factory opens: `["new"]` logged, `fail == "new"` raising.
pub fn open(script: Script) -> Result<Script, String> {
    script.log.borrow_mut().push(json!(["new"]));
    script.check("new".to_owned())?;
    Ok(script)
}

impl HitLegs for Script {
    type Error = String;
    fn active(&self) -> bool {
        self.active
    }
    fn prime(&mut self, ids: &[String]) {
        self.log.borrow_mut().push(json!(["prime", ids]));
    }
    fn read_root(&mut self, record: &VerdictMemory) -> Result<Option<PyStr>, String> {
        let t = tag(record);
        self.log.borrow_mut().push(json!(["read_root", t]));
        self.check(format!("read_root:{t}"))?;
        Ok(self.roots.get(&t).map(|r| unicode::cps(r)))
    }
    fn lookup(
        &mut self,
        record: &VerdictMemory,
        last_verified_at: Option<&DateTime>,
    ) -> Result<Leg, String> {
        let t = tag(record);
        let stamp = last_verified_at.expect("a stamped hit").isoformat();
        self.log.borrow_mut().push(json!(["lookup", t, stamp]));
        self.check(format!("lookup:{t}"))?;
        Ok(self.legs.get(&t).cloned().unwrap_or(Resolved::None))
    }
    fn store(&mut self) -> Result<(), String> {
        self.log.borrow_mut().push(json!(["store"]));
        self.check("store".to_owned())
    }
    fn owner(&self) -> Option<Shared> {
        self.owner.clone()
    }
}
