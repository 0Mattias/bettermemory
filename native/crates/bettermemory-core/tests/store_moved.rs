//! A memory that its owner moved to another project, or made to hold in every
//! project, is there on the owner's other devices too, and of two such words the
//! later one stands on all of them.
#![cfg(unix)]

mod common;

use bettermemory_core::store::exchange::{Allowed, Report};
use bettermemory_core::store::writers::{Put, Relink};
use common::brake::{against, all, ask, give, meet, meet_by};
use common::bulk::{memory, Replay};
use common::moves::{ALL, ORCHARD, QUARRY};
use common::owner::{in_batches, owner, two};
use common::paired::{m, provider, Paired, AT};
use common::written::instant;
use rusqlite::Connection;
use serde_json::{json, Value};

/// The hour `h` of the day before the devices meet.
fn hour(h: u32) -> String {
    format!("2001-02-02T{h:02}:00:00+00:00")
}

/// `caller` calls `other`. Both have every memory in one place then, and calling
/// again sends nothing and writes nothing.
fn meets(d: &mut [Paired], caller: usize, other: usize) -> [Report; 2] {
    let nobody = Allowed::default();
    let ends = meet(d, caller, other, AT, &nobody);
    assert!(ends[0].same && ends[1].same, "{ends:?}");
    assert_eq!(d[caller].places(), d[other].places());
    assert_eq!(d[caller].heads(), d[other].heads());
    let logs = [caller, other].map(|at| d[at].log_rows());
    for [a, b] in [[caller, other], [other, caller]] {
        for end in meet(d, a, b, AT, &nobody) {
            assert!(end.same && end.sent.is_empty() && end.took.is_empty());
        }
    }
    assert_eq!(logs, [caller, other].map(|at| d[at].log_rows()));
    d[caller].sound();
    d[other].sound();
    ends
}

/// `n` devices with a checkout of two projects, under ids of their own, and
/// three memories of the first.
fn homed(name: &str, n: usize) -> Vec<Paired> {
    let mut d = owner(name, n);
    for (at, one) in d.iter_mut().enumerate() {
        one.has_clone(&ids(at)[0], "quarry", "01");
        one.has_clone(&ids(at)[1], "orchard", "02");
    }
    for n in 1..=3 {
        d[0].is_of(n, QUARRY);
        d[0].write(n, &format!("kettle {n}"));
    }
    for other in 1..n {
        meets(&mut d, 0, other);
    }
    d
}

/// The projects of the device `at`.
fn ids(at: usize) -> [String; 2] {
    match at {
        0 => [QUARRY.into(), ORCHARD.into()],
        _ => [format!("P{at}11"), format!("P{at}12")],
    }
}

fn versions(d: &Paired) -> Vec<String> {
    d.texts("SELECT id || memory_id FROM versions ORDER BY id")
}

#[test]
fn a_moved_memory_is_moved_on_every_device() {
    for ends in [[0, 1], [1, 0]] {
        let mut d = homed(&format!("moved-{}", ends[0]), 3);
        let was = versions(&d[1]);
        d[1].moves(&m(1), &ids(1)[1], &hour(2));
        d[1].moves(&m(2), ALL, &hour(3));
        meets(&mut d, ends[0], ends[1]);
        meets(&mut d, 2, 0);
        for one in &d {
            assert_eq!([1, 2, 3].map(|n| one.place(n)), ["orchard", ALL, "quarry"]);
            // No other version of any, and nobody checked it.
            assert_eq!(versions(one), was);
            let checked = "SELECT id FROM memories WHERE last_verified_at IS NOT NULL \
                           OR updated NOT LIKE '2001-01-01%'";
            assert_eq!(one.texts(checked), [""; 0]);
        }
        // And back again, from the device that heard of it last.
        d[2].moves(&m(2), &ids(2)[0], &hour(4));
        meets(&mut d, 1, 2);
        meets(&mut d, 0, 1);
        assert_eq!([0, 1, 2].map(|at| d[at].place(2)), ["quarry"; 3]);
    }
}

/// Of two that cross the later one stands, on a third as well, whoever hears of
/// which one first.
#[test]
fn of_two_moves_the_later_one_stands() {
    for (first, second, caller) in [(2, 3, 0), (3, 2, 1), (2, 3, 1), (3, 2, 0)] {
        let mut d = homed(&format!("moved-later-{first}-{caller}"), 3);
        d[0].moves(&m(1), ORCHARD, &hour(first));
        d[1].moves(&m(1), ALL, &hour(second));
        meets(&mut d, 0, 2);
        meets(&mut d, caller, 1 - caller);
        meets(&mut d, 2, 1);
        let stands = if first > second { "orchard" } else { ALL };
        assert_eq!([0, 1, 2].map(|at| d[at].place(1)), [stands; 3]);
    }
}

/// What is said knowing another word stands over it, though its clock is years
/// behind the other's, and it can be said again.
#[test]
fn a_move_after_one_from_the_future_stands() {
    let mut d = homed("moved-future", 3);
    d[1].moves(&m(1), ALL, "2031-01-01T00:00:00+00:00");
    meets(&mut d, 1, 0);
    d[0].moves(&m(1), ORCHARD, &hour(1));
    meets(&mut d, 1, 0);
    d[1].moves(&m(1), &ids(1)[0], &hour(1));
    meets(&mut d, 1, 2);
    meets(&mut d, 2, 0);
    assert_eq!([0, 1, 2].map(|at| d[at].place(1)), ["quarry"; 3]);
}

/// A device that was away and knows of no move does not undo it, though it
/// edited the memory since, removed it or put it back.
#[test]
fn a_device_that_was_away_undoes_no_move() {
    let mut d = homed("moved-away", 3);
    d[0].moves(&m(1), ORCHARD, &hour(1));
    d[0].moves(&m(2), ALL, &hour(1));
    meets(&mut d, 0, 1);
    d[2].write(1, "kettle 1, on the shelf");
    for n in [2, 3] {
        d[2].store
            .tombstone(&mut provider(), &m(n), "stale", None, None)
            .expect("removed");
    }
    d[2].store
        .restore(&mut provider(), &m(3), None, Relink::default())
        .expect("restored");
    meets(&mut d, 2, 1);
    meets(&mut d, 0, 2);
    for one in &d {
        assert_eq!([1, 2, 3].map(|n| one.place(n)), ["orchard", ALL, "quarry"]);
    }
    // One that is removed is moved as well.
    d[0].moves(&m(2), ORCHARD, &hour(2));
    meets(&mut d, 0, 2);
    assert_eq!(d[2].place(2), "orchard");
}

/// A memory that is forgotten on one device and moved on another is gone.
#[test]
fn a_move_brings_nothing_back() {
    for caller in [0, 1] {
        let mut d = homed(&format!("moved-gone-{caller}"), 3);
        d[0].store
            .forget(&mut provider(), &[m(1)], Relink::default(), None)
            .expect("forgotten");
        d[1].moves(&m(1), ALL, &hour(1));
        meets(&mut d, caller, 1 - caller);
        meets(&mut d, 1, 2);
        for one in &d {
            assert_eq!(one.place(1), "");
            assert_eq!(one.texts("SELECT id FROM memories").len(), 2);
        }
    }
}

/// It goes to a project the other device has not, which is made there once.
#[test]
fn a_project_comes_with_the_move() {
    let mut d = homed("moved-new", 2);
    d[0].has_clone("P903", "vineyard", "03");
    d[0].moves(&m(1), "P903", &hour(1));
    meets(&mut d, 1, 0);
    d[0].moves(&m(2), "P903", &hour(2));
    meets(&mut d, 1, 0);
    assert_eq!([1, 2].map(|n| d[1].place(n)), ["vineyard"; 2]);
    let made = d[1].texts("SELECT name FROM projects ORDER BY name");
    assert_eq!(made, ["orchard", "quarry", "vineyard"]);
}

/// A text that both changed apart leaves a copy, which goes where the memory
/// was moved.
#[test]
fn a_copy_is_where_its_memory_was_moved() {
    let mut d = homed("moved-copy", 3);
    d[0].moves(&m(1), ORCHARD, &hour(1));
    d[0].write(1, "the kettle is on the shelf");
    d[1].write(1, "the kettle is in the garden");
    meets(&mut d, 0, 1);
    meets(&mut d, 1, 2);
    for one in &d {
        let places = one.places();
        assert_eq!(places.len(), 4);
        let there = places.values().filter(|place| *place == "orchard");
        assert_eq!(there.count(), 2, "{places:?}");
    }
}

impl Paired {
    /// The memories that nothing keeps out of force in the project it is in.
    fn marks(&self) -> Vec<String> {
        self.texts("SELECT record_id || ' via ' || via FROM returned ORDER BY 1")
    }

    fn says(&mut self, n: u64, replaces: &[u64], at: &str) {
        let link = |n: &u64| json!({"type": "supersedes", "target_id": m(*n), "note": null});
        let links: Vec<Value> = replaces.iter().map(link).collect();
        let record = json!({"id": m(n), "body": format!("fact {n}"), "scopes": ["global"],
            "confidence": "high", "source": "explicit-statement", "links": links,
            "created": "2001-01-01T00:00:00+00:00", "updated": at});
        let mut clock = Replay::setup(instant(at));
        self.store
            .put_memory(&mut clock, &memory(&record), Put::default())
            .expect("put");
    }
}

/// A fact is replaced in one project alone. Where the two are parted, or the
/// one that replaced it is removed first, the device that hears of it says of the
/// fact what the one it was done on says.
#[test]
fn what_a_move_uncovers_is_uncovered_on_every_device() {
    for is_removed_first in [false, true] {
        for is_apart in [false, true] {
            let name = format!("moved-uncovered-{is_removed_first}-{is_apart}");
            let mut d = homed(&name, 2);
            for n in [4, 5, 6] {
                d[0].is_of(n, ORCHARD);
            }
            d[0].says(4, &[], &hour(1));
            d[0].says(5, &[4], &hour(2));
            d[0].says(6, &[5], &hour(3));
            meets(&mut d, 0, 1);
            if is_removed_first {
                d[0].store
                    .tombstone(
                        &mut Replay::setup(instant(&hour(4))),
                        &m(6),
                        "wrong",
                        None,
                        None,
                    )
                    .expect("removed");
            }
            if is_apart {
                meets(&mut d, 0, 1);
            }
            d[0].moves(&m(5), QUARRY, &hour(5));
            meets(&mut d, 1, 0);
            assert_eq!(d[0].marks(), d[1].marks());
            d[1].moves(&m(5), &ids(1)[1], &hour(6));
            meets(&mut d, 0, 1);
            assert_eq!(d[0].marks(), d[1].marks());
        }
    }
}

/// The line breaks anywhere: a memory is in the one project or the other, and
/// the next exchange settles it.
#[test]
fn a_broken_line_leaves_no_half_move() {
    let mut d = homed("moved-broken", 2);
    d[0].moves(&m(1), ORCHARD, &hour(1));
    d[0].moves(&m(2), ALL, &hour(1));
    d[1].moves(&m(3), &ids(1)[1], &hour(1));
    d[1].moves(&m(2), &ids(1)[1], &hour(2));
    let mut broke = 0;
    for bytes in (0..16_000).step_by(250) {
        let (a, b) = two(&mut d, 0, 1);
        broke += usize::from(in_batches(a, b, bytes, 700)[0].0.is_err());
        for one in &d {
            one.sound();
            assert_eq!(one.places().len(), 3);
        }
    }
    assert!(broke > 10, "{broke}");
    for one in &d {
        assert_eq!([1, 2, 3].map(|n| one.place(n)), ["orchard"; 3]);
    }
    meets(&mut d, 1, 0);
}

/// Where the store was written to by something else, the log says where the
/// memory is, and no other device hears of anything else.
#[test]
fn a_home_that_was_changed_around_the_store_is_put_back() {
    let mut d = homed("moved-around", 2);
    d[0].moves(&m(1), ORCHARD, &hour(1));
    meets(&mut d, 0, 1);
    let around = |d: &Paired, sql: &str| {
        let conn = Connection::open(&d.file).expect("open");
        conn.execute(sql, []).expect("written")
    };
    let sql = format!(
        "UPDATE homes SET project = 'global' WHERE record_id = '{}'",
        m(1)
    );
    around(&d[1], &sql);
    assert_eq!(d[1].place(1), ALL);
    meet(&mut d, 0, 1, AT, &Allowed::default());
    assert_eq!([0, 1].map(|at| d[at].place(1)), ["orchard"; 2]);
    // The same with its row on the log, which nobody without the key can write.
    let forge = format!(
        "UPDATE log SET payload = replace(payload, '{ORCHARD}', 'global') \
         WHERE kind = 'home_put' AND payload LIKE '%{}%' AND payload LIKE '%{ORCHARD}%'",
        m(1)
    );
    assert_eq!(around(&d[0], &forge), 1);
    around(&d[0], &sql);
    meet_by(&mut d, [0, 1], AT, &Allowed::default(), 1 << 20);
    assert_eq!(d[1].place(1), "orchard");
}

/// A word in any other shape is refused with the memory it comes with, and one
/// whose project is not described changes nothing.
#[test]
fn a_word_that_is_spelled_wrong_is_refused_whole() {
    let word = json!({"everywhere": false, "said": "2001-02-02T01:00:00Z",
        "tag": "0123456789abcdef"});
    let with = |field: &str, value: Value| {
        let mut word = word.clone();
        word[field] = value;
        word
    };
    let without = |field: &str| {
        let mut word = word.clone();
        word.as_object_mut().expect("fields").remove(field);
        word
    };
    let wrong = [
        with("everywhere", json!("no")),
        with("everywhere", Value::Null),
        with("said", json!("2001-02-02T01:00:00+01:00")),
        with("said", json!("2001-02-02 01:00")),
        with("said", json!("9999-12-31T01:00:00Z")),
        with("said", json!(5)),
        with("tag", json!("0123456789ABCDEF")),
        with("tag", json!("0123")),
        with("project", json!("/home/other/work")),
        without("everywhere"),
        without("said"),
        without("tag"),
        json!("orchard"),
        json!([]),
    ];
    let mut d = homed("moved-wrong", 1).remove(0);
    let mut refused = Vec::new();
    against(&mut d, |_, end| {
        let sent = all(end, 1).remove(0);
        for one in &wrong {
            let mut memory = sent.clone();
            memory["beside"] = json!({"home": one});
            refused.push(give(end, vec![memory]));
        }
    });
    assert_eq!(refused, vec![1; wrong.len()]);
    assert_eq!(d.place(1), "quarry");
    // One that is spelled right, in what says nothing of the project, of one
    // that is not there, or of another than the word.
    against(&mut d, |_, end| {
        let mut memory = all(end, 1).remove(0);
        memory["beside"] = json!({"home": word});
        for homes in [
            json!({}),
            json!({m(1): 0}),
            json!({m(1): null}),
            json!({m(1): "/x"}),
        ] {
            let sent = json!({"kind": "memories", "memories": [memory], "want": [],
                "projects": [], "homes": homes});
            ask(end, &sent);
        }
    });
    assert_eq!(d.place(1), "quarry");
    d.sound();
    // It says nothing of a memory that this store has not, and forgets none.
    d.store
        .forget(&mut provider(), &[m(2)], Relink::default(), None)
        .expect("forgotten");
    against(&mut d, |_, end| {
        let mut memory = all(end, 1).remove(0);
        memory["beside"] = json!({"home": word});
        memory["memory_id"] = json!(m(2));
        assert_eq!(give(end, vec![memory]), 1);
    });
    assert_eq!([1, 2].map(|n| d.place(n)), ["quarry", ""]);
}
