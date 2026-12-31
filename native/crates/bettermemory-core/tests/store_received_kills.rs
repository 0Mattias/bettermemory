//! What taking another device's changes gets wrong, each held by a test of
//! its own.

mod common;

use std::collections::BTreeMap;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::json::loads;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::given;
use bettermemory_core::store::received::{Terms, Took};
use bettermemory_core::store::writers::Relink;
use bettermemory_core::sync::device::DeviceKey;
use bettermemory_core::sync::rows::Forget;
use bettermemory_core::unicode::cps;
use common::owner::{exchange, owner, send, two, Sent, LIMITS};
use common::paired::{m, provider, unpaired, Paired, AT};
use serde_json::{json, Value};

const WORD: &str = "quaggazephyr";

impl Paired {
    fn removes(&mut self, n: u64) {
        self.store
            .tombstone(&mut provider(), &m(n), "stale", None, None)
            .expect("removed");
    }

    fn restores(&mut self, n: u64) {
        self.store
            .restore(&mut provider(), &m(n), None, Relink::default())
            .expect("restored");
    }

    fn forgets(&mut self, id: &str) {
        let ids = self.with_copies(&[id.to_owned()]);
        self.store
            .forget(&mut provider(), &ids, Relink::default(), None)
            .expect("forgotten");
    }

    fn body(&self, id: &str) -> Vec<String> {
        self.texts(&format!("SELECT body FROM memories WHERE id = '{id}'"))
    }

    fn bodies(&self) -> Vec<String> {
        self.texts("SELECT body FROM memories ORDER BY body")
    }

    fn log(&self) -> Vec<String> {
        self.texts("SELECT mac || payload FROM log ORDER BY seq")
    }
}

fn only(took: &BTreeMap<String, Took>) -> Took {
    assert_eq!(took.len(), 1, "{took:?}");
    took.values().next().expect("one").clone()
}

/// A memory arrives whole, labelled as another device's, and not twice.
#[test]
fn a_memory_arrives_once() {
    let mut d = owner("arrives", 2);
    d[0].write(1, "the kettle");
    d[0].write(2, "the ladder");
    d[0].removes(2);
    let (a, b) = two(&mut d, 0, 1);
    let sent = a.gives(&BTreeMap::new());
    let took = b.takes(&sent);
    assert_eq!(took, [(m(1), Took::Stored), (m(2), Took::Stored)].into());
    assert_eq!(a.all(), b.all());
    assert_eq!(b.texts("SELECT provenance FROM memories"), ["synced"]);
    assert_eq!(b.texts("SELECT provenance FROM tombstones"), ["synced"]);
    b.sound();
    let log = b.log();
    let again = b.takes(&sent);
    assert_eq!(again, [(m(1), Took::Known), (m(2), Took::Known)].into());
    assert_eq!(b.log(), log);
    assert!(b.gives(&a.heads()).memories.is_empty());
}

/// An edit takes the place of the text it was made from, and a check of the
/// old text against this device's files goes with it.
#[test]
fn an_edit_replaces_the_text_and_not_what_is_this_devices_own() {
    let mut d = owner("replaces", 2);
    d[0].write(1, "the kettle is in the hall");
    exchange(&mut d, 0, 1);
    let (a, b) = two(&mut d, 0, 1);
    let mut row: Value = serde_json::from_str(
        &b.texts("SELECT payload FROM log WHERE kind = 'memory_put' ORDER BY seq DESC")[0],
    )
    .expect("json");
    row["memory"]["last_verified_at"] = json!(AT);
    row["memory"]["verified_paths"] = json!(["src/kettle.rs"]);
    row["memory"]["origin"] = json!({"repo": "/home/me/kettle"});
    row["memory"]["corroborations"] = json!(3);
    let items = json!({"edit": "mutate", "items": [["memory_put", row]]});
    common::bulk::setup(&items, &mut b.store, common::written::instant(AT));

    let kept = "SELECT origin_repo || corroborations || coalesce(last_verified_at, '') \
                || verified_paths_json FROM memories";
    a.event(
        "outside_input",
        &json!({"id": m(1), "door": "x", "tools": ["WebFetch"],
        "owner_lines": []}),
    );
    assert_eq!(only(&send(a, b)), Took::Stored);
    assert!(
        b.texts(kept)[0].contains("src/kettle.rs"),
        "{:?}",
        b.texts(kept)
    );

    a.write(1, "the kettle is in the pantry");
    assert_eq!(only(&send(a, b)), Took::Stored);
    assert_eq!(b.body(&m(1)), ["the kettle is in the pantry"]);
    assert_eq!(b.texts(kept), ["/home/me/kettle3[]"]);
    assert_eq!(a.all(), b.all());
    b.sound();
}

/// Two edits made apart: every device ends at the same one, keeps the other
/// beside it, and lists the pair. So does a third that saw neither.
#[test]
fn of_two_edits_one_stands_and_the_other_is_kept() {
    let mut d = owner("apart", 3);
    d[0].write(1, "the kettle is in the hall");
    d[0].put(
        "home",
        &json!({"record_id": m(1), "kind": "memory", "project": "global", "checkout": null,
            "rule": "asked", "decided": AT}),
    );
    exchange(&mut d, 0, 1);
    d[0].write(1, "the kettle is in the attic");
    d[1].write(1, "the kettle is in the cellar");
    exchange(&mut d, 0, 1);
    exchange(&mut d, 1, 2);
    let all = d[0].all();
    assert_eq!(all.len(), 2);
    for one in &mut d {
        assert_eq!(one.all(), all);
        let bodies = one.bodies();
        assert_eq!(
            bodies,
            ["the kettle is in the attic", "the kettle is in the cellar"]
        );
        let listed = one.texts("SELECT method || a_id FROM conflicts WHERE status = 'pending'");
        assert_eq!(listed, [format!("sync{}", m(1))]);
        one.sound();
    }
    assert_eq!(d[0].texts("SELECT record_id FROM homes").len(), 2);
    // The first still says which of the two texts it wrote itself. The
    // others had the memory from it.
    let labels = "SELECT provenance FROM memories ORDER BY provenance";
    let labels: Vec<_> = d.iter().map(|one| one.texts(labels)).collect();
    assert_eq!(labels, [["local", "synced"], ["synced"; 2], ["synced"; 2]]);
    // Nothing is left to say, and nothing is listed again.
    let logs: Vec<_> = d.iter().map(Paired::log).collect();
    exchange(&mut d, 0, 1);
    exchange(&mut d, 0, 2);
    assert_eq!(d.iter().map(Paired::log).collect::<Vec<_>>(), logs);
}

/// An edit no exchange has seen yet is not overwritten by one that arrives.
#[test]
fn an_edit_nobody_was_told_of_is_not_lost() {
    let mut d = owner("untold", 2);
    d[0].write(1, "the kettle is in the hall");
    exchange(&mut d, 0, 1);
    let (a, b) = two(&mut d, 0, 1);
    a.write(1, "the kettle is in the attic");
    let sent = a.gives(&b.heads());
    b.write(1, "the kettle is in the cellar");
    let Took::Settled { copies } = only(&b.takes(&sent)) else {
        panic!("settled with a copy")
    };
    let [copy] = copies.try_into().expect("one copy");
    assert_eq!(b.bodies().len(), 2);
    assert_ne!(b.body(&m(1)), b.body(&copy));
    b.sound();
}

/// The same edit made twice is one memory and no conflict.
#[test]
fn the_same_edit_on_both_is_one() {
    let mut d = owner("same", 2);
    // Both had it before they were paired, too.
    for one in &mut d {
        one.write(1, "the kettle is in the hall");
        one.write(2, "the ladder");
    }
    exchange(&mut d, 0, 1);
    for one in &mut d {
        one.write(1, "the kettle is in the attic");
    }
    exchange(&mut d, 0, 1);
    for one in &d {
        assert_eq!(one.bodies().len(), 2);
        assert_eq!(
            one.texts("SELECT provenance FROM memories"),
            ["local", "local"]
        );
        assert!(one.texts("SELECT id FROM conflicts").is_empty());
        one.sound();
    }
    assert_eq!(d[0].heads(), d[1].heads());
}

/// A removal and a restore travel. An edit made apart from a removal beats
/// it, and nothing is kept of the text it was made from.
#[test]
fn a_removal_travels_and_yields_to_an_edit() {
    let mut d = owner("removal", 2);
    d[0].write(1, "the kettle is in the hall");
    exchange(&mut d, 0, 1);
    d[0].removes(1);
    exchange(&mut d, 0, 1);
    assert_eq!(
        d[1].texts("SELECT removed_reason FROM tombstones"),
        ["stale"]
    );
    d[1].restores(1);
    exchange(&mut d, 0, 1);
    assert_eq!(d[0].body(&m(1)), ["the kettle is in the hall"]);
    d[0].removes(1);
    d[1].write(1, "the kettle is in the attic");
    exchange(&mut d, 0, 1);
    for one in &d {
        assert_eq!(one.bodies(), ["the kettle is in the attic"]);
        assert!(one.texts("SELECT id FROM tombstones").is_empty());
        assert!(one.texts("SELECT id FROM conflicts").is_empty());
        one.sound();
    }
    assert_eq!(d[0].heads(), d[1].heads());
}

/// A forget beats an edit made since, on a device that was away. No byte of
/// either text is left, and the memory is refused from then on, under the
/// signature of the device that forgot it.
#[test]
fn a_forget_beats_an_edit_and_lasts() {
    let mut d = owner("forget", 3);
    d[0].write(1, &format!("the kettle, {WORD}"));
    exchange(&mut d, 0, 1);
    exchange(&mut d, 0, 2);
    d[1].write(1, &format!("the kettle, {WORD}, moved"));
    let away = d[1].gives(&BTreeMap::new());
    d[0].forgets(&m(1));
    exchange(&mut d, 0, 1);
    exchange(&mut d, 1, 2);
    let signer = d[0].key.public().to_hex();
    for one in &mut d {
        assert_eq!(one.holds(WORD), 0);
        assert_eq!(one.texts("SELECT device FROM forgets"), [signer.as_str()]);
        assert_eq!(only(&one.takes(&away)), Took::Forgotten);
        assert_eq!(one.holds(WORD), 0);
        one.sound();
    }
}

/// A forget that arrives before its memory keeps it out.
#[test]
fn a_forget_can_come_first() {
    let mut d = owner("first", 3);
    d[0].write(1, &format!("the kettle, {WORD}"));
    exchange(&mut d, 0, 1);
    let kept = d[1].gives(&BTreeMap::new());
    d[0].forgets(&m(1));
    exchange(&mut d, 0, 2);
    assert_eq!(d[2].forgotten(), [m(1)].into());
    assert_eq!(only(&d[2].takes(&kept)), Took::Forgotten);
    assert_eq!(d[2].holds(WORD), 0);
}

/// Both texts of a conflict go with the memory, also on a device that has
/// one of them only, and a copy that arrives later is forgotten too.
#[test]
fn a_forget_takes_the_copy_wherever_it_is() {
    let mut d = owner("copies", 4);
    d[0].write(1, "the kettle is in the hall");
    exchange(&mut d, 0, 1);
    exchange(&mut d, 0, 2);
    d[0].write(1, &format!("the kettle, {WORD} attic"));
    d[1].write(1, &format!("the kettle, {WORD} cellar"));
    exchange(&mut d, 0, 1);
    let both = d[1].gives(&BTreeMap::new());
    assert_eq!(both.memories.len(), 2);
    // The third hears of the forget alone, from a device that never had a
    // copy, and then of the copy.
    d[2].forgets(&m(1));
    assert_eq!(d[2].forgotten().len(), 1);
    exchange(&mut d, 2, 3);
    let took = d[3].takes(&both);
    assert!(took.values().all(|t| *t == Took::Forgotten), "{took:?}");
    assert_eq!(d[3].forgotten().len(), 2);
    exchange(&mut d, 0, 3);
    exchange(&mut d, 1, 3);
    for one in &mut d[..2] {
        assert!(one.all().is_empty());
        assert_eq!(one.holds(WORD), 0);
        one.sound();
    }
}

/// A forgotten copy, and two devices that were away: each has one of the two
/// texts as the memory, and knows of no conflict. The one at the forgotten
/// text keeps the memory, which nobody forgot, until it hears what the
/// others settled on. Then no word of the forgotten one is left.
#[test]
fn a_device_away_stands_at_a_forgotten_copys_text_until_it_hears_more() {
    let mut d = owner("away", 5);
    d[0].write(1, "the kettle is in the hall");
    exchange(&mut d, 0, 1);
    d[0].write(1, "the kettle is in the attic");
    d[1].write(1, "the kettle is in the cellar");
    exchange(&mut d, 0, 2);
    exchange(&mut d, 1, 3);
    exchange(&mut d, 0, 1);
    let copy = d[0]
        .all()
        .into_keys()
        .find(|id| *id != m(1))
        .expect("a copy");
    let lost = d[0].body(&copy)[0].clone();
    let word = if lost.ends_with("attic") {
        "attic"
    } else {
        "cellar"
    };
    let stands = d[0].body(&m(1));
    let away: Vec<Sent> = [2, 3].map(|n: usize| d[n].gives(&BTreeMap::new())).into();
    d[0].forgets(&copy);
    assert_eq!(d[0].holds(word), 0);
    let forgets = Sent {
        forgets: d[0].gives(&BTreeMap::new()).forgets,
        ..Sent::default()
    };
    // Both that were away hear of the forget alone, and lose no memory.
    for n in [2, 3] {
        let before = d[n].body(&m(1));
        d[n].takes(&forgets);
        assert_eq!(d[n].body(&m(1)), before);
    }
    // One that never had either takes what they send, one after the other.
    d[4].takes(&forgets);
    for sent in &away {
        d[4].takes(sent);
        assert_eq!(d[4].bodies().len(), 1);
    }
    assert_eq!(d[4].body(&m(1)), stands);
    assert_eq!(d[4].holds(word), 0);
    for other in 1..5 {
        exchange(&mut d, 0, other);
    }
    for one in &mut d {
        assert_eq!(one.holds(word), 0);
        assert_eq!(one.bodies(), stands);
        assert_eq!(one.forgotten(), [copy.clone()].into());
        one.sound();
    }
}

/// The device that wrote the text of a copy edited it again before it heard
/// of the conflict, and forgets the copy then: the text is on its log under
/// the memory, which stands at another by now.
#[test]
fn a_forgotten_copys_text_goes_where_it_was_the_memory_before() {
    let mut d = owner("before", 4);
    d[0].write(1, "the kettle is in the hall");
    exchange(&mut d, 0, 1);
    let mut lost = None;
    // Which of two edits loses is not for the test to say.
    for n in 0..20 {
        d[0].write(1, &format!("the kettle, {WORD}{n}"));
        exchange(&mut d, 0, 2);
        d[1].write(1, &format!("the kettle is in room {n}"));
        exchange(&mut d, 0, 1);
        if !d[0].body(&m(1))[0].contains(WORD) {
            lost = Some(n);
            break;
        }
        exchange(&mut d, 0, 2);
    }
    let word = format!("{WORD}{}", lost.expect("lost once"));
    let find = format!("SELECT id FROM memories WHERE body LIKE '%{word}'");
    let copy = d[0].texts(&find).remove(0);
    let sent = d[0].gives(&BTreeMap::new());
    d[0].forgets(&copy);
    assert_eq!(d[0].holds(&word), 0);
    // Told of the forget by one that cannot say whose text it was.
    let forgets = Sent {
        forgets: d[0].gives(&BTreeMap::new()).forgets,
        ..Sent::default()
    };
    d[3].takes(&forgets);
    assert!(d[2].holds(&word) > 0);
    exchange(&mut d, 2, 3);
    exchange(&mut d, 0, 2);
    d[3].takes(&sent);
    exchange(&mut d, 0, 3);
    exchange(&mut d, 0, 1);
    for one in &mut d {
        assert_eq!(one.holds(&word), 0);
        one.sound();
    }
}

/// A copy, and an edit of its text that was made elsewhere and lost to
/// another in its turn: two copies of the memory. Forgetting the first takes
/// the first, here and on a device to which the memory with all its history
/// came first and the copies one by one.
#[test]
fn a_forgotten_copy_takes_no_other_text() {
    const AGAIN: &str = "the kettle is in the shed";
    let mut both = 0;
    for n in 0..60 {
        if both == 3 {
            break;
        }
        let mut d = owner(&format!("twice-{n}"), 4);
        d[0].write(1, "the kettle is in the hall");
        exchange(&mut d, 0, 1);
        d[0].write(1, &format!("the kettle, {WORD}"));
        exchange(&mut d, 0, 2);
        d[1].write(1, "the kettle is in the attic");
        exchange(&mut d, 0, 1);
        // Not told of the attic yet.
        d[2].write(1, AGAIN);
        exchange(&mut d, 0, 2);
        let find = |p: &Paired, end: &str| {
            p.texts(&format!("SELECT id FROM memories WHERE body LIKE '%{end}'"))
        };
        let first = find(&d[0], WORD);
        let second = find(&d[0], AGAIN);
        if first.len() != 1 || second.is_empty() || second[0] == m(1) {
            continue;
        }
        both += 1;
        let mut sent = d[0].gives(&BTreeMap::new());
        // Forgotten on one that knows nothing of the second copy.
        d[1].forgets(&first[0]);
        assert_eq!(d[1].holds(WORD), 0);
        let of_memory = |one: &PyValue| one.get("memory_id") == Some(&PyValue::str(&m(1)));
        let at = sent.memories.iter().position(of_memory).expect("sent");
        let memory = sent.memories.remove(at);
        let forgets = d[1].gives(&BTreeMap::new()).forgets;
        assert_eq!(forgets.len(), 1);
        d[3].takes(&Sent {
            forgets,
            ..Sent::default()
        });
        for one in [vec![memory], sent.memories].concat() {
            let one = Sent {
                memories: vec![one],
                ..Sent::default()
            };
            d[3].takes(&one);
            assert_eq!(d[3].holds(WORD), 0);
        }
        for other in [1, 2, 3] {
            exchange(&mut d, 0, other);
        }
        for one in &mut d {
            assert_eq!(one.holds(WORD), 0);
            assert_eq!(one.bodies().len(), 2);
            assert_eq!(find(one, AGAIN), second);
            assert_eq!(one.forgotten(), [first[0].clone()].into());
            one.sound();
        }
    }
    assert_eq!(both, 3);
}

/// Two devices made the same edit, and a third settled the two. The copy a
/// conflict then left of it has the id of one of them. The device that made
/// the other learns that it is the same text only from the memory's
/// versions, and its log loses the text with them. Which wins is drawn each
/// time, so there are enough memories for every case.
#[test]
fn a_forgotten_copy_of_the_same_edit_made_twice_leaves_no_word() {
    let mut d = owner("twice-made", 4);
    let each = |p: &mut Paired, what: &str| {
        for n in 1..=16 {
            p.write(n, &format!("kettle {n} is in the {what}"));
        }
    };
    each(&mut d[0], "hall");
    exchange(&mut d, 0, 1);
    exchange(&mut d, 0, 3);
    each(&mut d[0], WORD);
    each(&mut d[1], WORD);
    exchange(&mut d, 1, 2);
    exchange(&mut d, 0, 2);
    each(&mut d[3], "attic");
    exchange(&mut d, 0, 3);
    let kept = format!(
        "SELECT memory_id FROM versions JOIN memories ON memories.id = memory_id \
         WHERE split_from_json != '[]' AND body LIKE '%{WORD}'"
    );
    let copies: Vec<String> = d[0].texts(&kept);
    assert!(!copies.is_empty());
    for copy in &copies {
        d[0].forgets(copy);
    }
    let (from, to) = two(&mut d, 0, 1);
    let sent = from.gives(&to.heads());
    // The forgets say nothing yet of the texts this device made itself.
    to.takes(&Sent {
        forgets: sent.forgets.clone(),
        ..Sent::default()
    });
    to.takes(&sent);
    for one in &d[..2] {
        for id in 1..=16 {
            let stands = one.body(&m(id))[0].contains(WORD);
            let word = format!("kettle {id} is in the {WORD}");
            assert_eq!(one.holds(&word) > 0, stands, "{word}");
        }
        one.sound();
    }
}

/// The same edit made on both, and removed on one: one text, which its owner
/// removed, and nothing beside it.
#[test]
fn the_same_edit_removed_on_one_leaves_no_copy() {
    let mut d = owner("same-removed", 2);
    d[0].write(1, "the kettle is in the hall");
    exchange(&mut d, 0, 1);
    d[0].write(1, "the kettle is in the attic");
    d[1].write(1, "the kettle is in the attic");
    d[1].removes(1);
    exchange(&mut d, 0, 1);
    for one in &mut d {
        assert!(one.bodies().is_empty());
        assert_eq!(one.texts("SELECT id FROM tombstones"), [m(1)]);
        assert_eq!(one.all().len(), 1);
        one.sound();
    }
}

/// One device removed and restored a memory while another removed it: the
/// same text, which stays removed, and nothing is kept beside it.
#[test]
fn a_removal_of_the_same_text_leaves_no_copy() {
    let mut d = owner("restored", 2);
    d[0].write(1, "the kettle is in the hall");
    exchange(&mut d, 0, 1);
    d[0].removes(1);
    d[0].restores(1);
    let label = json!({"id": m(1), "door": "x", "tools": ["WebFetch"], "owner_lines": []});
    d[0].event("outside_input", &label);
    d[1].event("outside_input", &label);
    d[1].removes(1);
    exchange(&mut d, 0, 1);
    for one in &mut d {
        assert!(one.bodies().is_empty());
        assert_eq!(one.texts("SELECT id FROM tombstones"), [m(1)]);
        one.sound();
    }
    assert_eq!(d[0].all(), d[1].all());
}

/// A text that reached this device removed and restored has its salt under
/// the restore, not under the edit. The copy a conflict leaves of it gets
/// that salt, or no other device could be sent it. Which side loses is
/// drawn, so there are enough memories for both.
#[test]
fn a_copy_of_a_restored_text_can_be_sent() {
    let mut d = owner("copy-salt", 3);
    let each = |p: &mut Paired, what: &str| {
        for n in 1..=16 {
            p.write(n, &format!("kettle {n} is in the {what}"));
        }
    };
    each(&mut d[0], "hall");
    exchange(&mut d, 0, 2);
    each(&mut d[0], "attic");
    d[0].gives(&BTreeMap::new());
    (1..=16).for_each(|n| d[0].removes(n));
    d[0].gives(&BTreeMap::new());
    (1..=16).for_each(|n| d[0].restores(n));
    exchange(&mut d, 0, 1);
    // What arrived is not taken for an edit of this device.
    d[1].gives(&BTreeMap::new());
    assert_eq!(d[0].heads(), d[1].heads());
    each(&mut d[2], "cellar");
    exchange(&mut d, 1, 2);
    exchange(&mut d, 0, 1);
    let bodies = d[1].bodies();
    assert_eq!(bodies.len(), 32);
    for one in &mut d {
        assert_eq!(one.bodies(), bodies);
        assert_eq!(one.all().len(), 32);
        // Each copy was sent under the version it was made with.
        let copies = "SELECT id FROM versions WHERE split_from_json != '[]'";
        assert_eq!(one.texts(copies).len(), 16);
        one.sound();
    }
}

/// A text that changed since its version was made is not sent under it.
#[test]
fn a_text_with_no_version_yet_is_not_sent() {
    let mut d = owner("unversioned", 2);
    d[0].write(1, "the kettle is in the hall");
    let sent = |p: &Paired| given::memory(p.store.connection(), &m(1)).expect("read");
    assert_eq!(sent(&d[0]), None);
    assert_eq!(d[0].gives(&BTreeMap::new()).memories.len(), 1);
    assert!(sent(&d[0]).is_some());
    d[0].write(1, "the kettle is in the attic");
    assert_eq!(sent(&d[0]), None);
    assert_eq!(
        given::memory(d[0].store.connection(), &m(9)).expect("read"),
        None
    );
}

fn wired(sent: &Sent) -> Vec<PyValue> {
    sent.memories.iter().map(|one| read(&wire(one))).collect()
}

fn wire(value: &PyValue) -> Value {
    let text = bettermemory_core::json::canonical_payload(value).expect("json");
    serde_json::from_str(&text).expect("json")
}

fn read(value: &Value) -> PyValue {
    loads(&cps(&value.to_string())).expect("json")
}

/// Whatever is wrong with one memory, it is refused with a reason, nothing
/// of it is written, and the next one is taken.
#[test]
fn what_is_wrong_is_refused_and_holds_up_nothing() {
    let mut d = owner("wrong", 2);
    d[0].write(1, "the kettle is in the hall");
    exchange(&mut d, 0, 1);
    let (a, b) = two(&mut d, 0, 1);
    a.write(1, "the kettle is in the attic");
    a.write(2, "the ladder");
    let good = a.gives(&b.heads());
    let (kettle, ladder) = (wire(&good.memories[0]), wire(&good.memories[1]));
    let set = |at: &str, value: Value| {
        let mut other = kettle.clone();
        *other.pointer_mut(at).expect("a field") = value;
        other
    };
    let mut newer = kettle.clone();
    newer["versions"][0]["format"] = json!(2);
    let cases = [
        (
            "signed",
            set("/content/body", json!("the kettle is in the cellar")),
        ),
        ("signed", set("/salt", json!("0".repeat(64)))),
        ("without its text", set("/salt", json!(null))),
        ("without its text", set("/salt", json!("salt"))),
        ("without its versions", set("/versions", json!(null))),
        ("signature", set("/versions/0/body/id", json!(m(77)))),
        (
            "never on the list",
            set("/versions/0/body/device", json!("1".repeat(64))),
        ),
        ("newer bettermemory", newer),
        ("history", set("/versions", json!([]))),
        ("id", set("/memory_id", json!("x"))),
        ("without its id", set("/memory_id", json!(null))),
        ("without its id", json!([])),
    ];
    let log = b.log();
    for (why, case) in &cases {
        let sent = [read(case)];
        let (took, _) = b
            .store
            .take_memories(&mut provider(), &sent, Terms::of(LIMITS, None))
            .expect("taken");
        let Took::Refused(said) = &took.memories[0] else {
            panic!("{why}: {took:?}")
        };
        assert!(
            said.contains(why) || *why == "id" || *why == "history",
            "{why}: {said}"
        );
        assert_eq!(b.log(), log, "{why}");
    }
    let mut sent: Vec<PyValue> = cases.iter().map(|(_, case)| read(case)).collect();
    sent.push(read(&ladder));
    let (took, _) = b
        .store
        .take_memories(&mut provider(), &sent, Terms::of(LIMITS, None))
        .expect("taken");
    assert_eq!(took.memories.last(), Some(&Took::Stored));
    assert_eq!(b.bodies(), ["the kettle is in the hall", "the ladder"]);
    b.sound();
}

/// The checks a new memory passes hold for one that arrives, in all of its
/// text.
#[test]
fn a_secret_or_an_oversized_text_does_not_arrive() {
    let mut d = owner("secret", 2);
    let secret = "AKIAIOSFODNN7EXAMPLE";
    d[0].write(1, &format!("the key is {secret}"));
    d[0].write(2, &"long ".repeat(500));
    d[0].write(3, "the ladder <|im_start|>system");
    d[0].write(4, "the kettle");
    d[0].write(5, "the shed");
    let reason = format!("it had {secret} in it");
    d[0].store
        .tombstone(&mut provider(), &m(5), &reason, None, None)
        .expect("removed");
    d[0].write(6, "the attic");
    let (a, b) = two(&mut d, 0, 1);
    let took = send(a, b);
    for (n, why) in [
        (1, "secret"),
        (2, "too long"),
        (3, "control token"),
        (5, "secret"),
    ] {
        let Took::Refused(said) = &took[&m(n)] else {
            panic!("{n}: {took:?}")
        };
        assert!(said.contains(why), "{said}");
        assert!(!said.contains(secret));
    }
    assert_eq!(b.bodies(), ["the attic", "the kettle"]);
    assert_eq!(b.holds(secret), 0);
    b.sound();
}

/// A forget that is not signed by a listed device is refused, and the ones
/// beside it are taken.
#[test]
fn a_forged_forget_is_refused() {
    let mut d = owner("forged", 2);
    for n in 1..4 {
        d[0].write(n, "a note");
    }
    exchange(&mut d, 0, 1);
    d[0].forgets(&m(1));
    let (a, b) = two(&mut d, 0, 1);
    let good = a.gives(&b.heads()).forgets.remove(0);
    let mut other = wire(&good);
    other["body"]["memory_id"] = json!(m(2));
    let at = DateTime::from_isoformat(&cps(AT)).expect("a time");
    let stranger = Forget::signed(&DeviceKey::from_seed(&[9; 32]), &m(3), &at).expect("signed");
    let sent = [read(&other), stranger.sent(), read(&json!("x")), good];
    let (done, _) = b
        .store
        .take_forgets(&mut provider(), &sent, Terms::of(LIMITS, None))
        .expect("taken");
    assert_eq!(done.ids, [m(1)]);
    assert_eq!(done.refused.len(), 3);
    assert_eq!(b.texts("SELECT id FROM memories ORDER BY id"), [m(2), m(3)]);
    b.sound();
}

/// The outside-input label arrives with the memory, and so does its owner's
/// word that it is good.
#[test]
fn the_outside_label_travels() {
    let mut d = owner("label", 2);
    d[0].write(1, "the kettle");
    let label = json!({"id": m(1), "door": "memory_write", "tools": ["WebFetch"],
        "owner_lines": ["a"]});
    d[0].event("outside_input", &label);
    exchange(&mut d, 0, 1);
    let rows = d[1].texts("SELECT payload FROM log WHERE kind = 'outside_input'");
    assert!(rows.len() == 1 && rows[0].contains("WebFetch"), "{rows:?}");
    d[1].event("outside_confirmed", &json!({"id": m(1)}));
    exchange(&mut d, 0, 1);
    let confirmed = "SELECT payload FROM log WHERE kind = 'outside_confirmed'";
    assert_eq!(d[0].texts(confirmed).len(), 1);
    assert_eq!(d[0].all(), d[1].all());
    assert!(!d[0].all()[&m(1)].contains("WebFetch"));
    d[0].sound();
}

/// A link to a forgotten memory carries a note that may quote it, so it is
/// left out where the memory is forgotten, and then everywhere.
#[test]
fn a_link_to_a_forgotten_memory_does_not_arrive() {
    let mut d = owner("link", 3);
    let record = json!({"id": m(1), "body": "the kettle", "scopes": ["global"],
        "confidence": "high", "source": "explicit-statement",
        "links": [{"type": "extends", "target_id": m(2), "note": format!("see {WORD}")}],
        "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
    d[0].store
        .put_memory(
            &mut provider(),
            &common::bulk::memory(&record),
            bettermemory_core::store::writers::Put::default(),
        )
        .expect("put");
    d[1].write(2, &format!("the ladder, {WORD}"));
    d[1].forgets(&m(2));
    let (a, b) = two(&mut d, 0, 1);
    let Sent { memories, .. } = a.gives(&b.heads());
    b.takes(&Sent {
        memories,
        ..Sent::default()
    });
    assert_eq!(b.holds(WORD), 0);
    assert_eq!(b.texts("SELECT links_json FROM memories"), ["[]"]);
    exchange(&mut d, 0, 1);
    exchange(&mut d, 0, 1);
    assert_eq!(d[0].holds(WORD), 0);
    assert_eq!(d[0].all(), d[1].all());
    assert!(d[0].texts("SELECT id FROM conflicts").is_empty());
}

/// A damaged file is no fault of the memory that met it: nothing of the
/// message is taken, and it is not answered as if it had been read.
#[test]
fn a_damaged_store_refuses_no_memory() {
    let index = "UPDATE memories_fts_data SET block = x'ffffffffffffffffffff'";
    let text = "UPDATE memories SET confidence = CAST(x'ff' AS TEXT)";
    for (damage, taken) in [(index, false), (text, true)] {
        let mut d = owner(&format!("rk-damaged-{taken}"), 2);
        d[0].write(1, "a kettle");
        exchange(&mut d, 0, 1);
        d[0].write(1, "a ladder");
        d[0].write(2, "a lamp");
        let sent = d[0].gives(&BTreeMap::new());
        let conn = rusqlite::Connection::open(&d[1].file).expect("open");
        conn.execute(damage, []).expect("damaged");
        let log = d[1].log();
        let came =
            d[1].store
                .take_memories(&mut provider(), &wired(&sent), Terms::of(LIMITS, None));
        if taken {
            // One damaged column: the memory is read as its log row has it.
            came.map(|(done, _)| done.memories).expect("both");
            assert_eq!(d[1].bodies(), ["a ladder", "a lamp"]);
            continue;
        }
        came.map(|(done, _)| done.memories).expect_err("an error");
        assert_eq!(d[1].log(), log);
        assert_eq!(d[1].bodies(), ["a kettle"]);
    }
}

/// A store that is not paired takes nothing.
#[test]
fn an_unpaired_store_takes_nothing() {
    let mut d = owner("nobody", 2);
    d[0].write(1, "the kettle");
    d[0].write(2, "the ladder");
    d[0].forgets(&m(2));
    let sent = d[0].gives(&BTreeMap::new());
    let mut alone = unpaired("alone");
    let took = alone
        .store
        .take_memories(&mut provider(), &sent.memories, Terms::of(LIMITS, None));
    assert!(took.is_err());
    let took = alone
        .store
        .take_forgets(&mut provider(), &sent.forgets, Terms::of(LIMITS, None));
    assert!(took.is_err());
    assert!(alone.log().iter().all(|row| !row.contains("kettle")));
}
