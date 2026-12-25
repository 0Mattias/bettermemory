//! What the owner ruled on two memories that seemed to contradict each other
//! goes to the owner's other devices, which ask nobody again.
#![cfg(unix)]

mod common;

use bettermemory_core::json::loads;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::standing::body_sha256;
use bettermemory_core::store::exchange::{Allowed, Report};
use bettermemory_core::store::received::{Terms, Took};
use bettermemory_core::unicode::cps;
use common::brake::{meet, value};
use common::owner::{owner, LIMITS};
use common::paired::{m, provider, Paired, AT};
use serde_json::{json, Value};

const HALL: &str = "the kettle of the quagga is in the hall";
const ATTIC: &str = "the kettle of the quagga is in the attic";
const EARLY: &str = "2001-02-03T01:00:00+00:00";
const LATER: &str = "2001-02-03T02:00:00.5+00:00";

fn hash(text: &str) -> String {
    body_sha256(&cps(text)).expect("a hash")[..16].to_owned()
}

impl Paired {
    /// `ConflictQueue.resolve` on a pair, listed with `a` first.
    fn rules(&mut self, [a, b]: [u64; 2], status: &str, at: &str) {
        let body = |d: &Paired, n| {
            let body = format!("SELECT body FROM memories WHERE id = '{}'", m(n));
            d.texts(&body).remove(0)
        };
        let [body_a, body_b] = [a, b].map(|n| body(self, n));
        let pair = bettermemory_core::conflicts::pair_id(&cps(&m(a)), &cps(&m(b))).expect("a pair");
        let row = json!({"id": pair, "a_id": m(a), "b_id": m(b), "summary_a": body_a,
            "summary_b": body_b, "similarity": 0.9, "method": "jaccard", "detector": "polarity",
            "created": "2001-01-01T00:00:00+00:00", "status": status, "verdict_ts": at,
            "note": "two kettles", "verdict_hash_a": hash(&body_a),
            "verdict_hash_b": hash(&body_b)});
        let row = loads(&cps(&row.to_string())).expect("json");
        self.store
            .put_conflict(&row, None, &mut provider())
            .expect("ruled");
    }

    /// Each pair: what was ruled on it, and when.
    fn ruled(&self) -> Vec<String> {
        self.texts("SELECT status || ' ' || coalesce(verdict_ts, '') FROM conflicts ORDER BY id")
    }
}

/// `caller` calls `other`: both hold the same after it, and calling again
/// sends nothing and writes nothing.
fn meets(d: &mut [Paired], caller: usize, other: usize) -> [Report; 2] {
    let nobody = Allowed::default();
    let ends = meet(d, caller, other, AT, &nobody);
    assert!(ends[0].same && ends[1].same, "{ends:?}");
    assert_eq!(d[caller].heads(), d[other].heads());
    let logs = [caller, other].map(|at| d[at].log_rows());
    for [a, b] in [[caller, other], [other, caller]] {
        for end in meet(d, a, b, AT, &nobody) {
            assert!(end.same && end.sent.is_empty() && end.took.is_empty());
        }
    }
    assert_eq!(logs, [caller, other].map(|at| d[at].log_rows()));
    for at in [caller, other] {
        d[at].sound();
    }
    ends
}

fn both(name: &str, n: usize) -> Vec<Paired> {
    let mut d = owner(name, n);
    d[0].write(1, HALL);
    d[0].write(2, ATTIC);
    d
}

/// Whether the other device has the pair listed, or never saw it, and
/// whichever of the two is listed first.
#[test]
fn a_ruling_goes_with_its_pair() {
    for [a, b] in [[1, 2], [2, 1]] {
        for ruling in ["dismissed", "confirmed"] {
            for [caller, other] in [[0, 1], [1, 0]] {
                for is_listed in [false, true] {
                    let mut d = both(&format!("verdict-{a}-{ruling}-{caller}-{is_listed}"), 3);
                    if is_listed {
                        meets(&mut d, 0, 1);
                        d[1].rules([1, 2], "pending", EARLY);
                    }
                    d[0].rules([a, b], ruling, LATER);
                    meets(&mut d, caller, other);
                    meets(&mut d, 2, 1);
                    for one in &d {
                        let said = one.ruled().remove(0);
                        assert!(said.starts_with(ruling), "{said}");
                        let hashes = "SELECT a_id || verdict_hash_a FROM conflicts \
                                      UNION SELECT b_id || verdict_hash_b FROM conflicts";
                        let is = [m(1) + &hash(HALL), m(2) + &hash(ATTIC)];
                        assert_eq!(one.texts(hashes), is);
                    }
                }
            }
        }
    }
}

/// Two edits made apart are one pair on both devices, and one ruling on it
/// is enough.
#[test]
fn two_edits_made_apart_are_ruled_on_once() {
    let mut d = owner("verdict-apart", 3);
    d[0].write(1, "the kettle is somewhere");
    meets(&mut d, 0, 1);
    d[0].write(1, HALL);
    d[1].write(1, ATTIC);
    meets(&mut d, 0, 1);
    assert_eq!(d[1].ruled(), ["pending "]);
    let row = "SELECT a_id || ' ' || b_id FROM conflicts";
    let ids = d[0].texts(row).remove(0);
    let sql = format!(
        "SELECT body FROM memories WHERE id IN ('{}') ORDER BY id",
        ids.replace(' ', "', '")
    );
    assert_eq!(d[0].texts(&sql).len(), 2);
    let (a, b) = ids.split_once(' ').expect("two");
    let body = |id: &str| {
        let sql = format!("SELECT body FROM memories WHERE id = '{id}'");
        d[0].texts(&sql).remove(0)
    };
    let ruled = json!({"a": hash(&body(a)), "b": hash(&body(b))});
    let mut row: Value = {
        let sql = "SELECT json_object('id', id, 'a_id', a_id, 'b_id', b_id, 'summary_a', \
                   summary_a, 'summary_b', summary_b, 'similarity', similarity, 'method', method, \
                   'detector', detector, 'created', created) FROM conflicts";
        serde_json::from_str(&d[0].texts(sql).remove(0)).expect("json")
    };
    row["status"] = json!("dismissed");
    row["verdict_ts"] = json!(LATER);
    row["verdict_hash_a"] = ruled["a"].clone();
    row["verdict_hash_b"] = ruled["b"].clone();
    let row = loads(&cps(&row.to_string())).expect("json");
    d[0].store
        .put_conflict(&row, None, &mut provider())
        .expect("ruled");
    meets(&mut d, 1, 0);
    meets(&mut d, 1, 2);
    for one in &d {
        let said = one.ruled();
        assert!(
            said.len() == 1 && said[0].starts_with("dismissed"),
            "{said:?}"
        );
    }
}

#[test]
fn of_two_rulings_the_later_one_stands() {
    let cases = [
        (("dismissed", EARLY), ("confirmed", LATER), "confirmed"),
        (("confirmed", EARLY), ("dismissed", LATER), "dismissed"),
        (("confirmed", LATER), ("dismissed", LATER), "confirmed"),
    ];
    for (n, (one, other, stands)) in cases.into_iter().enumerate() {
        for [caller, answerer] in [[0, 1], [1, 0]] {
            let mut d = both(&format!("verdict-two-{n}-{caller}"), 2);
            meets(&mut d, 0, 1);
            d[0].rules([1, 2], one.0, one.1);
            d[1].rules([2, 1], other.0, other.1);
            meets(&mut d, caller, answerer);
            for one in &d {
                assert!(one.ruled()[0].starts_with(stands), "{:?}", one.ruled());
            }
        }
    }
}

/// The other memory of the pair comes after the ruling, or at another version:
/// one exchange is enough all the same.
#[test]
fn a_ruling_that_comes_before_its_other_text_is_taken() {
    for is_new in [false, true] {
        for [caller, other] in [[0, 1], [1, 0]] {
            let mut d = owner(&format!("verdict-before-{is_new}-{caller}"), 2);
            d[0].write(1, "the kettle is somewhere");
            if !is_new {
                d[0].write(2, ATTIC);
            }
            meets(&mut d, 0, 1);
            if !is_new {
                // Filed otherwise on the other device meanwhile.
                let mut row = common::brake::value(&d[1].gives(&Default::default()).memories[0])
                    ["content"]
                    .clone();
                row["id"] = json!(m(1));
                row["scopes"] = json!(["global", "kitchen"]);
                row["updated"] = json!("2001-02-03T00:30:00+00:00");
                let memory = common::bulk::memory(&row);
                d[1].store
                    .put_memory(&mut provider(), &memory, Default::default())
                    .expect("filed");
            }
            d[0].write(1, HALL);
            if is_new {
                d[0].write(2, ATTIC);
            }
            d[0].rules([1, 2], "dismissed", LATER);
            meets(&mut d, caller, other);
            assert!(
                d[1].ruled()[0].starts_with("dismissed"),
                "{is_new} {caller}"
            );
        }
    }
}

/// Only 100 go with one memory. The later one of a pair stands all the same.
#[test]
fn a_later_ruling_stands_among_many() {
    let mut d = owner("verdict-many", 2);
    for n in 1..=130 {
        d[0].write(n, &format!("kettle {n} of the quagga"));
    }
    meets(&mut d, 0, 1);
    for n in 1..=99 {
        d[0].rules([n, 130], "dismissed", EARLY);
    }
    for n in 2..=101 {
        d[1].rules([n, 130], "dismissed", EARLY);
    }
    d[0].rules([110, 130], "dismissed", EARLY);
    d[1].rules([110, 130], "confirmed", LATER);
    meets(&mut d, 0, 1);
    let sql = format!("SELECT status FROM conflicts WHERE a_id = '{}'", m(110));
    assert_eq!(d[1].texts(&sql), ["confirmed"]);
}

/// It is about the two texts, and none that came after them.
#[test]
fn a_ruling_on_other_texts_is_not_taken() {
    let mut d = both("verdict-other", 2);
    meets(&mut d, 0, 1);
    d[0].rules([1, 2], "dismissed", LATER);
    d[1].write(1, "the kettle of the quagga is broken");
    meets(&mut d, 0, 1);
    assert_eq!(d[1].ruled(), [""; 0]);
    // Nor one on a memory that is gone.
    let mut d = both("verdict-gone", 2);
    meets(&mut d, 0, 1);
    d[0].rules([1, 2], "dismissed", LATER);
    d[1].store
        .tombstone(&mut provider(), &m(2), "stale", None, None)
        .expect("removed");
    meets(&mut d, 0, 1);
    assert_eq!(d[1].ruled(), [""; 0]);
}

/// Nothing signs a ruling. A file that was written to rules on nothing.
#[test]
fn a_ruling_written_around_the_store_is_put_back() {
    let mut d = both("verdict-around", 2);
    d[0].rules([1, 2], "pending", EARLY);
    let forge = "UPDATE conflicts SET status = 'dismissed'";
    d[0].store.connection().execute_batch(forge).expect("sql");
    meets(&mut d, 0, 1);
    assert!(d[0].ruled()[0].starts_with("pending"));
    assert_eq!(d[1].ruled(), [""; 0]);
    // One that was taken out of the file is one all the same.
    d[0].rules([1, 2], "dismissed", LATER);
    let forge = "UPDATE conflicts SET status = 'pending', verdict_ts = NULL";
    d[0].store.connection().execute_batch(forge).expect("sql");
    meets(&mut d, 0, 1);
    for one in &d {
        assert!(one.ruled()[0].starts_with("dismissed"));
    }
}

#[test]
fn a_ruling_that_is_spelled_wrong_is_refused_whole() {
    let mut d = both("verdict-spelled", 2);
    d[0].rules([1, 2], "dismissed", LATER);
    let sent = d[0].gives(&Default::default());
    let is_it = |sent: &&PyValue| value(sent)["memory_id"] == m(2);
    let whole = value(sent.memories.iter().find(is_it).expect("sent"));
    let one = whole["beside"]["verdicts"][0].clone();
    assert_eq!(one["with"], m(1), "{whole}");
    let with = |name: &str, value: Value| {
        let mut wrong = one.clone();
        wrong[name] = value;
        json!({"verdicts": [wrong]})
    };
    let bad = [
        json!({"verdicts": []}),
        json!({"verdicts": one}),
        json!({"verdicts": [one, one]}),
        json!({"verdicts": [null]}),
        with("ruling", json!("pending")),
        with("ruling", json!(1)),
        with("with", json!("cf-1")),
        with("body", json!(hash(HALL).to_uppercase())),
        with("body", json!("")),
        with("said", json!(LATER)),
        with("said", json!("9999-01-01T00:00:00Z")),
        with("note", json!("two kettles")),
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
