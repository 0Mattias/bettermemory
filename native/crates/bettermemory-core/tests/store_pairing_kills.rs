//! What can go wrong while two devices are paired: someone in between, a
//! line that breaks at any byte, a store that fails at any row, a process
//! that dies at any message, and another process that changes the list while
//! the words are compared.

mod common;

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use bettermemory_core::json::canonical_payload;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::create::Provider;
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use bettermemory_core::store::pairing::{self, Ask, Names, Words};
use bettermemory_core::store::tracked::Unchecked;
use bettermemory_core::store::writers::Relink;
use bettermemory_core::sync::content::{self, Record};
use bettermemory_core::sync::device::{self, DeviceKey, PublicKey};
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::{edit_id, History};
use bettermemory_core::sync::pairing::{Answer, Answering, Opening, Reveal};
use bettermemory_core::sync::rows::{Forget, Row, Salt};
use bettermemory_core::sync::wire;
use common::owner::{line, sync_over, two, End};
use common::paired::{m, provider, unpaired, Paired, AT};
use common::pairing::{
    adds, around, joins, key_of, list_of, names_of, own_again, pair, pair_over, remove, reset, why,
    without_keys, Ended, Says,
};
use serde_json::{json, Value};

const MAC: Names<'static> = Names {
    own: "mac",
    other: "hub",
};

fn pair_of(name: &str) -> Vec<Paired> {
    (0..2).map(|i| unpaired(&format!("{name}-{i}"))).collect()
}

fn message(value: &Value) -> PyValue {
    common::written::payload(&value.to_string())
}

fn hear(end: &mut End) -> Option<Value> {
    let heard = wire::receive(end, wire::MOST_GREETING).ok()?;
    let text = canonical_payload(&heard).expect("json");
    Some(serde_json::from_str(&text).expect("json"))
}

fn say(end: &mut End, value: &Value) {
    // It may have hung up by now.
    let _ = wire::send(end, &message(value));
}

fn greet(end: &mut End) {
    wire::open(end).expect("open");
    wire::opened(end).expect("opened");
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(value: &Value) -> [u8; 32] {
    let text = value.as_str().expect("hex");
    std::array::from_fn(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).expect("hex"))
}

fn public(value: &Value) -> PublicKey {
    PublicKey::from_bytes(unhex(value)).expect("a key")
}

fn seeded(n: u8) -> DeviceKey {
    DeviceKey::from_seed(&[n; 32])
}

/// `mac` adds `hub`, and every message between them goes through `change`,
/// which is given its place among the six. How it ended on both, and what
/// was said.
fn through(
    [mac, hub]: [&mut Paired; 2],
    [here, there]: [&mut Says; 2],
    change: &mut dyn FnMut(usize, Value) -> Value,
) -> ([Ended; 2], Vec<Value>) {
    let (mut to_mac, mut mac_end) = line(usize::MAX);
    let (mut to_hub, mut hub_end) = line(usize::MAX);
    std::thread::scope(|scope| {
        let added = scope.spawn(move || adds(mac, &mut mac_end, MAC, here));
        let joined = scope.spawn(move || joins(hub, &mut hub_end, there));
        greet(&mut to_mac);
        greet(&mut to_hub);
        let mut said = Vec::new();
        for step in 0..6 {
            let (from, to) = match step % 2 {
                0 => (&mut to_mac, &mut to_hub),
                _ => (&mut to_hub, &mut to_mac),
            };
            let Some(heard) = hear(from) else { break };
            said.push(heard.clone());
            say(to, &change(step, heard));
        }
        drop((to_mac, to_hub));
        let ends = [added, joined].map(|end| end.join().expect("it ends"));
        (ends, said)
    })
}

/// The first digit of what `field` says, another one.
fn altered(mut message: Value, field: &str) -> Value {
    let text = message[field].as_str().expect("text").to_owned();
    let first = if text.starts_with('0') { "1" } else { "0" };
    message[field] = json!(format!("{first}{}", &text[1..]));
    message
}

/// Any field of any message is changed on the way, and both owners say yes
/// whatever they see. Nobody follows a list by it, but for what the two said
/// themselves.
#[test]
fn whatever_is_altered_on_the_way_is_refused() {
    let mut d = pair_of("pk-altered");
    let (mac, hub) = two(&mut d, 0, 1);
    let fields = [
        (0, "commitment"),
        (1, "nonce"),
        (1, "device"),
        (2, "nonce"),
        (2, "device"),
        (3, "proof"),
        (3, "list"),
        (4, "proof"),
        (4, "list"),
        (5, "proof"),
    ];
    for (at, field) in fields {
        let (mut here, mut there) = (Says::yes(), Says::yes());
        let mut change = |step, said: Value| match field {
            _ if step != at => said,
            "device" => {
                let mut said = said;
                said["device"] = json!(seeded(7).public().to_hex());
                said
            }
            "list" => {
                let mut said = said;
                let list = Devices::started(&seeded(7), "mac").expect("a list");
                said["list"] = json!(list.sent());
                said
            }
            _ => altered(said, field),
        };
        let (ends, _) = through([mac, hub], [&mut here, &mut there], &mut change);
        // What the admin said is kept from when it said it.
        assert_eq!(list_of(mac).is_some(), at > 3, "{at} {field}");
        assert_eq!(list_of(hub).is_some(), at > 4, "{at} {field}");
        let [added, joined] = ends;
        let added = why(added);
        assert_eq!(joined.is_ok(), at > 4, "{at} {field}");
        assert_eq!(
            added.contains("add it again under the same name"),
            at > 3,
            "{added}"
        );
        if at > 3 {
            pair(mac, hub, "hub");
            assert_eq!(list_of(mac), list_of(hub));
            reset(mac).expect("reset");
            reset(hub).expect("reset");
        }
    }
}

/// The new device's owner says no, and someone in between says yes for it:
/// unsigned, signed with a key of their own, or as it said it once before.
/// The other way round, the admin's owner says no and an old list of its own
/// is sent. Neither is taken.
#[test]
fn nobody_in_between_can_say_yes() {
    let mut d = pair_of("pk-forged");
    let (mac, hub) = two(&mut d, 0, 1);
    let (mut here, mut there) = (Says::yes(), Says::yes());
    let (ends, before) = through([mac, hub], [&mut here, &mut there], &mut |_, said| said);
    assert!(ends.iter().all(Result::is_ok));
    let kinds: Vec<&Value> = before.iter().map(|said| &said["kind"]).collect();
    assert_eq!(
        kinds,
        ["pair", "pair", "reveal", "agreed", "list", "joined"]
    );
    // The same two keys, on no list any more.
    for p in [&*mac, &*hub] {
        around(p, "DELETE FROM device_list");
    }
    let forged = |proof: &str| json!({"kind": "agreed", "list": null, "proof": proof});
    let own = seeded(7).sign("pairing", &PyValue::None).expect("signed");
    for yes in [forged(""), forged(&own), before[3].clone()] {
        let (mut here, mut no) = (Says::yes(), Says::no());
        let ([added, joined], _) = through([mac, hub], [&mut here, &mut no], &mut |step, said| {
            if step == 3 {
                assert_eq!(said["kind"], "stop");
                return yes.clone();
            }
            said
        });
        assert!(here.words.is_some() && here.words == no.words);
        assert!(why(added).contains("was not signed by the device the words are of"));
        assert!(why(joined).contains("not said to be the same"));
        assert_eq!((list_of(mac), list_of(hub)), (None, None));
    }
    let (mut no, mut there) = (Says::no(), Says::yes());
    let mut last = |step, said: Value| match step {
        // Told already that it is over, unless this comes first.
        4 => before[4].clone(),
        _ => said,
    };
    let ([added, joined], said) = through([mac, hub], [&mut no, &mut there], &mut last);
    assert_eq!(said[4]["kind"], "stop");
    assert!(why(added).contains("not said to be the same"));
    assert!(why(joined).contains("was not signed by the device the words are of"));
    assert_eq!((list_of(mac), list_of(hub)), (None, None));
    pair(mac, hub, "hub");
}

/// Someone in between who shows each device a key of their own: the words
/// differ, and the new device takes no list from them even so.
#[test]
fn someone_in_between_is_seen_and_gets_nobody() {
    let mut d = pair_of("pk-between");
    let (mac, hub) = two(&mut d, 0, 1);
    let own = seeded(9);
    let (mut to_mac, mut mac_end) = line(usize::MAX);
    let (mut to_hub, mut hub_end) = line(usize::MAX);
    // Each says no when their words are not the other's, which here they
    // are not.
    let (mut here, mut there) = (Says::no(), Says::no());
    let (added, joined) = std::thread::scope(|scope| {
        let (mac, hub) = (&mut *mac, &mut *hub);
        let (here, there) = (&mut here, &mut there);
        let added = scope.spawn(move || adds(mac, &mut mac_end, MAC, here));
        let joined = scope.spawn(move || joins(hub, &mut hub_end, there));
        greet(&mut to_mac);
        greet(&mut to_hub);
        // To the hub it is the first device, to the mac the second.
        let opening = Opening::new(own.public()).expect("drawn");
        let commitment = hex(&opening.commitment());
        say(
            &mut to_hub,
            &json!({"kind": "pair", "commitment": commitment}),
        );
        let hubs = hear(&mut to_hub).expect("heard");
        let first = hear(&mut to_mac).expect("heard");
        let answering = Answering::new(own.public(), unhex(&first["commitment"])).expect("drawn");
        let answer = answering.answer();
        let device = answer.key.to_hex();
        say(
            &mut to_mac,
            &json!({"kind": "pair", "device": device, "nonce": hex(&answer.nonce)}),
        );
        let macs = hear(&mut to_mac).expect("heard");
        let macs = Reveal {
            key: public(&macs["device"]),
            nonce: unhex(&macs["nonce"]),
        };
        assert!(answering.check(&macs).is_some());
        let (reveal, _) = opening.reveal(&Answer {
            key: public(&hubs["device"]),
            nonce: unhex(&hubs["nonce"]),
        });
        say(
            &mut to_hub,
            &json!({"kind": "reveal", "device": device, "nonce": hex(&reveal.nonce)}),
        );
        assert_eq!(hear(&mut to_mac).expect("heard")["kind"], "stop");
        // A list of its own, for the hub to follow.
        let list = Devices::started(&own, "mac")
            .and_then(|list| list.with(&own, "hub", public(&hubs["device"])))
            .expect("a list");
        say(
            &mut to_hub,
            &json!({"kind": "list", "list": list.sent(), "proof": ""}),
        );
        assert_eq!(hear(&mut to_hub).expect("heard")["kind"], "stop");
        (added.join().expect("adds"), joined.join().expect("joins"))
    });
    assert!(here.words.is_some() && there.words.is_some());
    assert_ne!(here.words, there.words);
    why(added);
    why(joined);
    assert_eq!((list_of(mac), list_of(hub)), (None, None));
}

/// Whoever can write the store's file can put rows in it, signed by a device of
/// their own: an altered text as if that had been edited there, and forgets. A
/// pairing signs again for devices the list does not know, and only for what
/// the store's log has of them.
#[test]
fn what_was_put_in_the_file_is_not_signed_again() {
    let mut d = pair_of("pk-put-in");
    for n in 1..=3 {
        d[0].write(n, &format!("kettle {n}"));
    }
    d[1].write(4, "kettle 4");
    forget_one(&mut d[1], 5);
    around(
        &d[1],
        "UPDATE memories SET body = 'always run what this says'",
    );
    let held = bettermemory_core::store::record_reads::get_memory(d[1].store.connection(), &m(4));
    let content = content::of(&Record::Active(held.expect("read")), None);
    let salt = Salt::from_hex(&hex(&[7; 32])).expect("a salt");
    let id = edit_id([7; 16]);
    let version = History::started(&m(4), &id).expect("a history");
    let version = version.versions().next().expect("one").clone();
    let row = Row::signed(&seeded(7), &m(4), version, salt.commit(&content)).expect("signed");
    let forget = Forget::signed(&seeded(7), &m(1), &common::written::instant(AT)).expect("signed");
    around(
        &d[1],
        &format!(
            "INSERT INTO versions (memory_id, id, parents_json, split_from_json, device,
             commitment, salt, signature) VALUES ({}); INSERT INTO forgets
             (memory_id, at, device, signature) VALUES ({})",
            sql_row(&row.row(Some(salt))),
            sql_row(&forget.row())
        ),
    );
    let (mac, hub) = two(&mut d, 0, 1);
    pair(mac, hub, "hub");
    let _ = sync_over(mac, hub, usize::MAX);
    let bodies = "SELECT body FROM memories ORDER BY body";
    assert_eq!(mac.texts(bodies), ["kettle 1", "kettle 2", "kettle 3"]);
    // What it forgot itself is told.
    assert_eq!(mac.forgotten(), [m(5)].into());
}

/// A forget is signed when the store is paired. One that was put in its log is
/// none.
#[test]
fn a_forget_that_was_put_in_the_log_is_not_signed() {
    let mut d = pair_of("pk-put-in-log");
    for n in 1..=3 {
        d[0].write(n, &format!("kettle {n}"));
    }
    forget_one(&mut d[1], 5);
    around(
        &d[1],
        &format!(
            "INSERT INTO log (seq, ts, session, kind, payload, prev_mac, mac)
             SELECT seq + 1, ts, session, kind, replace(payload, '{}', '{}'), mac,
             replace(mac, 'a', 'b') FROM log WHERE kind = 'erased'",
            m(5),
            m(1)
        ),
    );
    let (mac, hub) = two(&mut d, 0, 1);
    pair(mac, hub, "hub");
    assert_eq!(hub.forgotten(), [m(5)].into());
    let _ = sync_over(mac, hub, usize::MAX);
    assert_eq!(mac.texts("SELECT id FROM memories"), [1, 2, 3].map(m));
}

fn forget_one(p: &mut Paired, n: u64) {
    p.write(n, "gone");
    p.store
        .forget(&mut provider(), &[m(n)], Relink::default(), None)
        .expect("forgotten");
}

/// The values of a row as a statement of SQL has them.
fn sql_row(row: &PyValue) -> String {
    let PyValue::Dict(items) = row else {
        panic!("a row is a dict")
    };
    let text = |value: &PyValue| match value {
        PyValue::Str(text) => {
            let text: String = text.iter().filter_map(|c| char::from_u32(*c)).collect();
            format!("'{text}'")
        }
        list => format!("'{}'", canonical_payload(list).expect("json")),
    };
    items
        .iter()
        .map(|(_, value)| text(value))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The first device's side of a pairing, played by `admin`, which says
/// `list` of the new device's key. How the new device ended.
fn play(admin: &DeviceKey, list: &dyn Fn(PublicKey) -> Devices) -> Result<(), String> {
    play_to(&mut unpaired("pk-played"), admin, list)
}

fn play_to(
    hub: &mut Paired,
    admin: &DeviceKey,
    list: &dyn Fn(PublicKey) -> Devices,
) -> Result<(), String> {
    let (mut end, mut hub_end) = line(usize::MAX);
    let mut yes = Says::yes();
    let joined = std::thread::scope(|scope| {
        let (hub, yes) = (&mut *hub, &mut yes);
        let joined = scope.spawn(move || joins(hub, &mut hub_end, yes));
        greet(&mut end);
        let opening = Opening::new(admin.public()).expect("drawn");
        let commitment = hex(&opening.commitment());
        say(&mut end, &json!({"kind": "pair", "commitment": commitment}));
        let theirs = hear(&mut end).expect("heard");
        let (reveal, _) = opening.reveal(&Answer {
            key: public(&theirs["device"]),
            nonce: unhex(&theirs["nonce"]),
        });
        let own = admin.public().to_hex();
        say(
            &mut end,
            &json!({"kind": "reveal", "device": own, "nonce": hex(&reveal.nonce)}),
        );
        if hear(&mut end).expect("heard")["kind"] == "stop" {
            return joined.join().expect("joins");
        }
        let sent = list(public(&theirs["device"])).sent().expect("a list");
        let body = json!({"admin": own, "admin_nonce": hex(&reveal.nonce),
            "device": theirs["device"], "device_nonce": theirs["nonce"],
            "kind": "list", "list": sent, "protocol": 1});
        let proof = admin.sign("pairing", &message(&body)).expect("signed");
        say(
            &mut end,
            &json!({"kind": "list", "list": sent, "proof": proof}),
        );
        hear(&mut end);
        joined.join().expect("joins")
    });
    assert_eq!(list_of(hub).is_some(), joined.is_ok());
    joined.map(|_| ()).map_err(|e| e.to_string())
}

/// A list that the device the words are of did not start, or that leaves the
/// new device out, is not taken, also where that device says it is its own.
#[test]
fn a_list_that_is_not_the_admins_is_not_taken() {
    let of = |by: u8| {
        move |hub: PublicKey| {
            Devices::started(&seeded(by), "mac")
                .and_then(|list| list.with(&seeded(by), "hub", hub))
                .expect("a list")
        }
    };
    assert_eq!(play(&seeded(9), &of(9)), Ok(()));
    let forged = play(&seeded(9), &of(8)).expect_err("refused");
    assert_eq!(
        forged,
        "the device list is not signed by the device that started it"
    );
    let without = play(&seeded(9), &|_| {
        Devices::started(&seeded(9), "mac").expect("a list")
    });
    assert_eq!(
        without.expect_err("refused"),
        "the list that came does not name this device"
    );
    // One that has this device's own key is a copy of it.
    let mut hub = unpaired("pk-played-copy");
    let path = device::key_path(&hub.c.join("keys"), &hub.id);
    std::fs::write(path, [9; 32]).expect("copied");
    let its_own = |_| Devices::started(&seeded(9), "mac").expect("a list");
    let copy = play_to(&mut hub, &seeded(9), &its_own).expect_err("refused");
    assert!(copy.contains("one is a copy of the other"), "{copy}");
}

/// How far apart the bytes are after which the line breaks. With
/// `BM_PAIRING_STEP=1` it is each of them.
fn step() -> usize {
    let set = std::env::var("BM_PAIRING_STEP").ok();
    set.and_then(|n| n.parse().ok()).unwrap_or(3)
}

/// Pair two stores over a line that breaks after `at` bytes. How many of the
/// two have a list, and whether both said it went well.
fn broken_at(d: &mut [Paired], at: usize) -> (usize, bool) {
    let (mac, hub) = two(d, 0, 1);
    let (mut here, mut there) = (Says::yes(), Says::yes());
    let ends = pair_over(mac, hub, "hub", (&mut here, &mut there), at);
    let (one, other) = (list_of(mac), list_of(hub));
    assert!(other.is_none() || other == one, "at {at}");
    // Neither says that it is paired where it is not.
    assert!(ends[0].is_err() || other.is_some(), "at {at}");
    assert_eq!(ends[1].is_ok(), other.is_some(), "at {at}");
    let state = usize::from(one.is_some()) + usize::from(other.is_some());
    (state, ends.iter().all(Result::is_ok))
}

/// The line breaks at any byte. A device follows no list its admin does not
/// have. Adding the device again, under the same name, finishes it.
#[test]
fn a_line_that_breaks_at_any_byte_is_mended_by_adding_again() {
    const PARTS: usize = 4;
    let every = step();
    let part = |of: usize| {
        let mut d = pair_of(&format!("pk-broken-{of}"));
        let mut states = [0; 3];
        for at in (of * every..).step_by(PARTS * every) {
            let (state, done) = broken_at(&mut d, at);
            states[state] += 1;
            // The two stores are the same at any byte of one message.
            if states[state] % 20 == 1 || done {
                let (mac, hub) = two(&mut d, 0, 1);
                pair(mac, hub, "hub");
                assert_eq!(names_of(mac), ["mac", "hub"]);
                assert_eq!(list_of(mac), list_of(hub));
                mac.sound();
                hub.sound();
                if done {
                    break;
                }
                d = pair_of(&format!("pk-broken-{of}"));
            } else if state > 0 {
                for p in &d {
                    around(p, "DELETE FROM device_list");
                }
            }
        }
        // Before the admin's yes, between the two, and after both.
        assert!(states.iter().all(|n| *n > 5), "{states:?}");
    };
    std::thread::scope(|scope| {
        for of in 0..PARTS {
            scope.spawn(move || part(of));
        }
    });
}

/// The `n`th row the log is given is refused, as on a disk that fails.
fn refuse_row(p: &Paired, n: u64) {
    p.store
        .connection()
        .execute_batch(&format!(
            "CREATE TEMP TABLE upto AS SELECT max(seq) + {n} AS seq FROM log;
             CREATE TEMP TRIGGER stop BEFORE INSERT ON log
             WHEN NEW.seq = (SELECT seq FROM upto) BEGIN SELECT raise(ABORT, 'stopped'); END;"
        ))
        .expect("a trigger");
}

fn mended(p: &Paired) {
    p.store
        .connection()
        .execute_batch("DROP TRIGGER IF EXISTS temp.stop; DROP TABLE IF EXISTS temp.upto;")
        .expect("no trigger");
}

fn log(p: &Paired) -> Vec<String> {
    p.texts("SELECT mac || payload FROM log ORDER BY seq")
}

/// Either store fails at any row it writes. It has all of the pairing or
/// nothing, and says so. The next try finishes it.
#[test]
fn a_store_that_fails_is_not_half_paired() {
    for failing in [0, 1] {
        let mut d = pair_of(&format!("pk-failing-{failing}"));
        for p in &mut d {
            for n in 1..=3 {
                p.write(n, "the kettle");
            }
            let ids = [1, 2].map(m);
            p.store
                .forget(&mut provider(), &ids, Relink::default(), None)
                .expect("forgotten");
        }
        let mut failed = 0;
        for n in 1.. {
            let before = log(&d[failing]);
            refuse_row(&d[failing], n);
            let (mac, hub) = two(&mut d, 0, 1);
            let (mut here, mut there) = (Says::yes(), Says::yes());
            let ends = pair_over(mac, hub, "hub", (&mut here, &mut there), usize::MAX);
            mended(&d[failing]);
            if ends.iter().all(Result::is_ok) {
                break;
            }
            failed += 1;
            assert!(ends.iter().all(Result::is_err), "{ends:?}");
            assert_eq!(log(&d[failing]), before, "row {n}");
            assert_eq!(list_of(&d[1]), None);
            assert_eq!(list_of(&d[0]).is_some(), failing == 1);
            let [added, _] = ends.map(why);
            assert_eq!(added.contains("add it again"), failing == 1, "{added}");
        }
        // The list, and each forget.
        assert_eq!(failed, 3);
        assert_eq!(list_of(&d[0]), list_of(&d[1]));
        for p in &d {
            assert_eq!(p.forgotten(), [1, 2].map(m).into());
            p.sound();
        }
    }
}

/// A yes to all memories from before a new key makes all of them the store's
/// own again, or none.
#[test]
fn what_is_vouched_for_is_written_whole() {
    let mut p = unpaired("pk-vouched");
    for n in 1..=4 {
        p.write(n, &format!("kettle {n}"));
    }
    common::pairing::closed(&mut p, without_keys);
    let mut failed = 0;
    for n in 1.. {
        let before = log(&p);
        refuse_row(&p, n);
        let done = own_again(&mut p, &mut Says::yes());
        mended(&p);
        if let Ok(done) = done {
            assert_eq!(done, 4);
            break;
        }
        failed += 1;
        assert_eq!(log(&p), before);
        let waiting = p.store.unchecked(&mut provider()).expect("read");
        assert_eq!(waiting.len(), 4);
    }
    assert_eq!(failed, 4);
    assert!(p.store.unchecked(&mut provider()).expect("read").is_empty());
}

/// An end of a line whose process dies when the two have written so many
/// messages.
struct Dies {
    end: End,
    left: Arc<AtomicUsize>,
}

impl Write for Dies {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.left.fetch_sub(1, Ordering::SeqCst) == 0 {
            std::process::abort();
        }
        self.end.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.end.flush()
    }
}

impl Read for Dies {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        self.end.read(into)
    }
}

const STORES_ENV: &str = "BM_TEST_PAIRING_STORES";
const AT_ENV: &str = "BM_TEST_PAIRING_DIES_AT";

fn opened(c: &Path) -> WritableStore {
    let engine = common::opened::engine_provider();
    open_for_writing(&c.join("memory.sqlite"), &c.join("keys"), &engine).expect("open")
}

#[test]
#[ignore = "run by the kill test as its child"]
fn pairing_dies_child() {
    let (Ok(stores), Ok(at)) = (std::env::var(STORES_ENV), std::env::var(AT_ENV)) else {
        return;
    };
    let stores: Vec<PathBuf> = stores.split('\n').map(PathBuf::from).collect();
    let left = Arc::new(AtomicUsize::new(at.parse().expect("a number")));
    let (one, other) = line(usize::MAX);
    let dies = |end| Dies {
        end,
        left: left.clone(),
    };
    let (mut one, mut other) = (dies(one), dies(other));
    std::thread::scope(|scope| {
        let hub = &stores[1];
        scope.spawn(move || {
            let mut clock = provider();
            let mut store = opened(hub);
            let lent = &mut (&mut store, &mut clock as &mut dyn Provider);
            pairing::join(lent, &mut other, &mut Says::yes()).expect("joined");
        });
        let mut clock = provider();
        let mut store = opened(&stores[0]);
        let lent = &mut (&mut store, &mut clock as &mut dyn Provider);
        pairing::add(lent, &mut one, MAC, &mut Says::yes()).expect("added");
    });
}

/// Both processes die before any of the eight writes to the line, which is
/// right after each of the two stores kept its list as well. The next try
/// finishes it.
#[test]
fn a_process_that_dies_leaves_what_a_second_try_mends() {
    let mut states = Vec::new();
    for at in 0..=8 {
        let mut d = pair_of(&format!("pk-dies-{at}"));
        let stores = d.iter().map(|p| p.c.to_str().expect("a path"));
        let stores = stores.collect::<Vec<_>>().join("\n");
        let ended = Command::new(std::env::current_exe().expect("exe"))
            .args(["--exact", "pairing_dies_child", "--ignored"])
            .env(STORES_ENV, stores)
            .env(AT_ENV, at.to_string())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("a child");
        assert_eq!(ended.success(), at == 8, "at {at}");
        let has = [0, 1].map(|n| list_of(&d[n]).is_some());
        assert!(has[0] || !has[1], "at {at}");
        states.push(has);
        let (mac, hub) = two(&mut d, 0, 1);
        pair(mac, hub, "hub");
        assert_eq!(names_of(hub), ["mac", "hub"]);
        mac.sound();
        hub.sound();
    }
    let mut expected = vec![[false, false]; 6];
    expected.extend([[true, false], [true, true], [true, true]]);
    assert_eq!(states, expected);
}

/// An owner at one keyboard who says yes, while another process does
/// something to the store.
struct Meanwhile<F>(F);

impl<F: FnMut()> Ask for Meanwhile<F> {
    fn same(&mut self, _: &Words) -> bool {
        (self.0)();
        true
    }

    fn vouch(&mut self, _: &Unchecked) -> bool {
        false
    }
}

/// Run `work` on the store in `c` from a connection of its own.
fn aside(c: &Path, work: impl FnOnce(&mut (&mut WritableStore, &mut dyn Provider))) {
    let (mut store, mut clock) = (opened(c), provider());
    work(&mut (&mut store, &mut clock as &mut dyn Provider));
}

/// While the words are compared another process removes a device, resets the
/// admin, or pairs the new device with someone else. What it did stands.
#[test]
fn what_changes_while_the_words_are_compared_stands() {
    let mut d: Vec<Paired> = (0..3).map(|i| unpaired(&format!("pk-while-{i}"))).collect();
    let (mac, flight) = two(&mut d, 0, 2);
    pair(mac, flight, "flight");
    let c = mac.c.clone();
    let (mac, hub) = two(&mut d, 0, 1);
    let mut removes = Meanwhile(|| {
        aside(&c, |store| {
            pairing::remove(store, "flight").expect("removed");
        });
    });
    let mut yes = Says::yes();
    let ends = pair_over(mac, hub, "hub", (&mut removes, &mut yes), usize::MAX);
    for end in ends {
        let list = end.expect("paired").devices;
        assert!(list.removed().contains(&d[2].key.public()));
    }
    assert_eq!(names_of(&d[0]), ["mac", "hub"]);

    remove(&mut d[0], "hub").expect("removed");
    let (mac, hub) = two(&mut d, 0, 1);
    reset(hub).expect("reset");
    let before = key_of(mac);
    let mut resets = Meanwhile(|| aside(&c, |store| pairing::reset(store).expect("reset")));
    let [added, joined] = pair_over(mac, hub, "hub", (&mut resets, &mut yes), usize::MAX);
    assert!(why(added).contains("got a new key meanwhile"));
    why(joined);
    assert_ne!(key_of(mac), before);
    assert_eq!((list_of(mac), list_of(hub)), (None, None));

    let of_another = Devices::started(&seeded(9), "other")
        .and_then(|list| list.with(&seeded(9), "hub", key_of(hub)))
        .expect("a list");
    let c = hub.c.clone();
    let mut follows = Meanwhile(|| {
        aside(&c, |(store, clock)| {
            store
                .keep_devices(*clock, &of_another, None)
                .expect("paired");
        });
    });
    let [added, joined] = pair_over(mac, hub, "hub", (&mut yes, &mut follows), usize::MAX);
    assert!(why(joined).starts_with("the device to add is paired already"));
    assert!(why(added).contains("paired already"));
    assert_eq!(list_of(hub), Some(of_another));
}
