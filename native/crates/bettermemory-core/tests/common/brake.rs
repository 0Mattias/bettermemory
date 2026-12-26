//! Stores by the limit on what other devices may take, and a listed device
//! that keeps to nothing.

use std::collections::BTreeSet;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

use bettermemory_core::json::canonical_payload;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::brake::{Loss, Shown, MOST_FORGOTTEN};
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{answer, run, Allowed, Part, Report};
use bettermemory_core::store::received::{Limits, Terms};
use bettermemory_core::store::writers::Relink;
use bettermemory_core::sync::device::DeviceKey;
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::{merge_id, Version};
use bettermemory_core::sync::rows::{Forget, Row, Salt};
use bettermemory_core::sync::wire;
use serde_json::{json, Value};

use super::bulk::Replay;
use super::owner::{line, owner, two, End, LIMITS};
use super::paired::{m, provider, Paired, AT};
use super::written::{self, instant, payload};

pub const BRAKE: Limits = Limits {
    max_forgotten: MOST_FORGOTTEN,
    ..LIMITS
};
pub const DAY_AFTER: &str = "2001-02-04T04:00:01+00:00";

impl Paired {
    pub fn forget_these(&mut self, ns: impl Iterator<Item = u64>) {
        let ids = self.with_copies(&ns.map(m).collect::<Vec<_>>());
        self.store
            .forget_missing_ok(&mut provider(), &ids, Relink::default(), None)
            .expect("forgotten");
    }
    pub fn count(&self) -> usize {
        self.texts("SELECT id FROM memories").len()
    }
    /// The memories `ids` as an owner is shown them now, each to go.
    pub fn whole(&self, ids: BTreeSet<String>) -> Shown {
        let mut out = Shown::default();
        for id in ids {
            let of = |table| format!("SELECT log_mac FROM {table} WHERE id = '{id}'");
            let at = [self.texts(&of("memories")), self.texts(&of("tombstones"))].concat();
            out.insert(id, Loss::Whole, at.concat());
        }
        out
    }
    /// The owner says yes to `shown`.
    pub fn allow(&mut self, shown: &Shown) {
        let terms = Terms::of(BRAKE, None);
        self.store
            .allow(&mut provider(), shown, terms)
            .expect("allowed");
    }
    pub fn log_rows(&self) -> Vec<String> {
        self.texts("SELECT mac || payload FROM log ORDER BY seq")
    }
}

pub fn set(ns: impl Iterator<Item = u64>) -> BTreeSet<String> {
    ns.map(m).collect()
}

/// `of`, but only the memories `ids`.
pub fn only(of: &Shown, ids: &BTreeSet<String>) -> Shown {
    let mut out = Shown::default();
    for (id, loss, at) in of.iter().filter(|(id, _, _)| ids.contains(*id)) {
        out.insert(id.clone(), loss, at.clone());
    }
    out
}

/// A yes to `shown`, on the device it was shown on.
pub fn here(shown: &Shown) -> Allowed {
    Allowed {
        here: shown.clone(),
        ..Allowed::default()
    }
}

/// And from the admin, for the other device.
pub fn there(shown: &Shown) -> Allowed {
    Allowed {
        there: shown.clone(),
        ..Allowed::default()
    }
}

/// `caller` calls the other at the time `at`, its owner having said yes to
/// what is `allowed`.
pub fn meet(d: &mut [Paired], caller: usize, other: usize, at: &str, yes: &Allowed) -> [Report; 2] {
    meet_by(d, [caller, other], at, yes, 1 << 20)
}

/// The same with messages of about `batch` bytes, one change at least.
pub fn meet_by(
    d: &mut [Paired],
    ends: [usize; 2],
    at: &str,
    yes: &Allowed,
    batch: usize,
) -> [Report; 2] {
    meet_apart(d, ends, [at; 2], yes, batch)
}

/// The same where the clock of each says another time.
pub fn meet_apart(
    d: &mut [Paired],
    [caller, other]: [usize; 2],
    at: [&str; 2],
    yes: &Allowed,
    batch: usize,
) -> [Report; 2] {
    let (left, right) = two(d, caller.min(other), caller.max(other));
    let (a, b) = if caller < other {
        (left, right)
    } else {
        (right, left)
    };
    let (mut one, mut two) = line(usize::MAX);
    let clock = |at: &str| Replay::setup(instant(at));
    std::thread::scope(|scope| {
        let answers = scope.spawn(move || {
            let mut clock = clock(at[1]);
            let lent = &mut (&mut b.store, &mut clock as &mut dyn Provider);
            let nobody = Allowed::default();
            run(lent, &mut two, BRAKE, Part::Answerer, &nobody, batch).expect("answers")
        });
        let mut clock = clock(at[0]);
        let lent = &mut (&mut a.store, &mut clock as &mut dyn Provider);
        let report = run(lent, &mut one, BRAKE, Part::Caller, yes, batch).expect("calls");
        drop(one);
        [report, answers.join().expect("it answers")]
    })
}

/// `n` devices that each hold the memories 1 to `most`.
pub fn holding(name: &str, n: usize, most: u64) -> Vec<Paired> {
    let mut d = owner(name, n);
    for i in 1..=most {
        d[0].write(i, &format!("kettle {i}"));
    }
    for other in 1..n {
        let ends = meet(&mut d, 0, other, AT, &Allowed::default());
        assert!(ends[0].same);
    }
    d
}

pub fn ask(end: &mut End, value: &Value) -> Value {
    let said = written::payload(&value.to_string());
    wire::send(end, &said).expect("sent");
    let heard = wire::receive(end, wire::MOST_BYTES).expect("heard");
    serde_json::from_str(&canonical_payload(&heard).expect("json")).expect("json")
}

/// What `d` makes of a listed device, no admin, that does as `says`.
pub fn against(d: &mut Paired, says: impl FnOnce(&DeviceKey, &mut End) + Send) -> Report {
    let key = DeviceKey::from_seed(&[7; 32]);
    let list = Devices::started(&d.key, "d0")
        .and_then(|l| l.with(&d.key, "me", key.public()))
        .expect("a list");
    d.store
        .keep_devices(&mut provider(), &list, None)
        .expect("kept");
    let (mut one, mut other) = line(usize::MAX);
    std::thread::scope(|scope| {
        let called = scope.spawn(move || {
            let (own, nonce) = (key.public().to_hex(), "ab".repeat(32));
            wire::open(&mut one).expect("open");
            wire::opened(&mut one).expect("opened");
            let hello = ask(
                &mut one,
                &json!({"kind": "hello", "device": own, "nonce": nonce}),
            );
            let body = json!({"answerer": hello["device"], "answerer_nonce": hello["nonce"],
                "caller": own, "caller_nonce": nonce, "protocol": 1, "side": "caller"});
            let body = written::payload(&body.to_string());
            let proof = key.sign("exchange", &body).expect("signed");
            ask(
                &mut one,
                &json!({"kind": "devices", "proof": proof, "list": null, "today": "2001-02-03"}),
            );
            says(&key, &mut one);
            ask(
                &mut one,
                &json!({"kind": "done", "held_back": [], "same": true}),
            );
        });
        let mut clock = provider();
        let lent = &mut (&mut d.store, &mut clock as &mut dyn Provider);
        let ended = answer(lent, &mut other, BRAKE);
        called.join().expect("it calls");
        ended.expect("well")
    })
}

/// What `d` answers a listed device that sends it `said`, and then is gone.
pub fn answers(d: &mut Paired, said: &Value) -> Value {
    let mut heard = Value::Null;
    let ended = catch_unwind(AssertUnwindSafe(|| {
        against(d, |_, end| {
            all(end, 1);
            heard = ask(end, said);
            // Not a panic that is printed: it is what the test wants.
            resume_unwind(Box::new(()));
        })
    }));
    assert!(ended.is_err());
    heard
}

pub fn value(of: &PyValue) -> Value {
    serde_json::from_str(&canonical_payload(of).expect("json")).expect("json")
}

impl Paired {
    pub fn write_words(&mut self, most: u64) {
        for n in 1..=most {
            self.write(n, &word(n));
        }
    }
    /// Of how many memories is the first text still there, by the log too?
    pub fn words_left(&self, most: u64) -> usize {
        (1..=most).filter(|n| self.holds(&word(*n)) > 0).count()
    }
    pub fn limit_row(&self) -> String {
        self.texts("SELECT value FROM meta WHERE key = 'sync_brake'")
            .concat()
    }
    pub fn newer(&mut self, like: &str, body: Option<&str>) {
        let last = format!(
            "SELECT payload FROM log WHERE kind = 'memory_put' \
             AND payload LIKE '%{like}%' ORDER BY seq DESC"
        );
        let mut row: Value = serde_json::from_str(&self.texts(&last)[0]).expect("json");
        row["memory"]["mood"] = json!("keepsake");
        if let Some(body) = body {
            row["memory"]["body"] = json!(body);
        }
        let items = json!({"edit": "mutate", "items": [["memory_put", row]]});
        super::bulk::setup(&items, &mut self.store, instant(AT));
    }
    /// Forget `ids`, whether or not the store has them.
    pub fn forget_ids(&mut self, ids: &[String]) {
        self.store
            .forget_missing_ok(&mut provider(), ids, Relink::default(), None)
            .expect("forgotten");
    }
}

pub fn word(n: u64) -> String {
    format!("zqown{n:03}zq")
}

/// A row for `memory`: of a new text with `content`, or a merge.
pub fn row(
    key: &DeviceKey,
    memory: &str,
    id: String,
    parents: Vec<String>,
    from: Vec<String>,
    content: Option<(Salt, &Value)>,
) -> Value {
    let version = Version {
        id,
        parents,
        split_from: from,
        restates: false,
        changes: 0,
    };
    let commitment = content.map(|(salt, content)| {
        salt.commit(&payload(&content.to_string()))
            .expect("commits")
    });
    let row = Row::signed(key, memory, version, commitment).expect("signed");
    value(&row.sent())
}

pub fn forget(key: &DeviceKey, end: &mut End, id: &str) -> Value {
    let row = Forget::signed(key, id, &instant(AT)).expect("signed");
    let rows = [value(&row.sent())];
    ask(end, &json!({"kind": "forget", "rows": rows, "want": []}))
}

/// The memories 1 to `most`, as the store gives them.
pub fn all(end: &mut End, most: u64) -> Vec<Value> {
    ask(end, &json!({"kind": "heads", "digest": "x"}));
    (1..=most)
        .map(|n| {
            let want = json!({"kind": "memories", "memories": [], "want": [m(n)]});
            ask(end, &want)["memories"][0].clone()
        })
        .collect()
}

pub fn give(end: &mut End, memories: Vec<Value>) -> usize {
    let sent = json!({"kind": "memories", "memories": memories, "want": []});
    ask(end, &sent)["refused"].as_array().expect("a list").len()
}

/// The version it stands at.
pub fn text_id(memory: &Value) -> String {
    let rows = memory["versions"].as_array().expect("a list");
    let rows = || rows.iter().map(|row| &row["body"]);
    let parents: Vec<&Value> = rows()
        .flat_map(|body| body["parents"].as_array().expect("a list"))
        .collect();
    let mut heads = rows().map(|body| &body["id"]);
    let head = heads.find(|id| !parents.contains(id)).expect("a head");
    head.as_str().expect("an id").to_owned()
}

/// `memory` as it is, and said to be a copy of `of` as well.
pub fn also_a_copy(key: &DeviceKey, n: u64, mut memory: Value, of: &str) -> Value {
    let (own, root) = (text_id(&memory), m(5000 + n));
    let salt = Salt::draw().expect("salt");
    let content = Some((salt, &memory["content"]));
    let root_row = row(
        key,
        &m(n),
        root.clone(),
        vec![],
        vec![of.to_owned()],
        content,
    );
    let merged = merge_id(&m(n), &own, &root);
    let merged = row(key, &m(n), merged, vec![own, root], vec![], None);
    let versions = memory["versions"].as_array_mut().expect("a list");
    versions.extend([root_row, merged]);
    memory
}

/// `memory` edited to say nothing of what it said, by the version `id`.
pub fn edited(key: &DeviceKey, n: u64, memory: Value, id: String) -> Value {
    changed(key, n, memory, id, |content| {
        content["body"] = json!("nothing");
    })
}

pub fn changed(
    key: &DeviceKey,
    n: u64,
    mut memory: Value,
    id: String,
    change: impl Fn(&mut Value),
) -> Value {
    let mut content = memory["content"].clone();
    change(&mut content);
    let salt = Salt::draw().expect("salt");
    let parents = vec![text_id(&memory)];
    let edit = row(key, &m(n), id, parents, vec![], Some((salt, &content)));
    let versions = memory["versions"].as_array_mut().expect("a list");
    versions.push(edit);
    memory["content"] = content;
    memory["salt"] = json!(salt.to_hex());
    memory
}
