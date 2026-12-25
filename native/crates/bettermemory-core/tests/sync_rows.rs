//! What a device signs about a memory: rows a stranger wrote, rows altered
//! on the way, a text put under another's version, and what two devices
//! hold after they settle.

use std::collections::{BTreeMap, BTreeSet};

use bettermemory_core::datetime::DateTime;
use bettermemory_core::json;
use bettermemory_core::pyvalue::PyValue;
use bettermemory_core::sync::device::DeviceKey;
use bettermemory_core::sync::devices::Devices;
use bettermemory_core::sync::history::{edit_id, merge_id, Fault, Version};
use bettermemory_core::sync::merge::{merge, Side, Whose};
use bettermemory_core::sync::rows::{Forget, Row, Rows, Salt, Unread};
use bettermemory_core::unicode;

fn key(n: u8) -> DeviceKey {
    DeviceKey::from_seed(&[n; 32])
}

fn id(n: u8) -> String {
    edit_id([n; 16])
}

fn salt(n: u8) -> Salt {
    Salt::from_hex(&format!("{n:02x}").repeat(64)).expect("a salt")
}

fn content(body: &str) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::str("body"), PyValue::str(body)),
        (PyValue::str("removed"), PyValue::Bool(false)),
    ])
}

/// The Mac (1), with the Hub (2) and Flight (3) on its list.
fn lab() -> Devices {
    let list = Devices::started(&key(1), "mac").expect("started");
    let list = list.with(&key(1), "hub", key(2).public()).expect("added");
    list.with(&key(1), "flight", key(3).public())
        .expect("added")
}

fn edit(by: u8, version: u8, parents: Vec<String>, body: &str) -> Row {
    let version_row = Version {
        id: id(version),
        parents,
        split_from: Vec::new(),
        restates: false,
        changes: 0,
    };
    let commitment = salt(version).commit(&content(body));
    Row::signed(&key(by), &id(100), version_row, commitment).expect("signed")
}

/// What `value` is after it was sent as text.
fn passed(value: &PyValue) -> PyValue {
    let text = json::canonical_payload(value).expect("text");
    json::loads(&unicode::cps(&text)).expect("read")
}

fn altered(value: &PyValue, from: &str, to: &str) -> PyValue {
    let text = json::canonical_payload(value).expect("text");
    assert!(text.contains(from), "{from} in {text}");
    json::loads(&unicode::cps(&text.replace(from, to))).expect("read")
}

#[test]
fn a_row_arrives_as_it_was_signed() {
    let row = edit(2, 1, vec![], "tea");
    assert_eq!(Row::read(&lab(), &passed(&row.sent())), Ok(row));
    let at = DateTime::from_isoformat(&unicode::cps("2026-12-22T01:02:03+00:00")).expect("time");
    let forget = Forget::signed(&key(2), &id(100), &at).expect("signed");
    let read = Forget::read(&lab(), &passed(&forget.sent()));
    assert_eq!(read, Ok(forget.clone()));
    assert_eq!(forget.at(), "2026-12-22T01:02:03Z");
}

/// Every field of a row is under its signature.
#[test]
fn an_altered_row_is_refused() {
    let row = edit(2, 2, vec![id(1)], "tea").sent();
    let hash = json::canonical_payload(row.get("body").expect("body")).expect("text");
    let hash = hash.split('"').nth(3).expect("the commitment").to_owned();
    for (from, to) in [
        (id(2), id(9)),
        (id(100), id(9)),
        (id(1), id(9)),
        (hash, "0".repeat(64)),
        (key(2).public().to_hex(), key(3).public().to_hex()),
        (
            "\"split_from\":[]".into(),
            format!("\"split_from\":[\"{}\"]", id(9)),
        ),
    ] {
        assert_eq!(
            Row::read(&lab(), &altered(&row, &from, &to)),
            Err(Unread::NotSigned),
            "{from}"
        );
    }
}

/// A forget says whether a prune made it, and nobody can take that out or put
/// it in.
#[test]
fn a_forget_of_a_prune_says_so() {
    let at = DateTime::from_isoformat(&unicode::cps("2026-12-22T01:02:03+00:00")).expect("time");
    let [asked, pruned] = [false, true].map(|is_pruned| {
        let signed = Forget::signed_as(&key(2), &id(100), &at, is_pruned).expect("signed");
        let read = Forget::read(&lab(), &passed(&signed.sent())).expect("read");
        assert_eq!(read, signed);
        assert_eq!(Forget::stored(&signed.row()), Some(signed.clone()));
        assert_eq!(
            (read.at(), read.is_pruned()),
            ("2026-12-22T01:02:03Z", is_pruned)
        );
        signed.sent()
    });
    for (sent, from, to) in [(asked, "03Z", "03Z prune"), (pruned, "03Z prune", "03Z")] {
        let read = Forget::read(&lab(), &altered(&sent, from, to));
        assert_eq!(read, Err(Unread::NotSigned));
    }
}

/// A forget is not made out of a version's signature, nor the other way.
#[test]
fn a_signature_counts_for_its_own_kind_of_row() {
    let row = edit(2, 1, vec![], "tea").sent();
    assert_eq!(Forget::read(&lab(), &row), Err(Unread::NotSigned));
}

/// A stranger's row is refused; a removed device's counts, because only a
/// listed device can have passed it on.
#[test]
fn only_a_device_that_was_listed_is_taken() {
    let stranger = edit(9, 1, vec![], "tea").sent();
    assert_eq!(Row::read(&lab(), &stranger), Err(Unread::Stranger));
    let without = lab().without(&key(1), "flight").expect("removed");
    let earlier = edit(3, 1, vec![], "tea");
    assert_eq!(Row::read(&without, &earlier.sent()), Ok(earlier));
}

/// A format or a field this build does not know is said to be that, and
/// never dropped without a word.
#[test]
fn a_newer_row_is_named_as_one() {
    let row = edit(2, 1, vec![], "tea").sent();
    let later = altered(&row, "\"format\":1", "\"format\":2");
    assert_eq!(Row::read(&lab(), &later), Err(Unread::Newer));
    let PyValue::Dict(body) = &row.get("body").expect("body") else {
        panic!("a dict")
    };
    let mut body = body.clone();
    body.push((PyValue::str("zone"), PyValue::str("new")));
    let body = PyValue::Dict(body);
    let signature = key(2).sign("version", &body).expect("signed");
    let more = PyValue::Dict(vec![
        (PyValue::str("body"), body),
        (PyValue::str("format"), PyValue::int(1)),
        (PyValue::str("signature"), PyValue::str(&signature)),
    ]);
    assert_eq!(Row::read(&lab(), &more), Err(Unread::Newer));
    let beside = altered(&row, "\"format\":1", "\"format\":1,\"note\":\"x\"");
    assert_eq!(Row::read(&lab(), &beside), Err(Unread::Newer));
    assert_eq!(
        Row::read(&lab(), &PyValue::str("row")),
        Err(Unread::Misshapen)
    );
}

/// What a forget keeps for good is an id, a time, a device and a signature,
/// and nowhere to put anything else.
#[test]
fn a_forget_holds_no_other_text() {
    let forget = |memory: &str, at: &str| {
        let body = PyValue::Dict(vec![
            (PyValue::str("at"), PyValue::str(at)),
            (
                PyValue::str("device"),
                PyValue::str(&key(2).public().to_hex()),
            ),
            (PyValue::str("memory_id"), PyValue::str(memory)),
        ]);
        let signature = key(2).sign("forget", &body).expect("signed");
        Forget::read(
            &lab(),
            &PyValue::Dict(vec![
                (PyValue::str("body"), body),
                (PyValue::str("format"), PyValue::int(1)),
                (PyValue::str("signature"), PyValue::str(&signature)),
            ]),
        )
    };
    assert!(forget(&id(1), "2026-12-22T01:02:03Z").is_ok());
    for (memory, at) in [
        (id(1), "the text"),
        (id(1), "2026-12-22T01:02:03"),
        (id(1), "2026-12-22 01:02:03Z"),
        ("the text".to_owned(), "2026-12-22T01:02:03Z"),
    ] {
        assert_eq!(forget(&memory, at), Err(Unread::Newer), "{memory} {at}");
    }
}

/// A device that passes a version on cannot put another text under it, and
/// a row alone, without its salt, tells no guess from the text.
#[test]
fn a_version_is_of_one_text() {
    let rows = Rows::of(&id(100), [edit(2, 1, vec![], "tea")]).expect("rows");
    assert!(rows.is_text(salt(1), &content("tea")));
    assert!(!rows.is_text(salt(1), &content("coffee")));
    assert!(!rows.is_text(salt(2), &content("tea")));
    let again = |n| salt(n).commit(&content("tea"));
    assert_ne!(again(1), again(2));
}

/// The commitment is HMAC-SHA256 of the canonical text under the salt, and
/// then of its state, as Python's `hmac` computes them, and the number of
/// removals and restores.
#[test]
fn a_commitment_is_what_another_implementation_makes() {
    let row = edit(2, 1, vec![], "tea").sent();
    let said = row.get("body").and_then(|b| b.get("commitment")).cloned();
    assert_eq!(
        said,
        Some(PyValue::str(concat!(
            "f2e183ceae809a4de1575e848f26fe63795ca9f9b90ad0ec3a3704c7d7a67979",
            "a49025e4da13e14470e21b85de88f3ef82afe55716061423b6a339f7367d46fa",
            "00000000"
        )))
    );
}

/// A removal under the salt of its text restates it, a merge in between or
/// not. One under another salt, or with another text, does not.
#[test]
fn a_removal_restates_its_text() {
    let of = |n: u8, parents: Vec<String>, under: u8, body: &str, removed: bool| {
        let version = Version {
            id: id(n),
            parents,
            split_from: vec![],
            restates: false,
            changes: 0,
        };
        let content = PyValue::Dict(vec![
            (PyValue::str("body"), PyValue::str(body)),
            (PyValue::str("removed"), PyValue::Bool(removed)),
        ]);
        let commitment = salt(under).commit(&content);
        Row::signed(&key(2), &id(100), version, commitment).expect("signed")
    };
    let text_of = |rows: Vec<Row>| {
        let rows = Rows::of(&id(100), rows).expect("rows");
        let history = rows.history();
        history.text_of(history.head()).to_owned()
    };
    let first = of(1, vec![], 1, "tea", false);
    let removed = of(2, vec![id(1)], 1, "tea", true);
    let restored = of(3, vec![id(2)], 1, "tea", false);
    assert_eq!(text_of(vec![first.clone(), removed.clone()]), id(1));
    assert_eq!(text_of(vec![first.clone(), removed, restored]), id(1));
    for other in [
        of(2, vec![id(1)], 2, "tea", true),
        of(2, vec![id(1)], 1, "coffee", true),
    ] {
        assert_eq!(text_of(vec![first.clone(), other]), id(2));
    }
    let merged = merge_id(&id(100), &id(4), &id(5));
    let merge = Version {
        id: merged.clone(),
        parents: vec![id(4), id(5)],
        split_from: vec![],
        restates: false,
        changes: 0,
    };
    let rows = vec![
        first,
        of(4, vec![id(1)], 4, "green tea", false),
        of(5, vec![id(1)], 5, "coffee", false),
        Row::signed(&key(2), &id(100), merge, None).expect("signed"),
        of(6, vec![merged], 4, "green tea", true),
    ];
    assert_eq!(text_of(rows), id(4));
}

/// The text less a link to a forgotten memory is no text of its own, though
/// it is under another salt. Its id is bound to what it says.
#[test]
fn a_text_that_lost_a_link_restates_it() {
    let rows = Rows::of(&id(100), [edit(2, 1, vec![], "tea, see 9")]).expect("rows");
    let row = rows
        .unlinked(&key(3), salt(7), &content("tea"))
        .expect("signed");
    let arrived = Row::read(&lab(), &passed(&row.sent())).expect("read");
    let first = edit(2, 1, vec![], "tea, see 9");
    let after = Rows::of(&id(100), [first.clone(), arrived]).expect("rows");
    let history = after.history();
    assert_eq!(history.head(), row.version().id);
    assert_eq!(history.text_of(history.head()), id(1));
    assert!(after.is_text(salt(7), &content("tea")));

    let other = salt(8).commit(&content("coffee"));
    let claimed = Row::signed(&key(3), &id(100), row.version().clone(), other).expect("signed");
    let after = Rows::of(&id(100), [first, claimed]).expect("rows");
    let history = after.history();
    assert_eq!(history.text_of(history.head()), history.head());
}

#[test]
fn a_merge_is_signed_without_a_text_and_an_edit_never() {
    let merged = Version {
        id: merge_id(&id(100), &id(2), &id(3)),
        parents: vec![id(2), id(3)],
        split_from: vec![],
        restates: false,
        changes: 0,
    };
    let text = salt(1).commit(&content("tea"));
    assert!(Row::signed(&key(1), &id(100), merged.clone(), None).is_ok());
    assert!(Row::signed(&key(1), &id(100), merged, text).is_err());
    let first = Version {
        id: id(1),
        parents: vec![],
        split_from: vec![],
        restates: false,
        changes: 0,
    };
    assert!(Row::signed(&key(1), &id(100), first, None).is_err());
}

/// Two rows for one edit: another text under the same id is refused, and so
/// is a row of another memory. The same text under another device's name is
/// a version that device signed again.
#[test]
fn one_id_is_one_edit() {
    let of = |rows: Vec<Row>| Rows::of(&id(100), rows).map(|_| ());
    let row = edit(2, 1, vec![], "tea");
    assert_eq!(of(vec![row.clone(), row.clone()]), Ok(()));
    assert_eq!(of(vec![row.clone(), edit(3, 1, vec![], "tea")]), Ok(()));
    assert_eq!(
        of(vec![row.clone(), edit(2, 1, vec![], "coffee")]),
        Err(Fault::TwoUnderOneId(id(1)))
    );
    assert_eq!(
        Rows::of(&id(101), [row]).map(|_| ()),
        Err(Fault::Misshapen(id(1)))
    );
}

fn as_side(rows: &Rows, of: u8) -> Side<'_> {
    Side {
        history: rows.history(),
        text: [of; 32],
        removed: false,
        outside: false,
    }
}

/// Two devices edit one memory apart, settle it apart, and hold rows a
/// third accepts: of the same versions, the winner's text under the first
/// memory and the other's under the split.
#[test]
fn two_devices_that_settle_hold_rows_a_third_accepts() {
    let first = edit(1, 1, vec![], "tea");
    let side = |by: u8, version: u8, body: &str| {
        let rows = [first.clone(), edit(by, version, vec![id(1)], body)];
        Rows::of(&id(100), rows).expect("rows")
    };
    let (mac, hub) = (side(1, 2, "green tea"), side(2, 3, "coffee"));
    let texts: BTreeMap<bool, (Salt, PyValue)> = BTreeMap::from([
        (true, (salt(2), content("green tea"))),
        (false, (salt(3), content("coffee"))),
    ]);
    let settle = |ours: &Rows, theirs: &Rows, by: u8, is_mac: bool| {
        let (a, b) = if is_mac { (2, 3) } else { (3, 2) };
        let done = merge(&as_side(ours, a), &as_side(theirs, b), &BTreeSet::new()).expect("merged");
        let rows = ours.settled(theirs, &done.history, &key(by)).expect("rows");
        let mac_won = (done.text == Whose::Ours) == is_mac;
        let split = done.split.expect("both kept");
        let lost = if split.text == Whose::Ours {
            ours
        } else {
            theirs
        };
        let copies = split.copies(|_| Ok::<_, Fault>(false));
        let copy = copies.expect("a history").remove(0);
        let split = lost.split_off(&copy, &key(by)).expect("split");
        for (rows, text) in [(&rows, &texts[&mac_won]), (&split, &texts[&!mac_won])] {
            assert!(rows.is_text(text.0, &text.1));
        }
        (rows, split)
    };
    let (on_mac, mac_split) = settle(&mac, &hub, 1, true);
    let (on_hub, hub_split) = settle(&hub, &mac, 2, false);
    assert_eq!(on_mac.history(), on_hub.history());
    assert_eq!(mac_split.history(), hub_split.history());
    for (mac, hub) in [(&on_mac, &on_hub), (&mac_split, &hub_split)] {
        let sent = mac.rows().chain(hub.rows());
        let read = sent.map(|r| Row::read(&lab(), &passed(&r.sent())).expect("taken"));
        let third = Rows::of(mac.history().memory_id(), read).expect("one history");
        assert_eq!(third.history(), mac.history());
    }
}
