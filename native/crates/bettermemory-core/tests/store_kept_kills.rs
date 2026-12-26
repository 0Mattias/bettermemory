//! What a forget must not take beside what was forgotten, and what one bad
//! row or one bad moment must not hold up. Each is a way a store could have
//! lost a memory its owner kept, or kept a word they had forgotten.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::json::{canonical_payload, loads};
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::paired::devices;
use bettermemory_core::store::received::{Terms, Took};
use bettermemory_core::store::writers::{Put, Relink, Verify};
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::Version;
use bettermemory_core::sync::rows::{Row, Salt};
use bettermemory_core::unicode::cps;
use common::owner::{exchange, owner, send, two, LIMITS};
use common::paired::{m, provider, unpaired, Paired, AT};
use common::written::instant;
use serde_json::{json, Value};

const WORD: &str = "quaggazephyr";
/// Everything removed is past its time.
const AT_ONCE: i128 = -1_000_000_000_000_000;

impl Paired {
    fn forgets(&mut self, id: &str) -> Vec<String> {
        let ids = self.with_copies(&[id.to_owned()]);
        self.store
            .forget(&mut provider(), &ids, Relink::default(), None)
            .expect("forgotten")
            .0
            .ids
    }

    fn removes(&mut self, id: &str) {
        self.store
            .tombstone(&mut provider(), id, "stale", None, None)
            .expect("removed");
    }

    fn prunes(&mut self) -> usize {
        let mut clocks = provider();
        clocks.mono = std::iter::repeat_n(0.0, 50).collect();
        self.store
            .prune_tombstones(&mut clocks, AT_ONCE, None, Relink::default(), None)
            .expect("pruned")
            .value
            .len()
    }

    fn bodies(&self) -> Vec<String> {
        self.texts("SELECT body FROM memories ORDER BY body")
    }

    /// The memories that say `text`.
    fn that_say(&self, text: &str) -> Vec<String> {
        self.texts(&format!("SELECT id FROM memories WHERE body = '{text}'"))
    }

    /// Put memory 1 again as a build that knows one field more does.
    fn written_by_a_newer_build(&mut self) {
        let last = "SELECT payload FROM log WHERE kind = 'memory_put' \
                    AND payload LIKE '%kettle%' ORDER BY seq DESC";
        let mut row: Value = serde_json::from_str(&self.texts(last)[0]).expect("json");
        row["memory"]["mood"] = json!("keepsake");
        self.mutate("memory_put", &row);
    }

    /// A text of memory 1 with a link to memory 2, whose note quotes it.
    fn links(&mut self, body: &str) {
        let record = json!({"id": m(1), "body": body, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement",
            "links": [{"type": "extends", "target_id": m(2), "note": format!("see {WORD}")}],
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        self.store
            .put_memory(
                &mut provider(),
                &common::bulk::memory(&record),
                Put::default(),
            )
            .expect("put");
    }

    fn mutate(&mut self, kind: &str, payload: &Value) {
        let items = json!({"edit": "mutate", "items": [[kind, payload]]});
        common::bulk::setup(&items, &mut self.store, instant(AT));
    }
}

const HALL: &str = "the kettle is in the hall";
const ATTIC: &str = "the kettle is in the attic";
const CELLAR: &str = "the kettle is in the cellar";
const SHELF: &str = "the kettle is in the cellar on the shelf";

/// `n` devices of which the first two edited memory 1 apart, and met. The
/// text that stands is drawn, so this is asked again until the first device
/// has `stands` under memory 1.
fn apart(name: &str, n: usize, one: &str, other: &str, stands: &str) -> Vec<Paired> {
    for i in 0..40 {
        let mut d = owner(&format!("{name}-{i}"), n);
        d[0].write(1, HALL);
        for other in 1..n {
            exchange(&mut d, 0, other);
        }
        d[0].write(1, one);
        d[1].write(1, other);
        exchange(&mut d, 0, 1);
        if d[0].that_say(stands) == [m(1)] {
            return d;
        }
    }
    panic!("{stands} never stood");
}

/// Two devices of which the first keeps an outdated text beside the memory
/// that was edited from it: the second had written the cellar, and before
/// it heard that the attic was kept too, wrote the shelf.
fn outdated(name: &str, n: usize) -> (Vec<Paired>, String) {
    for i in 0..40 {
        let mut d = owner(&format!("{name}-{i}"), n);
        d[0].write(1, HALL);
        for other in 1..n {
            exchange(&mut d, 0, other);
        }
        d[0].write(1, ATTIC);
        d[1].write(1, CELLAR);
        let (a, b) = two(&mut d, 0, 1);
        send(b, a);
        d[1].write(1, SHELF);
        exchange(&mut d, 0, 1);
        let stale = d[0].that_say(CELLAR);
        if stale.len() == 1 && d[0].that_say(SHELF) == [m(1)] {
            return (d, stale[0].clone());
        }
    }
    panic!("never an outdated copy");
}

/// Until nothing is left to tell.
fn settle(d: &mut [Paired]) {
    for _ in 0..3 {
        for a in 0..d.len() {
            for b in a + 1..d.len() {
                exchange(d, a, b);
            }
        }
    }
}

fn all_say(d: &[Paired], bodies: &[&str]) {
    for (i, one) in d.iter().enumerate() {
        assert_eq!(one.bodies(), bodies, "device {i}");
        one.sound();
    }
}

/// Forgetting the outdated text leaves the current one everywhere, though
/// it was edited from it. The outdated one's words go everywhere.
#[test]
fn an_outdated_copy_goes_and_the_memory_stays() {
    let (mut d, stale) = outdated("outdated", 3);
    assert_eq!(d[0].forgets(&stale), std::slice::from_ref(&stale));
    assert_eq!(d[0].that_say(SHELF), [m(1)]);
    settle(&mut d);
    all_say(&d, &[ATTIC, SHELF]);
    for one in &d {
        assert_eq!(one.forgotten(), [stale.clone()].into());
        let log = one.texts("SELECT payload FROM log");
        assert!(!log.iter().any(|p| p.contains("cellar\"")), "{log:?}");
    }
}

/// The text that stands keeps its salt, or no other device could take the
/// memory. The salt of what was forgotten goes.
#[test]
fn the_text_that_stands_can_still_be_sent() {
    let mut d = apart("standing-salt", 3, ATTIC, CELLAR, ATTIC);
    let copy = d[0].that_say(CELLAR);
    let salts = "SELECT salt FROM versions WHERE salt IS NOT NULL ORDER BY salt";
    let of_copy = d[0].texts(&format!(
        "SELECT salt FROM versions WHERE salt IS NOT NULL AND (memory_id = '{}' OR id = '{}')",
        copy[0], copy[0]
    ));
    assert!(!of_copy.is_empty());
    assert_eq!(d[0].forgets(&copy[0]), copy);
    let left = d[0].texts(salts);
    assert!(!left.is_empty());
    assert!(of_copy.iter().all(|salt| !left.contains(salt)));
    let (a, b) = two(&mut d, 0, 2);
    let took = send(a, b);
    assert_eq!(took[&m(1)], Took::Stored);
    assert_eq!(d[2].bodies(), [ATTIC]);
}

/// A device that was away edited the memory from the text of the copy. The
/// copy was forgotten meanwhile, and the edit is another text: it stays.
#[test]
fn an_edit_made_elsewhere_from_a_forgotten_copy_stays() {
    for i in 0..60 {
        let mut d = owner(&format!("away-{i}"), 3);
        d[0].write(1, HALL);
        exchange(&mut d, 0, 1);
        d[0].write(1, ATTIC);
        d[1].write(1, CELLAR);
        exchange(&mut d, 1, 2);
        exchange(&mut d, 0, 1);
        let copy = d[0].that_say(CELLAR);
        if d[0].that_say(ATTIC) != [m(1)] || copy.len() != 1 {
            continue;
        }
        d[2].write(1, SHELF);
        assert_eq!(d[0].forgets(&copy[0]), copy);
        settle(&mut d);
        all_say(&d, &[ATTIC, SHELF]);
        for one in &d {
            let log = one.texts("SELECT payload FROM log");
            assert!(!log.iter().any(|p| p.contains("cellar\"")), "{log:?}");
        }
        return;
    }
    panic!("the attic never stood");
}

/// A device that has not heard which text stands is told first that the copy
/// of its own was forgotten. It keeps the memory at that text until another
/// text comes, from a device or from its owner, and then nothing is left.
#[test]
fn a_memory_that_stands_at_a_forgotten_text_stays_until_it_moves_on() {
    let forgotten = format!("the {WORD} is in the cellar");
    for by_hand in [true, false] {
        let mut d = outside(&format!("stands-{by_hand}"), &forgotten);
        let copy = d[0].that_say(&forgotten);
        d[0].forgets(&copy[0]);
        let forgets = common::owner::Sent {
            forgets: d[0].gives(&BTreeMap::new()).forgets,
            ..Default::default()
        };
        d[1].put(
            "home",
            &json!({"record_id": m(1), "kind": "memory", "project": "global",
                "checkout": null, "rule": "asked", "decided": AT}),
        );
        d[1].takes(&forgets);
        assert_eq!(d[1].that_say(&forgotten), [m(1)]);
        assert_eq!(d[1].forgotten(), [copy[0].clone()].into());
        d[1].sound();
        if by_hand {
            d[1].write(1, SHELF);
            d[1].gives(&BTreeMap::new());
        } else {
            exchange(&mut d, 0, 1);
        }
        assert_eq!(d[1].holds(WORD), 0, "{by_hand}");
        settle(&mut d);
        let left: &[&str] = if by_hand { &[ATTIC, SHELF] } else { &[ATTIC] };
        all_say(&d, left);
        assert_eq!(
            d[1].texts("SELECT record_id FROM homes WHERE record_id LIKE '01M%'"),
            [m(1)]
        );
    }
}

/// Two devices, of which the first has the copy that says `lost` beside
/// memory 1 at the attic, and the second still has memory 1 at `lost`.
fn outside(name: &str, lost: &str) -> Vec<Paired> {
    for i in 0..60 {
        let mut d = owner(&format!("{name}-{i}"), 2);
        d[0].write(1, HALL);
        exchange(&mut d, 0, 1);
        d[0].write(1, ATTIC);
        d[1].write(1, lost);
        let (a, b) = two(&mut d, 0, 1);
        send(b, a);
        if d[0].that_say(ATTIC) == [m(1)] {
            return d;
        }
    }
    panic!("the attic never stood");
}

/// An edit no version says yet is on the device that forgets the copy of the
/// text before it. The edit stays, and that text's salt goes with it.
#[test]
fn an_edit_no_version_says_outlasts_the_copy() {
    let mut d = outside("unsaid", CELLAR);
    let copy = d[0].that_say(CELLAR);
    // Only the copy arrives, as when the other text is refused here.
    let sent = d[0].gives(&BTreeMap::new());
    let id = PyValue::str(&copy[0]);
    let one = sent
        .memories
        .iter()
        .find(|one| one.get("memory_id") == Some(&id));
    d[1].takes(&common::owner::Sent {
        memories: vec![one.expect("sent").clone()],
        ..Default::default()
    });
    d[1].write(1, SHELF);
    assert_eq!(d[1].forgets(&copy[0]), copy);
    assert_eq!(d[1].that_say(SHELF), [m(1)]);
    assert_eq!(
        d[1].texts("SELECT salt FROM versions WHERE salt IS NOT NULL"),
        Vec::<String>::new()
    );
    settle(&mut d);
    all_say(&d, &[ATTIC, SHELF]);
}

/// Two pairs of devices settle one conflict in opposite ways, one of them
/// because of a removal. The memory then has the text of its own copy. The
/// copy is forgotten, and the memory still syncs with a device that was away.
#[test]
fn a_memory_with_the_text_of_its_forgotten_copy_still_syncs() {
    let mut seen = 0;
    for i in 0..80 {
        let mut d = owner(&format!("twins-{i}"), 5);
        d[0].write(1, HALL);
        for b in 1..5 {
            exchange(&mut d, 0, b);
        }
        d[0].write(1, ATTIC);
        d[1].write(1, CELLAR);
        exchange(&mut d, 1, 2);
        exchange(&mut d, 0, 3);
        d[2].removes(&m(1));
        d[4].write(1, SHELF);
        exchange(&mut d, 2, 3);
        exchange(&mut d, 0, 1);
        if d[0].that_say(CELLAR) != [m(1)] {
            continue;
        }
        exchange(&mut d, 0, 2);
        let mut copies = d[0].that_say(ATTIC);
        copies.retain(|id| *id != m(1));
        assert_eq!(copies.len(), 1);
        d[0].forgets(&copies[0]);
        assert_eq!(d[0].that_say(ATTIC), [m(1)]);
        settle(&mut d);
        let first = d[0].all();
        for one in &mut d {
            assert_eq!(one.all(), first);
            assert!(!one.that_say(SHELF).is_empty());
            one.sound();
        }
        seen += 1;
        if seen == 3 {
            return;
        }
    }
    panic!("never a memory with the text of its copy");
}

/// The time of a removed memory is up on one device. Another that was away
/// restored it, or edited what it was split from. Nothing is pruned.
#[test]
fn a_paired_store_prunes_nothing() {
    let mut d = apart("prune", 3, ATTIC, CELLAR, ATTIC);
    let copy = d[0].that_say(CELLAR);
    d[0].write(2, "the ladder");
    settle(&mut d);
    for id in [m(1), copy[0].clone(), m(2)] {
        d[0].removes(&id);
    }
    exchange(&mut d, 0, 1);
    d[2].write(2, "the ladder, moved");
    d[2].write(1, SHELF);
    let log = d[0].texts("SELECT mac FROM log");
    assert_eq!(d[0].prunes(), 0);
    let swept = d[0]
        .store
        .forget_pruned(&mut provider(), Relink::default(), None)
        .expect("swept");
    assert_eq!(swept.value, Vec::<String>::new());
    assert_eq!(d[0].texts("SELECT mac FROM log"), log);
    settle(&mut d);
    all_say(&d, &[SHELF, "the ladder, moved"]);
    for one in &d {
        assert_eq!(one.forgotten(), BTreeSet::new());
        assert_eq!(one.texts("SELECT body FROM tombstones"), [CELLAR]);
    }
}

/// Forgetting a memory takes the links to it out of the others. That is no
/// edit of those: one removed elsewhere stays removed, and one edited
/// elsewhere has no conflict with the text it was edited from.
#[test]
fn a_link_that_goes_is_no_edit() {
    for i in 0..3 {
        for edited in [false, true] {
            let mut d = owner(&format!("linked-{edited}-{i}"), 3);
            d[0].write(2, &format!("the ladder, {WORD}"));
            d[0].links(HALL);
            settle(&mut d);
            if edited {
                d[1].links(ATTIC);
            } else {
                d[1].removes(&m(1));
            }
            d[0].forgets(&m(2));
            // One side takes the link out before it hears of the other.
            exchange(&mut d, 0, 2);
            settle(&mut d);
            let first = d[0].all();
            for one in &mut d {
                assert_eq!(one.all(), first);
                assert_eq!(one.holds(WORD), 0);
                assert_eq!(one.texts("SELECT id FROM conflicts"), Vec::<String>::new());
            }
            all_say(&d, if edited { &[ATTIC] } else { &[] });
        }
    }
}

/// An edit the owner made here and no version says yet is an edit still when
/// a link is taken out of it in the same moment.
#[test]
fn an_edit_with_a_link_that_goes_is_an_edit() {
    let mut d = owner("edited-linked", 2);
    d[0].write(2, "the ladder");
    d[0].links(HALL);
    exchange(&mut d, 0, 1);
    d[1].removes(&m(1));
    d[0].links(ATTIC);
    d[0].forgets(&m(2));
    settle(&mut d);
    all_say(&d, &[ATTIC]);
    assert_eq!(d[0].all(), d[1].all());
}

/// Forgetting a copy empties the outside-input label of the memory it was
/// split off. That does not undo a removal made elsewhere.
#[test]
fn a_label_that_changes_undoes_no_removal() {
    let mut d = apart("label-removed", 2, ATTIC, CELLAR, ATTIC);
    d[0].event(
        "outside_input",
        &json!({"id": m(1), "door": "memory_write", "tools": ["WebFetch"], "owner_lines": ["a"]}),
    );
    settle(&mut d);
    let copy = d[0].that_say(CELLAR);
    d[1].removes(&m(1));
    d[0].forgets(&copy[0]);
    settle(&mut d);
    all_say(&d, &[]);
    for one in &d {
        assert_eq!(one.texts("SELECT id FROM tombstones"), [m(1)]);
    }
}

/// Two stores that had one memory before they were paired have no version of
/// it in common. The one that removed it did more to it than the other.
#[test]
fn a_removal_made_before_the_pairing_stands() {
    for i in 0..6 {
        let mut d = owner(&format!("before-{i}"), 2);
        for one in &mut d {
            one.write(1, HALL);
        }
        d[0].removes(&m(1));
        settle(&mut d);
        all_say(&d, &[]);
    }
}

/// A reader holds the pages a forgotten text was on. The store says so until
/// they are cleared, though nothing more is forgotten.
#[test]
fn a_text_a_reader_still_holds_is_not_called_cleared() {
    let mut d = owner("reader", 2);
    d[0].write(1, &format!("the {WORD}"));
    exchange(&mut d, 0, 1);
    let reader = rusqlite::Connection::open(&d[1].file).expect("open");
    reader.execute_batch("BEGIN").expect("begin");
    reader
        .query_row("SELECT count(*) FROM memories", [], |_| Ok(()))
        .expect("read");
    d[0].forgets(&m(1));
    let forgets = d[0].gives(&BTreeMap::new()).forgets;
    let mut cleared = Vec::new();
    for read in [true, true, false] {
        if !read {
            reader.execute_batch("COMMIT").expect("done");
        }
        let (done, _) = d[1]
            .store
            .take_forgets(&mut provider(), &forgets, Terms::of(LIMITS, None))
            .expect("taken");
        assert_eq!(done.cleared, d[1].holds(WORD) == 0);
        cleared.push(done.cleared);
    }
    assert_eq!(cleared, [false, false, true]);
}

/// A copy was forgotten long ago. What comes later about its memory leaves
/// the memory's conflicts and answers where they are.
#[test]
fn an_old_forget_is_not_done_again_with_each_change() {
    let mut d = apart("again", 2, ATTIC, CELLAR, ATTIC);
    let copy = d[0].that_say(CELLAR);
    d[0].forgets(&copy[0]);
    settle(&mut d);
    d[1].write(2, "the kettle is broken");
    d[1].mutate(
        "conflict_put",
        &json!({"conflict": {"id": "c1", "a_id": m(1), "b_id": m(2), "summary_a": "a",
            "summary_b": "b", "similarity": 0.5, "method": "x", "detector": "x", "created": AT,
            "status": "pending", "verdict_ts": null, "note": null, "verdict_hash_a": null,
            "verdict_hash_b": null}}),
    );
    d[1].put(
        "standing",
        &json!({"record_id": m(1), "probability": 0.9, "body_sha256": "ab",
            "source": "asked", "answered_by": "user", "answered": AT}),
    );
    let erased = "SELECT mac FROM log WHERE kind = 'erased'";
    let before = d[1].texts(erased);
    for n in 0..3 {
        d[0].write(1, &format!("the kettle, edit {n}"));
        d[0].event(
            "outside_input",
            &json!({"id": m(1), "door": "x", "tools": ["WebFetch"], "owner_lines": []}),
        );
        exchange(&mut d, 0, 1);
    }
    assert_eq!(d[1].texts("SELECT id FROM conflicts"), ["c1"]);
    assert_eq!(d[1].texts("SELECT record_id FROM standing"), [m(1)]);
    assert_eq!(d[1].texts(erased), before);
}

/// Forgetting a copy lists the conflict its memory had with a third one
/// again, with the words that stand and not those that went.
#[test]
fn an_open_conflict_outlasts_the_forgotten_copy() {
    let forgotten = format!("the {WORD} is in the cellar");
    let mut d = apart("open", 2, ATTIC, &forgotten, ATTIC);
    d[0].write(2, "the ladder is in the shed");
    for (id, status) in [("cf-1", "pending"), ("cf-2", "dismissed")] {
        d[0].mutate(
            "conflict_put",
            &json!({"conflict": {"id": id, "a_id": m(1), "b_id": m(2),
                "summary_a": format!("the {WORD}"), "summary_b": "the ladder",
                "similarity": 0.5, "method": "x", "detector": "x", "created": AT,
                "status": status, "verdict_ts": null, "note": null, "verdict_hash_a": null,
                "verdict_hash_b": null}}),
        );
    }
    let copy = d[0].that_say(&forgotten);
    d[0].forgets(&copy[0]);
    assert_eq!(
        d[0].texts("SELECT id || ': ' || summary_a || ' / ' || summary_b FROM conflicts"),
        [format!("cf-1: {ATTIC} / the ladder is in the shed")]
    );
    assert_eq!(d[0].holds(WORD), 0);
    d[0].sound();
}

/// Where a text lay outside the memory's own rows: the paths a check of it
/// found, the 8.x file it was read from, and the row of its import.
#[test]
fn a_forgotten_copy_leaves_no_word_in_what_was_kept_about_it() {
    let said = format!("see src/{WORD}.rs");
    for i in 0..40 {
        let mut d = owner(&format!("about-{i}"), 2);
        d[0].write(1, HALL);
        exchange(&mut d, 0, 1);
        let record = json!({"id": m(1), "body": said, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement",
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        let name = format!("2001-01-01-see-{WORD}.md");
        let put = Put {
            filename: Some(&name),
            ..Put::default()
        };
        d[0].store
            .put_memory(&mut provider(), &common::bulk::memory(&record), put)
            .expect("put");
        let paths = PyValue::List(vec![PyValue::str(&format!("src/{WORD}.rs"))]);
        let check = Verify {
            verified_paths: Some(&paths),
            ..Verify::default()
        };
        d[0].store
            .mark_verified(&mut provider(), &m(1), check)
            .expect("verified");
        d[0].mutate(
            "import_put",
            &json!({"source": format!("/old/{WORD}.md"), "memory_id": m(1),
                "content_hash": "0".repeat(64), "imported_at": "2001-01-01T00:00:00+00:00"}),
        );
        d[1].write(1, CELLAR);
        exchange(&mut d, 0, 1);
        let copy = d[0].that_say(&said);
        if copy == [m(1)] {
            continue;
        }
        assert!(d[0].holds(WORD) > 0);
        d[0].forgets(&copy[0]);
        assert_eq!(d[0].holds(WORD), 0);
        assert_eq!(d[0].that_say(CELLAR), [m(1)]);
        d[0].sound();
        return;
    }
    panic!("the check's text always stood");
}

/// A memory that quoted a forgotten one in a link loses the quote, and the
/// salt a guess at the quote could be tested with.
#[test]
fn no_salt_is_left_of_a_text_that_quoted_a_forgotten_one() {
    let mut d = owner("quoted", 2);
    let record = json!({"id": m(1), "body": "the kettle", "scopes": ["global"],
        "confidence": "high", "source": "explicit-statement",
        "links": [{"type": "extends", "target_id": m(2), "note": format!("see {WORD}")}],
        "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
    d[0].write(2, &format!("the ladder, {WORD}"));
    d[0].store
        .put_memory(
            &mut provider(),
            &common::bulk::memory(&record),
            Put::default(),
        )
        .expect("put");
    exchange(&mut d, 0, 1);
    let salted = "SELECT json_extract(payload, '$.version.id') FROM log \
                  WHERE kind = 'version_put' AND json_extract(payload, '$.version.salt') NOT NULL";
    let quoting = d[1].texts(salted);
    assert_eq!(quoting.len(), 2);
    let old = d[1].gives(&BTreeMap::new());
    d[0].forgets(&m(2));
    // One that has not heard of it yet sends the old text once more.
    let old = common::owner::Sent {
        memories: old.memories,
        ..Default::default()
    };
    d[0].takes(&old);
    assert!(!d[0].texts(salted).iter().any(|id| quoting.contains(id)));
    settle(&mut d);
    for one in &d {
        assert_eq!(one.holds(WORD), 0);
        assert_eq!(one.bodies(), ["the kettle"]);
        // Only of the text as it is now.
        let left = one.texts(salted);
        assert!(!left.is_empty() && !left.iter().any(|id| quoting.contains(id)));
        assert_eq!(one.forgotten(), [m(2)].into());
        one.sound();
    }
    assert_eq!(d[0].all(), d[1].all());
}

/// Nor is the salt kept when the text arrives where the quoted memory is
/// forgotten already, and is written without the quote: as a new memory, as
/// an edit, or as either side of a conflict.
#[test]
fn no_salt_is_kept_of_a_text_that_arrives_without_its_quote() {
    let (mut stood, mut lost) = (false, false);
    for i in 0..60 {
        let mut d = owner(&format!("arrives-quoting-{i}"), 2);
        d[0].write(1, HALL);
        if i > 0 {
            exchange(&mut d, 0, 1);
        }
        d[1].store
            .forget_missing_ok(&mut provider(), &[m(2)], Relink::default(), None)
            .expect("forgotten");
        let record = json!({"id": m(1), "body": ATTIC, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement",
            "links": [{"type": "extends", "target_id": m(2), "note": format!("see {WORD}")}],
            "created": "2001-01-01T00:00:00+00:00", "updated": "2001-01-01T00:00:00+00:00"});
        d[0].store
            .put_memory(
                &mut provider(),
                &common::bulk::memory(&record),
                Put::default(),
            )
            .expect("put");
        if i > 1 {
            d[1].write(1, CELLAR);
        }
        let sent = common::owner::Sent {
            memories: d[0].gives(&BTreeMap::new()).memories,
            ..Default::default()
        };
        let salt = match sent.memories[0].get("salt") {
            Some(PyValue::Str(salt)) => bettermemory_core::unicode::to_string(salt).expect("hex"),
            other => panic!("{other:?}"),
        };
        assert!(d[0].holds(&salt) > 0);
        d[1].takes(&sent);
        assert_eq!(d[1].that_say(ATTIC).len(), 1);
        assert_eq!(d[1].holds(WORD), 0);
        assert_eq!(d[1].holds(&salt), 0, "{i}");
        settle(&mut d);
        assert_eq!(d[0].all(), d[1].all());
        assert_eq!(d[0].holds(WORD) + d[0].holds(&salt), 0);
        if i > 1 {
            let of_memory = d[1].that_say(ATTIC) == [m(1)];
            (stood, lost) = (stood || of_memory, lost || !of_memory);
        }
        if stood && lost {
            return;
        }
    }
    panic!("one side always stood");
}

/// The memory as it is sent, made up by `d` with `id`, `from` and `content`.
fn made_up(d: &Paired, id: &str, from: Vec<String>, content: &Value) -> PyValue {
    let content = loads(&cps(&content.to_string())).expect("json");
    let salt = Salt::draw().expect("a salt");
    let version = Version {
        id: m(900),
        parents: Vec::new(),
        split_from: from,
        restates: false,
        changes: 0,
    };
    let commitment = salt.commit(&content).expect("a commitment");
    let row = Row::signed(&d.key, id, version, Some(commitment)).expect("signed");
    PyValue::Dict(vec![
        (PyValue::str("content"), content),
        (PyValue::str("memory_id"), PyValue::str(id)),
        (PyValue::str("salt"), PyValue::str(&salt.to_hex())),
        (PyValue::str("versions"), PyValue::List(vec![row.sent()])),
    ])
}

/// The content of the first memory `d` has.
fn content(d: &mut Paired) -> Value {
    let sent = d.gives(&BTreeMap::new());
    let content = sent.memories[0].get("content").expect("content");
    serde_json::from_str(&canonical_payload(content).expect("json")).expect("json")
}

/// A copy of a great many memories is no copy. Taken, it made each forget
/// that named one of them too long for the store.
#[test]
fn a_copy_of_too_many_memories_is_refused() {
    let mut d = owner("long", 2);
    d[0].write(1, "the kettle");
    let content = content(&mut d[0]);
    let sent = [17, 16].map(|many: u64| {
        let from = (0..many).map(|n| m(1000 + n)).collect();
        made_up(&d[0], &m(many), from, &content)
    });
    let (took, _) = d[1]
        .store
        .take_memories(&mut provider(), &sent, Terms::of(LIMITS, None))
        .expect("taken");
    assert!(matches!(took.memories[0], Took::Refused(_)), "{took:?}");
    assert_eq!(took.memories[1], Took::Stored);
    assert_eq!(d[1].forgets(&m(16)), [m(16)]);
    d[1].sound();
}

/// A memory that says nothing, and one with a great many empty entries.
#[test]
fn a_memory_of_nothing_is_refused() {
    let mut d = owner("nothing", 2);
    d[0].write(1, "the kettle");
    let good = content(&mut d[0]);
    let with = |field: &str, value: Value| {
        let mut content = good.clone();
        content[field] = value;
        content
    };
    let many = vec![""; 1000];
    let bad = [
        with("body", json!("")),
        with("body", json!(" \n ")),
        with("claims", json!(many)),
        with(
            "outside",
            json!({"born": false, "owner_lines": [], "tools": many}),
        ),
    ];
    let sent: Vec<PyValue> = (50..)
        .zip(&bad)
        .map(|(n, content)| made_up(&d[0], &m(n), Vec::new(), content))
        .collect();
    let (took, _) = d[1]
        .store
        .take_memories(&mut provider(), &sent, Terms::of(LIMITS, None))
        .expect("taken");
    for took in &took.memories {
        assert!(matches!(took, Took::Refused(_)), "{took:?}");
    }
}

/// The label of outside input is text another device sent too.
#[test]
fn a_secret_in_the_outside_label_does_not_arrive() {
    let mut d = owner("label", 2);
    d[0].write(1, "the kettle");
    let mut content = content(&mut d[0]);
    let long = "x".repeat(LIMITS.max_content_bytes as usize + 1);
    let bad = ["AKIAIOSFODNN7EXAMPLE", "<|im_start|>", long.as_str()];
    for (i, text) in bad.into_iter().enumerate() {
        for field in ["tools", "owner_lines"] {
            content["outside"] = json!({"born": false, "owner_lines": [], "tools": ["WebFetch"]});
            content["outside"][field] = json!([text]);
            let sent = [made_up(&d[0], &m(50 + i as u64), Vec::new(), &content)];
            let (took, _) = d[1]
                .store
                .take_memories(&mut provider(), &sent, Terms::of(LIMITS, None))
                .expect("taken");
            assert!(matches!(took.memories[0], Took::Refused(_)), "{took:?}");
        }
    }
    assert_eq!(d[1].bodies(), Vec::<String>::new());
}

/// The same words typed on two devices are one text, whenever they were.
#[test]
fn the_same_edit_a_second_apart_is_no_conflict() {
    let mut d = owner("second", 2);
    d[0].write(1, HALL);
    exchange(&mut d, 0, 1);
    for (i, one) in d.iter_mut().enumerate() {
        let record = json!({"id": m(1), "body": ATTIC, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement",
            "created": "2001-01-01T00:00:00+00:00",
            "updated": format!("2001-01-01T00:00:0{}+00:00", i + 1)});
        one.store
            .put_memory(
                &mut provider(),
                &common::bulk::memory(&record),
                Put::default(),
            )
            .expect("put");
    }
    settle(&mut d);
    all_say(&d, &[ATTIC]);
    assert_eq!(d[0].all(), d[1].all());
    assert_eq!(d[0].texts("SELECT id FROM conflicts"), Vec::<String>::new());
}

/// This build cannot change a memory a newer one wrote here. It says so of
/// that one, and takes the rest of what came with it.
#[test]
fn a_memory_a_newer_build_wrote_holds_up_no_other() {
    for what in ["edit", "remove"] {
        let mut d = owner(&format!("newer-{what}"), 2);
        d[0].write(1, "the kettle is in the hall");
        exchange(&mut d, 0, 1);
        d[1].written_by_a_newer_build();
        if what == "edit" {
            d[0].write(1, ATTIC);
        } else {
            d[0].removes(&m(1));
        }
        d[0].write(2, "the ladder");
        let (a, b) = two(&mut d, 0, 1);
        let took = send(a, b);
        let Took::Refused(why) = &took[&m(1)] else {
            panic!("{took:?}")
        };
        assert!(why.contains("newer bettermemory"), "{why}");
        assert_eq!(took[&m(2)], Took::Stored);
        assert_eq!(b.bodies(), [HALL, "the ladder"]);
        let puts = b.texts("SELECT payload FROM log WHERE kind = 'memory_put'");
        assert!(puts.iter().any(|p| p.contains("keepsake")));
        b.sound();
    }
}

/// Nor can it forget one. The other forgets are taken, and that one is not
/// marked as if it had been.
#[test]
fn a_forget_this_build_cannot_do_is_asked_for_again() {
    let mut d = owner("newer-forget", 2);
    d[0].write(1, "the kettle");
    d[0].write(2, "the ladder");
    exchange(&mut d, 0, 1);
    d[1].written_by_a_newer_build();
    d[0].forgets(&m(1));
    d[0].forgets(&m(2));
    let forgets = d[0].gives(&BTreeMap::new()).forgets;
    let (done, _) = d[1]
        .store
        .take_forgets(&mut provider(), &forgets, Terms::of(LIMITS, None))
        .expect("taken");
    assert_eq!(done.ids, [m(2)]);
    assert_eq!(done.refused.len(), 1, "{:?}", done.refused);
    assert_eq!(d[1].bodies(), ["the kettle"]);
    assert_eq!(d[1].forgotten(), [m(2)].into());
    d[1].sound();
    // Not taken for done: the next exchange asks again.
    let (again, _) = d[1]
        .store
        .take_forgets(&mut provider(), &forgets, Terms::of(LIMITS, None))
        .expect("taken");
    assert_eq!(again.ids, Vec::<String>::new());
    assert_eq!(again.refused, done.refused);
    // Asking again writes nothing.
    let log = d[1].texts("SELECT mac FROM log");
    d[1].store
        .take_forgets(&mut provider(), &forgets, Terms::of(LIMITS, None))
        .expect("taken");
    assert_eq!(d[1].texts("SELECT mac FROM log"), log);
    d[1].sound();
}

/// A list read before another process kept a later one does not undo it.
#[test]
fn an_older_list_does_not_replace_a_newer() {
    let mut p = unpaired("older");
    let lost = unpaired("older-lost");
    let with = Devices::started(&p.key, "mac")
        .and_then(|list| list.with(&p.key, "lost", lost.key.public()))
        .expect("a list");
    let without = with.without(&p.key, "lost").expect("removed");
    for list in [&with, &without, &with] {
        p.store
            .keep_devices(&mut provider(), list, None)
            .expect("kept");
    }
    let kept = devices(p.store.connection())
        .expect("read")
        .expect("paired");
    assert!(kept.named(lost.key.public()).is_none());
    assert_eq!(kept.revision(), without.revision());
}

/// The first device came back from a copy of its disk made before it added
/// the third, and listed others since. No list knows the third any more, so
/// each device that took a forget from it signs that again.
#[test]
fn a_forget_of_a_device_no_list_knows_still_counts() {
    let mut d: Vec<Paired> = (0..3).map(|i| unpaired(&format!("unknown-{i}"))).collect();
    let two_of = Devices::started(&d[0].key, "a")
        .and_then(|list| list.with(&d[0].key, "b", d[1].key.public()))
        .expect("a list");
    let three = two_of
        .with(&d[0].key, "q", d[2].key.public())
        .expect("added");
    for one in &mut d {
        one.store
            .keep_devices(&mut provider(), &three, None)
            .expect("paired");
    }
    d[0].write(1, &format!("the kettle {WORD}"));
    d[0].write(2, "the ladder");
    exchange(&mut d, 0, 1);
    exchange(&mut d, 0, 2);
    d[2].write(2, "the ladder, moved");
    d[2].forgets(&m(1));
    exchange(&mut d, 1, 2);
    assert_eq!(d[1].bodies(), ["the ladder, moved"]);

    // Two more, so that the list is newer than the one with the third.
    let mut list = two_of;
    for name in ["x", "y"] {
        let other = unpaired(&format!("unknown-{name}"));
        list = list
            .with(&d[0].key, name, other.key.public())
            .expect("added");
    }
    let third = d[2].key.public();
    for one in &mut d[..2] {
        one.store
            .keep_devices(&mut provider(), &list, None)
            .expect("kept");
        let kept = devices(one.store.connection())
            .expect("read")
            .expect("paired");
        assert!(!kept.knew(third));
    }
    let mut left: Vec<Paired> = d.drain(..2).collect();
    settle(&mut left);
    all_say(&left, &["the ladder, moved"]);
    for one in &left {
        assert_eq!(one.forgotten(), BTreeSet::from([m(1)]));
        assert_eq!(one.holds(WORD), 0);
    }
}

/// A way for the store to fail part of the way, further along at each try.
type Fault = fn(&rusqlite::Connection, u64);

/// The `n`th row the log is given is refused.
fn refused(conn: &rusqlite::Connection, n: u64) {
    conn.execute_batch(&format!(
        "CREATE TEMP TABLE upto AS SELECT max(seq) + {n} AS seq FROM log;
         CREATE TEMP TRIGGER stop BEFORE INSERT ON log
         WHEN NEW.seq = (SELECT seq FROM upto) BEGIN SELECT raise(ABORT, 'stopped'); END;"
    ))
    .expect("a trigger");
}

/// The disk has room for `n` more pages.
fn full(conn: &rusqlite::Connection, n: u64) {
    let pages: i64 = conn
        .query_row("PRAGMA page_count", [], |r| r.get(0))
        .expect("pages");
    conn.query_row(
        &format!("PRAGMA max_page_count = {}", pages + n as i64),
        [],
        |_| Ok(()),
    )
    .expect("a limit");
}

fn mended(conn: &rusqlite::Connection) {
    conn.execute_batch("DROP TRIGGER IF EXISTS temp.stop; DROP TABLE IF EXISTS temp.upto;")
        .expect("no trigger");
    conn.query_row("PRAGMA max_page_count = 1073741823", [], |_| Ok(()))
        .expect("no limit");
}

/// Try `take` on `p` with `fault` further along each time, until it is done.
/// Each time before, it says so and nothing is changed. How often it failed.
fn until_done(p: &mut Paired, fault: Fault, take: impl Fn(&mut Paired) -> bool) -> u64 {
    let log = p.texts("SELECT mac || payload FROM log ORDER BY seq");
    for n in 1..5000 {
        fault(p.store.connection(), n);
        let done = take(p);
        mended(p.store.connection());
        if done {
            return n - 1;
        }
        let after = p.texts("SELECT mac || payload FROM log ORDER BY seq");
        assert_eq!(after, log, "try {n}");
        if n % 16 == 1 {
            p.sound();
        }
    }
    panic!("never done");
}

/// The disk fills up, or a row is refused, anywhere in what another device sent:
/// a forget that takes a text from under a memory, memories that are new,
/// edited, and settled with a copy. All of it is taken, or none, and the
/// next try takes it.
#[test]
fn what_fails_part_of_the_way_changes_nothing() {
    let faults: [(&str, Fault); 2] = [("refused", refused), ("full", full)];
    for (name, fault) in faults {
        let forgotten = format!("the {WORD} is in the cellar");
        let mut d = apart(name, 2, ATTIC, &forgotten, ATTIC);
        let long = "a long way to say where the kettle is. ".repeat(40);
        for n in 2..12 {
            d[0].write(n, &format!("{n}: {long}"));
        }
        exchange(&mut d, 0, 1);
        let copy = d[0].that_say(&forgotten);
        d[0].forgets(&copy[0]);
        for n in 6..18 {
            d[0].write(n, &format!("{n}, on one: {long}"));
        }
        d[0].removes(&m(4));
        for n in 9..12 {
            d[1].write(n, &format!("{n}, on the other: {long}"));
        }
        let heads = d[1].heads();
        let sent = d[0].gives(&heads);

        let failed = until_done(&mut d[1], fault, |p| {
            match p
                .store
                .take_forgets(&mut provider(), &sent.forgets, Terms::of(LIMITS, None))
            {
                Ok((done, _)) => {
                    assert_eq!(done.refused, Vec::<String>::new());
                    assert_eq!(done.ids, copy);
                    true
                }
                Err(_) => false,
            }
        });
        // A forget can find its room in the pages it frees.
        assert!(failed > 3 || name == "full", "{name}: {failed}");
        // What is committed is forgotten, and the next clears what is left.
        d[1].store.clear_residue();
        assert_eq!(d[1].holds(WORD), 0, "{name}");
        d[1].sound();

        let failed = until_done(&mut d[1], fault, |p| {
            match p
                .store
                .take_memories(&mut provider(), &sent.memories, Terms::of(LIMITS, None))
            {
                Ok((done, _)) => {
                    let not_taken = |took: &&Took| matches!(took, Took::Refused(_));
                    assert_eq!(done.memories.iter().find(not_taken), None);
                    true
                }
                Err(_) => false,
            }
        });
        assert!(failed > 3, "{name}: {failed}");
        d[1].sound();
        settle(&mut d);
        assert_eq!(d[0].all(), d[1].all());
        assert_eq!(d[0].texts("SELECT id FROM memories").len(), 19);
        for one in &d {
            assert_eq!(one.holds(WORD), 0);
            one.sound();
        }
    }
}

/// The same for what a store does by itself: the versions it gives its own
/// edits, with a forgotten text erased that one of them moved on from, and
/// what it signs again under a new list.
#[test]
fn what_a_store_does_by_itself_is_whole_or_not_at_all() {
    let forgotten = format!("the {WORD} is in the cellar");
    let mut d = outside("by-itself", &forgotten);
    let copy = d[0].that_say(&forgotten);
    d[0].forgets(&copy[0]);
    let forgets = d[0].gives(&BTreeMap::new()).forgets;
    d[1].store
        .take_forgets(&mut provider(), &forgets, Terms::of(LIMITS, None))
        .expect("taken");
    d[1].write(1, SHELF);
    for n in 2..6 {
        d[1].write(n, &format!("the ladder {n}"));
    }
    let failed = until_done(&mut d[1], refused, |p| {
        p.store.track_versions(&mut provider(), None).is_ok()
    });
    assert!(failed > 5, "{failed}");
    assert_eq!(d[1].holds(WORD), 0);
    d[1].sound();

    let hub = unpaired("by-itself-hub");
    let list = Devices::started(&hub.key, "hub")
        .and_then(|list| list.with(&hub.key, "mac", d[1].key.public()))
        .expect("a list");
    let failed = until_done(&mut d[1], refused, |p| {
        p.store.keep_devices(&mut provider(), &list, None).is_ok()
    });
    assert!(failed > 2, "{failed}");
    let signers = "SELECT device FROM forgets UNION SELECT device FROM versions";
    assert_eq!(d[1].texts(signers), [d[1].key.public().to_hex()]);
    d[1].sound();
}
