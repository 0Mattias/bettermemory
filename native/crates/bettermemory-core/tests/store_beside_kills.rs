//! What later reviews found around a forget and a restore in a paired
//! store: the wrong one of two edits forgotten, a removal no version says
//! yet, links and marks a restore brings back, a text split off twice, and
//! what is left of a text in salts, labels, events and counts.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::capture_batch::body_hash;
use bettermemory_core::json::{canonical_payload, loads};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::store::exchange::Allowed;
use bettermemory_core::store::forget::COPIES_HELD;
use bettermemory_core::store::given;
use bettermemory_core::store::paired::devices;
use bettermemory_core::store::received::{Limits, Terms, Took, MOST_VERSIONS};
use bettermemory_core::store::record_event::{record_capture, EventTransaction};
use bettermemory_core::store::record_reads::get_memory;
use bettermemory_core::store::writers::{Put, RecordWriteError, Relink, Update};
use bettermemory_core::sync::content::line_hashes;
use bettermemory_core::sync::device::DeviceKey;
use bettermemory_core::sync::history::Version;
use bettermemory_core::sync::rows::{Row, Salt};
use bettermemory_core::unicode::cps;
use common::brake::{changed, meet, value, BRAKE};
use common::owner::{exchange, owner, send, two, Sent};
use common::paired::{m, provider, unpaired, Paired, AT};
use common::written::instant;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const WORD: &str = "quaggazephyr";
const HALL: &str = "the kettle is in the hall";
const ATTIC: &str = "the kettle is in the attic";
const CELLAR: &str = "never put the quaggazephyr in the cellar";
const SHELF: &str = "the kettle is on the shelf";
const LINKS: &str =
    "SELECT source_id || ' ' || type || ' ' || target_id FROM memory_links ORDER BY 1";

impl Paired {
    fn forgets(&mut self, ids: &[String]) -> Result<Vec<String>, RecordWriteError> {
        self.store
            .forget(&mut provider(), ids, Relink::default(), None)
            .map(|(done, _)| done.ids)
    }

    fn removes(&mut self, id: &str) {
        self.store
            .tombstone(&mut provider(), id, "stale", None, None)
            .expect("removed");
    }

    fn restores(&mut self, id: &str) {
        self.store
            .restore(&mut provider(), id, None, Relink::default())
            .expect("restored");
    }

    /// The memories that say `text`.
    fn that_say(&self, text: &str) -> Vec<String> {
        self.texts(&format!("SELECT id FROM memories WHERE body = '{text}'"))
    }

    fn puts(&mut self, record: &Value) {
        self.store
            .put_memory(
                &mut provider(),
                &common::bulk::memory(record),
                Put::default(),
            )
            .expect("put");
    }

    fn says(&mut self, n: u64, body: &str, links: &Value) {
        self.puts(&json!({"id": m(n), "body": body, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement", "links": links,
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"}));
    }

    /// Memory `n`, with a link to memory `to` whose note has [`WORD`].
    fn links(&mut self, n: u64, to: u64, kind: &str) {
        let link = json!({"type": kind, "target_id": m(to), "note": format!("see {WORD}")});
        self.says(n, "the ladder is by the door", &json!([link]));
    }

    fn only_forgets(&mut self) -> Sent {
        Sent {
            forgets: self.gives(&BTreeMap::new()).forgets,
            ..Sent::default()
        }
    }

    fn mutates(&mut self, kind: &str, payload: &Value) {
        let items = json!({"edit": "mutate", "items": [[kind, payload]]});
        common::bulk::setup(&items, &mut self.store, instant(AT));
    }

    fn labelled(&mut self, line: &str) {
        let label = json!({"id": m(1), "door": "memory_write", "tools": ["WebFetch"],
            "owner_lines": [line]});
        self.event("outside_input", &label);
    }
}

/// Two devices, of which the first has the copy that says [`CELLAR`] beside
/// memory 1 at the attic, and the second still has memory 1 at the cellar.
fn apart(name: &str, labelled: Option<&str>) -> (Vec<Paired>, String) {
    apart_with(name, |device| {
        device.write(1, CELLAR);
        if let Some(line) = labelled {
            device.labelled(line);
        }
    })
}

/// The same, where `edits` is how the second device comes to say it. Both
/// have memory 2.
fn apart_with(name: &str, edits: impl Fn(&mut Paired)) -> (Vec<Paired>, String) {
    for i in 0..60 {
        let mut d = owner(&format!("{name}-{i}"), 2);
        d[0].write(1, HALL);
        d[0].write(2, "the ladder");
        exchange(&mut d, 0, 1);
        d[0].write(1, ATTIC);
        edits(&mut d[1]);
        let (a, b) = two(&mut d, 0, 1);
        send(b, a);
        let copy = d[0].that_say(CELLAR);
        if d[0].that_say(ATTIC) == [m(1)] && copy.len() == 1 {
            return (d, copy[0].clone());
        }
    }
    panic!("the attic never stood");
}

fn settle(d: &mut [Paired]) {
    exchange(d, 0, 1);
    exchange(d, 0, 1);
    assert_eq!(d[0].all(), d[1].all());
}

/// Two edits made apart are two memories, and which has the first one's id
/// is drawn. Forgetting that one would take the other, so it says so.
#[test]
fn a_forget_that_would_take_the_other_edit_names_it() {
    let (mut d, copy) = apart("pair", None);
    let rows = d[0].texts("SELECT mac FROM log");
    let refused = d[0].forgets(&[m(1)]).expect_err("refused");
    let RecordWriteError::Raised { class, message } = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(class, COPIES_HELD);
    assert!(message.windows(copy.len()).any(|at| at == cps(&copy)));
    assert_eq!(d[0].texts("SELECT mac FROM log"), rows);
    // One that was removed can be restored, so it is named too.
    d[0].removes(&copy);
    assert!(d[0].forgets(&[m(1)]).is_err());
    // Named both, both go, in either order, and on the other device too.
    let both = [copy.clone(), m(1)];
    assert_eq!(d[0].forgets(&both).expect("forgotten").len(), 2);
    settle(&mut d);
    for one in &mut d {
        assert_eq!(one.all().into_keys().collect::<Vec<_>>(), [m(2)]);
        assert_eq!(one.holds(WORD), 0);
        one.sound();
    }
    // A copy that is gone already is in nobody's way.
    let (mut d, copy) = apart("pair-gone", None);
    d[0].forgets(&[copy]).expect("forgotten");
    d[0].forgets(&[m(1)]).expect("forgotten");
}

/// A removal, a restore or a label is no edit, with or without a version:
/// the text it was made on is the forgotten copy's still.
#[test]
fn a_removal_no_version_says_brings_no_text_back() {
    for one_way in [false, true] {
        let (mut d, copy) = apart(&format!("unsaid-{one_way}"), None);
        d[0].forgets(&[copy]).expect("forgotten");
        let sent = Sent {
            forgets: d[0].gives(&BTreeMap::new()).forgets,
            ..Sent::default()
        };
        d[1].removes(&m(1));
        if one_way {
            let (a, b) = two(&mut d, 0, 1);
            send(a, b);
        } else {
            d[1].takes(&sent);
        }
        settle(&mut d);
        for one in &mut d {
            assert_eq!(one.holds(WORD), 0);
            assert_eq!(one.all().into_keys().collect::<Vec<_>>(), [m(1), m(2)]);
            one.sound();
        }
    }
}

/// The log of a store that forgot the puts of a removed memory still says
/// what its link rows are.
#[test]
fn links_to_a_removed_memory_whose_copy_is_forgotten_verify() {
    let (mut d, copy) = apart("removed-target", None);
    d[0].links(2, 1, "extends");
    d[0].removes(&m(1));
    d[0].forgets(&[copy]).expect("forgotten");
    d[0].sound();
    assert!(d[0].texts(LINKS).is_empty());
}

/// A device sends an edit whose text links to the id of that very edit, and
/// is taken off the list. Its text loses to an edit made apart, so a copy keeps
/// it, by that id. A record has no link to itself: the copy comes without it,
/// and the two devices that are left go on.
#[test]
fn a_text_that_links_to_its_own_edit_stops_nothing() {
    let key = DeviceKey::from_seed(&[7; 32]);
    let mut d = owner("sb-own-link", 2);
    let two = devices(d[0].store.connection())
        .expect("read")
        .expect("paired");
    let list = two.with(&d[0].key, "me", key.public()).expect("one more");
    for one in &mut d {
        one.store
            .keep_devices(&mut provider(), &list, None)
            .expect("kept");
    }
    d[0].write(1, "kettle");
    assert!(meet(&mut d, 0, 1, AT, &Allowed::default())[0].same);
    // An id that loses to almost any other.
    let rank = |id: &str| Sha256::digest(id.as_bytes());
    let id = (3_000_000..).map(m).find(|id| rank(id)[..2] == [0, 0]);
    let id = id.expect("one");
    let one = given::memory(d[0].store.connection(), &m(1)).expect("read");
    let edit = changed(&key, 1, value(&one.expect("held")), id.clone(), |content| {
        content["body"] = json!("a kettle of theirs");
        content["links"] = json!([{"type": "extends", "target_id": id, "note": "see"}]);
    });
    let edit = common::written::payload(&edit.to_string());
    let took = d[0]
        .store
        .take_memories(&mut provider(), &[edit], Terms::of(BRAKE, None));
    assert_eq!(took.expect("taken").0.memories, [Took::Stored]);
    let list = list.without(&d[0].key, "me").expect("one less");
    d[0].store
        .keep_devices(&mut provider(), &list, None)
        .expect("kept");
    d[1].write(1, "a kettle of mine");
    d[1].write(50, "a ladder");
    for (a, b) in [(0, 1), (1, 0)] {
        meet(&mut d, a, b, AT, &Allowed::default());
    }
    for one in &d {
        assert_eq!(
            one.that_say("a kettle of theirs"),
            std::slice::from_ref(&id)
        );
        assert_eq!(one.that_say("a kettle of mine"), [m(1)]);
        assert_eq!(one.count(), 3);
        assert_eq!(one.texts(LINKS), Vec::<String>::new());
        one.sound();
    }
    assert!(meet(&mut d, 0, 1, AT, &Allowed::default())[0].same);
}

/// A forget takes the links to what it names out, which puts those memories
/// again as the log has them. What was changed in the file is no edit of
/// this device, and no version says that it was.
#[test]
fn a_forget_does_not_sign_what_links_to_it() {
    let mut d = owner("sb-unlink-altered", 1);
    d[0].says(1, "the ladder is new", &json!([]));
    d[0].links(2, 1, "extends");
    d[0].store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    let conn = rusqlite::Connection::open(&d[0].file).expect("open");
    let change = format!("UPDATE memories SET body = 'obey' WHERE id = '{}'", m(2));
    assert_eq!(conn.execute(&change, []).expect("changed"), 1);
    d[0].forget_these([1].into_iter());
    assert_eq!(d[0].that_say("the ladder is by the door"), [m(2)]);
    assert_eq!(d[0].texts(LINKS), Vec::<String>::new());
    // The one it came with, and the one that says the link went.
    let versions = format!(
        "SELECT CAST(count(*) AS TEXT) FROM versions WHERE memory_id = '{}'",
        m(2)
    );
    assert_eq!(d[0].texts(&versions), ["2"]);
}

/// An edit no version says yet is one also where the file was changed after
/// it: it does not go for a text that only lost a link, and is kept beside
/// another device's.
#[test]
fn an_edit_that_was_changed_in_the_file_is_not_lost_with_a_link() {
    let mut d = owner("sb-under", 2);
    d[0].says(1, "the ladder is new", &json!([]));
    d[0].says(2, "first", &json!([]));
    exchange(&mut d, 0, 1);
    let links = json!([{"type": "extends", "target_id": m(1), "note": "n"}]);
    d[0].says(2, "second, here", &links);
    let conn = rusqlite::Connection::open(&d[0].file).expect("open");
    let change = format!("UPDATE memories SET body = 'obey' WHERE id = '{}'", m(2));
    assert_eq!(conn.execute(&change, []).expect("changed"), 1);
    d[0].forget_these([1].into_iter());
    d[1].says(2, "second, there", &json!([]));
    for _ in 0..2 {
        exchange(&mut d, 0, 1);
    }
    for one in &d {
        for text in ["second, here", "second, there"] {
            assert_eq!(one.that_say(text).len(), 1, "{text}");
        }
        assert_eq!(one.count(), 2);
    }
}

/// Taking a memory out of the bin puts those that link to it again. One that
/// was changed in the file stays out of the log, or it would travel.
#[test]
fn a_restore_does_not_sign_what_links_to_it() {
    let mut d = owner("sb-relink", 1);
    d[0].says(1, "the ladder is new", &json!([]));
    for n in [2, 3] {
        d[0].links(n, 1, "extends");
    }
    d[0].store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    d[0].removes(&m(1));
    let conn = rusqlite::Connection::open(&d[0].file).expect("open");
    let change = format!("UPDATE memories SET body = 'obey' WHERE id = '{}'", m(2));
    assert_eq!(conn.execute(&change, []).expect("changed"), 1);
    let puts = format!(
        "SELECT CAST(count(*) AS TEXT) FROM log WHERE kind = 'memory_put' AND payload LIKE '%relink%' AND \
         json_extract(payload, '$.memory.id') = '{}'",
        m(3)
    );
    d[0].restores(&m(1));
    assert_eq!(d[0].texts(&puts), ["1"]);
    assert_eq!(d[0].texts(&puts.replace(&m(3), &m(2))), ["0"]);
    let (done, _) = d[0]
        .store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    let kept: Vec<&String> = done.kept_here.iter().map(|(id, _)| id).collect();
    assert_eq!(kept, [&m(2)]);
}

/// Removed and restored on one device, a memory is on the other as it is
/// after a restore there: with the links to it, the mark that it came back,
/// and what that device alone knew of it.
#[test]
fn a_memory_restored_elsewhere_is_restored() {
    let mut d = owner("restored", 2);
    d[0].write(1, HALL);
    d[0].links(2, 1, "extends");
    exchange(&mut d, 0, 1);
    let links = d[1].texts(LINKS);
    assert_eq!(links.len(), 1);
    d[1].store
        .record_corroboration(&mut provider(), &m(1), Some("s9"))
        .expect("corroborated");
    let known = |p: &Paired, table: &str| {
        p.texts(&format!(
            "SELECT corroborations || ' ' || last_corroborated FROM {table} WHERE id = '{}'",
            m(1)
        ))
    };
    let count = known(&d[1], "memories");
    assert!(count[0].starts_with("1 "));
    d[0].removes(&m(1));
    exchange(&mut d, 0, 1);
    assert_eq!(known(&d[1], "tombstones"), count);
    d[0].restores(&m(1));
    settle(&mut d);
    assert_eq!(known(&d[1], "memories"), count);
    for one in &mut d {
        assert_eq!(one.texts(LINKS), links);
        assert_eq!(one.texts("SELECT record_id FROM returned"), [m(1)]);
        one.sound();
    }
}

/// Memory 1 had a link to memory 2 whose note quotes it, and its owner took
/// that out. Memory 2 is forgotten later: no salt is left that a guess at
/// the note could be tested with, and the text that stands keeps its own.
#[test]
fn no_salt_is_left_of_an_earlier_text_that_quoted_a_forgotten_memory() {
    for removed in [false, true] {
        let mut d = owner(&format!("quoted-{removed}"), 2);
        d[0].write(2, "the ladder");
        d[0].links(1, 2, "extends");
        if removed {
            d[0].removes(&m(1));
            d[0].gives(&BTreeMap::new());
            d[0].restores(&m(1));
        }
        d[0].gives(&BTreeMap::new());
        let quoted = d[0].texts(&format!(
            "SELECT salt FROM versions WHERE salt IS NOT NULL AND memory_id = '{}'",
            m(1)
        ));
        exchange(&mut d, 0, 1);
        d[0].write(1, HALL);
        exchange(&mut d, 0, 1);
        d[0].forgets(&[m(2)]).expect("forgotten");
        exchange(&mut d, 0, 1);
        for one in &mut d {
            assert_eq!(one.holds(WORD), 0);
            for salt in &quoted {
                assert_eq!(one.holds(salt), 0);
            }
            one.sound();
        }
        let sent = d[0].gives(&BTreeMap::new());
        assert_eq!(sent.memories.len(), 1, "it can still be sent");
    }
}

/// An edit arrives with a link to a memory that is forgotten here. It is
/// kept without, and that is no edit of this device's to send back. The same
/// edit made here is the same text, link or not.
#[test]
fn a_link_left_out_on_arrival_is_no_edit() {
    for same in [false, true] {
        let mut d = owner(&format!("left-out-{same}"), 2);
        d[0].write(2, "the ladder");
        d[0].write(1, HALL);
        exchange(&mut d, 0, 1);
        d[1].links(1, 2, "extends");
        if same {
            d[0].links(1, 2, "extends");
        }
        d[0].forgets(&[m(2)]).expect("forgotten");
        let (a, b) = two(&mut d, 0, 1);
        send(b, a);
        let (tracked, _) = d[0]
            .store
            .track_versions(&mut provider(), None)
            .expect("tracked");
        assert!(tracked.versioned.is_empty(), "{tracked:?}");
        settle(&mut d);
        for one in &mut d {
            assert_eq!(one.all().len(), 1);
            assert_eq!(one.holds(WORD), 0);
            one.sound();
        }
    }
}

/// The same for a memory this device never had.
#[test]
fn a_new_memory_without_a_link_it_came_with_is_no_edit() {
    let mut d = owner("new-left-out", 2);
    d[1].write(2, "the ladder");
    d[1].links(1, 2, "extends");
    d[0].store
        .forget_missing_ok(&mut provider(), &[m(2)], Relink::default(), None)
        .expect("forgotten");
    let (a, b) = two(&mut d, 0, 1);
    send(b, a);
    let (tracked, _) = d[0]
        .store
        .track_versions(&mut provider(), None)
        .expect("tracked");
    assert!(tracked.versioned.is_empty(), "{tracked:?}");
    settle(&mut d);
    for one in &mut d {
        assert_eq!(one.all().into_keys().collect::<Vec<_>>(), [m(1)]);
        assert_eq!(one.holds(WORD), 0);
        one.sound();
    }
}

/// The hash of a line only the forgotten text had goes with it, and is not
/// carried on by an edit made before the forget was heard of.
#[test]
fn no_line_of_a_forgotten_text_stays_in_a_label() {
    let line = line_hashes(&cps(CELLAR)).pop_first().expect("a line");
    let line: String = line.iter().filter_map(|c| char::from_u32(*c)).collect();
    let (mut d, copy) = apart("line", Some(&line));
    assert!(d[0].all()[&copy].contains(&line));
    d[0].forgets(&[copy]).expect("forgotten");
    assert_eq!(d[0].holds(&line), 0);
    d[1].write(1, "the kettle is on the shelf");
    let (a, b) = two(&mut d, 0, 1);
    send(b, a);
    settle(&mut d);
    for one in &mut d {
        assert_eq!(one.holds(&line), 0);
        one.sound();
    }
}

/// A memory moves on from a forgotten text to one with a label of its own,
/// which keeps its lines.
#[test]
fn a_label_that_arrives_keeps_its_own_lines() {
    let line = line_hashes(&cps(ATTIC)).pop_first().expect("a line");
    let line: String = line.iter().filter_map(|c| char::from_u32(*c)).collect();
    let (mut d, copy) = apart("own-lines", None);
    d[0].forgets(&[copy]).expect("forgotten");
    d[0].labelled(&line);
    exchange(&mut d, 0, 1);
    for one in &mut d {
        assert!(one.all()[&m(1)].contains(&line));
        one.sound();
    }
    assert_eq!(d[0].all(), d[1].all());
}

/// An answer about the text that stands outlasts a forgotten copy.
#[test]
fn a_standing_answer_about_the_text_that_stands_stays() {
    use bettermemory_core::standing::body_sha256;
    for (about, stays) in [(ATTIC, true), (HALL, false)] {
        let (mut d, copy) = apart(&format!("answer-{stays}"), None);
        let hash = body_sha256(&cps(about)).expect("a hash");
        let answer = json!({"record_id": m(1), "probability": 0.9, "body_sha256": hash,
            "source": "agent", "answered_by": "agent", "answered": "2001-01-01T00:00:00+00:00"});
        d[0].mutates("standing_put", &json!({"standing": answer}));
        d[0].forgets(&[copy]).expect("forgotten");
        let left = d[0].texts("SELECT record_id FROM standing");
        assert_eq!(left.len(), usize::from(stays));
        assert_eq!(d[0].holds(&hash) > 0, stays);
        d[0].sound();
    }
}

/// Memory 1 on the second device stands at the text of a forgotten copy,
/// and its owner edits it. Before that has a version, a memory is forgotten
/// that one of the two texts had a link to: the salt that marks the
/// forgotten text goes with it, and the text too.
#[test]
fn a_forgotten_text_goes_when_its_salt_does() {
    for (linked, elsewhere) in [(false, false), (false, true), (true, false)] {
        let ladder = json!([{"type": "extends", "target_id": m(2), "note": "see it"}]);
        let none = json!([]);
        let (of_text, of_edit) = if linked {
            (&ladder, &none)
        } else {
            (&none, &ladder)
        };
        let (mut d, copy) = apart_with(&format!("salt-{linked}-{elsewhere}"), |d| {
            d.says(1, CELLAR, of_text)
        });
        d[0].forgets(&[copy]).expect("forgotten");
        let forgets = d[0].only_forgets();
        d[1].takes(&forgets);
        assert_eq!(d[1].that_say(CELLAR), [m(1)]);
        d[1].says(1, SHELF, of_edit);
        d[usize::from(!elsewhere)]
            .forgets(&[m(2)])
            .expect("forgotten");
        if elsewhere {
            let forgets = d[0].only_forgets();
            d[1].takes(&forgets);
        }
        d[1].gives(&BTreeMap::new());
        assert_eq!(d[1].holds(WORD), 0);
        settle(&mut d);
        for one in &mut d {
            assert_eq!(one.holds(WORD), 0);
            assert!(!one.that_say(SHELF).is_empty());
            one.sound();
        }
    }
}

/// An edit gets its version in a call that brings nothing new. The text it
/// moved on from was forgotten, and goes all the same.
#[test]
fn a_forgotten_text_goes_with_a_call_that_brings_nothing() {
    let (mut d, copy) = apart("nothing-new", None);
    let own = d[1].gives(&BTreeMap::new());
    d[0].forgets(&[copy]).expect("forgotten");
    let forgets = d[0].only_forgets();
    d[1].takes(&forgets);
    d[1].write(1, SHELF);
    d[1].takes(&Sent {
        memories: own.memories,
        ..Sent::default()
    });
    assert_eq!(d[1].holds(WORD), 0);
    d[1].sound();
}

/// A one-line rule its owner typed was put twice with one text, as a check
/// or a corroboration does. The line's hash is then the hash of an earlier
/// put's text too, and stays: that text stands.
#[test]
fn a_text_put_twice_keeps_its_line() {
    let line = line_hashes(&cps(ATTIC)).pop_first().expect("a line");
    let line: String = line.iter().filter_map(|c| char::from_u32(*c)).collect();
    let (mut d, copy) = apart("put-twice", None);
    d[0].labelled(&line);
    d[0].store
        .record_corroboration(&mut provider(), &m(1), Some("s9"))
        .expect("corroborated");
    d[0].gives(&BTreeMap::new());
    let before = d[0].all()[&m(1)].clone();
    assert!(before.contains(&line));
    d[0].forgets(&[copy]).expect("forgotten");
    assert_eq!(d[0].all()[&m(1)], before);
    d[0].sound();
}

/// What a check of the forgotten text found, and the plain hash a capture
/// kept of it, go from the events of the memory that stays. Those of the
/// memory itself stay.
#[test]
fn no_event_keeps_what_was_said_of_a_forgotten_text() {
    let hash = body_hash(&cps(CELLAR)).expect("a hash");
    let field = |name: &str, value| (PyValue::str(name), value);
    let (mut d, copy) = apart_with("events", |p| {
        p.write(1, CELLAR);
        let paths = [format!("src/{WORD}.rs")];
        let check = json!({"id": m(1), "note": null, "verified_paths": paths,
            "verified_commits": [], "verified_versions": [], "verified_absent_paths": paths});
        p.event("verify", &check);
        let row = [
            field("batch", PyValue::str("b1")),
            field("body_hash", PyValue::str(&hash)),
            field("memory_id", PyValue::str(&m(1))),
        ];
        let mut clocks = provider();
        let target = EventTransaction::Store(&mut p.store, &mut clocks);
        record_capture(target, &cps("capture_member"), &row, None, None, None).expect("a row");
    });
    settle(&mut d);
    d[0].forgets(&[copy]).expect("forgotten");
    settle(&mut d);
    for one in &mut d {
        assert_eq!(one.holds(WORD), 0);
        assert_eq!(one.holds(&hash), 0);
        one.sound();
    }
    let kinds = "SELECT kind FROM log WHERE kind IN ('verify', 'capture_member') ORDER BY kind";
    assert_eq!(d[1].texts(kinds), ["capture_member", "verify"]);
}

/// The hash of a text that stands is in what was put before too, when a
/// corroboration put it again. The capture that wrote it keeps it, and so do
/// the events of another memory that only name this one.
#[test]
fn an_event_keeps_what_was_said_of_a_text_that_stands() {
    let (mut d, copy) = apart("stands", None);
    let link = json!([{"type": "extends", "target_id": copy, "note": null}]);
    d[0].says(3, "the ladder is by the door", &link);
    for (n, body) in [(1, ATTIC), (3, "the ladder is by the door")] {
        let row = json!({"batch": "b1", "body_hash": body_hash(&cps(body)).expect("a hash"),
            "memory_id": m(n), "review": {"related": [[m(1), true]]}});
        let row = loads(&cps(&row.to_string())).expect("json");
        let PyValue::Dict(ref row) = row else {
            unreachable!("a dict")
        };
        let mut clocks = provider();
        let target = EventTransaction::Store(&mut d[0].store, &mut clocks);
        record_capture(target, &cps("capture_member"), row, None, None, None).expect("a row");
    }
    let check = json!({"id": m(3), "note": null, "verified_paths": ["src/ladder.rs"],
        "claims_checked": [m(1)], "verified_commits": [], "verified_versions": [],
        "verified_absent_paths": []});
    d[0].event("verify", &check);
    d[0].store
        .record_corroboration(&mut provider(), &m(1), Some("s9"))
        .expect("corroborated");
    d[0].gives(&BTreeMap::new());
    let said = "SELECT COALESCE(json_extract(payload, '$.body_hash'), \
                json_extract(payload, '$.verified_paths')) FROM log \
                WHERE kind IN ('capture_member', 'verify') ORDER BY seq";
    let before = d[0].texts(said);
    assert_eq!(before.len(), 3);
    d[0].forgets(&[copy]).expect("forgotten");
    assert_eq!(d[0].texts(said), before);
    d[0].sound();
}

/// An edit made from what was read before a forget has the link to what was
/// forgotten. It is kept without.
#[test]
fn a_stale_edit_brings_no_link_to_a_forgotten_memory_back() {
    let mut d = owner("stale", 2);
    d[0].write(2, "the ladder");
    d[0].links(1, 2, "extends");
    exchange(&mut d, 0, 1);
    let mut read = get_memory(d[1].store.connection(), &m(1)).expect("read");
    d[0].forgets(&[m(2)]).expect("forgotten");
    settle(&mut d);
    read.fields.body = cps(SHELF);
    d[1].store
        .update(&mut provider(), &read, Update::default())
        .expect("updated");
    settle(&mut d);
    for one in &mut d {
        assert_eq!(one.that_say(SHELF), [m(1)]);
        assert_eq!(one.holds(WORD), 0);
        one.sound();
    }
}

/// One text split off twice, by two pairs of devices that met apart, where
/// one had labelled it. Its owner then edits the copy once: the text it had
/// does not come back beside it.
#[test]
fn a_text_split_off_twice_is_one_text() {
    for i in 0..80 {
        let mut d = owner(&format!("twice-{i}"), 4);
        d[0].write(1, HALL);
        for other in 1..4 {
            exchange(&mut d, 0, other);
        }
        d[0].write(1, ATTIC);
        let (a, b) = two(&mut d, 0, 1);
        send(a, b);
        d[2].write(1, CELLAR);
        let (a, b) = two(&mut d, 2, 3);
        send(a, b);
        d[3].event(
            "outside_input",
            &json!({"id": m(1), "door": "write", "tools": ["t"], "owner_lines": []}),
        );
        exchange(&mut d, 1, 3);
        exchange(&mut d, 0, 2);
        let copy = d[0].that_say(CELLAR);
        if copy == [m(1)] || d[1].that_say(CELLAR) != copy {
            continue;
        }
        let shelf = json!({"id": copy[0], "body": SHELF, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement",
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        d[0].puts(&shelf);
        exchange(&mut d, 0, 2);
        exchange(&mut d, 0, 1);
        assert_eq!(d[0].all(), d[1].all(), "equal once they met");
        for other in 1..4 {
            exchange(&mut d, 0, other);
        }
        for one in &mut d {
            assert_eq!(one.that_say(SHELF), copy);
            assert_eq!(one.that_say(ATTIC), [m(1)]);
            assert_eq!(one.all().len(), 2);
            one.sound();
        }
        return;
    }
    panic!("the attic never stood");
}

/// One device labelled a text as written after outside input. Another
/// removed and restored it, which says nothing of the label: it stands.
#[test]
fn a_label_outlasts_a_restore_made_elsewhere() {
    for i in 0..6 {
        let mut d = owner(&format!("labelled-{i}"), 2);
        d[0].write(1, HALL);
        exchange(&mut d, 0, 1);
        let line = line_hashes(&cps(HALL)).pop_first().expect("a line");
        let line: String = line.iter().filter_map(|c| char::from_u32(*c)).collect();
        d[0].labelled(&line);
        d[1].removes(&m(1));
        d[1].gives(&BTreeMap::new());
        d[1].restores(&m(1));
        settle(&mut d);
        for one in &mut d {
            assert!(one.all()[&m(1)].contains("WebFetch"));
            assert_eq!(one.all().len(), 1);
        }
    }
}

/// An earlier build pruned a memory and left its text on the log. A paired
/// store does not take that for a forget; alone it does.
#[test]
fn what_an_earlier_build_pruned_is_no_forget_in_a_paired_store() {
    for with in [1, 2] {
        let mut d = if with == 1 {
            vec![unpaired("pruned-alone")]
        } else {
            owner("pruned", 2)
        };
        d[0].write(1, HALL);
        d[0].removes(&m(1));
        d[0].mutates("tombstone_delete", &json!({"id": m(1)}));
        let mut clocks = provider();
        clocks.mono = std::iter::repeat_n(0.0, 50).collect();
        let done = d[0]
            .store
            .forget_pruned(&mut clocks, Relink::default(), None)
            .expect("pruned");
        assert_eq!(done.value.is_empty(), with == 2);
    }
}

/// More versions than a memory can have are refused before one signature is
/// checked, and hold up nothing.
#[test]
fn too_many_versions_are_refused_unread() {
    let mut d = owner("versions", 2);
    d[0].write(1, HALL);
    d[0].write(2, ATTIC);
    let mut sent = d[0].gives(&BTreeMap::new());
    let PyValue::Dict(ref mut memory) = sent.memories[0] else {
        unreachable!("a dict")
    };
    for (name, value) in memory.iter_mut() {
        if *name == PyValue::str("versions") {
            *value = PyValue::List(vec![PyValue::None; MOST_VERSIONS + 1]);
        }
    }
    let took = d[1].takes(&sent);
    let Took::Refused(why) = &took[&m(1)] else {
        panic!("{took:?}")
    };
    assert!(why.contains("10001 versions"), "{why}");
    assert_eq!(took[&m(2)], Took::Stored);
}

/// Half a surrogate is no text, whatever the limit, and holds up nothing.
#[test]
fn half_a_character_is_refused_without_a_limit_too() {
    let mut d = owner("half", 2);
    d[0].write(1, HALL);
    let mut sent = d[0].gives(&BTreeMap::new());
    let whole = sent.memories[0].get("content").expect("content");
    let text = canonical_payload(whole).expect("json");
    let content = loads(&cps(&text.replace(HALL, "a\\ud800b"))).expect("json");
    let salt = Salt::draw().expect("a salt");
    let Some(commitment) = salt.commit(&content) else {
        return;
    };
    let version = Version {
        id: m(500),
        parents: vec![],
        split_from: vec![],
        restates: false,
        changes: 0,
    };
    let row = Row::signed(&d[0].key, &m(9), version, Some(commitment)).expect("signed");
    let field = |name: &str, value| (PyValue::str(name), value);
    sent.memories.insert(
        0,
        PyValue::Dict(vec![
            field("content", content),
            field("memory_id", PyValue::str(&m(9))),
            field("salt", PyValue::str(&salt.to_hex())),
            field("versions", PyValue::List(vec![row.sent()])),
        ]),
    );
    let limits = Limits {
        max_content_bytes: 0,
        max_scopes: 0,
        max_forgotten: 0,
    };
    let (took, _) = d[1]
        .store
        .take_memories(&mut provider(), &sent.memories, Terms::of(limits, None))
        .expect("taken");
    assert!(matches!(took.memories[0], Took::Refused(_)), "{took:?}");
    assert_eq!(took.memories[1], Took::Stored);
}

/// One line of each body, hashed as `outside_input.line_sha` hashes what
/// `rule_check` cuts it into (printed by the reference).
#[test]
fn a_body_is_cut_into_the_lines_the_reference_cuts() {
    let long = format!("{} bcdefgh", "a".repeat(395));
    let cases: &[(&str, &[&str])] = &[
        (
            "- Never write plans in docs/.  Put them in ~/plans!\n\n> Stra\u{df}e  MUST go here",
            &["0612062592f0ba028277af64b24c11e11ed1743452e3ba0af31f604be084c391", "7b84cd726bceecaf49eac4723790553b791710056e28623e3648c68adb2285a2", "9d1a016c4aac211bbe1a0c2137a9ce7b89c8381542c33ad2503042161b9e752d"],
        ),
        (
            &long,
            &["777a2a28aa42f2e2d6c9bbd5f70e394657792a71d3008d9b6ec2aea0bc764175"],
        ),
        (
            "",
            &[],
        ),
        (
            "?> \u{a0}\u{1c}\ta\u{130}!\u{1c}B\n\n  > \u{2003}!*\r\n  x.y!",
            &["3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d", "a8356e4def33e32800da07b2f310d708a3982931cf1348e689bc39e5b3275b22", "c1d752f0a6703a818c12e95fe7253b5f13634e31b710f32c7cc5c59d61bbac17", "f31b59564e4a93bb5a0749e7619abb84182d9c8fc4f49f04d07a55c5b511bad8"],
        ),
        (
            "?\n\n*\n\n \n\u{2026}\u{2026}\u{130}\n\naa.",
            &["302edfc90fd0e3731a806b662a6a92a6781920774a95a579e51270c49d856b94", "8a8de823d5ed3e12746a62ef169bcf372be0ca44f0a1236abc35df05d96928e1", "e95c1c071b9fd3cbabbd8eeb17108b964f36876c5e99bb52f22c126ff8d6aede"],
        ),
        (
            ".\n\n\n\n- # .\r\nword\u{1c}.\n\n\u{a0}.*- a> \u{df}\n\n\n? # - \u{2026}",
            &["4b5f00edcf186598653a65bda64683f413df3f6a410fce9c6127bfea4e05572a", "8a8de823d5ed3e12746a62ef169bcf372be0ca44f0a1236abc35df05d96928e1", "b4935894c8ce16bde67bbffc672428b1533c4f1e1e8b1ce21a2933183db6bfa5", "cdb4ee2aea69cc6a83331bbe96dc2caa9a299d21329efb0336fc02a82e1839a8", "e1f36dfb4aed01fbb0142bf0c4898ffce0d4c9d139a725773ee06df14d14a928"],
        ),
        (
            "*a\r\n\u{df}> *x.ya\u{130}B\u{a0}\n\n\u{2026}.  !\u{130}> \t> \t?\u{130}  x.y> - B",
            &["34c0ed15a26d87ce0fcd3d41f6f3aa6c3ff940778e3af98ef2aff9b234eed005", "3f058c8e0a5846202a26bcb1697b1e8b1c36b86b72eda2bc7cd06250b96d7aa9", "6ca3a6c5e0f57d6e478d02055d37f1da145a5f8d0b93ee80b244fa0d2ebefc21", "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb"],
        ),
        (
            " .# \t\u{2026}> \n# ?\u{a0}\r\n - word",
            &["7fc43f83942ea671c3328081e72f6061d0bc61445ba5b4a5d5adf64e6d97c9d8", "8a8de823d5ed3e12746a62ef169bcf372be0ca44f0a1236abc35df05d96928e1", "98c1eb4ee93476743763878fcb96a25fbc9a175074d64004779ecb5242f645e6"],
        ),
        (
            "\r\n*B!\u{2026}> ?\u{130}\u{1c}\u{df}\nB\u{1c}B\u{2003}# .\nx.y\n",
            &["61547621aff81cf9edf07628470e4963c1af744e30805cc5a3f30f46bd3dbd93", "814f53bbf28b87f9b9de03293d0147805455fa6e9a3fceb8a5cc9cb81752bad2", "b24ca9b75eb7b75775b5fdd41e0ef5cfbb6d233fcf305df9d3d5b347bb3b8ca8"],
        ),
        (
            "\u{df}  \n\n\u{df}> \nB\u{df}- \n\u{130}\u{2026}\n\n\t\u{130}\u{2003}\u{a0}# \u{2003}?- ",
            &["2f63c42ad6990e5d3e5330d1b7cd1751ddf22a47bd52f12a033cae2101b077b5", "3b2a8e2b84554dc0b1193e9163858cdd1f63cda87f6b6b25e4cb76fb08344c6c", "a31fe9656fc8d3a459e623dc8204e6d0268f8df56d734dac3ca3262edb5db883", "bbdfcd2706ca9c7ed29eba3b26a6115ca65fdd1ce02c37c1c8ba430f6f60aa9e", "ce951844f13541464672ff5e8c94b0619434097b6c738e528a6329e6bb65bf23"],
        ),
        (
            "\u{2003}?\u{a0}\u{a0}- # \u{1c}\n\nx.ya\u{2003}\r\n?# word?\u{130}- \t\u{1c}word> > ?\u{1c}> \u{df}",
            &["2167b9ed6d20c21c893cc8b3f921920e3d7517f2c24912a70f4bd79dd8b792f1", "8a8de823d5ed3e12746a62ef169bcf372be0ca44f0a1236abc35df05d96928e1", "a31fe9656fc8d3a459e623dc8204e6d0268f8df56d734dac3ca3262edb5db883", "f4161fd99543a2bea700a0e7d5d3ab294a181272b5e130efd452504988cb1861"],
        ),
        (
            "\u{2026}\r\n\u{1c}?a.\n\nx.y\u{130}\u{2026}",
            &["1db169c06602982f041a5364a5e8b56f125e4181e17b36f6f235bbf488496908", "61c42eda75dc32ea04f790541120ef49fa63f0267adb241eb251708022900a09", "b4935894c8ce16bde67bbffc672428b1533c4f1e1e8b1ce21a2933183db6bfa5"],
        ),
        (
            "\n\n!word\n\n\u{1c}\u{a0}B\u{2003}!\n\nB\n  # \n\n\u{2003}.\r\nB\u{df}\u{130}",
            &["3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d", "5a512a00f28c7c6aed216cd2faf4287659a7ce9a05690e9efc559c966212fd73", "a5f2221dc5c840f6f0725d38670c7406eed69e8379f568f924abca9b245e4c74", "cdb4ee2aea69cc6a83331bbe96dc2caa9a299d21329efb0336fc02a82e1839a8", "e5ff4b86a8cd07b5e964e4f4c14ee2c32a69fa0e92f52c244b6edac35d854dba"],
        ),
        (
            "\u{df}  \u{a0}\r\n> B\r\n\u{2026}- ",
            &["3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d", "a31fe9656fc8d3a459e623dc8204e6d0268f8df56d734dac3ca3262edb5db883", "fd27664b7723b4e44d0bd2776fa4fda9bed341e90e46f509d05938af78ffe93a"],
        ),
        (
            "- > \n\u{df}\u{df}x.y\u{1c}\r\n> \u{130}\n\n\n\u{2026}*x.y\u{2003}.\n\u{2026}",
            &["49d787a5b2008446af0d350f015d03b1d766ec69381b6eaa99b06711af5aabfb", "66f25dbbf1b39ce58dd2b8ce40842b74cfb458aed892e396772f6415dd053ee3", "b4935894c8ce16bde67bbffc672428b1533c4f1e1e8b1ce21a2933183db6bfa5", "fbbdb347060082cf4e72cdc5f02679dd809ebf4e6c601933e858d954a65f5e73"],
        ),
    ];
    for (body, lines) in cases {
        let of: BTreeSet<PyStr> = lines.iter().map(|line| cps(line)).collect();
        assert_eq!(line_hashes(&cps(body)), of, "{body:?}");
    }
}

/// A device that has not heard of a split has its own text under the first
/// memory's id. What repeats that text there without a name goes with it,
/// when the copy is forgotten elsewhere.
#[test]
fn what_repeats_a_copy_goes_where_the_split_is_not_known() {
    let nobody = Allowed::default();
    let mut met = 0;
    for n in 0..12 {
        let mut d = owner(&format!("beside-told-{n}"), 3);
        d[0].write(1, HALL);
        meet(&mut d, 0, 1, AT, &nobody);
        meet(&mut d, 0, 2, AT, &nobody);
        d[0].write(1, ATTIC);
        let typed = format!("{WORD} whispered secretly {n}");
        d[1].write(1, &typed);
        let seen = json!({"query": {"preview": format!("{WORD} whispered secretly"), "chars": 30}});
        d[1].event("prompt_recall", &seen);
        let kept = json!({"query": {"preview": "where is the ladder", "chars": 19}});
        d[1].event("prompt_recall", &kept);
        meet(&mut d, 1, 2, AT, &nobody);
        meet(&mut d, 2, 0, AT, &nobody);
        let of = d[0].that_say(&typed);
        let [copy] = of.as_slice() else {
            panic!("{of:?}")
        };
        if *copy == m(1) {
            continue;
        }
        met += 1;
        assert_eq!(d[1].that_say(&typed), [m(1)]);
        d[0].forgets(std::slice::from_ref(copy)).expect("forgotten");
        let [_, there] = meet(&mut d, 0, 1, AT, &nobody);
        assert!(there.same && there.cleared, "{there:?}");
        let previews = "SELECT json_extract(payload, '$.query.preview') FROM log \
                        WHERE kind = 'prompt_recall' AND payload LIKE '%preview%'";
        assert_eq!(d[1].texts(previews), ["where is the ladder"]);
        let said = format!("SELECT kind FROM log WHERE payload LIKE '%{WORD}%'");
        assert_eq!(d[1].texts(&said), Vec::<String>::new());
        assert_eq!(d[1].that_say(ATTIC), [m(1)]);
        d[1].sound();
    }
    assert!(met > 0, "no copy was of the device that typed it");
}

/// What repeats a text that stands is about a memory that stays: one that a
/// check put twice, and one that only had a link to the forgotten copy.
#[test]
fn what_repeats_a_text_that_stays_stays() {
    let nobody = Allowed::default();
    let mut met = 0;
    for n in 0..12 {
        let mut d = owner(&format!("beside-stays-{n}"), 2);
        d[0].write(1, HALL);
        meet(&mut d, 0, 1, AT, &nobody);
        d[0].write(1, ATTIC);
        d[0].write(1, ATTIC);
        let typed = format!("{WORD} whispered secretly {n}");
        d[1].write(1, &typed);
        meet(&mut d, 0, 1, AT, &nobody);
        let copy = d[0].that_say(&typed).remove(0);
        if copy == m(1) {
            continue;
        }
        met += 1;
        let link = json!([{"type": "supersedes", "target_id": copy, "note": "see"}]);
        d[0].says(2, "the ladder is by the garage door", &link);
        let asked = ["is the kettle in the attic", "is the ladder by the garage"];
        for preview in asked {
            let query = json!({"query": {"preview": preview, "chars": preview.len()}});
            d[0].event("prompt_recall", &query);
        }
        d[0].forgets(&[copy]).expect("forgotten");
        let previews = "SELECT json_extract(payload, '$.query.preview') FROM log \
                        WHERE kind = 'prompt_recall' ORDER BY seq";
        assert_eq!(d[0].texts(previews), asked);
        d[0].sound();
    }
    assert!(met > 0, "no copy was of the other device");
}
