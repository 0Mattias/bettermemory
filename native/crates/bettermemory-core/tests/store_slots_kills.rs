//! What an edit says about when: of two memories with one key the one
//! changed last is current, so an edit that says nothing new must not make
//! an older one the current one, and a new text must never be dated before
//! the one it replaces.

mod common;

use bettermemory_core::records::Memory;
use bettermemory_core::store::create;
use bettermemory_core::store::open::{open_for_writing, WritableStore};
use bettermemory_core::store::record_reads::load_one;
use bettermemory_core::store::writers::Update;
use bettermemory_core::unicode::cps;
use common::bulk::{self, Replay};
use common::created::{fixed, fixture};
use common::opened;
use common::stores::{scratch, Scratch};
use common::written::{instant, ulid};
use serde_json::json;

const NOW: &str = "2001-02-03T04:00:00.500000+00:00";
const AHEAD: &str = "2001-02-03T05:00:00+00:00";

/// A store with one memory of `scopes`, changed at `updated`.
fn one(name: &str, scopes: &[&str], updated: &str) -> (Scratch, WritableStore) {
    let dir = scratch(&format!("slots-{name}"));
    let c = dir.0.join("c");
    create::create(&c, &c.join("keys"), &mut fixed(&fixture())).expect("create");
    let file = c.join("memory.sqlite");
    let mut store =
        open_for_writing(&file, &c.join("keys"), &opened::engine_provider()).expect("open");
    let record = json!({"id": ulid(1, "01M"), "body": "the kettle waits at the lid",
                        "scopes": scopes, "confidence": "high",
                        "source": "explicit-statement",
                        "created": "2001-01-01T00:00:00+00:00", "updated": updated});
    let setup = json!({"edit": "active", "records": [record]});
    bulk::setup(&setup, &mut store, instant(NOW));
    (dir, store)
}

fn stored(store: &WritableStore) -> Memory {
    load_one(store.connection(), &cps(&ulid(1, "01M"))).expect("there")
}

fn changed(store: &WritableStore) -> String {
    stored(store).fields.updated.isoformat()
}

fn edit(store: &mut WritableStore, says_the_same: bool, change: impl FnOnce(&mut Memory)) {
    let mut memory = stored(store);
    change(&mut memory);
    let update = Update {
        preserve_verification: says_the_same,
        ..Update::default()
    };
    store
        .update(&mut Replay::setup(instant(NOW)), &memory, update)
        .expect("updated");
}

#[test]
fn only_a_new_text_or_key_is_a_later_value() {
    let early = "2001-01-02T00:00:00+00:00";
    let (_dir, mut store) = one("same", &["key:kettle", "tea"], early);
    edit(&mut store, true, |m| {
        m.fields.scopes = vec![cps("key:kettle")]
    });
    assert_eq!(changed(&store), "2001-01-02T00:00:00.000001+00:00");
    let mut clock = Replay::setup(instant(NOW));
    clock.mono = std::iter::repeat_n(0.0, 100).collect();
    edit(&mut store, true, |m| {
        m.fields.scopes = ["key:kettle", "tea"].map(cps).to_vec();
    });
    let mut rename = |old: &str, new: &str| {
        store
            .rename_scope(&mut clock, &cps(old), &cps(new), true, None)
            .expect("renamed");
        changed(&store)
    };
    assert_eq!(rename("tea", "coffee"), "2001-01-02T00:00:00.000003+00:00");
    assert_eq!(rename("key:kettle", "key:pot"), NOW);
    let (_dir, mut store) = one("key", &["key:kettle"], early);
    edit(&mut store, true, |m| m.fields.scopes = vec![cps("key:pot")]);
    assert_eq!(changed(&store), NOW);
    let (_dir, mut store) = one("text", &["key:kettle"], early);
    edit(&mut store, false, |m| {
        m.fields.body = cps("it waits at the spout")
    });
    assert_eq!(changed(&store), NOW);
    let (_dir, mut store) = one("none", &["tea"], early);
    edit(&mut store, true, |_| {});
    assert_eq!(changed(&store), NOW);
}

/// The stored text can be from a device whose clock is ahead.
#[test]
fn a_new_text_is_never_dated_before_the_old_one() {
    for (scope, at) in [
        ("key:kettle", "2001-02-03T05:00:00.000001+00:00"),
        ("tea", NOW),
    ] {
        let (_dir, mut store) = one("ahead", &[scope], AHEAD);
        edit(&mut store, false, |m| {
            m.fields.body = cps("it waits at the spout")
        });
        assert_eq!(changed(&store), at, "{scope}");
    }
}

/// Each gets a new date where the key itself is renamed, so the value that
/// was changed last has to get the last one.
#[test]
fn a_renamed_key_keeps_its_later_value() {
    let (_dir, mut store) = one("order", &["key:kettle"], "2001-01-09T00:00:00+00:00");
    let older = json!({"id": ulid(2, "01M"), "body": "the kettle waits at the spout",
                       "scopes": ["key:kettle"], "confidence": "high",
                       "source": "explicit-statement",
                       "created": "2001-01-01T00:00:00+00:00",
                       "updated": "2001-01-02T00:00:00+00:00"});
    let setup = json!({"edit": "active", "records": [older]});
    bulk::setup(&setup, &mut store, instant(NOW));
    let mut clock = Replay::setup(instant(NOW));
    clock.mono = std::iter::repeat_n(0.0, 100).collect();
    let done = store
        .rename_scope(&mut clock, &cps("key:kettle"), &cps("key:pot"), true, None)
        .expect("renamed");
    assert_eq!(done.value.active, [2, 1].map(|n| cps(&ulid(n, "01M"))));
}
