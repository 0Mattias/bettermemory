//! Cases a plausible wrong `handler_update_edit` fails: the gates run in
//! the reference's order and stop at the first refusal, the shrink is a
//! strict `<` in code points, the control-token kinds are deduplicated in
//! first-seen order, the self-link is refused before the cap and the cap
//! is read after the loop, `_row` is the first key, the unhashable link
//! type is a `TypeError` (also inside a tuple), a datetime or a path is
//! named and spelled as the reference does, and `asking` is not read when an earlier
//! conjunct is false.

mod common;

use bettermemory_core::datetime::DateTime;
use bettermemory_core::handler_update::{Acknowledge, BodyEdit};
use bettermemory_core::handler_update_edit::{
    asks_standing, control_token_gate, gate_body_edit, new_category, new_links, parse_link,
    truncation_gate, ROW,
};
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::records::{Category, Confidence, Memory};
use bettermemory_core::standing_guard::GuardDeps;
use bettermemory_core::tool_handlers::Failure;
use bettermemory_core::unicode::cps;
use common::handler_update::record;

const R: &str = "01M8A000000000000000000000";

fn mem(body: &str) -> Memory {
    record(R, body, &["global"], Confidence::High, Vec::new())
}

fn key(v: &PyValue, k: &str) -> PyValue {
    v.get(k)
        .cloned()
        .unwrap_or_else(|| panic!("no key {k} in {v:?}"))
}

fn status(edit: &BodyEdit) -> Option<String> {
    edit.refusal.as_ref().map(|r| match &key(r, "status") {
        PyValue::Str(s) => String::from_utf32_lossy(s),
        other => panic!("{other:?}"),
    })
}

trait Lossy {
    fn from_utf32_lossy(s: &[u32]) -> String;
}
impl Lossy for String {
    fn from_utf32_lossy(s: &[u32]) -> String {
        s.iter().filter_map(|&c| char::from_u32(c)).collect()
    }
}

fn gate(body: &str, old: &str, cat: Option<Category>, ack: Acknowledge) -> BodyEdit {
    gate_body_edit::<()>(&mem(old), Some(&cps(body)), &[], cat, ack).expect("the detectors answer")
}

/// A `key:<name>` slot holds a value replaced in place: what is true only
/// now passes there, and nothing else does.
#[test]
fn a_slot_lifts_the_transient_gate_alone() {
    let gate = |body: &str, scope: &str| {
        let (old, scopes) = (mem(LONG), [cps("tools"), cps(scope)]);
        gate_body_edit::<()>(
            &old,
            Some(&cps(body)),
            &scopes,
            None,
            Acknowledge::default(),
        )
        .expect("the detectors answer")
        .refusal
    };
    let now = "The build is currently red.";
    assert!(gate(now, "key:build").is_none());
    for scope in ["key:", "keys:build", "Key:build", "projects:key"] {
        assert!(gate(now, scope).is_some(), "{scope}");
    }
    assert!(gate(&format!("Currently {AWS} is in use."), "key:build").is_some());

    let (tools, key) = ([cps("tools")], [cps("key:build")]);
    for (had, new) in [
        (Category::Fact, Some(Category::Hunch)),
        (Category::Fact, Some(Category::Ambient)),
        (Category::Hunch, None),
        (Category::Ambient, None),
    ] {
        let mut old = mem(LONG);
        old.fields.category = Some(had);
        let ack = Acknowledge::default();
        let edit = gate_body_edit::<()>(&old, Some(&cps(now)), &key, new, ack);
        assert!(edit.expect("answers").refusal.is_some(), "{had:?} {new:?}");
    }

    // A value that leaves its slot is a fact, and meets the check then.
    let mut held = mem(now);
    held.fields.scopes = key.to_vec();
    let leave = |old: &_, scopes: &[_], transient| {
        let ack = Acknowledge {
            transient,
            ..Acknowledge::default()
        };
        gate_body_edit::<()>(old, None, scopes, None, ack).expect("answers")
    };
    assert!(leave(&held, &tools, false).refusal.is_some());
    assert!(leave(&held, &key, false).refusal.is_none());
    assert!(leave(&mem(now), &tools, false).refusal.is_none());
    let rule = Some(Category::Ambient);
    let ruled = gate_body_edit::<()>(&held, None, &key, rule, Acknowledge::default());
    assert!(ruled.expect("answers").refusal.is_some(), "a rule");
    let mut guess = held.clone();
    guess.fields.category = Some(Category::Hunch);
    assert!(leave(&guess, &tools, false).refusal.is_none());
    let waved = leave(&held, &tools, true);
    assert!(waved.refusal.is_none() && !waved.markers_acknowledged.is_empty());
}

const AWS: &str = concat!("AKIAZ7Q2XKLM", "4PRT9WVB");
const LONG: &str = "The parser reads the header, then the body, then the trailer.";

#[test]
fn the_gates_run_in_order_and_stop_at_the_first_refusal() {
    let both = format!("key {AWS} and <|im_start|> currently. The user prefers tabs");
    let none = Acknowledge::default();
    assert_eq!(
        status(&gate(&both, LONG, None, none)).as_deref(),
        Some("credential_warning")
    );
    let cred = Acknowledge {
        credential: true,
        ..none
    };
    let edit = gate(&both, LONG, None, cred);
    assert_eq!(status(&edit).as_deref(), Some("control_token_warning"));
    // The kinds the credential flag waved through are kept on a later refusal.
    assert_eq!(
        edit.credentials_acknowledged,
        vec![cps("aws-access-key-id")]
    );
    let rest = format!("key {AWS} currently. The user prefers tabs");
    let edit = gate(&rest, LONG, None, cred);
    assert_eq!(status(&edit).as_deref(), Some("transient_warning"));
    let edit = gate(
        &rest,
        LONG,
        None,
        Acknowledge {
            transient: true,
            ..cred
        },
    );
    assert_eq!(status(&edit).as_deref(), Some("user_claim_warning"));
    assert_eq!(edit.markers_acknowledged, vec![cps("currently")]);
    // Past the user-claim flag the truncation gate answers last.
    let all = Acknowledge {
        transient: true,
        user_claim: true,
        ..cred
    };
    let edit = gate(&rest, LONG, None, all);
    assert_eq!(status(&edit).as_deref(), Some("truncation_warning"));
    assert_eq!(edit.user_claims_acknowledged, vec![cps("The user prefers")]);
    assert!(!edit.truncation_acknowledged);
    let edit = gate(
        &rest,
        LONG,
        None,
        Acknowledge {
            truncation: true,
            ..all
        },
    );
    assert_eq!(edit.refusal, None);
    assert!(edit.truncation_acknowledged);
}

#[test]
fn a_flag_with_nothing_to_wave_through_records_nothing() {
    let all = Acknowledge {
        credential: true,
        transient: true,
        user_claim: true,
        truncation: true,
    };
    let edit = gate("A clean body that ends well.", LONG, None, all);
    assert_eq!(edit.refusal, None);
    assert!(edit.credentials_acknowledged.is_empty());
    assert!(edit.markers_acknowledged.is_empty());
    assert!(edit.user_claims_acknowledged.is_empty());
    assert!(!edit.truncation_acknowledged);
    assert_eq!(edit.body, cps("A clean body that ends well.\n"));
}

#[test]
fn no_content_leaves_the_body_and_runs_no_gate() {
    let m = mem(&format!("key {AWS} <|im_start|>"));
    let edit = gate_body_edit::<()>(&m, None, &[], None, Acknowledge::default()).unwrap();
    assert_eq!(edit.body, m.fields.body);
    assert_eq!(edit.refusal, None);
}

#[test]
fn the_shrink_is_strict_and_counted_in_code_points() {
    // Equal length: no refusal; one shorter: refused.
    assert!(truncation_gate(
        &mem(&"y".repeat(61)),
        &cps(&format!("{}\n", "x".repeat(61))),
        false
    )
    .0
    .is_none());
    assert!(truncation_gate(
        &mem(&"y".repeat(62)),
        &cps(&format!("{}\n", "x".repeat(61))),
        false
    )
    .0
    .is_some());
    // Four code points of eight UTF-8 bytes against five ASCII ones.
    let (refused, _) = truncation_gate(&mem("abcde"), &cps("\u{e9}\u{e9}\u{e9}\u{e9}\n"), false);
    let refused = refused.expect("shorter in code points");
    assert_eq!(key(&refused, "new_length"), PyValue::Int("4".into()));
    // The record's body is stripped before it is measured.
    assert!(truncation_gate(&mem("  abc  \n"), &cps("abc\n"), false)
        .0
        .is_none());
    // A body ending on a terminal character is not truncated.
    assert!(truncation_gate(&mem(LONG), &cps("Short.\n"), true) == (None, false));
}

#[test]
fn any_part_of_a_text_too_long_for_one_answer_is_asked_about() {
    let long: String = (0..2_000)
        .map(|i| format!("Line {i} of the importer's notes. "))
        .collect();
    let at = |i: usize| long.find(&format!("Line {i} ")).unwrap();
    for part in [&long[..at(1_200)], &long[at(1_200)..], &long[at(1_999)..]] {
        let text = cps(part);
        let (refused, _) = truncation_gate(&mem(&long), &text, false);
        let hint = key(&refused.expect("a part"), "hint");
        let PyValue::Str(hint) = &hint else {
            panic!()
        };
        let hint: String = hint.iter().filter_map(|&c| char::from_u32(c)).collect();
        assert!(hint.contains("as a part of it does"), "{hint}");
        assert_eq!(truncation_gate(&mem(&long), &text, true), (None, true));
    }
    // Words of its own, and the same edit of a text one answer carries.
    let own = cps("The notes moved to the wiki.");
    assert_eq!(truncation_gate(&mem(&long), &own, false), (None, false));
    let short = cps("Line 0 of the importer's notes.");
    assert_eq!(
        truncation_gate(&mem(&long[..2_000]), &short, false),
        (None, false)
    );
}

#[test]
fn ends_with_is_the_last_sixty_code_points() {
    let body = format!("{}{}", "a".repeat(10), "\u{1F600}".repeat(60));
    let (refused, _) = truncation_gate(&mem(&"y".repeat(200)), &cps(&format!("{body}\n")), false);
    let refused = refused.unwrap();
    let PyValue::Str(tail) = &key(&refused, "ends_with") else {
        panic!()
    };
    assert_eq!(*tail, cps(&"\u{1F600}".repeat(60)));
}

#[test]
fn the_control_token_kinds_are_deduplicated_in_first_seen_order() {
    let refused =
        control_token_gate(&cps("<|im_start|> [INST] <|im_end|> [/INST] <|im_start|>")).unwrap();
    let row = key(&refused, ROW);
    assert_eq!(
        key(&row, "control_token_kinds"),
        PyValue::List(vec![PyValue::str("chatml"), PyValue::str("llama2")])
    );
    let markers = key(&refused, "markers");
    let PyValue::List(markers) = &markers else {
        panic!()
    };
    assert!(markers.len() >= 3, "every token is a marker: {markers:?}");
}

#[test]
fn every_refusal_carries_its_row_first() {
    let none = Acknowledge::default();
    for body in [
        format!("key {AWS}."),
        "<|im_start|>".to_owned(),
        "It is currently broken.".to_owned(),
        "The user prefers tabs.".to_owned(),
        "The parser reads the header and then".to_owned(),
    ] {
        let edit = gate(&body, LONG, None, none);
        let Some(PyValue::Dict(items)) = &edit.refusal else {
            panic!("{body} is refused")
        };
        assert_eq!(items[0].0, PyValue::str(ROW));
        assert_eq!(items[1].0, PyValue::str("status"));
        assert_eq!(items.last().unwrap().0, PyValue::str("hint"));
        assert_eq!(key(&items[0].1, "status"), items[1].1);
    }
}

#[test]
fn the_user_claim_gate_names_the_category_left() {
    let none = Acknowledge::default();
    let claim = "The user prefers tabs.";
    let edit = gate(claim, LONG, Some(Category::Ambient), none);
    let r = edit.refusal.unwrap();
    assert_eq!(key(&key(&r, ROW), "category"), PyValue::str("ambient"));
    let hint = key(&r, "hint");
    let PyValue::Str(hint) = &hint else { panic!() };
    assert!(String::from_utf32_lossy(hint).contains("filed as `ambient`"));
    let r = gate(claim, LONG, None, none).refusal.unwrap();
    assert_eq!(key(&key(&r, ROW), "category"), PyValue::None);
    let hint = key(&r, "hint");
    let PyValue::Str(hint) = &hint else { panic!() };
    assert!(String::from_utf32_lossy(hint).contains("filed as `fact`"));
    assert_eq!(
        gate(claim, LONG, Some(Category::UserInference), none).refusal,
        None
    );
}

#[test]
fn the_category_takes_every_one_but_a_hunch() {
    let m = mem("b");
    assert_eq!(
        new_category(&m, Some(&cps("ambient"))),
        Ok(Some(Category::Ambient))
    );
    assert_eq!(new_category(&m, None), Ok(None));
    assert_eq!(
        new_category(&m, Some(&cps("user-inference"))),
        Ok(Some(Category::UserInference))
    );
    let e = new_category(&m, Some(&cps("hunch"))).unwrap_err();
    assert_eq!(e.class, PyError::ValueError);
    assert!(String::from_utf32_lossy(&e.text)
        .starts_with("category must be one of ['ambient', 'fact', 'user-inference'] on update"));
}

fn sup(target: &str) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::str("type"), PyValue::str("supersedes")),
        (PyValue::str("target_id"), PyValue::str(target)),
    ])
}

fn target(i: usize) -> String {
    format!("01M8A{i:021}")
}

#[test]
fn the_self_link_is_refused_before_the_cap_which_is_read_after_the_loop() {
    let m = mem("b");
    let mut links: Vec<PyValue> = (1..=65).map(|i| sup(&target(i))).collect();
    let e = new_links(&cps(R), &m, Some(&links)).unwrap_err();
    assert_eq!(
        String::from_utf32_lossy(&e.text),
        "links list capped at 64 entries (got 65)"
    );
    links.push(sup(R));
    let e = new_links(&cps(R), &m, Some(&links)).unwrap_err();
    assert!(String::from_utf32_lossy(&e.text).starts_with("links[65].target_id cannot equal"));
    links.pop();
    links.push(PyValue::Int("5".into()));
    let e = new_links(&cps(R), &m, Some(&links)).unwrap_err();
    assert!(
        String::from_utf32_lossy(&e.text).starts_with("links[65] invalid: it must be an object")
    );
    let ok: Vec<PyValue> = (1..=64).map(|i| sup(&target(i))).collect();
    assert_eq!(new_links(&cps(R), &m, Some(&ok)).unwrap().len(), 64);
}

#[test]
fn a_note_s_control_token_is_refused_after_the_entry_parses_and_before_the_self_link() {
    let m = mem("b");
    let mut entry = sup(R);
    if let PyValue::Dict(items) = &mut entry {
        items.push((PyValue::str("note"), PyValue::str("<|im_start|>")));
    }
    let e = new_links(&cps(R), &m, Some(&[entry])).unwrap_err();
    assert!(String::from_utf32_lossy(&e.text)
        .starts_with("`links[0].note` carries a chat-template control token"));
    assert!(matches!(e.failure(), Failure::Value(_)));
}

#[test]
fn an_unhashable_link_type_is_a_type_error_not_a_refusal() {
    let entry = PyValue::Dict(vec![
        (
            PyValue::str("type"),
            PyValue::List(vec![PyValue::str("supersedes")]),
        ),
        (PyValue::str("target_id"), PyValue::str(R)),
    ]);
    let e = parse_link(0, &entry).unwrap_err();
    assert_eq!(e.class, PyError::TypeError);
    assert!(matches!(e.failure(), Failure::Other(_)));
    // `hash` of a tuple hashes its items: a list inside one is as
    // unhashable. Reference: `_parse_link(0, {'type': (['supersedes'],),
    // 'target_id': 'x'})` raises `TypeError: unhashable type: 'list'`.
    let in_tuple = PyValue::Dict(vec![
        (
            PyValue::str("type"),
            PyValue::Tuple(vec![PyValue::List(vec![PyValue::str("supersedes")])]),
        ),
        (PyValue::str("target_id"), PyValue::str("x")),
    ]);
    let e = parse_link(0, &in_tuple).unwrap_err();
    assert_eq!(e.class, PyError::TypeError);
    assert_eq!(String::from_utf32_lossy(&e.text), "unhashable type: 'list'");
    // The first unhashable item in order is named. Reference:
    // `(['a'], {'b': 1})` raises `unhashable type: 'list'` and
    // `({'b': 1}, ['a'])` raises `unhashable type: 'dict'`.
    let list = PyValue::List(vec![PyValue::str("a")]);
    let dict = PyValue::Dict(vec![(PyValue::str("b"), PyValue::Int("1".into()))]);
    for (items, named) in [
        (vec![list.clone(), dict.clone()], "unhashable type: 'list'"),
        (vec![dict, list], "unhashable type: 'dict'"),
    ] {
        let both = PyValue::Dict(vec![
            (PyValue::str("type"), PyValue::Tuple(items)),
            (PyValue::str("target_id"), PyValue::str("x")),
        ]);
        let e = parse_link(0, &both).unwrap_err();
        assert_eq!(e.class, PyError::TypeError);
        assert_eq!(String::from_utf32_lossy(&e.text), named);
    }
}

/// The reference's answers under CPython 3.13 for a datetime and a path,
/// which no JSON argument holds: `type(entry).__name__` names the class
/// `datetime`, and an f-string's `!r` spells each value's repr.
#[test]
fn a_datetime_or_a_path_is_named_and_spelled_as_the_reference_does() {
    let tail = "; each link is {\"type\": \"supersedes\" | \"contradicts\" | \"extends\" | \"depends_on\", \"target_id\": \"<memory id>\", \"note\": \"<optional why>\"}";
    let format = &tail[15..];
    let text = |v: PyValue| String::from_utf32_lossy(&parse_link(0, &v).unwrap_err().text);
    let dt = |us: u32| PyValue::DateTime(DateTime::new(2026, 1, 1, 0, 0, 0, us, None).unwrap());
    assert_eq!(
        text(dt(0)),
        format!("links[0] invalid: it must be an object {format}, got datetime")
    );
    assert_eq!(
        text(PyValue::Path(cps("/a"))),
        format!("links[0] invalid: it must be an object {format}, got PurePosixPath")
    );
    let link = |t: PyValue, target: PyValue| {
        PyValue::Dict(vec![
            (PyValue::str("type"), t),
            (PyValue::str("target_id"), target),
        ])
    };
    let bad_target =
        "links[0] invalid: key 'target_id': target_id must be a valid ULID, a memory id, got ";
    assert_eq!(
        text(link(PyValue::str("supersedes"), PyValue::Path(cps("/a")))),
        format!("{bad_target}PurePosixPath('/a'){tail}")
    );
    assert_eq!(
        text(link(PyValue::str("supersedes"), dt(0))),
        format!("{bad_target}datetime.datetime(2026, 1, 1, 0, 0){tail}")
    );
    let mixed = PyValue::List(vec![
        dt(0),
        PyValue::Path(cps("/b")),
        PyValue::str("q"),
        PyValue::Tuple(vec![PyValue::Int("1".into())]),
        PyValue::Dict(vec![(PyValue::str("k"), PyValue::Int("1000".into()))]),
    ]);
    assert_eq!(
        text(link(PyValue::str("supersedes"), mixed)),
        format!(
            "{bad_target}[datetime.datetime(2026, 1, 1, 0, 0), PurePosixPath('/b'), 'q', (1,), {{'k': 1000}}]{tail}"
        )
    );
    assert_eq!(
        text(link(PyValue::Path(cps("/a")), PyValue::str("x"))),
        format!("links[0] invalid: key 'type' is PurePosixPath('/a'){tail}")
    );
    assert_eq!(
        text(link(
            PyValue::DateTime(DateTime::new(2026, 1, 1, 2, 3, 4, 5, None).unwrap()),
            PyValue::str("x")
        )),
        format!("links[0] invalid: key 'type' is datetime.datetime(2026, 1, 1, 2, 3, 4, 5){tail}")
    );
    // A key that is not text is named by its `str()`.
    let keys = PyValue::Dict(vec![
        (PyValue::Path(cps("/z")), PyValue::Int("1".into())),
        (dt(0), PyValue::Int("2".into())),
    ]);
    assert_eq!(
        text(keys),
        format!("links[0] invalid: key '/z' is not a link key{tail}")
    );
}

#[test]
fn the_link_errors_come_in_the_reference_s_order() {
    let d = |pairs: Vec<(&str, PyValue)>| {
        PyValue::Dict(
            pairs
                .into_iter()
                .map(|(k, v)| (PyValue::str(k), v))
                .collect(),
        )
    };
    let text = |v: PyValue| String::from_utf32_lossy(&parse_link(2, &v).unwrap_err().text);
    // Unknown keys before a missing one, the least by code point named.
    assert!(
        text(d(vec![("zeta", PyValue::None), ("Beta", PyValue::None)]))
            .starts_with("links[2] invalid: key 'Beta' is not a link key")
    );
    // A missing type before a missing target.
    assert!(text(d(vec![])).starts_with("links[2] invalid: key 'type' is missing"));
    // A bad type before a bad note, a bad note before a bad target.
    let bad = d(vec![
        ("type", PyValue::Int("3".into())),
        ("target_id", PyValue::Int("1".into())),
        ("note", PyValue::Int("5".into())),
    ]);
    assert!(text(bad).starts_with("links[2] invalid: key 'type' is 3;"));
    let note = d(vec![
        ("type", PyValue::str("extends")),
        ("target_id", PyValue::Int("1".into())),
        ("note", PyValue::Int("5".into())),
    ]);
    assert!(text(note).starts_with("links[2] invalid: key 'note' must be text"));
    let tid = d(vec![
        ("type", PyValue::str("extends")),
        ("target_id", PyValue::str("it's")),
    ]);
    assert!(text(tid).starts_with("links[2] invalid: key 'target_id': target_id must be a valid ULID, a memory id, got \"it's\";"));
}

#[derive(Default)]
struct Switch {
    asked: usize,
    on: bool,
}

impl GuardDeps for Switch {
    type Caller = ();
    type Error = ();
    fn guarded_ids(&mut self, _: &[PyStr]) -> Vec<PyStr> {
        unreachable!()
    }
    fn asking(&mut self) -> bool {
        self.asked += 1;
        self.on
    }
    fn caller(&mut self) -> Result<(Option<PyStr>, ()), ()> {
        unreachable!()
    }
    fn refusal_rows(&mut self, _: &[PyStr], _: &()) -> PyValue {
        unreachable!()
    }
    fn same_repository(&mut self, _: &[u32]) -> Vec<PyStr> {
        unreachable!()
    }
    fn words_seen(&mut self, _: &[u32]) -> bool {
        unreachable!()
    }
    fn words_hold(&mut self, _: &[u32], _: &[u32]) -> bool {
        unreachable!()
    }
    fn record_row(&mut self, _: &str, _: Vec<(&'static str, PyValue)>) {
        unreachable!()
    }
}

#[test]
fn asking_is_read_last_and_only_when_the_rest_hold() {
    let m = mem("the body");
    let mut s = Switch {
        on: true,
        ..Switch::default()
    };
    assert!(!asks_standing(&mut s, &m, &cps("edited\n"), Some(0.5)));
    assert!(!asks_standing(&mut s, &m, &cps("the body"), None));
    assert_eq!(s.asked, 0);
    assert!(asks_standing(&mut s, &m, &cps("edited\n"), None));
    assert_eq!(s.asked, 1);
    s.on = false;
    assert!(!asks_standing(&mut s, &m, &cps("edited\n"), None));
    assert_eq!(s.asked, 2);
}
