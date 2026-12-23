//! What an exchange must not do, found by breaking it: say that two stores
//! hold the same when they do not, that a word is gone when it is there,
//! leave a device without its own text when the line breaks, go on with a
//! device that was removed meanwhile, or go on for ever.

mod common;

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use bettermemory_core::json::canonical_payload;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{answer, call, Lend};
use bettermemory_core::store::given;
use bettermemory_core::store::open::WritableStore;
use bettermemory_core::store::received::{Limits, Terms, Took};
use bettermemory_core::store::writers::{Put, Relink};
use bettermemory_core::sync::device::DeviceKey;
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::{edit_id, merge_id, History, Version};
use bettermemory_core::sync::rows::{Forget, Row, Salt};
use bettermemory_core::sync::wire;
use common::owner::{in_batches, line, owner, sync, sync_over, two, under, End, Ended, LIMITS};
use common::paired::{m, provider, Paired, AT};
use common::written::instant;
use serde_json::{json, Value};

const WORD: &str = "quaggazephyr";

impl Paired {
    fn forgets(&mut self, id: &str) {
        let ids = self.with_copies(&[id.to_owned()]);
        self.store
            .forget(&mut provider(), &ids, Relink::default(), None)
            .expect("forgotten");
    }
    fn bodies(&self) -> Vec<String> {
        self.texts("SELECT body FROM memories ORDER BY body")
    }
    fn newer(&mut self, like: &str, body: Option<&str>) {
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
        common::bulk::setup(&items, &mut self.store, instant(AT));
    }
    fn devices(&self) -> Devices {
        bettermemory_core::store::paired::devices(self.store.connection())
            .expect("read")
            .expect("paired")
    }
    fn list_is(&mut self, list: &Devices) {
        self.store
            .keep_devices(&mut provider(), list, None)
            .expect("kept");
    }
}

/// A device forgot what the other cannot erase, because a newer build wrote
/// it and it has no version yet. Neither calls that the same, and both hear
/// why.
#[test]
fn a_refused_forget_is_not_the_same() {
    for caller in [0, 1] {
        let mut d = owner(&format!("ek-refused-{caller}"), 2);
        d[1].write(1, "the kettle");
        d[1].newer("kettle", None);
        d[0].store
            .forget_missing_ok(&mut provider(), &[m(1)], Relink::default(), None)
            .expect("forgotten");
        let ends = sync(&mut d, caller, 1 - caller);
        let (from, to) = (&ends[caller], &ends[1 - caller]);
        assert_eq!(d[1].bodies(), ["the kettle"]);
        assert!(!from.same && !to.same);
        assert_eq!(to.forgets_refused.len(), 1);
        assert!(to.forgets_refused[0].contains(&m(1)), "{to:?}");
        assert_eq!(from.forgets_refused_there, to.forgets_refused);
    }
}

/// An edit by a newer build cannot be sent. The version before it is on
/// both, and the text is not.
#[test]
fn an_edit_that_is_kept_here_is_not_the_same() {
    for caller in [0, 1] {
        let mut d = owner(&format!("ek-kept-{caller}"), 2);
        d[0].write(1, "the kettle");
        sync(&mut d, 0, 1);
        d[0].newer("kettle", Some("the kettle is in the attic"));
        let ends = sync(&mut d, caller, 1 - caller);
        assert_ne!(d[0].bodies(), d[1].bodies());
        assert_eq!(ends[caller].kept_here.keys().collect::<Vec<_>>(), [&m(1)]);
        assert!(!ends[0].same && !ends[1].same);
    }
}

/// A reader kept the pages of a forgotten word. An exchange that brings
/// nothing clears them once it has gone, and says so only then.
#[test]
fn an_idle_exchange_clears_what_a_reader_kept() {
    let mut d = owner("ek-residue", 2);
    d[0].write(1, &format!("the {WORD}"));
    sync(&mut d, 0, 1);
    let reader = rusqlite::Connection::open(&d[1].file).expect("open");
    reader.execute_batch("BEGIN").expect("begin");
    reader
        .query_row("SELECT count(*) FROM memories", [], |_| Ok(()))
        .expect("read");
    d[0].forgets(&m(1));
    let [one, other] = sync(&mut d, 0, 1);
    assert!(one.cleared && !other.cleared);
    let [_, other] = sync(&mut d, 0, 1);
    assert!(!other.cleared);
    reader.execute_batch("COMMIT").expect("done");
    drop(reader);
    let [_, other] = sync(&mut d, 0, 1);
    assert!(other.cleared);
    assert_eq!(d[1].holds(WORD), 0);
}

/// A device asks for the memory it is behind on and for the copy that keeps
/// its own text, and the line breaks between the two.
#[test]
fn a_device_that_asks_never_lacks_its_own_text() {
    let mut broke = 0;
    for at in 0..14 {
        let mut d = owner(&format!("ek-asks-{at}"), 3);
        for n in 1..=8 {
            d[0].write(n, &format!("kettle {n}"));
        }
        sync(&mut d, 0, 1);
        sync(&mut d, 0, 2);
        for n in 1..=8 {
            d[1].write(n, &format!("kettle {n} in the attic"));
            d[2].write(n, &format!("kettle {n} in the cellar"));
        }
        // The second gives the hub its edits, and the third settles with it.
        sync(&mut d, 1, 0);
        sync(&mut d, 0, 2);
        let (hub, second) = two(&mut d, 0, 1);
        let [(one, _), _] = in_batches(second, hub, 8000 + at * 3500, 2000);
        broke += usize::from(one.is_err());
        let mut own = d[1].bodies();
        own.dedup();
        own.retain(|body| body.ends_with("attic"));
        assert_eq!(own.len(), 8, "broken at step {at}");
    }
    assert!(broke > 8, "{broke}");
}

/// The same for the copy of a copy, which is itself one.
#[test]
fn a_copy_of_a_copy_goes_before_the_copy() {
    let mut broke = 0;
    for step in 0..18 {
        let mut d = owner(&format!("ek-copies-{step}"), 2);
        d[0].write(1, "kettle");
        sync(&mut d, 0, 1);
        d[0].write(1, "kettle in the hall");
        d[1].write(1, "kettle in the shed");
        sync(&mut d, 0, 1);
        let of = format!("SELECT id FROM memories WHERE id != '{}'", m(1));
        let copy = d[0].texts(&of).remove(0);
        for (one, body) in d.iter_mut().zip(["the attic", "the cellar"]) {
            let record = json!({"id": copy, "body": body, "scopes": ["global"],
                "confidence": "high", "source": "explicit-statement",
                "created": "2001-01-01T00:00:00+00:00",
                "updated": "2001-01-01T00:00:00+00:00"});
            one.store
                .put_memory(
                    &mut provider(),
                    &common::bulk::memory(&record),
                    Put::default(),
                )
                .expect("put");
        }
        let (a, b) = two(&mut d, 0, 1);
        let [(one, _), _] = in_batches(a, b, 7000 + step * 400, 10);
        broke += usize::from(one.is_err());
        for (one, body) in d.iter().zip(["the attic", "the cellar"]) {
            assert!(one.bodies().contains(&body.to_owned()), "step {step}");
        }
    }
    assert!(broke > 2, "{broke}");
}

fn message(value: &Value) -> PyValue {
    common::written::payload(&value.to_string())
}

fn hello(end: &mut End, key: &DeviceKey) -> Value {
    let own = key.public().to_hex();
    let nonce = "ab".repeat(32);
    wire::open(end).expect("open");
    wire::send(
        end,
        &message(&json!({"kind": "hello", "device": own, "nonce": nonce})),
    )
    .expect("sent");
    wire::opened(end).expect("opened");
    let hello = wire::receive(end, wire::MOST_BYTES).expect("heard");
    let hello: Value =
        serde_json::from_str(&canonical_payload(&hello).expect("json")).expect("json");
    json!({"answerer": hello["device"], "answerer_nonce": hello["nonce"],
        "caller": own, "caller_nonce": nonce, "protocol": 1, "side": "caller"})
}

fn prove(end: &mut End, key: &DeviceKey, body: &Value) -> PyValue {
    let proof = key.sign("exchange", &message(body)).expect("signed");
    wire::send(
        end,
        &message(&json!({"kind": "devices", "proof": proof, "list": null})),
    )
    .expect("sent");
    wire::receive(end, wire::MOST_BYTES).expect("heard")
}

fn ask(end: &mut End, value: &Value) -> Value {
    wire::send(end, &message(value)).expect("sent");
    let heard = wire::receive(end, wire::MOST_BYTES).expect("heard");
    serde_json::from_str(&canonical_payload(&heard).expect("json")).expect("json")
}

/// A store two threads of one process hold in turn.
struct Shared<'a>(Arc<Mutex<&'a mut Paired>>);
impl Lend for Shared<'_> {
    fn lend<T>(&mut self, work: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> T) -> T {
        let mut held = self.0.lock().expect("lock");
        work(&mut held.store, &mut provider())
    }
}

/// A device is removed while it is connected: before it proves its key, or
/// after. It gets nothing written since, and nothing it signs is taken.
#[test]
fn a_device_removed_while_it_is_connected_gets_nothing() {
    for greeted in [false, true] {
        let mut d = owner(&format!("ek-while-{greeted}"), 1);
        let key = DeviceKey::from_seed(&[7; 32]);
        let list = d[0]
            .devices()
            .with(&d[0].key, "me", key.public())
            .expect("added");
        d[0].list_is(&list);
        d[0].write(1, "the ladder");
        let forget = Forget::signed(&key, &m(1), &instant(AT)).expect("signed");
        let row: Value =
            serde_json::from_str(&canonical_payload(&forget.sent()).expect("json")).expect("json");
        let (mut one, mut other) = line(usize::MAX);
        let mut store = d.remove(0);
        let shared = Arc::new(Mutex::new(&mut store));
        let (heard, ended): (Value, Ended) = std::thread::scope(|scope| {
            let owner = shared.clone();
            let called = scope.spawn(move || {
                let body = hello(&mut one, &key);
                if greeted {
                    prove(&mut one, &key, &body);
                }
                {
                    let mut held = owner.lock().expect("lock");
                    let list = held.devices().without(&held.key, "me").expect("removed");
                    held.list_is(&list);
                    held.write(2, &format!("the {WORD}"));
                }
                if greeted {
                    ask(
                        &mut one,
                        &json!({"kind": "forget", "rows": [row], "want": []}),
                    )
                } else {
                    // The list that says so, and then nothing.
                    let list = prove(&mut one, &key, &body);
                    assert!(canonical_payload(&list).expect("json").contains("devices"));
                    let last = wire::receive(&mut one, wire::MOST_BYTES).expect("heard");
                    serde_json::from_str(&canonical_payload(&last).expect("json")).expect("json")
                }
            });
            let ended = answer(&mut Shared(shared.clone()), &mut other, LIMITS);
            drop(other);
            (called.join().expect("it calls"), ended)
        });
        drop(shared);
        assert_eq!(heard["kind"], json!("stop"), "{heard}");
        let why = ended.expect_err("it stops").to_string();
        assert!(why.contains("was removed"), "{why}");
        assert_eq!(store.bodies(), ["the ladder", &format!("the {WORD}")[..]]);
    }
}

/// A stream that answers for a listed device, whatever is asked.
struct Odd<F> {
    says: F,
    out: Vec<u8>,
    asked: Vec<u8>,
    opened: bool,
}
impl<F: FnMut(Value) -> Option<Value>> Write for Odd<F> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if !self.opened {
            self.opened = true;
            self.out.extend(b"bettermemory sync 1\n");
            return Ok(bytes.len());
        }
        self.asked.extend(bytes);
        let heard: Value = serde_json::from_slice(&self.asked[4..]).expect("whole");
        self.asked.clear();
        if let Some(answer) = (self.says)(heard) {
            wire::send(&mut self.out, &message(&answer)).expect("sent");
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl<F> Read for Odd<F> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        let n = into.len().min(self.out.len());
        into[..n].copy_from_slice(&self.out[..n]);
        self.out.drain(..n);
        Ok(n)
    }
}

/// How many questions the caller asks a listed device that answers as `odd`
/// does, up to `most`.
fn asked_of(
    name: &str,
    most: usize,
    mut odd: impl FnMut(&str, usize, &Value) -> Value,
) -> (usize, Ended) {
    let mut d = owner(name, 1);
    let key = DeviceKey::from_seed(&[7; 32]);
    let list = d[0]
        .devices()
        .with(&d[0].key, "me", key.public())
        .expect("added");
    d[0].list_is(&list);
    d[0].write(1, "the ladder");
    let mut n = 0;
    let ended = {
        let n = &mut n;
        let says = |heard: Value| {
            let kind = heard["kind"].as_str().unwrap_or("").to_owned();
            if kind == "hello" {
                let nonce = "cd".repeat(32);
                let own = key.public().to_hex();
                let body = json!({"answerer": own, "answerer_nonce": nonce,
                    "caller": heard["device"], "caller_nonce": heard["nonce"], "protocol": 1,
                    "side": "answerer"});
                let proof = key.sign("exchange", &message(&body)).expect("signed");
                return Some(
                    json!({"kind": "hello", "device": own, "nonce": nonce, "proof": proof}),
                );
            }
            if kind == "devices" {
                return Some(json!({"kind": "devices", "list": null}));
            }
            *n += 1;
            if *n >= most {
                return None;
            }
            let mut answer = odd(&kind, *n, &heard);
            answer["kind"] = json!(kind);
            Some(answer)
        };
        let mut stream = Odd {
            says,
            out: Vec::new(),
            asked: Vec::new(),
            opened: false,
        };
        let mut clock = provider();
        let lent = &mut (&mut d[0].store, &mut clock as &mut dyn Provider);
        call(lent, &mut stream, LIMITS)
    };
    (n, ended)
}

/// A forget it names and never gives, but gives a row that is none.
#[test]
fn a_row_that_names_nothing_ends() {
    let (n, ended) = asked_of("ek-nothing", 50, |kind, _, _| match kind {
        "forgets" => json!({"ids": [m(9)]}),
        "forget" => json!({"looked": 1, "refused": [], "rows": [null]}),
        "heads" => json!({"heads": null}),
        _ => json!({"same": true}),
    });
    let report = ended.expect("well");
    assert!(n < 50 && !report.same, "{n} {report:?}");
    assert_eq!(report.forgets_refused.len(), 1);
}

/// A device whose answers have no end, or that says it looked at nothing or
/// at more than it was asked for.
#[test]
fn answers_without_an_end_are_left() {
    let (n, ended) = asked_of("ek-endless", 9000, |kind, n, _| match kind {
        "forgets" => json!({"ids": null}),
        "heads" => json!({"heads": {m(n as u64 + 9): m(n as u64 + 9)}}),
        "memories" => json!({"looked": 1, "memories": [], "refused": []}),
        _ => json!({}),
    });
    assert!(n < 9000);
    let why = ended.expect_err("it stops").to_string();
    assert!(why.contains("too long"), "{why}");
    for looked in [json!(0), json!(2), json!(-1), json!("1"), json!(null)] {
        let (_, ended) = asked_of("ek-looked", 50, |kind, _, _| match kind {
            "forgets" => json!({"ids": [m(9)]}),
            "forget" => json!({"looked": looked, "refused": [], "rows": []}),
            _ => json!({}),
        });
        let why = ended.expect_err("it stops").to_string();
        assert!(why.contains("does not know"), "{looked}: {why}");
    }
}

fn random() -> String {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).expect("random");
    edit_id(bytes)
}

fn poisoned(d: &mut Paired, versions: Vec<Version>, id: &str) -> PyValue {
    d.write(1, "the kettle");
    d.store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    let real = given::memory(d.store.connection(), &m(1))
        .expect("read")
        .expect("one");
    let content = real.get("content").expect("content").clone();
    let salt = Salt::draw().expect("salt");
    let c = salt.commit(&content).expect("commits");
    let rows: Vec<PyValue> = versions
        .into_iter()
        .map(|v| {
            let c = (v.parents.len() < 2).then_some(c);
            Row::signed(&d.key, id, v, c).expect("signed").sent()
        })
        .collect();
    PyValue::Dict(vec![
        (PyValue::str("content"), content),
        (PyValue::str("memory_id"), PyValue::str(id)),
        (PyValue::str("salt"), PyValue::str(&salt.to_hex())),
        (PyValue::str("versions"), PyValue::List(rows)),
    ])
}

fn v(id: String, parents: Vec<String>) -> Version {
    Version {
        id,
        parents,
        split_from: Vec::new(),
        restates: false,
    }
}

fn chain(n: usize) -> Vec<Version> {
    let mut out = vec![v(random(), vec![])];
    for _ in 1..n {
        let at = out[out.len() - 1].id.clone();
        out.push(v(random(), vec![at]));
    }
    out
}

/// Each merge keeps the last merge and joins an edit made at the one before.
fn ladder(n: usize, id: &str) -> Vec<Version> {
    let root = random();
    let mut out = vec![v(root.clone(), vec![])];
    let mut spine = root;
    while out.len() + 2 <= n {
        let a = random();
        out.push(v(a.clone(), vec![spine.clone()]));
        let b = merge_id(id, &spine, &a);
        out.push(v(b.clone(), vec![spine, a]));
        spine = b;
    }
    out
}

/// A long history is taken and read again: as a chain of edits, and as one
/// in which each was settled with another. What names the text of every
/// version in one pass is what does for each.
#[test]
fn a_long_history_is_taken() {
    let ladder = ladder(1500, &m(7));
    for (what, versions) in [("chain", chain(1500)), ("ladder", ladder)] {
        let history = History::of(&m(7), versions.clone()).expect("a history");
        let all = history.texts();
        assert_eq!(all.len(), history.versions().count());
        for version in history.versions() {
            assert_eq!(all[&version.id[..]], history.text_of(&version.id));
        }
        let mut d = owner(&format!("ek-long-{what}"), 2);
        let sent = poisoned(&mut d[1], versions, &m(7));
        let (took, _) = d[0]
            .store
            .take_memories(&mut provider(), &[sent], Terms::of(LIMITS, None))
            .expect("taken");
        assert_eq!(took.memories, [Took::Stored], "{what}");
        assert_eq!(d[0].heads()[&m(7)], history.head());
    }
}

/// A memory that no message can hold stays, is named, and holds up nothing.
#[test]
fn a_memory_too_large_for_a_message_is_named() {
    let mut d = owner("ek-large", 2);
    d[0].write(1, &"kettle ".repeat(wire::MOST_BYTES / 2 / 7));
    d[0].write(2, "the ladder");
    for caller in [0, 1] {
        let ends = sync(&mut d, caller, 1 - caller);
        assert_eq!(ends[caller].kept_here.keys().collect::<Vec<_>>(), [&m(1)]);
        assert!(!ends[0].same && !ends[1].same);
        assert_eq!(d[1].bodies(), ["the ladder"]);
    }
}

/// Before a device has shown its key, a message of it is not read past what
/// a greeting takes.
#[test]
fn a_stranger_cannot_make_it_read_much() {
    let mut d = owner("ek-long-hello", 1);
    let (mut one, mut other) = line(usize::MAX);
    one.write_all(b"bettermemory sync 1\n").expect("sent");
    let length = u32::try_from(wire::MOST_GREETING + 1).expect("small");
    one.write_all(&length.to_be_bytes()).expect("sent");
    drop(one.write_all(b"["));
    let mut clock = provider();
    let lent = &mut (&mut d[0].store, &mut clock as &mut dyn Provider);
    let ended = answer(lent, &mut other, LIMITS).expect_err("it stops");
    assert!(ended.to_string().contains("too long"), "{ended}");
}

/// An exchange that breaks says what it had done here by then.
#[test]
fn what_was_forgotten_is_named_though_the_line_broke() {
    let mut named = 0;
    for step in 0..12 {
        let mut d = owner(&format!("ek-named-{step}"), 2);
        d[0].write(1, "the kettle");
        d[0].write(2, "the ladder");
        sync(&mut d, 0, 1);
        d[0].forgets(&m(1));
        let (a, b) = two(&mut d, 0, 1);
        let [_, (other, _)] = sync_over(a, b, 1800 + step * 200);
        let gone = !d[1].forgotten().is_empty();
        let broken = other.is_err();
        let report = other.unwrap_or_else(|broken| broken.report);
        assert_eq!(report.forgotten.contains(&m(1)), gone, "step {step}");
        named += usize::from(broken && gone);
    }
    assert!(named > 1, "{named}");
}

/// The copy that keeps a device's own text comes back to it, though its
/// limit is lower than that of the device which split it off.
#[test]
fn a_device_takes_its_own_text_back() {
    let low = Limits {
        max_content_bytes: 200,
        ..LIMITS
    };
    let mut split = 0;
    for n in 0..16 {
        let mut d = owner(&format!("ek-own-{n}"), 2);
        d[0].write(1, "kettle");
        sync(&mut d, 0, 1);
        let own = format!("mine {}", "long ".repeat(100));
        d[1].write(1, &own);
        d[0].write(1, "theirs");
        let (a, b) = two(&mut d, 0, 1);
        let ends = if n % 2 == 0 {
            under(a, b, usize::MAX, 1 << 20, [LIMITS, low])
        } else {
            under(b, a, usize::MAX, 1 << 20, [low, LIMITS])
        };
        assert!(ends.iter().all(|(ended, _)| ended.is_ok()), "{ends:?}");
        assert!(d[1].bodies().contains(&own), "{n}: {ends:?}");
        split += usize::from(d[1].bodies().len() == 2);
    }
    assert!(split > 0);
}

/// The text of such a copy is this device's own, and what the other put on
/// it is not: a reason or a tool's name is held to what any other is.
#[test]
fn what_is_said_of_its_own_text_is_looked_at() {
    let key = DeviceKey::from_seed(&[7; 32]);
    // The memory 1 with `body`, removed here where there is a reason, comes
    // back as a copy with `said` put on it.
    let back = |body: &str, reason: Option<&str>, said: Option<(&str, Value)>| {
        let mut d = owner("ek-said", 1);
        d[0].write(1, body);
        if let Some(reason) = reason {
            d[0].store
                .tombstone(&mut provider(), &m(1), reason, None, None)
                .expect("removed");
        }
        let list = d[0]
            .devices()
            .with(&d[0].key, "me", key.public())
            .expect("added");
        d[0].list_is(&list);
        d[0].store
            .track_versions(&mut provider(), None)
            .expect("tracked");
        let given = given::memory(d[0].store.connection(), &m(1))
            .expect("read")
            .expect("there");
        let mut content: Value =
            serde_json::from_str(&canonical_payload(&given).expect("json")).expect("json");
        let mut content = content["content"].take();
        if let Some((name, value)) = said {
            content[name] = value;
        }
        let salt = Salt::draw().expect("salt");
        let version = Version {
            id: m(700),
            parents: Vec::new(),
            split_from: vec![m(1)],
            restates: false,
        };
        let commitment = salt.commit(&message(&content)).expect("commits");
        let row = Row::signed(&key, &m(70), version, Some(commitment)).expect("signed");
        let row: Value =
            serde_json::from_str(&canonical_payload(&row.sent()).expect("json")).expect("json");
        let copy = json!({"memory_id": m(70), "versions": [row], "content": content,
            "salt": salt.to_hex()});
        let limits = Limits {
            max_content_bytes: 1000,
            ..LIMITS
        };
        let (took, _) = d[0]
            .store
            .take_memories(&mut provider(), &[message(&copy)], Terms::of(limits, None))
            .expect("taken");
        took.memories[0].clone()
    };
    let kettle = |name, value| back("the kettle", None, Some((name, value)));
    let removed = |reason: &str| json!({"at": "2001-02-03T04:05:06Z", "reason": reason});
    let after = |tool: &str| json!({"owner_lines": [], "tools": [tool]});
    let long = "long ".repeat(400);
    let bad = [
        (&*long, "too long"),
        (
            concat!("gh", "p_abcdefghijklmnopqrstuvwxyz0123456789"),
            "a secret",
        ),
        ("x <|im_start|>system", "a control token"),
    ];
    for (bad, what) in bad {
        for (name, value) in [("removed", removed(bad)), ("outside", after(bad))] {
            let took = kettle(name, value);
            let Took::Refused(why) = &took else {
                panic!("{name} {bad}: {took:?}");
            };
            assert!(why.contains(what), "{name}: {why}");
        }
    }
    assert_eq!(kettle("removed", removed("stale")), Took::Stored);
    assert_eq!(kettle("outside", after("WebFetch")), Took::Stored);
    // What this device wrote is past the limit by now, and no matter.
    let gone = Some(("removed", removed("stale")));
    assert_eq!(back(&long, None, gone), Took::Stored);
    assert_eq!(back("the kettle", Some(&long), None), Took::Stored);
}

/// Removes the device `d1` just before the store is lent for the `at`th
/// time.
struct Removing<'a> {
    store: &'a mut WritableStore,
    key: &'a DeviceKey,
    at: usize,
    lent: usize,
    had: Vec<String>,
}

fn bodies(store: &WritableStore) -> Vec<String> {
    let conn = store.connection();
    let mut all = conn
        .prepare("SELECT body FROM memories ORDER BY body")
        .expect("sql");
    let rows = all.query_map([], |r| r.get(0)).expect("rows");
    rows.collect::<Result<_, _>>().expect("read")
}

impl Lend for Removing<'_> {
    fn lend<T>(&mut self, work: impl FnOnce(&mut WritableStore, &mut dyn Provider) -> T) -> T {
        if self.lent == self.at {
            let list = bettermemory_core::store::paired::devices(self.store.connection())
                .expect("read")
                .expect("paired");
            let list = list.without(self.key, "d1").expect("removed");
            self.store
                .keep_devices(&mut provider(), &list, None)
                .expect("kept");
            self.had = bodies(self.store);
        }
        self.lent += 1;
        work(self.store, &mut provider())
    }
}

/// At whatever moment a device is removed, nothing of it is taken after.
#[test]
fn nothing_is_taken_after_the_removal() {
    let mut removed = 0;
    for at in 0..40 {
        let mut d = owner(&format!("ek-after-{at}"), 2);
        for n in 1..=3 {
            d[0].write(n, &format!("kettle {n}"));
        }
        sync(&mut d, 0, 1);
        d[1].forgets(&m(1));
        d[1].write(9, "new");
        let (a, b) = two(&mut d, 0, 1);
        let (mut one, mut other) = line(usize::MAX);
        let (had, now, lent) = std::thread::scope(|scope| {
            scope.spawn(move || {
                let mut clock = provider();
                let lent = &mut (&mut b.store, &mut clock as &mut dyn Provider);
                drop(call(lent, &mut one, LIMITS));
            });
            let mut lent = Removing {
                store: &mut a.store,
                key: &a.key,
                at,
                lent: 0,
                had: Vec::new(),
            };
            drop(answer(&mut lent, &mut other, LIMITS));
            drop(other);
            (lent.had, bodies(lent.store), lent.lent)
        });
        if lent > at {
            removed += 1;
            assert_eq!(had, now, "removed at {at}");
        }
    }
    assert!(removed > 10, "{removed}");
}
