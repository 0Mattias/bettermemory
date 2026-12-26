//! What an exchange costs in memory at worst: a listed device sends the
//! largest message of each kind, and the peak of this process is read. The
//! boards that keep a store have 16 GB and run other work beside it.
#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::io::Write;

use bettermemory_core::json::canonical_payload;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::exchange::{answer, call, Allowed};
use bettermemory_core::store::given;
use bettermemory_core::sync::device::DeviceKey;
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::{edit_id, Version};
use bettermemory_core::sync::rows::{Row, Salt};
use bettermemory_core::sync::wire::{self, MOST_BYTES, MOST_VALUES};
use common::owner::{line, owner, End, LIMITS};
use common::paired::{m, provider, Paired};
use serde_json::{json, Value};

/// The most that a message may add, in MiB, while it is read and answered.
const MOST: usize = 400;

impl Paired {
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

fn status(name: &str) -> usize {
    let all = fs::read_to_string("/proc/self/status").expect("read");
    let line = all.lines().find(|line| line.starts_with(name));
    let words = line.expect("a line").split_whitespace().nth(1);
    words.expect("a number").parse::<usize>().expect("kB") / 1024
}

fn message(value: &Value) -> PyValue {
    common::written::payload(&value.to_string())
}

fn heard(end: &mut End) -> PyValue {
    wire::receive(end, MOST_BYTES).expect("heard")
}

/// As the caller with `key`, up to where questions are asked.
fn greet(end: &mut End, key: &DeviceKey) {
    let own = key.public().to_hex();
    let nonce = "ab".repeat(32);
    let first = json!({"kind": "hello", "device": own, "nonce": nonce});
    wire::open(end).expect("open");
    wire::send(end, &message(&first)).expect("sent");
    wire::opened(end).expect("opened");
    let hello = canonical_payload(&heard(end)).expect("json");
    let hello: Value = serde_json::from_str(&hello).expect("json");
    let body = json!({"answerer": hello["device"], "answerer_nonce": hello["nonce"],
        "caller": own, "caller_nonce": nonce, "protocol": 1, "side": "caller"});
    let proof = key.sign("exchange", &message(&body)).expect("signed");
    let list = json!({"kind": "devices", "proof": proof, "list": null, "today": "2001-02-03"});
    wire::send(end, &message(&list)).expect("sent");
    heard(end);
}

/// `kind` with as many of `item` under `key` as one message holds.
fn full(kind: &str, key: &str, item: &str, rest: &str) -> String {
    let values = item.matches(['[', '{', ',']).count() + 1;
    let count = (MOST_VALUES / values).min((MOST_BYTES - 500) / (item.len() + 1)) - 5;
    let items = vec![item; count].join(",");
    format!("{{\"kind\":\"{kind}\",\"{key}\":[{items}]{rest}}}")
}

/// The memory `n` as the device with `key` could send it, with `count`
/// versions.
fn long(d: &mut Paired, key: &DeviceKey, n: u64, count: usize) -> String {
    d.write(1, "the kettle");
    d.store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    let real = given::memory(d.store.connection(), &m(1))
        .expect("read")
        .expect("one");
    let content = real.get("content").expect("content").clone();
    let salt = Salt::draw().expect("salt");
    let commitment = salt.commit(&content).expect("commits");
    let mut parents = Vec::new();
    let mut rows = Vec::new();
    for at in 0..count {
        let id = edit_id((at as u128 + (u128::from(n) << 64)).to_be_bytes());
        let version = Version {
            id: id.clone(),
            parents: std::mem::replace(&mut parents, vec![id]),
            split_from: Vec::new(),
            restates: false,
            changes: 0,
        };
        rows.push(
            Row::signed(key, &m(n), version, Some(commitment))
                .expect("signed")
                .sent(),
        );
    }
    let of = |key: &str, value| (PyValue::str(key), value);
    let memory = PyValue::Dict(vec![
        of("content", content),
        of("memory_id", PyValue::str(&m(n))),
        of("salt", PyValue::str(&salt.to_hex())),
        of("versions", PyValue::List(rows)),
    ]);
    canonical_payload(&memory).expect("json")
}

/// The same as the one that answers, up to where `heads` are asked for.
fn answer_greeting(end: &mut End, key: &DeviceKey) {
    let own = key.public().to_hex();
    let nonce = "cd".repeat(32);
    wire::open(end).expect("open");
    wire::opened(end).expect("opened");
    let hello = canonical_payload(&heard(end)).expect("json");
    let hello: Value = serde_json::from_str(&hello).expect("json");
    let body = json!({"answerer": own, "answerer_nonce": nonce, "caller": hello["device"],
        "caller_nonce": hello["nonce"], "protocol": 1, "side": "answerer"});
    let proof = key.sign("exchange", &message(&body)).expect("signed");
    let mut says = json!({"kind": "hello", "device": own, "nonce": nonce, "proof": proof});
    loop {
        wire::send(end, &message(&says)).expect("sent");
        let asked = canonical_payload(&heard(end)).expect("json");
        let asked: Value = serde_json::from_str(&asked).expect("json");
        says = match asked["kind"].as_str().expect("a kind") {
            "heads" => return,
            "devices" => json!({"list": null, "today": "2001-02-03"}),
            "forgets" => json!({"ids": null}),
            "forgotten" => json!({"held_back": []}),
            other => panic!("asked for {other}"),
        };
        says["kind"] = asked["kind"].clone();
    }
}

/// As many pairs of a key and an id as one message holds.
fn pairs() -> String {
    let count = (MOST_BYTES - 200) / 72;
    let id = |n: usize| edit_id((n as u128).to_be_bytes());
    let pairs: Vec<String> = (0..count.min(MOST_VALUES - 5))
        .map(|n| format!("\"{}\":\"{}\"", id(n), id(n)))
        .collect();
    pairs.join(",")
}

#[test]
fn the_largest_messages_are_no_burden() {
    let id = format!("\"{}\"", m(1));
    let none = ",\"want\":[]";
    let key = DeviceKey::from_seed(&[7; 32]);
    let mut other = owner("em-other", 1);
    // A build without optimization takes minutes over the longest.
    let count = if cfg!(debug_assertions) { 500 } else { 10_000 };
    let long = [7, 8]
        .map(|n| long(&mut other[0], &key, n, count))
        .join(",");
    let rows =
        |items: &str| format!("{{\"kind\":\"memories\",\"memories\":[{items}],\"want\":[]}}");
    // What is sent, to the one that calls or to the one that answers.
    let messages: [(&str, bool, &dyn Fn() -> String); 9] = [
        ("many rows", false, &|| {
            full("forget", "rows", "{\"a\":\"b\"}", none)
        }),
        ("nested rows", false, &|| {
            full("memories", "memories", "{\"a\":{\"b\":{}}}", none)
        }),
        ("ids", false, &|| full("forgotten", "ids", &id, "")),
        ("wants", false, &|| {
            full("memories", "want", &id, ",\"memories\":[]")
        }),
        ("one text", false, &|| {
            format!(
                "{{\"kind\":\"took\",\"refused\":[\"{}\"]}}",
                "kettle ".repeat(MOST_BYTES / 7 - 50)
            )
        }),
        ("long histories", false, &|| rows(&long)),
        ("a wide row", false, &|| rows(&format!("{{{}}}", pairs()))),
        ("a wide memory", false, &|| {
            rows(&format!("{{\"content\":{{{}}}}}", pairs()))
        }),
        ("heads", true, &|| {
            format!(
                "{{\"kind\":\"heads\",\"heads\":{{{}}},\"days\":null,\"said\":null,\
                 \"projects\":[],\"homes\":{{}}}}",
                pairs()
            )
        }),
    ];
    let start = status("VmRSS");
    let mut most = 0;
    for (what, calls, message) in messages {
        let message = message();
        assert!(message.len() <= MOST_BYTES, "{what}: {}", message.len());
        assert!(wire::values(&message) <= MOST_VALUES, "{what}");
        let mut d = owner(&format!("em-{}", what.replace(' ', "-")), 1);
        let list = d[0]
            .devices()
            .with(&d[0].key, "me", key.public())
            .expect("added");
        d[0].list_is(&list);
        d[0].write(1, "the ladder");
        let (mut one, mut other) = line(usize::MAX);
        let store = &mut d[0].store;
        let (added, said) = std::thread::scope(|scope| {
            scope.spawn(move || {
                let mut clock = provider();
                let lent = &mut (store, &mut clock as &mut dyn Provider);
                drop(if calls {
                    call(lent, &mut other, LIMITS, &Allowed::default())
                } else {
                    answer(lent, &mut other, LIMITS)
                });
            });
            if calls {
                answer_greeting(&mut one, &key);
            } else {
                greet(&mut one, &key);
            }
            drop(fs::write("/proc/self/clear_refs", "5"));
            let length = u32::try_from(message.len()).expect("small");
            one.write_all(&length.to_be_bytes()).expect("sent");
            one.write_all(message.as_bytes()).expect("sent");
            let said = canonical_payload(&heard(&mut one)).expect("json");
            drop(one);
            (status("VmHWM") - start, said)
        });
        let said: String = said.chars().take(100).collect();
        println!("{what}: {added} MiB for {} bytes, {said}", message.len());
        most = most.max(added);
    }
    assert!(most < MOST, "{most} MiB");
}
