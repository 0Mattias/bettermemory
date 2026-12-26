//! Whether a memory holds goes with it to the owner's other devices: put out
//! of force with what replaced it, or in force again by the owner's word, and
//! the word said last stands on all of them.
#![cfg(unix)]

mod common;

use std::collections::BTreeSet;

use bettermemory_core::json::loads;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::store::exchange::{Allowed, Report};
use bettermemory_core::store::received::{Terms, Took};
use bettermemory_core::store::record_event::{record_event, EventCall, EventTransaction};
use bettermemory_core::store::writers::{Put, RecordWriteError, Relink};
use bettermemory_core::unicode::cps;
use common::brake::{meet, value};
use common::bulk::{memory, Replay};
use common::moves::{ALL, ORCHARD, QUARRY};
use common::owner::{owner, LIMITS};
use common::paired::{m, provider, Paired, AT};
use common::written::instant;
use serde_json::{json, Value};

const OLD: &str = "Dmitri owns billing for the quagga shop.";
const NEW: &str = "Elena owns billing for the quagga shop now.";

/// The hour `h` of the day before the devices meet.
fn hour(h: u32) -> String {
    format!("2001-02-02T{h:02}:00:00+00:00")
}

fn clock(at: &str) -> Replay {
    Replay::setup(instant(at))
}

/// The memories that another one replaces in their own project, of two that
/// replaced each other the earlier. What was said in
/// no project is in one of unknown name on the other devices.
const REPLACED: &str = "WITH known AS (SELECT h.record_id, \
    coalesce(p.merged_into, h.project) AS project FROM homes h \
    LEFT JOIN projects p ON p.id = h.project WHERE h.project NOT IN \
    (SELECT id FROM projects WHERE name LIKE 'unknown, %')), \
    replaced AS (SELECT l.target_id FROM memory_links l \
    JOIN memories m ON m.id = l.source_id LEFT JOIN known s ON s.record_id = l.source_id \
    LEFT JOIN known t ON t.record_id = l.target_id WHERE l.type = 'supersedes' \
    AND (s.project IS NULL OR t.project IS NULL OR s.project IN ('global', t.project)) \
    AND NOT EXISTS (SELECT 1 FROM memory_links back JOIN memories old ON old.id = l.target_id \
    WHERE back.source_id = l.target_id AND back.target_id = l.source_id \
    AND back.type = 'supersedes' AND (m.updated, m.id) < (old.updated, old.id)))";

impl Paired {
    /// Write the memory `n`, which replaces those of `replaces`, or change it.
    fn says(&mut self, n: u64, body: &str, replaces: &[u64], at: &str) {
        self.says_as(None, n, body, replaces, at);
    }

    /// The same for a memory of a category; an ambient one is a rule.
    fn says_as(&mut self, category: Option<&str>, n: u64, body: &str, replaces: &[u64], at: &str) {
        let link = |n: &u64| json!({"type": "supersedes", "target_id": m(*n), "note": null});
        let links: Vec<Value> = replaces.iter().map(link).collect();
        let mut record = json!({"id": m(n), "body": body, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement", "links": links,
            "created": "2001-01-01T00:00:00+00:00", "updated": at});
        if let Some(category) = category {
            record["category"] = json!(category);
        }
        self.store
            .put_memory(&mut clock(at), &memory(&record), Put::default())
            .expect("put");
    }

    fn removes(&mut self, n: u64, at: &str) {
        self.store
            .tombstone(&mut clock(at), &m(n), "wrong", None, None)
            .expect("removed");
    }

    fn restores(&mut self, n: u64, at: &str) {
        self.store
            .restore(&mut clock(at), &m(n), None, Relink::default())
            .expect("restored");
    }

    fn forgets(&mut self, n: u64, at: &str) {
        self.store
            .forget(&mut clock(at), &[m(n)], Relink::default(), None)
            .expect("forgotten");
    }

    /// The owner says that the memory `n` holds. Was it out of force?
    fn holds_again(&mut self, n: u64, at: &str) -> bool {
        let released = self.store.release_returned(&m(n), None, &mut clock(at));
        released.expect("released").0
    }

    /// An active memory that nothing replaces has a mark exactly where the last
    /// word that is sent with it says that it is out of force.
    fn is_marked_as_said(&mut self) {
        let sent = self.gives(&Default::default());
        let marked = self.texts("SELECT record_id || ' ' || via FROM returned");
        let replaced = "SELECT l.target_id FROM memory_links l JOIN memories m ON m.id = \
                        l.source_id WHERE l.type = 'supersedes' AND l.target_id != m.id";
        let replaced = self.texts(replaced);
        let active = self.texts("SELECT id FROM memories");
        for sent in sent.memories.iter().map(value) {
            let id = sent["memory_id"].as_str().expect("an id").to_owned();
            if !active.contains(&id) || replaced.contains(&id) {
                continue;
            }
            let via = sent["beside"]["holds"]["via"].as_str();
            let mark = marked
                .iter()
                .find_map(|mark| mark.strip_prefix(&format!("{id} ")));
            assert_eq!(mark, via, "{id}: {:?}", self.log_rows());
        }
    }

    /// The memories that `standing.out_of_force` leaves out, by their text.
    fn out(&self) -> Vec<String> {
        self.texts(&format!(
            "{REPLACED} SELECT m.body FROM returned r JOIN memories m ON m.id = r.record_id \
             WHERE r.via != r.record_id AND r.via NOT IN (SELECT id FROM memories) \
             AND r.record_id NOT IN replaced ORDER BY m.body"
        ))
    }

    /// Those that hold: no other replaces them in their own project, and they
    /// are not out.
    fn in_force(&self) -> Vec<String> {
        let out: BTreeSet<String> = self.out().into_iter().collect();
        let held = self.texts(&format!(
            "{REPLACED} SELECT body FROM memories WHERE id NOT IN replaced ORDER BY body"
        ));
        held.into_iter()
            .filter(|body| !out.contains(body))
            .collect()
    }
}

/// `caller` calls `other`: both hold the same after it, say the same of what
/// holds, and calling again sends nothing and writes nothing.
fn meets(d: &mut [Paired], caller: usize, other: usize) -> [Report; 2] {
    let nobody = Allowed::default();
    let ends = meet(d, caller, other, AT, &nobody);
    assert!(ends[0].same && ends[1].same, "{ends:?}");
    assert_eq!(d[caller].heads(), d[other].heads());
    assert_eq!(d[caller].in_force(), d[other].in_force());
    assert_eq!(d[caller].out(), d[other].out());
    assert_eq!(d[caller].marks(), d[other].marks());
    let show = |at: usize| format!("{at}:\n{}\n", d[at].of_projects());
    let of = format!("{}{}", show(caller), show(other));
    assert_eq!(d[caller].places(), d[other].places(), "{of}");
    let logs = [caller, other].map(|at| d[at].log_rows());
    for [a, b] in [[caller, other], [other, caller]] {
        for end in meet(d, a, b, AT, &nobody) {
            assert!(end.same && end.sent.is_empty() && end.took.is_empty());
        }
    }
    for (at, log) in [caller, other].into_iter().zip(&logs) {
        assert_eq!(&d[at].log_rows()[log.len()..], [""; 0], "{at}: {of}");
    }
    for at in [caller, other] {
        d[at].sound();
        d[at].is_marked_as_said();
    }
    ends
}

/// Two devices that both know that the second fact replaced the first.
fn replaced(name: &str, n: usize) -> Vec<Paired> {
    let mut d = owner(name, n);
    d[0].says(1, OLD, &[], &hour(1));
    d[0].says(2, NEW, &[1], &hour(2));
    meets(&mut d, 0, 1);
    d
}

#[test]
fn a_new_device_hears_what_no_longer_holds() {
    for is_forgotten in [false, true] {
        for [caller, other] in [[1, 2], [2, 1]] {
            let mut d = replaced(&format!("out-new-{is_forgotten}-{caller}"), 3);
            if is_forgotten {
                d[0].forgets(2, &hour(3));
            } else {
                d[0].removes(2, &hour(3));
            }
            assert_eq!(d[0].out(), [OLD]);
            meets(&mut d, 0, 1);
            assert_eq!(d[1].out(), [OLD], "it learned of the removal");
            meets(&mut d, caller, other);
            assert_eq!(
                d[2].out(),
                [OLD],
                "it never knew the memory that replaced it"
            );
        }
    }
}

#[test]
fn what_the_owner_says_holds_again_holds_everywhere() {
    for [caller, other] in [[0, 1], [1, 0]] {
        let mut d = replaced(&format!("out-again-{caller}"), 3);
        d[0].removes(2, &hour(3));
        meets(&mut d, 0, 1);
        assert!(d[0].holds_again(1, &hour(4)));
        let heads = d.iter().map(Paired::heads).collect::<Vec<_>>();
        assert_ne!(heads[0], heads[1]);
        meets(&mut d, caller, other);
        assert_eq!(d[1].in_force(), [OLD]);
        meets(&mut d, 1, 2);
        assert_eq!(d[2].in_force(), [OLD]);
        // Nothing takes that back but another word.
        meets(&mut d, 2, 0);
        assert_eq!(d[0].in_force(), [OLD]);
    }
}

/// It hears of the removal and of the owner's word after it at one time, and
/// its own clock is past both.
#[test]
fn a_word_after_the_removal_stands_where_both_come_at_once() {
    for is_forgotten in [false, true] {
        let mut d = replaced(&format!("out-at-once-{is_forgotten}"), 2);
        d[0].removes(2, &hour(3));
        assert!(d[0].holds_again(1, &hour(4)));
        if is_forgotten {
            d[0].forgets(2, &hour(5));
        }
        meets(&mut d, 1, 0);
        assert_eq!(d[1].in_force(), [OLD]);
        assert_eq!(d[0].in_force(), [OLD]);
    }
}

/// `memory_update(links=[])`, and later the memory that had the link goes.
#[test]
fn a_wrong_link_taken_off_leaves_nothing_out() {
    let mut d = replaced("out-link", 2);
    let other = "Elena owns the warehouse of the quagga shop.";
    d[0].says(2, other, &[], &hour(3));
    meets(&mut d, 0, 1);
    for one in &d {
        assert_eq!(one.in_force(), [OLD, other]);
    }
    // What `handlers.uncovered.before_removal` does.
    d[0].holds_again(1, &hour(4));
    d[0].removes(2, &hour(4));
    meets(&mut d, 0, 1);
    assert_eq!(d[1].in_force(), [OLD]);
}

/// The one said last stands, whoever said it, and whoever calls.
#[test]
fn of_two_words_the_later_one_stands() {
    for later in [0, 1] {
        for [caller, other] in [[0, 1], [1, 0]] {
            let mut d = replaced(&format!("out-later-{later}-{caller}"), 2);
            d[0].removes(2, &hour(3));
            meets(&mut d, 0, 1);
            assert!(d[0].holds_again(1, &hour(4)));
            meets(&mut d, 0, 1);
            // Replaced again on one, and what replaced it removed there; a
            // word that it holds on the other.
            let [first, last] = [later, 1 - later].map(|said| if said == 0 { 5 } else { 8 });
            d[0].says(
                3,
                "Mara owns billing for the quagga shop.",
                &[1],
                &hour(first),
            );
            d[0].removes(3, &hour(first + 1));
            d[1].says(
                4,
                "Noor owns billing for the quagga shop.",
                &[1],
                &hour(last),
            );
            d[1].removes(4, &hour(last + 1));
            assert!(d[1].holds_again(1, &hour(last + 2)));
            meets(&mut d, caller, other);
            let holds: &[&str] = if last > first { &[OLD] } else { &[] };
            assert_eq!(d[0].in_force(), holds);
        }
    }
}

/// A clock that runs ahead has no last word: what is said knowing it is said
/// after it.
#[test]
fn a_word_from_the_future_is_answered() {
    let ahead = "2031-02-03T04:00:00+00:00";
    let mut d = replaced("out-ahead", 2);
    d[0].removes(2, ahead);
    meets(&mut d, 0, 1);
    assert_eq!(d[1].out(), [OLD]);
    assert!(d[1].holds_again(1, &hour(4)));
    meets(&mut d, 0, 1);
    assert_eq!(d[0].in_force(), [OLD]);
    // And out again, by a clock that is right.
    d[0].says(3, NEW, &[1], &hour(5));
    d[0].removes(3, &hour(6));
    meets(&mut d, 0, 1);
    assert_eq!(d[1].out(), [OLD]);
}

/// What replaced it is put back, and then it is no more: the word before
/// says nothing of that.
#[test]
fn a_memory_replaced_again_is_out_again() {
    let mut d = replaced("out-twice", 2);
    d[0].removes(2, &hour(3));
    assert!(d[0].holds_again(1, &hour(4)));
    meets(&mut d, 0, 1);
    d[1].restores(2, &hour(5));
    meets(&mut d, 0, 1);
    assert_eq!(d[0].in_force(), [NEW]);
    d[0].removes(2, &hour(6));
    meets(&mut d, 0, 1);
    for one in &d {
        assert_eq!(one.out(), [OLD]);
    }
}

/// Nothing signs a word. A file that was written to says on no device that a
/// memory holds, or that it does not.
#[test]
fn a_word_written_around_the_store_is_put_back() {
    let mut d = replaced("out-around", 2);
    d[0].says(3, "a third one, about the quagga", &[], &hour(2));
    d[0].removes(2, &hour(3));
    meets(&mut d, 0, 1);
    let forged = format!(
        "DELETE FROM returned; INSERT INTO returned (record_id, via, returned) \
         VALUES ('{}', '{}', '2001-02-03T01:00:00Z');",
        m(3),
        m(2)
    );
    d[0].store.connection().execute_batch(&forged).expect("sql");
    meets(&mut d, 0, 1);
    for one in &d {
        assert_eq!(one.out(), [OLD]);
    }
}

/// A row about a memory was changed in the log, and the memory was removed or
/// replaced again since. One exchange says it anew, and the next ones nothing.
#[test]
fn a_changed_row_of_the_log_is_answered_once() {
    for is_removed in [false, true] {
        let mut d = replaced(&format!("out-log-{is_removed}"), 2);
        d[0].removes(2, &hour(3));
        let forged = "UPDATE log SET payload = replace(payload, 'T03', 'T04') \
                      WHERE kind = 'returned_put'";
        d[0].store.connection().execute_batch(forged).expect("sql");
        if is_removed {
            d[0].removes(1, &hour(4));
        } else {
            d[0].says(3, "Mara owns billing for the quagga shop.", &[1], &hour(4));
        }
        let nobody = Allowed::default();
        meet(&mut d, 0, 1, AT, &nobody);
        let rows = d[0].log_rows().len();
        meet(&mut d, 0, 1, AT, &nobody);
        assert_eq!(d[0].log_rows().len(), rows, "{is_removed}");
    }
}

#[test]
fn a_word_that_is_spelled_wrong_is_refused_whole() {
    let mut d = replaced("out-spelled", 2);
    d[0].removes(2, &hour(3));
    let sent = d[0].gives(&Default::default());
    let is_it = |sent: &&PyValue| value(sent)["memory_id"] == m(1);
    let whole = value(sent.memories.iter().find(is_it).expect("sent"));
    let word = &whole["beside"]["holds"];
    assert_eq!(word["via"], m(2), "{whole}");
    let bad = [
        json!({"holds": {"said": word["said"], "via": "elena"}}),
        json!({"holds": {"said": word["said"]}}),
        json!({"holds": {"said": word["said"], "via": 3}}),
        json!({"holds": {"said": "yesterday", "via": null}}),
        json!({"holds": {"said": "2001-02-02T03:00:00+00:00", "via": null}}),
        json!({"holds": {"said": "9999-02-02T03:00:00Z", "via": null}}),
        json!({"holds": {"said": word["said"], "via": null, "why": "x"}}),
        json!({"holds": word, "else": 1}),
        json!({"holds": null}),
        json!({}),
        json!(null),
    ];
    for beside in bad {
        let mut memory = whole.clone();
        memory["beside"] = beside.clone();
        let row = loads(&cps(&memory.to_string())).expect("json");
        let before = d[1].log_rows();
        let (took, _) = d[1]
            .store
            .take_memories(&mut provider(), &[row], Terms::of(LIMITS, None))
            .expect("taken");
        let [Took::Refused(why)] = took.memories.as_slice() else {
            panic!("{beside}: {took:?}");
        };
        assert!(why.starts_with("what came beside it is"), "{beside}: {why}");
        assert_eq!(d[1].log_rows(), before);
    }
}

/// Of two edits made apart the one that does not stand is a copy with an id
/// of its own, which nothing that replaced the memory names.
#[test]
fn the_copy_of_a_fact_that_was_replaced_does_not_hold() {
    let texts = [
        "Dmitri of the quagga shop bills.",
        "Dmitri has the quagga bills.",
    ];
    for is_removed in [false, true] {
        for [caller, other] in [[0, 1], [1, 0]] {
            let mut d = replaced(&format!("out-copy-{is_removed}-{caller}"), 3);
            if is_removed {
                d[0].removes(2, &hour(3));
                meets(&mut d, 0, 1);
            }
            d[0].says(1, texts[0], &[], &hour(4));
            d[1].says(1, texts[1], &[], &hour(5));
            meets(&mut d, caller, other);
            meets(&mut d, 1, 2);
            for one in &d {
                assert_eq!(one.count(), 3 - usize::from(is_removed), "both are kept");
                let holds: &[&str] = if is_removed { &[] } else { &[NEW] };
                assert_eq!(one.in_force(), holds);
                assert_eq!(one.out().len(), 1 + usize::from(is_removed));
                assert_eq!(one.texts("SELECT id FROM conflicts"), [""; 0]);
            }
            // It is one that the owner can say holds.
            let copy = format!(
                "SELECT record_id FROM returned WHERE record_id != '{}'",
                m(1)
            );
            let copy = d[2].texts(&copy).remove(0);
            let released = d[2]
                .store
                .release_returned(&copy, None, &mut clock(&hour(6)));
            assert!(released.expect("released").0);
            meets(&mut d, 2, 0);
            assert_eq!(d[0].in_force(), d[2].in_force());
            assert_eq!(d[0].in_force().len(), 2 - usize::from(is_removed));
        }
    }
}

/// The removal and the two edits are news at one time: whether the other
/// device knew what replaced the memory, whoever calls, and whichever of the
/// removal and the edit is taken first.
#[test]
fn a_copy_does_not_hold_where_the_removal_is_news_too() {
    let texts = [
        "Dmitri of the quagga shop bills.",
        "Dmitri has the quagga bills.",
    ];
    for [old, new] in [[1, 2], [2, 1]] {
        for is_known in [true, false] {
            for [caller, other] in [[0, 1], [1, 0]] {
                let mut d = owner(&format!("out-news-{old}-{is_known}-{caller}"), 2);
                d[0].says(old, OLD, &[], &hour(1));
                if !is_known {
                    meets(&mut d, 0, 1);
                }
                d[0].says(new, NEW, &[old], &hour(2));
                if is_known {
                    meets(&mut d, 0, 1);
                }
                d[0].removes(new, &hour(3));
                d[0].says(old, texts[0], &[], &hour(4));
                d[1].says(old, texts[1], &[], &hour(5));
                meets(&mut d, caller, other);
                for one in &d {
                    assert_eq!(one.out().len(), 2, "{old} {is_known} {caller}");
                    assert_eq!(one.texts("SELECT id FROM conflicts"), [""; 0]);
                }
            }
        }
    }
}

/// A fact that holds has two texts to choose from: where a memory of another
/// project replaced it, and where it is the later of two that replaced each
/// other.
#[test]
fn the_copy_of_a_fact_that_holds_is_listed() {
    let texts = [
        "Elena bills for the quagga.",
        "Elena does the quagga's billing.",
    ];
    for is_circle in [false, true] {
        let mut d = owner(&format!("out-holds-{is_circle}"), 2);
        d[0].says(1, OLD, &[], &hour(1));
        d[0].says(2, NEW, &[], &hour(1));
        meets(&mut d, 0, 1);
        let replaces: &[u64] = if is_circle {
            d[0].says(1, OLD, &[2], &hour(2));
            &[1]
        } else {
            for one in &mut d {
                for (n, project) in [(1, m(91)), (2, m(92))] {
                    let row = json!({"record_id": m(n), "kind": "memory", "project": project,
                        "checkout": null, "rule": "caller", "decided": "2001-01-01T00:00:00Z"});
                    one.put("home", &row);
                }
            }
            d[0].says(1, OLD, &[2], &hour(2));
            &[]
        };
        d[1].says(2, NEW, replaces, &hour(3));
        meets(&mut d, 0, 1);
        d[0].says(2, texts[0], replaces, &hour(4));
        d[1].says(2, texts[1], replaces, &hour(5));
        meets(&mut d, 0, 1);
        for one in &d {
            assert_eq!(one.out(), [""; 0], "{is_circle}");
            assert_eq!(one.texts("SELECT status FROM conflicts"), ["pending"]);
        }
    }
}

/// The link that puts the first fact out of force can come after it, and so can
/// the word that it holds again.
#[test]
fn a_copy_is_settled_with_what_comes_after_its_memory() {
    let texts = [
        "Dmitri of the quagga shop bills.",
        "Dmitri has the quagga bills.",
    ];
    for [old, new] in [[1, 2], [2, 1]] {
        for [caller, other] in [[0, 1], [1, 0]] {
            let mut d = owner(&format!("out-link-news-{old}-{caller}"), 2);
            d[0].says(old, OLD, &[], &hour(1));
            d[0].says(new, NEW, &[], &hour(1));
            meets(&mut d, 0, 1);
            d[0].says(new, NEW, &[old], &hour(2));
            d[0].says(old, texts[0], &[], &hour(4));
            d[1].says(old, texts[1], &[], &hour(5));
            meets(&mut d, caller, other);
            for one in &d {
                assert_eq!(one.in_force(), [NEW]);
                assert_eq!(one.texts("SELECT id FROM conflicts"), [""; 0]);
            }
        }
    }
    for [caller, other] in [[0, 1], [1, 0]] {
        let mut d = replaced(&format!("out-word-news-{caller}"), 2);
        d[0].removes(2, &hour(3));
        meets(&mut d, 0, 1);
        d[0].says(1, texts[0], &[], &hour(4));
        assert!(d[0].holds_again(1, &hour(4)));
        d[1].says(1, texts[1], &[], &hour(5));
        meets(&mut d, caller, other);
        for one in &d {
            assert_eq!(one.in_force().len(), 2);
            assert_eq!(one.texts("SELECT status FROM conflicts"), ["pending"]);
        }
    }
}

/// What was said of a memory is known where it is removed or replaced too. The
/// clock of the first device is hours ahead in each.
#[test]
fn what_is_done_last_is_the_last_word() {
    // A rule was restored and read there, and removed. Nobody has read it here.
    let mut d = owner("out-last-rule", 2);
    d[0].says(1, OLD, &[], &hour(6));
    meets(&mut d, 0, 1);
    d[0].removes(1, &hour(8));
    d[0].restores(1, &hour(9));
    assert!(d[0].holds_again(1, &hour(10)));
    d[0].removes(1, &hour(11));
    meets(&mut d, 0, 1);
    d[1].restores(1, &hour(7));
    meets(&mut d, 0, 1);
    for one in &d {
        assert_eq!(one.texts("SELECT via FROM returned"), [m(1)]);
    }
    // It was said to hold there, and what replaced it was restored.
    let mut d = replaced("out-last-removal", 2);
    d[0].removes(2, &hour(8));
    assert!(d[0].holds_again(1, &hour(9)));
    d[0].restores(2, &hour(10));
    meets(&mut d, 0, 1);
    d[1].removes(2, &hour(6));
    meets(&mut d, 0, 1);
    assert_eq!(d[0].out(), [OLD]);
    // It was put out of force there, and replaced again.
    let mut d = replaced("out-last-word", 2);
    d[0].removes(2, &hour(8));
    d[0].says(3, "Mara owns billing for the quagga shop.", &[1], &hour(9));
    meets(&mut d, 0, 1);
    d[1].removes(3, &hour(6));
    assert!(d[1].holds_again(1, &hour(7)));
    meets(&mut d, 0, 1);
    assert_eq!(d[0].in_force(), [OLD]);
}

/// An edit on a device that had not heard of the removal stands. Where the
/// memory was gone nobody has read it against the rules of that time.
#[test]
fn a_rule_that_comes_back_is_read_again() {
    for category in [None, Some("ambient")] {
        let mut d = owner(&format!("out-came-back-{}", category.is_some()), 2);
        d[0].says_as(category, 1, OLD, &[], &hour(1));
        meets(&mut d, 0, 1);
        d[0].removes(1, &hour(2));
        d[1].says_as(category, 1, NEW, &[], &hour(3));
        meets(&mut d, 0, 1);
        let held = usize::from(category.is_some());
        for one in &d {
            assert_eq!(one.texts("SELECT record_id FROM returned").len(), held);
            assert_eq!(one.in_force(), [NEW], "a fact is not");
        }
        // Once is enough.
        assert_eq!(d[1].holds_again(1, &hour(4)), held == 1);
        meets(&mut d, 0, 1);
        assert_eq!(d[0].texts("SELECT record_id FROM returned"), [""; 0]);
    }
    // One that was out of force before its removal is out again.
    let mut d = replaced("out-came-back-out", 2);
    d[0].removes(2, &hour(3));
    meets(&mut d, 0, 1);
    d[0].removes(1, &hour(4));
    d[1].says(1, "Dmitri of the quagga shop bills.", &[], &hour(5));
    meets(&mut d, 0, 1);
    assert_eq!(d[0].out(), ["Dmitri of the quagga shop bills."]);
}

/// The same where the log has a word on the memory from before, and no mark was
/// on it when it was removed; and where what replaced it was removed after it.
#[test]
fn what_was_said_before_a_removal_stands_after_it() {
    let text = "Dmitri has the quagga bills.";
    for [caller, other] in [[0, 1], [1, 0]] {
        for is_news in [false, true] {
            let mut d = replaced(&format!("out-before-{caller}-{is_news}"), 2);
            d[0].removes(2, &hour(3));
            meets(&mut d, 0, 1);
            d[0].says(3, "Mara owns billing for the quagga shop.", &[1], &hour(4));
            if !is_news {
                meets(&mut d, 0, 1);
            }
            d[0].removes(1, &hour(5));
            d[0].removes(3, &hour(6));
            d[1].says(1, text, &[], &hour(7));
            meets(&mut d, caller, other);
            assert_eq!(d[0].out(), [text], "replaced again: {caller} {is_news}");

            // Both removed, in either order.
            for order in [[1, 2], [2, 1]] {
                let name = format!("out-both-{caller}-{is_news}-{}", order[0]);
                let mut d = owner(&name, 2);
                d[0].says(1, OLD, &[], &hour(1));
                if is_news {
                    meets(&mut d, 0, 1);
                }
                d[0].says(2, NEW, &[1], &hour(2));
                if !is_news {
                    meets(&mut d, 0, 1);
                }
                d[0].removes(order[0], &hour(3));
                d[0].removes(order[1], &hour(4));
                d[1].says(1, text, &[], &hour(5));
                meets(&mut d, caller, other);
                assert_eq!(d[0].out(), [text], "both removed: {name}");
            }
        }
        // A rule that was read before is read again.
        let mut d = owner(&format!("out-before-rule-{caller}"), 2);
        let rule = Some("ambient");
        d[0].says_as(rule, 1, OLD, &[], &hour(1));
        d[0].removes(1, &hour(2));
        d[0].restores(1, &hour(3));
        assert!(d[0].holds_again(1, &hour(4)));
        meets(&mut d, 0, 1);
        d[0].removes(1, &hour(5));
        d[1].says_as(rule, 1, NEW, &[], &hour(6));
        meets(&mut d, caller, other);
        for one in &d {
            assert_eq!(one.texts("SELECT via FROM returned"), [m(1)]);
        }
    }
}

/// The clock of the second device is six hours ahead. There the fact was said
/// to hold again and then replaced once more, and no word goes with a memory
/// that is replaced.
#[test]
fn a_removal_is_later_than_what_it_removes() {
    let mut d = owner("out-unsent", 2);
    d.iter_mut().for_each(Paired::has_projects);
    d[0].is_of(1, "P902");
    d[0].is_of(2, "P902");
    d[1].is_of(3, "P902");
    d[0].says(1, OLD, &[], &hour(1));
    d[0].says(2, NEW, &[1], &hour(2));
    meets(&mut d, 0, 1);
    d[1].removes(2, &hour(9));
    assert!(d[1].holds_again(1, &hour(10)));
    d[1].says(3, "Mara owns billing for the quagga shop.", &[1], &hour(11));
    meets(&mut d, 0, 1);
    d[0].removes(3, &hour(6));
    meets(&mut d, 0, 1);
    assert_eq!(d[0].out(), [OLD]);
}

/// So is what is put back by a clock that is behind, and a rule that was put
/// back and read is not held by the device that hears of it.
#[test]
fn a_restore_stands_by_whatever_clock() {
    let mut d = replaced("out-behind", 2);
    d[0].removes(2, &hour(8));
    meets(&mut d, 0, 1);
    d[1].removes(1, &hour(5));
    d[1].restores(1, &hour(6));
    meets(&mut d, 0, 1);
    assert_eq!(d[0].in_force(), [OLD]);

    let mut d = owner("out-behind-rule", 2);
    d[0].says(1, OLD, &[], &hour(9));
    meets(&mut d, 0, 1);
    d[1].removes(1, &hour(5));
    meets(&mut d, 0, 1);
    d[1].restores(1, &hour(6));
    assert!(d[1].holds_again(1, &hour(7)));
    meets(&mut d, 0, 1);
    for one in &d {
        assert_eq!(one.texts("SELECT record_id FROM returned"), [""; 0]);
    }
}

impl Paired {
    /// The marks of those that no other replaces, where a mark says something.
    fn marks(&self) -> Vec<String> {
        self.texts(&format!(
            "{REPLACED} SELECT record_id || ' via ' || via FROM returned \
             WHERE record_id NOT IN replaced ORDER BY 1"
        ))
    }

    /// Every one, whatever links it.
    fn rows(&self) -> Vec<String> {
        self.texts("SELECT record_id || ' via ' || via FROM returned ORDER BY 1")
    }
}

/// A fact that is out of force in its own project stays so where a memory of
/// another project replaces it too, also on a device that hears of both
/// memories before it hears of their projects.
#[test]
fn a_new_device_marks_what_another_project_replaces_too() {
    let mut d = owner("out-new-home", 2);
    d.iter_mut().for_each(Paired::has_projects);
    for (n, project) in [(1, "P901"), (2, "P902"), (3, "P902")] {
        d[0].is_of(n, project);
    }
    d[0].says(1, "The quarry is open.", &[], &hour(1));
    d[0].says(2, OLD, &[], &hour(1));
    d[0].says(3, NEW, &[2], &hour(2));
    d[0].removes(3, &hour(4));
    d[0].says(1, "Elena bills for the quarry.", &[2], &hour(5));
    assert_eq!(d[0].marks().len(), 1);
    meets(&mut d, 0, 1);
    assert_eq!(d[0].marks(), d[1].marks());
}

/// The same where one message says that another project's memory replaces it,
/// and that the one that did in its own is removed, whichever comes first.
#[test]
fn a_removal_marks_what_the_same_message_replaces_elsewhere() {
    for [old, own, other] in [[2, 3, 4], [3, 2, 4], [2, 3, 1]] {
        let mut d = owner(&format!("out-first-{old}-{other}"), 2);
        d.iter_mut().for_each(Paired::has_projects);
        for (n, project) in [(old, "P902"), (own, "P902"), (other, "P901")] {
            d[0].is_of(n, project);
        }
        d[0].says(old, OLD, &[], &hour(1));
        d[0].says(own, NEW, &[old], &hour(2));
        meets(&mut d, 0, 1);
        d[0].says(other, "Elena bills for the quarry.", &[old], &hour(3));
        d[0].removes(own, &hour(4));
        meets(&mut d, 0, 1);
        assert_eq!(d[0].marks().len(), 1);
        assert_eq!(d[0].marks(), d[1].marks());
    }
}

/// What a memory of another project replaced held in its own all along, and
/// does so when it comes back from a removal, though that one is gone by then.
#[test]
fn what_another_project_replaced_comes_back_in_force() {
    let mut d = owner("out-other-gone", 2);
    d.iter_mut().for_each(Paired::has_projects);
    d[0].is_of(1, "P902");
    d[0].is_of(2, "P901");
    d[0].says(1, OLD, &[], &hour(1));
    d[0].says(2, "Elena bills for the quarry.", &[1], &hour(2));
    meets(&mut d, 0, 1);
    d[0].removes(1, &hour(3));
    d[0].removes(2, &hour(4));
    d[1].says(1, "Dmitri owns the quagga's billing.", &[], &hour(5));
    meets(&mut d, 0, 1);
    for one in &d {
        assert_eq!(one.in_force(), ["Dmitri owns the quagga's billing."]);
        assert_eq!(one.marks(), [""; 0]);
    }
}

/// Of two that replaced each other the later one holds. What a third leaves
/// of it when that is removed is said on every device.
#[test]
fn the_later_of_two_that_replaced_each_other_goes_out_everywhere() {
    let mut d = owner("out-circle", 2);
    d[0].says(1, OLD, &[], &hour(1));
    d[0].says(2, NEW, &[1], &hour(2));
    d[0].says(3, "Mara owns billing for the quagga shop.", &[1], &hour(3));
    d[0].says(1, OLD, &[2], &hour(4));
    meets(&mut d, 0, 1);
    d[0].removes(3, &hour(5));
    assert_eq!(d[0].marks(), [format!("{} via {}", m(1), m(3))]);
    meets(&mut d, 0, 1);
    assert_eq!(d[0].marks(), d[1].marks());
}

/// A fact was out of force, then replaced again, and is changed after that to
/// replace the one that did: it holds, whatever was said of it before.
#[test]
fn a_fact_that_takes_its_place_back_holds_everywhere() {
    let mut d = owner("out-back", 3);
    d[0].says(1, OLD, &[], &hour(1));
    d[0].says(2, NEW, &[1], &hour(2));
    d[0].removes(2, &hour(3));
    d[0].says(3, "Mara owns billing for the quagga shop.", &[1], &hour(4));
    meets(&mut d, 0, 1);
    d[0].says(1, OLD, &[3], &hour(5));
    // It has no mark, and the owner says it all the same.
    assert!(!d[0].holds_again(1, &hour(5)));
    assert_eq!((d[0].in_force(), d[0].marks()), (vec![OLD.into()], vec![]));
    meets(&mut d, 0, 1);
    meets(&mut d, 1, 2);
    for one in &d {
        assert_eq!((one.in_force(), one.marks()), (vec![OLD.into()], vec![]));
    }
    // And still does when the outdated one is removed.
    d[0].removes(3, &hour(6));
    assert_eq!((d[0].in_force(), d[0].marks()), (vec![OLD.into()], vec![]));
    meets(&mut d, 0, 1);
    meets(&mut d, 1, 2);
    for one in &d {
        assert_eq!((one.in_force(), one.marks()), (vec![OLD.into()], vec![]));
    }
}

/// The later of two that replaced each other is out of force by a third, and
/// then only its scopes change: that says nothing of whether it holds.
#[test]
fn a_change_of_scopes_brings_nothing_back() {
    let mut d = owner("out-scope", 2);
    d[0].says(1, OLD, &[], &hour(1));
    d[0].says(2, NEW, &[1], &hour(2));
    d[0].says(4, "Mara owns billing for the quagga shop.", &[1], &hour(2));
    d[0].says(1, OLD, &[2], &hour(3));
    d[0].removes(4, &hour(4));
    meets(&mut d, 0, 1);
    assert_eq!(d[0].out(), [OLD]);
    let link = json!({"type": "supersedes", "target_id": m(2), "note": null});
    let record = json!({"id": m(1), "body": OLD, "scopes": ["global", "ops"],
        "confidence": "high", "source": "explicit-statement", "links": [link],
        "created": "2001-01-01T00:00:00+00:00", "updated": hour(5)});
    d[0].store
        .put_memory(&mut clock(&hour(5)), &memory(&record), Put::default())
        .expect("put");
    meets(&mut d, 0, 1);
    for one in &d {
        assert_eq!(one.out(), [OLD]);
    }
}

/// Two projects are one for a while, and a sync comes in between. A memory of
/// the one replaced a fact of the other that was out of force already.
#[test]
fn a_merge_undone_brings_nothing_back() {
    let mut d = owner("out-merge", 2);
    d.iter_mut().for_each(Paired::has_projects);
    for (n, project) in [(1, "P902"), (2, "P902"), (3, "P901")] {
        d[0].is_of(n, project);
    }
    d[0].says(1, OLD, &[], &hour(1));
    d[0].says(2, NEW, &[1], &hour(2));
    d[0].removes(2, &hour(3));
    d[0].says(3, "Elena bills for the quarry.", &[1], &hour(4));
    meets(&mut d, 0, 1);
    let merged = |d: &mut Paired, into: Value| {
        d.put(
            "project",
            &json!({"id": "P901", "name": "quarry", "merged_into": into, "provisional": null,
                "parent": null, "tenant": null, "folder": 0, "boundary": 0, "minted": AT}),
        );
    };
    merged(&mut d[0], json!("P902"));
    meet(&mut d, 0, 1, AT, &Allowed::default());
    merged(&mut d[0], Value::Null);
    assert_eq!(d[0].marks(), [format!("{} via {}", m(1), m(2))]);
}

/// A fact was out of force, then replaced again, and its owner says that it
/// holds: that stands when the other one no longer replaces it.
#[test]
fn what_the_owner_says_of_a_replaced_fact_stands() {
    let mut d = owner("out-wide", 2);
    d.iter_mut().for_each(Paired::has_projects);
    for n in 1..=3 {
        d[0].is_of(n, "P902");
    }
    d[0].says(1, OLD, &[], &hour(1));
    d[0].says(2, NEW, &[1], &hour(2));
    d[0].removes(2, &hour(3));
    d[0].says(3, "Elena bills for the quarry.", &[1], &hour(4));
    assert!(!d[0].holds_again(1, &hour(5)));
    // What `memory_update(everywhere=True)` does.
    d[0].moves(&m(1), ALL, &hour(6));
    meet(&mut d, 0, 1, AT, &Allowed::default());
    assert_eq!(d[0].marks(), [""; 0]);
    assert_eq!(d[0].in_force(), [OLD, "Elena bills for the quarry."]);
}

const WEB: &str = "Farid owns billing for the quagga shop, says a page.";

impl Paired {
    /// A session that had read outside content writes the memory `n`, which
    /// replaces those of `replaces` once the owner has confirmed it.
    fn says_from_outside(&mut self, n: u64, replaces: &[u64], at: &str) {
        let link = |n: &u64| json!({"type": "supersedes", "target_id": m(*n), "note": null});
        let links: Vec<Value> = replaces.iter().map(link).collect();
        let record = memory(&json!({"id": m(n), "body": WEB, "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement", "links": links,
            "created": "2001-01-01T00:00:00+00:00", "updated": at}));
        let label = loads(&cps(
            &json!({"id": m(n), "door": "write", "tools": ["WebFetch"],
            "owner_lines": []})
            .to_string(),
        ));
        let Ok(PyValue::Dict(ref label)) = label else {
            panic!("a label")
        };
        let written = self.store.batch(&mut clock(at), None, |tx| {
            tx.put_memory(&record, Put::default())?;
            let call = EventCall {
                kind: &cps("outside_input"),
                session: None,
                best_effort: false,
                attempts: 1,
                deadline: None,
            };
            let mut warned = Vec::new();
            let joined = Ok(EventTransaction::Joined(tx));
            record_event(
                joined,
                &call,
                label,
                None,
                &mut |_: &[u32]| Vec::new(),
                &mut warned,
            )
            .expect("labelled");
            Ok::<_, RecordWriteError>(())
        });
        written.expect("written");
    }

    /// `bettermemory outside confirm`.
    fn confirms(&mut self, n: u64) {
        self.event("outside_confirmed", &json!({"id": m(n)}));
    }
}

/// A fact, one that replaced it, and one from the web that would replace that,
/// or the fact itself, once it is confirmed. Both devices know all three.
fn with_one_that_waits(name: &str, over: &[u64]) -> Vec<Paired> {
    let mut d = replaced(name, 2);
    d[0].says_from_outside(4, over, &hour(3));
    meets(&mut d, 0, 1);
    d
}

/// It replaces nothing on either device: the outdated fact stays out of force
/// there when what did replace it goes, whoever removes it, and the one that
/// waits after it.
#[test]
fn what_waits_for_the_owner_replaces_nothing_on_any_device() {
    for is_forgotten in [false, true] {
        for by in [0, 1] {
            let mut d = with_one_that_waits(&format!("waits-{is_forgotten}-{by}"), &[1]);
            for (n, at) in [(2, 4), (4, 5)] {
                match is_forgotten {
                    true => d[by].forgets(n, &hour(at)),
                    false => d[by].removes(n, &hour(at)),
                }
                assert_eq!(d[by].rows(), [format!("{} via {}", m(1), m(2))]);
                meets(&mut d, 0, 1);
                assert_eq!(d[1 - by].rows(), d[by].rows());
            }
        }
    }
}

/// A fact that holds does so when what waited to replace it is refused on the
/// other device.
#[test]
fn a_fact_holds_when_what_waited_is_refused_elsewhere() {
    for is_forgotten in [false, true] {
        let mut d = owner(&format!("waits-refused-{is_forgotten}"), 3);
        d[0].says(1, OLD, &[], &hour(1));
        d[0].says_from_outside(4, &[1], &hour(3));
        meets(&mut d, 0, 1);
        meets(&mut d, 1, 2);
        match is_forgotten {
            true => d[1].forgets(4, &hour(4)),
            false => d[1].removes(4, &hour(4)),
        }
        meets(&mut d, 0, 1);
        meets(&mut d, 1, 2);
        for one in &d {
            assert_eq!((one.in_force(), one.rows()), (vec![OLD.into()], vec![]));
        }
    }
}

/// Confirmed on one device it replaces on the other as well: the mark of an
/// outdated fact goes, and its removal leaves that one out again.
#[test]
fn what_is_confirmed_replaces_on_every_device() {
    for by in [0, 1] {
        let mut d = with_one_that_waits(&format!("waits-confirmed-{by}"), &[1]);
        d[0].removes(2, &hour(4));
        meets(&mut d, 0, 1);
        d[by].confirms(4);
        assert_eq!(d[by].rows(), [""; 0]);
        meets(&mut d, 0, 1);
        assert_eq!(d[1 - by].rows(), [""; 0]);
        d[1 - by].removes(4, &hour(6));
        meets(&mut d, 0, 1);
        for one in &d {
            assert_eq!(one.out(), [OLD]);
        }
    }
}

/// One that waits and was replaced in turn by a memory that does not is a step
/// on the way there, on the other device too.
#[test]
fn a_step_that_waits_counts_on_every_device() {
    let mut d = with_one_that_waits("waits-step", &[1]);
    d[0].removes(2, &hour(4));
    meets(&mut d, 0, 1);
    let end = "Mara owns billing for the quagga shop.";
    d[1].says(5, end, &[4], &hour(5));
    assert_eq!(d[1].rows(), [""; 0]);
    meets(&mut d, 0, 1);
    assert_eq!(d[0].rows(), [""; 0]);
    d[0].removes(5, &hour(6));
    meets(&mut d, 0, 1);
    for one in &d {
        let left = [m(1), m(4)].map(|id| format!("{id} via {}", m(5)));
        assert_eq!(one.rows(), left);
    }
}

/// A memory that is replaced once more moves to another project, and what the
/// owner had said of the first is true again there and then.
#[test]
fn a_move_puts_back_what_was_said_at_once() {
    let mut d = owner("out-move", 1);
    d[0].has_projects();
    for n in 1..=3 {
        d[0].is_of(n, "P902");
    }
    d[0].says(1, OLD, &[], &hour(1));
    d[0].says(2, NEW, &[1], &hour(2));
    d[0].says(3, "Mara owns billing for the quagga shop.", &[1], &hour(3));
    let word = [format!("{} via {}", m(1), m(2))];
    // While it is replaced, only the removed one says it.
    d[0].removes(2, &hour(4));
    assert_eq!(d[0].marks(), [""; 0]);
    d[0].is_of(3, "P901");
    assert_eq!(d[0].marks(), word);
    d[0].is_of(3, "P902");
    assert_eq!(d[0].marks(), [""; 0]);
    d[0].is_of(3, "P901");
    assert_eq!(d[0].marks(), word);
}

/// SplitMix64.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) % sides as u64) as usize
    }

    fn one(&mut self, of: &[u64]) -> Option<u64> {
        (!of.is_empty()).then(|| of[self.roll(of.len())])
    }
}

/// What an owner does to the facts on one device.
#[derive(Clone, Debug)]
enum Does {
    Says(u64, Vec<u64>),
    Removes(u64),
    Restores(u64),
    Forgets(u64),
    HoldsAgain(u64),
    Moves(u64, &'static str),
    /// The one of the two projects is one with the other, or they are apart.
    Joins(Option<[&'static str; 2]>),
    Renames(&'static str, usize),
    Opens(u64),
}

impl Paired {
    fn numbers(&self, sql: &str) -> Vec<u64> {
        let ids = self.texts(sql);
        (1..=99).filter(|n| ids.contains(&m(*n))).collect()
    }

    /// One thing an owner could do here now.
    fn could(&self, dice: &mut Dice, next: u64) -> Option<Does> {
        let active = self.numbers("SELECT id FROM memories");
        let removed = self.numbers("SELECT id FROM tombstones");
        let marked = self.numbers("SELECT record_id FROM returned");
        let some = |dice: &mut Dice, but: u64| -> Vec<u64> {
            let is_one = |n: &u64| *n != but && dice.roll(3) == 0;
            active.iter().copied().filter(is_one).take(2).collect()
        };
        let homed = self.numbers(
            "SELECT record_id FROM homes WHERE record_id IN (SELECT id FROM memories) \
             OR record_id IN (SELECT id FROM tombstones)",
        );
        Some(match dice.roll(18) {
            0..=3 => Does::Says(next, some(dice, next)),
            4 | 5 => {
                let one = dice.one(&active)?;
                Does::Says(one, some(dice, one))
            }
            6..=8 => Does::Removes(dice.one(&active)?),
            9 => Does::Restores(dice.one(&removed)?),
            10 => Does::Forgets(dice.one(&[active, removed].concat())?),
            11 => Does::HoldsAgain(dice.one(&marked)?),
            12..=14 => {
                let to = [ALL, QUARRY, ORCHARD][dice.roll(3)];
                Does::Moves(dice.one(&homed)?, to)
            }
            15 => {
                let joined = self.texts("SELECT id FROM projects WHERE merged_into IS NOT NULL");
                let ways = [[QUARRY, ORCHARD], [ORCHARD, QUARRY]];
                let way = ways[dice.roll(2)];
                // Nothing is said of a project that no memory is in.
                if joined.is_empty() && !self.is_used(way[0]) {
                    return None;
                }
                Does::Joins(joined.is_empty().then_some(way))
            }
            16 => {
                let one = [QUARRY, ORCHARD][dice.roll(2)];
                self.is_used(one)
                    .then(|| Does::Renames(one, dice.roll(3)))?
            }
            _ => Does::Opens(dice.one(&active)?),
        })
    }

    /// Would it forget a memory that replaces another only by its link, as it is
    /// in another project by now? A device that heard of neither the move nor the
    /// project takes the other one for replaced, and nothing is left to tell it.
    fn forgets_what_moved(&self, what: &Does) -> bool {
        let Does::Forgets(n) = what else {
            return false;
        };
        let at = |id: &str| {
            format!(
                "(SELECT coalesce(p.merged_into, h.project) FROM homes h \
                 LEFT JOIN projects p ON p.id = h.project WHERE h.record_id = {id})"
            )
        };
        let links = "SELECT source_id AS gone, target_id AS old FROM memory_links \
                     WHERE type = 'supersedes' UNION SELECT t.id, json_extract(l.value, \
                     '$.target_id') FROM tombstones t, json_each(t.links_json) l";
        let own = format!("'{}'", m(*n));
        let sql = format!(
            "SELECT old FROM ({links}) WHERE gone = {own} AND {} NOT IN ('global', {})",
            at(&own),
            at("old")
        );
        !self.texts(&sql).is_empty()
    }

    /// Would it say that a memory replaces one that replaced it?
    fn closes_a_circle(&self, what: &Does) -> bool {
        let Does::Says(n, replaces) = what else {
            return false;
        };
        let sql = "SELECT source_id FROM memory_links WHERE target_id = '{}'";
        let by = self.numbers(&sql.replace("{}", &m(*n)));
        replaces.iter().any(|one| by.contains(one))
    }

    /// With `homes` the memories are of so many projects, the first of which
    /// is none: what is said there holds in all.
    fn does(&mut self, what: &Does, at: &str, homes: Option<u64>) {
        match what {
            Does::Says(n, replaces) => {
                let is_new = self
                    .texts("SELECT record_id FROM homes")
                    .iter()
                    .all(|id| *id != m(*n));
                if let Some(homes) = homes.filter(|_| is_new) {
                    let project = [json!("global"), json!("P901"), json!("P902")]
                        [(n % homes) as usize]
                        .clone();
                    self.put(
                        "home",
                        &json!({"record_id": m(*n), "kind": "memory",
                        "project": project, "checkout": null, "rule": "caller",
                        "decided": "2001-01-01T00:00:00Z"}),
                    );
                }
                self.says(*n, &format!("fact {n} of the quagga"), replaces, at);
                // As `memory_update` does: who writes a text says that it holds.
                self.holds_again(*n, at);
            }
            Does::Removes(n) => self.removes(*n, at),
            Does::Restores(n) => self.restores(*n, at),
            Does::Forgets(n) => self.forgets(*n, at),
            Does::HoldsAgain(n) => {
                self.holds_again(*n, at);
            }
            Does::Moves(n, to) => self.moves(&m(*n), to, at),
            Does::Joins(Some([one, other])) => self.joins(one, Some(other), at),
            Does::Joins(None) => {
                for id in self.texts("SELECT id FROM projects WHERE merged_into IS NOT NULL") {
                    self.joins(&id, None, at);
                }
            }
            Does::Renames(id, n) => self.renames(id, &format!("name {n}"), at),
            Does::Opens(n) => self.event_at("show", &json!({"id": m(*n)}), at),
        }
    }
}

/// `BM_FORCE_HISTORIES` sets how many, and `BM_FORCE_FROM` the first.
fn histories() -> impl Iterator<Item = u64> {
    let set = |name: &str, or: u64| std::env::var(name).map_or(or, |n| n.parse().expect(name));
    let from = set("BM_FORCE_FROM", 0);
    from..from + set("BM_FORCE_HISTORIES", 6)
}

const STEPS: u32 = 24;

/// What the clock of the device `at` says at a step. In every other history
/// two of them are hours ahead.
fn minute(seed: u64, at: usize, step: u32) -> String {
    let ahead = if seed.is_multiple_of(2) {
        0
    } else {
        [0, 5, 2][at]
    };
    format!("2001-02-02T{ahead:02}:{step:02}:00+00:00")
}

/// An owner who goes from one device to another, and lets each hear of the
/// last one first, is told on every one what one device alone would say.
#[test]
fn devices_in_turn_say_what_one_device_would() {
    for seed in histories() {
        let mut dice = Dice(seed);
        let mut d = owner(&format!("out-turn-{seed}"), 3);
        let mut alone = owner(&format!("out-alone-{seed}"), 1).remove(0);
        d.iter_mut().for_each(Paired::has_projects);
        alone.has_projects();
        // Nothing is said of a project that no memory is in.
        for (n, project) in [(201, QUARRY), (202, ORCHARD)] {
            for one in [&mut d[0], &mut alone] {
                one.is_of(n, project);
                one.write(n, &format!("in {project}"));
            }
        }
        for other in [1, 2] {
            meets(&mut d, 0, other);
        }
        let (mut at, mut next) = (0, 1);
        let mut moved = BTreeSet::new();
        for step in 1..=STEPS {
            let to = dice.roll(3);
            if to != at {
                meets(&mut d, at, to);
                at = to;
                moved.clear();
            }
            let Some(does) = d[at].could(&mut dice, next) else {
                continue;
            };
            // Of two that replaced each other the one of the later date holds,
            // and with clocks apart that need not be the one said last.
            if seed % 2 == 1 && d[at].closes_a_circle(&does) {
                continue;
            }
            if d[at].forgets_what_moved(&does) {
                continue;
            }
            // What an edit takes back is weighed where the memory was before a
            // move that came with it.
            match &does {
                Does::Moves(n, _) => _ = moved.insert(*n),
                Does::Says(n, _) if moved.contains(n) => continue,
                _ => {}
            }
            let homes = Some(1 + 2 * (seed / 2 % 2));
            d[at].does(&does, &minute(seed, at, step), homes);
            alone.does(&does, &minute(seed, 0, step), homes);
            next += u64::from(matches!(does, Does::Says(n, _) if n == next));
            assert_eq!(
                d[at].in_force(),
                alone.in_force(),
                "{seed}/{step}: {does:?}"
            );
            assert_eq!(d[at].out(), alone.out(), "{seed}/{step}: {does:?}");
            assert_eq!(d[at].places(), alone.places(), "{seed}/{step}: {does:?}");
        }
        for to in (0..3).filter(|to| *to != at) {
            meets(&mut d, at, to);
            assert_eq!(d[to].in_force(), alone.in_force(), "{seed}");
            assert_eq!(d[to].places(), alone.places(), "{seed}");
        }
    }
}

/// Whatever they did apart, they agree once they have met.
#[test]
fn devices_apart_agree_on_what_holds() {
    for seed in histories() {
        let mut dice = Dice(seed ^ 0x5eed);
        let mut d = owner(&format!("out-apart-{seed}"), 3);
        d.iter_mut().for_each(Paired::has_projects);
        for step in 1..=STEPS {
            let at = dice.roll(3);
            if dice.roll(5) == 0 {
                meets(&mut d, at, (at + 1) % 3);
            }
            // Ids of its own, as each device mints them.
            let next = u64::from(step);
            if let Some(does) = d[at].could(&mut dice, next) {
                let homes = [None, Some(1), Some(3)][(seed / 2 % 3) as usize];
                d[at].does(&does, &minute(seed, at, step), homes);
            }
        }
        for [a, b] in [[0, 1], [1, 2], [2, 0], [0, 1]] {
            meets(&mut d, a, b);
        }
        assert_eq!(d[0].in_force(), d[2].in_force(), "{seed}");
        assert_eq!(d[0].marks(), d[2].marks(), "{seed}");
        assert_eq!(d[0].places(), d[2].places(), "{seed}");
    }
}
