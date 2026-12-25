//! Inputs on which a plausible wrong port of memory_update's carried
//! leaves answers otherwise than the reference. Each expected value is
//! the reference's (CPython 3.13.13), read from `handlers/update.py` as
//! `gen_handler_update` runs it.

mod common;

use std::collections::{HashMap, HashSet};

use bettermemory_core::config::{self, Ctx, Guards, Source};
use bettermemory_core::handler_update::{
    check_update_policy, check_update_policy_with, check_update_request, dropped_supersedes,
    guarded_change, new_confidence, new_scopes, words_written, Acknowledge, Change, HoldsMemory,
    OnStore, UpdateReads, UpdateRequest,
};
use bettermemory_core::in_force::{Inbound, LinkReader};
use bettermemory_core::pyvalue::{PyError, PyStr, PyValue};
use bettermemory_core::records::{Category, Confidence, LinkType, Memory, MemoryLink};
use bettermemory_core::standing::{body_sha256, ReadError, StandingRow, StandingStore};
use bettermemory_core::standing_guard::{Held, Words};
use bettermemory_core::unicode::{cps, to_string};
use common::handler_update::{record, Roster, Stub};

const R: &str = "01M8A000000000000000000000";
const A: &str = "01M8A000000000000000000001";
const B: &str = "01M8A000000000000000000002";
const Z: &str = "01M8Z000000000000000000001";

fn sup(id: &str) -> MemoryLink {
    MemoryLink {
        link_type: LinkType::Supersedes,
        target_id: cps(id),
        note: None,
    }
}

fn base(l: Vec<MemoryLink>) -> Memory {
    record(R, "the body", &["global", "a"], Confidence::High, l)
}

fn ids(v: &[PyStr]) -> Vec<String> {
    v.iter().map(|s| to_string(s).unwrap()).collect()
}

fn change<'a>(m: &'a Memory, links: &'a [MemoryLink], p: Option<f64>) -> Change<'a> {
    Change {
        new_body: &m.fields.body,
        new_scopes: &m.fields.scopes,
        new_category: None,
        new_links: links,
        standing_answer: p,
    }
}

fn stub(guarded: &[&str], has: &[&str]) -> Stub {
    Stub {
        guarded: guarded.iter().map(|s| cps(s)).collect(),
        has: has.iter().map(|s| cps(s)).collect(),
        ..Stub::default()
    }
}

#[test]
fn added_targets_are_sorted_by_code_point_not_kept_in_link_order() {
    let m = base(Vec::new());
    let links = [sup(Z), sup(B), sup(A), sup(Z)];
    let mut s = stub(&[Z, A], &[B]);
    let (out, rule_s) = guarded_change(&mut s, &m, &change(&m, &links, Some(0.9))).unwrap();
    assert_eq!(ids(&out), [A, Z]);
    assert_eq!(ids(&rule_s), [B]);
    // The guarded read is asked the record first, then the sorted targets.
    assert_eq!(s.log[0], serde_json::json!(["ids", [R, A, B, Z]]));
}

#[test]
fn a_target_the_record_already_supersedes_is_not_added() {
    let m = base(vec![sup(A)]);
    let links = [sup(A)];
    let mut s = stub(&[A], &[A]);
    let (out, rule_s) = guarded_change(&mut s, &m, &change(&m, &links, Some(0.9))).unwrap();
    assert!(out.is_empty() && rule_s.is_empty());
}

#[test]
fn only_a_dropped_scope_counts_as_a_change() {
    let m = base(Vec::new());
    let more = [cps("global"), cps("a"), cps("b")];
    let fewer = [cps("global")];
    for (scopes, want) in [(&more[..], 0), (&fewer[..], 1)] {
        let mut s = stub(&[R], &[]);
        let c = Change {
            new_scopes: scopes,
            ..change(&m, &[], Some(0.9))
        };
        assert_eq!(guarded_change(&mut s, &m, &c).unwrap().0.len(), want);
    }
}

#[test]
fn the_threshold_is_inclusive_and_the_call_answer_wins() {
    let m = base(Vec::new());
    for (p, want) in [(0.3, 0), (0.299_999_999_999_999_9, 1)] {
        let mut s = stub(&[R], &[]);
        s.answers = vec![(cps(R), Some(0.9))];
        assert_eq!(
            guarded_change(&mut s, &m, &change(&m, &[], Some(p)))
                .unwrap()
                .0
                .len(),
            want
        );
        // The call's own answer is read: the record's is never asked for.
        assert_eq!(s.log.len(), 1);
    }
}

#[test]
fn ambient_stands_without_an_answer_and_fact_does_not() {
    let m = base(Vec::new());
    for (cat, want) in [(Category::Ambient, 0), (Category::Fact, 1)] {
        let mut s = stub(&[R], &[]);
        let c = Change {
            new_category: Some(cat),
            ..change(&m, &[], None)
        };
        assert_eq!(guarded_change(&mut s, &m, &c).unwrap().0.len(), want);
    }
}

#[test]
fn rule_s_needs_the_record_standing_and_the_target_held() {
    let m = base(Vec::new());
    let links = [sup(A), sup(B)];
    let mut s = stub(&[], &[B]);
    let (_, rule_s) = guarded_change(&mut s, &m, &change(&m, &links, Some(0.9))).unwrap();
    assert_eq!(ids(&rule_s), [B]);
    let mut s = stub(&[], &[A, B]);
    let (_, rule_s) = guarded_change(&mut s, &m, &change(&m, &links, Some(0.1))).unwrap();
    assert!(rule_s.is_empty());
    // Not standing: the store is never asked.
    assert!(s.log.iter().all(|c| c[0] != "has"));
}

#[test]
fn dropped_targets_keep_their_order_and_repeats() {
    let ex = base(vec![sup(B), sup(A), sup(B)]);
    let up = base(vec![sup(A)]);
    assert_eq!(ids(&dropped_supersedes(&ex, &up)), [B, B]);
}

#[test]
fn the_roster_words_count_only_when_the_change_rests_on_them() {
    let unchecked = Words {
        quote: cps("as said"),
        checked: false,
    };
    for (rests, want) in [(false, 0), (true, 1)] {
        let roster = Roster {
            words: Some(unchecked.clone()),
            rests,
        };
        let mut s = Stub::default();
        let PyValue::Dict(ref d) = words_written(&mut s, None::<&Held>, Some(&roster), None) else {
            panic!("a dict")
        };
        assert_eq!(d.len(), want);
        assert!(s.log.is_empty());
    }
}

#[test]
fn a_held_change_writes_its_row_even_when_checked() {
    let held = Held {
        door: cps("memory_update"),
        records: vec![cps(R)],
        words: Words {
            quote: cps("q"),
            checked: true,
        },
    };
    let mut s = Stub::default();
    assert_eq!(
        words_written(&mut s, Some(&held), None::<&Roster>, None),
        PyValue::Dict(Vec::new())
    );
    assert_eq!(s.log.len(), 1);
}

#[test]
fn the_policy_row_is_recorded_with_the_id_first_before_raising() {
    let mut s = Stub::default();
    let ack = Acknowledge {
        truncation: true,
        credential: true,
        ..Acknowledge::default()
    };
    let e = check_update_policy_with(
        &mut s,
        false,
        &["truncation".into()],
        &|_| false,
        &cps(R),
        ack,
    )
    .unwrap_err();
    assert_eq!(e.class, PyError::ValueError);
    assert!(to_string(&e.text).unwrap().starts_with(
        "policy_refused: memory_update was called with acknowledge_truncation=True, which"
    ));
    assert_eq!(s.log.len(), 1);
    assert_eq!(s.log[0][2]["$d"][0], serde_json::json!(["id", R]));
}

fn request<'a>(content: Option<&'a [u32]>, standing: Option<&'a PyValue>) -> UpdateRequest<'a> {
    UpdateRequest {
        content,
        scopes: false,
        confidence: false,
        category: false,
        links: false,
        standing,
    }
}

#[test]
fn the_request_checks_run_in_the_reference_order() {
    // The standing answer before the empty content.
    let bad = PyValue::Float(2.0);
    let empty = cps("");
    let e = check_update_request(&request(Some(&empty), Some(&bad)), 100, None).unwrap_err();
    assert_eq!(
        to_string(&e.text).unwrap(),
        "standing must be from 0 to 1, got 2.0"
    );
    // A bool is not a number, though Python's bool is an int.
    let yes = PyValue::Bool(true);
    let e = check_update_request(&request(None, Some(&yes)), 100, None).unwrap_err();
    assert_eq!(
        to_string(&e.text).unwrap(),
        "standing must be a number from 0 to 1, got bool"
    );
    // A standing answer alone is a metadata-only call, not an error.
    let half = PyValue::Float(0.5);
    let (meta, answer) = check_update_request(&request(None, Some(&half)), 100, None).unwrap();
    assert!(meta && answer.is_some());
}

#[test]
fn blank_content_is_unicode_whitespace_and_a_zero_width_space_is_not() {
    let blank = cps(" \u{3000}\u{85}");
    assert!(check_update_request(&request(Some(&blank), None), 100, None).is_err());
    let zwsp = cps("\u{200b}");
    assert!(check_update_request(&request(Some(&zwsp), None), 100, None).is_ok());
}

#[test]
fn the_allowed_list_spares_kept_scopes_and_is_shown_sorted() {
    let m = record(
        R,
        "b",
        &["imported-from-claude-code"],
        Confidence::High,
        Vec::new(),
    );
    let given = [cps("imported-from-claude-code"), cps("zeta"), cps("beta")];
    let allowed = [cps("omega"), cps("alpha")];
    let e = new_scopes(&m, Some(&given), 64, &allowed).unwrap_err();
    assert_eq!(
        to_string(&e.text).unwrap(),
        "scope(s) not in allowed list: ['zeta', 'beta']. Allowed: ['alpha', 'omega']"
    );
}

#[test]
fn the_count_cap_comes_before_each_scope_check() {
    let m = base(Vec::new());
    let given = [cps("Bad"), cps("x")];
    let e = new_scopes(&m, Some(&given), 1, &[]).unwrap_err();
    assert!(to_string(&e.text).unwrap().starts_with("too many scopes"));
}

#[test]
fn confidence_is_matched_exactly() {
    let m = base(Vec::new());
    assert!(new_confidence(&m, Some(&cps("HIGH"))).is_err());
    assert!(new_confidence(&m, Some(&cps(" low"))).is_err());
    let e = new_confidence(&m, Some(&cps(""))).unwrap_err();
    assert_eq!(
        to_string(&e.text).unwrap(),
        "confidence must be one of ['high', 'medium', 'low']"
    );
}

fn config_of(doc: &str, managed: &[&str]) -> config::Config {
    let mut data = bettermemory_core::toml::loads(doc).expect("toml");
    let mut guards = Guards::new();
    let mut ctx = Ctx::new(&mut guards);
    let mut c = config::config_from_data(&mut data, &Source::registry(), &mut ctx).expect("config");
    c.managed_keys = managed.iter().map(|k| (*k).to_owned()).collect();
    c
}

#[test]
fn the_config_check_reads_its_switches_through_check_overrides() {
    let ack = Acknowledge {
        credential: true,
        truncation: true,
        ..Acknowledge::default()
    };
    let forbids = config_of(
        "[policy]\nforbid_force = true\nforbid_acknowledge = [\"truncation\", \"credential\"]\n",
        &["policy.forbid_acknowledge"],
    );
    let mut by_config = Stub::default();
    let e = check_update_policy(&mut by_config, &forbids, &cps(R), ack).unwrap_err();
    let mut by_value = Stub::default();
    let forbidden = ["truncation".to_owned(), "credential".to_owned()];
    let v = check_update_policy_with(
        &mut by_value,
        true,
        &forbidden,
        &|k| k == "policy.forbid_acknowledge",
        &cps(R),
        ack,
    )
    .unwrap_err();
    assert_eq!(e, v);
    assert_eq!(by_config.log, by_value.log);
    assert_eq!(by_config.log.len(), 1);
    let row = &by_config.log[0][2]["$d"];
    let keys: Vec<&str> = row
        .as_array()
        .unwrap()
        .iter()
        .map(|kv| kv[0].as_str().unwrap())
        .collect();
    assert_eq!(
        keys,
        [
            "id",
            "status",
            "policy_flags",
            "policy_keys",
            "policy_managed"
        ]
    );
    assert!(to_string(&e.text).unwrap().starts_with(
        "policy_refused: memory_update was called with acknowledge_credential=True and \
acknowledge_truncation=True"
    ));

    // memory_update passes no force flag, so forbid_force alone refuses nothing.
    let force_only = config_of("[policy]\nforbid_force = true\n", &[]);
    let mut s = Stub::default();
    assert!(check_update_policy(&mut s, &force_only, &cps(R), ack).is_ok());
    assert!(s.log.is_empty());
    let none = config_of("", &[]);
    assert!(check_update_policy(&mut s, &none, &cps(R), ack).is_ok());
    assert!(s.log.is_empty());
}

/// A store of standing rows: no links, nothing held.
struct Rows {
    rows: Vec<StandingRow>,
    bodies: HashMap<String, PyStr>,
    held: HashSet<String>,
}

fn row(id: &str, category: &str, answer: Option<(f64, &str)>) -> (StandingRow, Option<PyStr>) {
    let body = answer.map(|(_, b)| cps(b));
    let r = StandingRow {
        id: id.to_owned(),
        category: Some(category.to_owned()),
        updated: "2026-01-01T00:00:00+00:00".to_owned(),
        scopes: vec![cps("global")],
        recorded: None,
        log_mac: None,
        probability: answer.map(|(p, _)| p),
        body_sha256: body.as_ref().map(|b| body_sha256(b).unwrap()),
    };
    (r, body)
}

fn rows(spec: &[(StandingRow, Option<PyStr>)], held: &[&str]) -> Rows {
    Rows {
        rows: spec.iter().map(|(r, _)| r.clone()).collect(),
        bodies: spec
            .iter()
            .filter_map(|(r, b)| b.clone().map(|b| (r.id.clone(), b)))
            .collect(),
        held: held.iter().map(|s| (*s).to_owned()).collect(),
    }
}

impl LinkReader for Rows {
    fn inbound_links(&mut self, _: &[String], _: &[&str]) -> HashMap<String, Vec<Inbound>> {
        HashMap::new()
    }
    fn held_ids(&mut self, _: &[String]) -> HashSet<String> {
        HashSet::new()
    }
}

impl StandingStore for Rows {
    fn body_of(&mut self, id: &str) -> Option<PyStr> {
        self.bodies.get(id).cloned()
    }
    fn standing_rows(&mut self, ids: Option<&[String]>) -> Vec<StandingRow> {
        self.rows
            .iter()
            .filter(|r| ids.is_none_or(|ids| ids.contains(&r.id)))
            .cloned()
            .collect()
    }
    fn digest_unanswered_ids(&mut self) -> Option<Vec<String>> {
        unreachable!("not read through OnStore")
    }
    fn returned_rows(&mut self, _: Option<&[String]>) -> Vec<(String, String)> {
        unreachable!("not read through OnStore")
    }
    fn standing_candidate_ids(&mut self, _: Option<f64>) -> Option<Vec<String>> {
        unreachable!("not read through OnStore")
    }
    fn get_many(&mut self, _: &[String]) -> Vec<Memory> {
        unreachable!("not read through OnStore")
    }
    fn tombstone_links(&mut self, _: &str) -> Result<Vec<MemoryLink>, ReadError> {
        unreachable!("not read through OnStore")
    }
}

impl HoldsMemory for Rows {
    fn has_memory(&mut self, id: &str) -> Result<bool, ReadError> {
        Ok(self.held.contains(id))
    }
}

const C: &str = "01M8A000000000000000000003";
const X: &str = "01M8A000000000000000000004";
const Y: &str = "01M8A000000000000000000005";

fn store() -> Rows {
    rows(
        &[
            row(R, "ambient", None),
            row(B, "fact", Some((0.9, "b's body"))),
            row(C, "fact", Some((0.1, "c's body"))),
        ],
        &[R, B, C, X],
    )
}

#[test]
fn on_store_passes_each_read_through_unchanged() {
    let mut s = store();
    let asked: Vec<PyStr> = [R, B, C, X].iter().map(|s| cps(s)).collect();
    let mut on = OnStore(&mut s);
    assert_eq!(ids(&on.guarded_ids(&asked).unwrap()), [R, B]);
    let answered: Vec<(String, Option<f64>)> = on
        .answers(&asked)
        .unwrap()
        .into_iter()
        .map(|(id, p)| (to_string(&id).unwrap(), p))
        .collect();
    assert_eq!(
        answered,
        [
            (R.to_owned(), None),
            (B.to_owned(), Some(0.9)),
            (C.to_owned(), Some(0.1))
        ]
    );
    assert!(on.has_memory(&cps(X)).unwrap());
    assert!(!on.has_memory(&cps(Y)).unwrap());

    let m = record(R, "the body", &["global"], Confidence::High, Vec::new());
    let links = [sup(Y), sup(X), sup(C), sup(B)];
    let edited = cps("an edited body");
    let c = Change {
        new_body: &edited,
        new_scopes: &m.fields.scopes,
        new_category: None,
        new_links: &links,
        standing_answer: Some(0.9),
    };
    let (out, rule_s) = guarded_change(&mut OnStore(&mut s), &m, &c).unwrap();
    assert_eq!(ids(&out), [R, B]);
    assert_eq!(ids(&rule_s), [C, X]);
}

#[test]
fn on_store_refuses_an_id_utf_8_cannot_hold() {
    let mut s = store();
    let mut lone = cps(R);
    lone.push(0xDC80);
    let mut on = OnStore(&mut s);
    let asked = [cps(B), lone.clone()];
    assert_eq!(on.guarded_ids(&asked), Err(ReadError::Unencodable));
    assert_eq!(on.answers(&asked), Err(ReadError::Unencodable));
    assert_eq!(on.has_memory(&lone), Err(ReadError::Unencodable));
}
