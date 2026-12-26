//! What an owner says of a project later, that it has another name or is one
//! with another project, is so on the owner's other devices too, where these
//! have checkouts of their own.
#![cfg(unix)]

mod common;

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

use bettermemory_core::store::exchange::{Allowed, Report};
use bettermemory_core::store::writers::Relink;
use common::brake::{against, answers, ask, meet};
use common::moves::{ALL, ORCHARD, QUARRY};
use common::owner::{in_batches, owner, two};
use common::paired::{m, provider, Paired, AT};
use serde_json::{json, Value};

/// The hour `h` of the day before the devices meet.
fn hour(h: u32) -> String {
    format!("2001-02-02T{h:02}:00:00+00:00")
}

/// `caller` calls `other`. Both have every memory in one project then, of one
/// name, and calling again sends nothing and writes nothing.
fn meets(d: &mut [Paired], caller: usize, other: usize) -> [Report; 2] {
    let nobody = Allowed::default();
    let ends = meet(d, caller, other, AT, &nobody);
    assert!(ends[0].same && ends[1].same, "{ends:?}");
    assert_eq!(d[caller].places(), d[other].places());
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

/// The projects of the device `at`, the quarry's first.
fn ids(at: usize) -> [String; 2] {
    match at {
        0 => [QUARRY.into(), ORCHARD.into()],
        _ => [format!("P{at}11"), format!("P{at}12")],
    }
}

/// `n` devices with a checkout of both, and a memory in each.
fn homed(name: &str, n: usize) -> Vec<Paired> {
    let mut d = owner(name, n);
    for (at, one) in d.iter_mut().enumerate() {
        one.has_clone(&ids(at)[0], "quarry", "01");
        one.has_clone(&ids(at)[1], "orchard", "02");
    }
    for (n, project) in [(1, QUARRY), (2, ORCHARD), (3, ALL)] {
        d[0].is_of(n, project);
        d[0].write(n, &format!("kettle {n}"));
    }
    for other in 1..n {
        meets(&mut d, 0, other);
    }
    d
}

impl Paired {
    fn in_each(&self) -> [String; 2] {
        [self.place(1), self.place(2)]
    }

    fn projects(&self) -> Vec<String> {
        self.texts("SELECT name FROM projects WHERE merged_into IS NULL ORDER BY name")
    }

    /// The words that it keeps.
    fn said(&self) -> Vec<String> {
        self.texts("SELECT payload FROM log WHERE kind = 'project_said' ORDER BY seq")
    }
}

#[test]
fn a_new_name_is_the_name_on_every_device() {
    for ends in [[0, 1], [1, 0]] {
        let mut d = homed(&format!("named-{}", ends[0]), 3);
        d[1].renames(&ids(1)[0], "the pit", &hour(1));
        meets(&mut d, ends[0], ends[1]);
        meets(&mut d, 2, 0);
        for one in &d {
            assert_eq!(one.in_each(), ["the pit", "orchard"]);
            assert_eq!(one.projects(), ["orchard", "the pit"]);
        }
        // The path of no device goes with it, nor the id of a project there.
        let sent: Value = serde_json::from_str(&d[2].said()[0]).expect("json");
        let mut fields: Vec<&String> = sent.as_object().expect("fields").keys().collect();
        fields.sort();
        assert_eq!(fields, ["here", "known", "name", "said", "tag"]);
    }
}

/// Of two names the one that was given later stands, and one that is given
/// after another was heard of, by a clock that is behind.
#[test]
fn of_two_names_the_later_one_stands() {
    for caller in [0, 1] {
        let mut d = homed(&format!("named-later-{caller}"), 3);
        d[0].renames(QUARRY, "the pit", &hour(3));
        d[1].renames(&ids(1)[0], "the hole", &hour(2));
        meets(&mut d, 1, 2);
        meets(&mut d, caller, 1 - caller);
        meets(&mut d, 2, 0);
        for one in &d {
            assert_eq!(one.in_each()[0], "the pit");
        }
        d[2].renames(&ids(2)[0], "the lake", &hour(1));
        meets(&mut d, caller, 2);
        meets(&mut d, 0, 1);
        for one in &d {
            assert_eq!(one.in_each()[0], "the lake");
        }
    }
}

/// Two that are made one are one on the other devices, with what is written
/// there in either after it, and two again when they are parted.
#[test]
fn two_that_are_joined_are_one_on_every_device() {
    for ends in [[0, 1], [1, 0]] {
        let mut d = homed(&format!("joined-{}", ends[0]), 3);
        d[0].joins(QUARRY, Some(ORCHARD), &hour(1));
        meets(&mut d, ends[0], ends[1]);
        meets(&mut d, 1, 2);
        for one in &d {
            assert_eq!(one.in_each(), ["orchard", "orchard"]);
            assert_eq!(one.projects(), ["orchard"]);
            assert_eq!(one.place(3), ALL);
        }
        // The checkout there is still of the one it was made for.
        d[2].is_of(4, &ids(2)[0]);
        d[2].write(4, "kettle 4");
        meets(&mut d, 2, 0);
        assert_eq!(d[0].place(4), "orchard");
        d[1].joins(&ids(1)[0], None, &hour(2));
        meets(&mut d, ends[1], ends[0]);
        meets(&mut d, 1, 2);
        for one in &d {
            assert_eq!(one.in_each(), ["quarry", "orchard"]);
        }
    }
}

/// Each made the two one, in another way round: they are one, with the name
/// that was meant last, and parted by either everywhere.
#[test]
fn two_ways_of_joining_come_to_one() {
    for (first, second) in [(1, 2), (2, 1)] {
        for caller in [0, 1] {
            let mut d = homed(&format!("joined-both-{first}-{caller}"), 3);
            d[0].joins(QUARRY, Some(ORCHARD), &hour(first));
            let [quarry, orchard] = ids(1);
            d[1].joins(&orchard, Some(&quarry), &hour(second));
            meets(&mut d, caller, 1 - caller);
            meets(&mut d, 2, caller);
            let name = if first > second { "orchard" } else { "quarry" };
            for one in &d {
                assert_eq!(one.in_each(), [name, name]);
            }
            let part = d[1].texts("SELECT id FROM projects WHERE merged_into IS NOT NULL");
            d[1].joins(&part[0], None, &hour(3));
            meets(&mut d, 1, 2);
            meets(&mut d, 0, 2);
            for one in &d {
                assert_eq!(one.in_each(), ["quarry", "orchard"]);
            }
        }
    }
}

/// A device that was away and joined them before they were parted elsewhere
/// does not join them again, and one that did so after it does.
#[test]
fn a_device_that_was_away_undoes_no_later_word() {
    for (joined, name) in [(1, "quarry"), (4, "orchard")] {
        let mut d = homed(&format!("joined-away-{joined}"), 3);
        d[0].joins(QUARRY, Some(ORCHARD), &hour(2));
        d[0].renames(ORCHARD, "the trees", &hour(2));
        d[0].renames(ORCHARD, "orchard", &hour(3));
        meets(&mut d, 0, 1);
        d[0].joins(QUARRY, None, &hour(3));
        meets(&mut d, 0, 1);
        let [quarry, orchard] = ids(2);
        d[2].joins(&quarry, Some(&orchard), &hour(joined));
        d[2].renames(&orchard, "the wood", &hour(joined.min(2)));
        meets(&mut d, 2, 1);
        meets(&mut d, 1, 0);
        for one in &d {
            assert_eq!(one.in_each(), [name, "orchard"]);
        }
    }
}

/// A new device has the projects as they are by now, and hears of what is said
/// after that.
#[test]
fn a_new_device_has_them_as_they_are() {
    let mut d = homed("joined-new", 2);
    d.extend(owner("joined-new-third", 3).drain(2..));
    let mut list = d[0].list();
    for (at, name) in [(1, "d1"), (2, "d2")] {
        list = list
            .with(&d[0].key, name, d[at].key.public())
            .expect("added");
    }
    d[0].joins(QUARRY, Some(ORCHARD), &hour(1));
    d[0].renames(ORCHARD, "the trees", &hour(1));
    for one in &mut d {
        one.store
            .keep_devices(&mut common::paired::provider(), &list, None)
            .expect("kept");
    }
    meets(&mut d, 2, 0);
    assert_eq!(d[2].projects(), ["the trees"]);
    d[0].renames(ORCHARD, "the wood", &hour(2));
    meets(&mut d, 0, 1);
    meets(&mut d, 1, 2);
    assert_eq!(d[2].projects(), ["the wood"]);
}

/// Nothing is said of a project that no memory is in, until one is.
#[test]
fn an_empty_project_is_no_other_devices_concern() {
    let mut d = homed("joined-empty", 2);
    d[0].has_project("P907", "secret plans");
    d[0].renames("P907", "very secret plans", &hour(1));
    meets(&mut d, 0, 1);
    assert_eq!([d[0].said().len(), d[1].said().len()], [0, 0]);
    d[0].is_of(4, "P907");
    d[0].write(4, "kettle 4");
    meets(&mut d, 0, 1);
    assert_eq!(d[1].place(4), "very secret plans");
}

/// The line breaks anywhere: the two are one or they are not, and the next
/// exchange settles it.
#[test]
fn a_broken_line_leaves_them_whole() {
    let mut d = homed("joined-broken", 2);
    d[0].joins(QUARRY, Some(ORCHARD), &hour(1));
    d[1].renames(&ids(1)[1], "the trees", &hour(1));
    let mut broke = 0;
    for bytes in (0..14_000).step_by(200) {
        let (a, b) = two(&mut d, 0, 1);
        broke += usize::from(in_batches(a, b, bytes, 700)[0].0.is_err());
        for one in &d {
            one.sound();
            assert_eq!(one.places().len(), 3);
        }
    }
    assert!(broke > 10, "{broke}");
    for one in &d {
        assert_eq!(one.in_each(), ["the trees"; 2]);
    }
    meets(&mut d, 1, 0);
}

/// A listed device says nothing of the projects in another shape, names none by
/// a file, and gives none a name that would be read as anything else.
#[test]
fn a_listed_device_says_it_as_it_is_spelled() {
    let mut d = homed("joined-listed", 1).remove(0);
    let mut known = String::new();
    against(&mut d, |_, end| {
        let sent = common::brake::ask(
            end,
            &json!({"kind": "memories", "memories": [], "want": [m(1)]}),
        );
        let at = sent["homes"][m(1)].as_u64().expect("a place") as usize;
        let name = &sent["projects"][at]["known"][0];
        name.as_str().expect("a name").clone_into(&mut known);
    });
    let name = json!({"known": [known], "name": "the pit",
        "said": "2001-02-02T01:00:00Z", "tag": "0123456789abcdef"});
    let with = |field: &str, value: Value| {
        let mut word = name.clone();
        word[field] = value;
        word
    };
    let one = |is: Value, with: Value| {
        json!({"known": [known], "one": is, "with": with,
            "said": "2001-02-02T01:00:00Z", "tag": "0123456789abcdef"})
    };
    let said = |word: &Value| {
        json!({"kind": "beside", "days": {}, "projects": [],
            "said": [{"of": null, "waits": false, "with": null, "word": word}]})
    };
    for wrong in [
        with("name", json!("")),
        with("name", json!("a\u{202e}b")),
        with("name", json!("x".repeat(1001))),
        with("name", json!(5)),
        with("known", json!([])),
        with("known", json!([QUARRY])),
        with("known", json!(["/home/other/work"])),
        with("known", json!(vec![known.clone(); 33])),
        with("said", json!("2001-02-02")),
        with("tag", json!("x")),
        with("here", json!(QUARRY)),
        with("folder", json!("/home/other")),
        with("one", json!(true)),
        one(json!(true), json!([])),
        one(json!(1), json!([known])),
        one(json!(true), json!(["/home/other"])),
        json!("the pit"),
    ]
    .iter()
    {
        assert_eq!(
            answers(&mut d, &said(wrong))["kind"],
            json!("stop"),
            "{wrong}"
        );
        assert_eq!(d.said(), [""; 0], "{wrong}");
    }
    // One of a project that is not here is kept, and changes none.
    let stranger = known.replace(&known[5..69], &"ab".repeat(32));
    against(&mut d, |_, end| {
        for word in [
            with("known", json!([stranger])),
            one(json!(true), json!([stranger])),
            one(json!(false), json!([stranger])),
            one(json!(true), json!([known])),
        ] {
            assert_eq!(ask(end, &said(&word))["kind"], json!("beside"));
        }
    });
    assert_eq!(d.in_each(), ["quarry", "orchard"]);
    against(&mut d, |_, end| {
        for _ in 0..3 {
            assert_eq!(ask(end, &said(&name))["kind"], json!("beside"));
        }
    });
    assert_eq!(d.in_each(), ["the pit", "orchard"]);
    let named = d.said();
    let of_it = |row: &&String| row.contains("the pit") && row.contains(QUARRY);
    let named = named.iter().filter(of_it);
    assert_eq!(named.count(), 1);
    d.sound();
}

/// One that always has a later word is left in the end.
#[test]
fn words_without_an_end_are_left() {
    let mut d = homed("joined-endless", 1).remove(0);
    let word = |n: usize, at: usize| {
        let known = format!("sync:{}:{n:032x}", "ab".repeat(32));
        let word = json!({"known": [known], "name": "the pit", "tag": "0123456789abcdef",
            "said": format!("2001-02-02T01:00:{at:02}Z")});
        json!({"of": null, "waits": false, "with": null, "word": word})
    };
    let mut taken = 0;
    let ended = catch_unwind(AssertUnwindSafe(|| {
        against(&mut d, |_, end| loop {
            let words: Vec<Value> = (0..500).map(|n| word(n, taken)).collect();
            let said = json!({"kind": "beside", "days": {}, "projects": [], "said": words});
            if ask(end, &said)["kind"] == json!("stop") {
                resume_unwind(Box::new(()));
            }
            taken += 1;
            assert!(taken < 10, "it takes them all");
        })
    }));
    assert!(ended.is_err());
    assert_eq!(taken, 4);
}

/// Three devices make three projects one at one time, each another two of them,
/// round in a circle. They are one everywhere, and the devices come to rest.
#[test]
fn a_circle_is_one_project() {
    for hours in [[1, 2, 3], [3, 1, 2], [2, 3, 1]] {
        let name = format!("joined-circle-{}", hours[0]);
        let mut d = homed(&name, 3);
        let id = |at: usize| format!("P{at}13");
        for (at, one) in d.iter_mut().enumerate() {
            one.has_clone(&id(at), "vineyard", "03");
        }
        d[0].is_of(4, &id(0));
        d[0].write(4, "kettle 4");
        meets(&mut d, 0, 1);
        meets(&mut d, 0, 2);
        for (at, one) in d.iter_mut().enumerate() {
            let [quarry, orchard] = ids(at);
            let all = [quarry, orchard, id(at)];
            one.joins(&all[at], Some(&all[(at + 1) % 3]), &hour(hours[at]));
        }
        let nobody = Allowed::default();
        for (a, b) in [(0, 1), (1, 2), (2, 0), (0, 1), (1, 2)] {
            assert!(meet(&mut d, a, b, AT, &nobody)[0].same);
        }
        let logs = [0, 1, 2].map(|at| d[at].log_rows());
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            assert!(meet(&mut d, a, b, AT, &nobody)[0].same);
        }
        assert_eq!(logs, [0, 1, 2].map(|at| d[at].log_rows()));
        for one in &d {
            assert_eq!(one.place(1), one.place(2), "{hours:?}");
            assert_eq!(one.place(1), one.place(4), "{hours:?}");
            one.sound();
        }
        println!("{hours:?}: {:?}", [0, 1, 2].map(|at| d[at].place(1)));
    }
}

/// A device that has a clone of a project of which no memory came to it hears
/// what was said of that all the same, and a clone made later is told of it
/// with the next sync.
#[test]
fn a_clone_that_no_memory_came_to_is_told_as_well() {
    for is_later in [false, true] {
        let mut d = owner(&format!("joined-clone-{is_later}"), 3);
        for (at, one) in d.iter_mut().enumerate() {
            one.has_clone(&ids(at)[1], "orchard", "02");
            if at == 0 || !is_later {
                one.has_clone(&ids(at)[0], "quarry", "01");
            }
        }
        d[0].is_of(1, QUARRY);
        d[0].write(1, "kettle 1");
        d[0].renames(QUARRY, "the pit", &hour(1));
        d[0].joins(QUARRY, Some(ORCHARD), &hour(2));
        d[0].renames(ORCHARD, "the trees", &hour(3));
        meets(&mut d, 0, 1);
        d[0].store
            .forget(&mut provider(), &[m(1)], Relink::default(), None)
            .expect("forgotten");
        meets(&mut d, 0, 2);
        if is_later {
            assert_eq!(d[2].projects(), ["the trees"]);
            d[2].has_clone(&ids(2)[0], "quarry", "01");
        }
        d[2].is_of(4, &ids(2)[0]);
        d[2].write(4, "kettle 4");
        meets(&mut d, 2, 1);
        meets(&mut d, 0, 2);
        meets(&mut d, 1, 2);
        for one in &d {
            assert_eq!(one.place(4), "the trees", "{is_later}");
        }
    }
}

/// Two are parted by a clock that is ahead, and then joined the other way round
/// by one that is behind, where that was heard of.
#[test]
fn a_join_after_a_parting_from_the_future_stands() {
    let mut d = homed("joined-ahead", 3);
    d[0].joins(QUARRY, Some(ORCHARD), &hour(1));
    meets(&mut d, 0, 1);
    d[1].joins(&ids(1)[0], None, &hour(20));
    meets(&mut d, 1, 2);
    let [quarry, orchard] = ids(2);
    d[2].joins(&orchard, Some(&quarry), &hour(2));
    meets(&mut d, 2, 1);
    meets(&mut d, 1, 0);
    for one in &d {
        assert_eq!(one.in_each(), ["quarry", "quarry"]);
    }
}

/// Two were made one and parted again on a device where no memory was in them,
/// so that nobody heard of it. An earlier word from another device joins them no
/// more.
#[test]
fn what_nobody_heard_of_counts_when_another_speaks_of_it() {
    for caller in [0, 1] {
        let mut d = owner(&format!("joined-unheard-{caller}"), 2);
        for (at, one) in d.iter_mut().enumerate() {
            one.has_clone(&ids(at)[0], "quarry", "01");
            one.has_clone(&ids(at)[1], "orchard", "02");
        }
        let [quarry, orchard] = ids(1);
        d[1].joins(&orchard, Some(&quarry), &hour(1));
        d[1].joins(&orchard, None, &hour(5));
        d[0].is_of(1, QUARRY);
        d[0].write(1, "kettle 1");
        d[0].joins(QUARRY, Some(ORCHARD), &hour(3));
        meets(&mut d, caller, 1 - caller);
        for one in &d {
            assert_eq!(one.place(1), "quarry");
        }
    }
}

/// Two are parted where one of them has no memory, so that its names were never
/// told. The device that hears of it, with a checkout of its own, had them as
/// one.
#[test]
fn a_parting_from_one_whose_names_were_never_told_is_heard() {
    for caller in [1, 2] {
        let mut d = owner(&format!("joined-untold-{caller}"), 3);
        for (at, one) in d.iter_mut().enumerate() {
            one.has_clone(&ids(at)[0], "quarry", "01");
            one.has_clone(&ids(at)[1], "orchard", "02");
        }
        d[0].is_of(1, QUARRY);
        d[0].write(1, "kettle 1");
        meets(&mut d, 0, 1);
        meets(&mut d, 0, 2);
        d[0].joins(QUARRY, Some(ORCHARD), &hour(3));
        meets(&mut d, 0, 2);
        assert_eq!(d[2].place(1), "orchard");
        let [quarry, orchard] = ids(1);
        d[1].joins(&quarry, Some(&orchard), &hour(4));
        d[1].joins(&quarry, None, &hour(5));
        meets(&mut d, caller, 3 - caller);
        assert_eq!([1, 2].map(|at| d[at].place(1)), ["quarry", "quarry"]);
        meets(&mut d, 0, 1);
        assert_eq!(d[0].place(1), "quarry");
    }
}
