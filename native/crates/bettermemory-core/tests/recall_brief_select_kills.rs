//! Cases a plausible wrong `recall_brief` fails: the browse fill skipping
//! ids the probe picked, the provider on the probe's search only, an
//! empty input answered without a store read, a store error passed
//! through `delivered`, the lone-surrogate decline before the read,
//! `paths` and `drift` never read, the empty brief, an item's marks in
//! their order, a long rule cut only when the brief is full, the count of
//! the rules left out, the room kept for the values, a mode checked only by a search that runs, and the last record
//! of a repeated id answering.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::attestation_paths::Paths;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::recall_brief::{
    delivered, lay_out, ranked, ranked_by, DeliveredError, Item, TrustRead, CEILING, CUT_MARK,
    DISPUTED_MARK, HEADER, LABELS,
};
use bettermemory_core::recall_settle::interrupted::Settings;
use bettermemory_core::records::Memory;
use bettermemory_core::search::hit::Drift;
use bettermemory_core::search::outer::{Admission, EffectError, OuterError};
use bettermemory_core::search::{CorpusStats, SearchError};
use bettermemory_core::store::provenance::TrustRow;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_anchoring::anchor::AnchorPaths;
use bettermemory_core::verify_anchoring::detect::DriftError;
use bettermemory_core::verify_anchoring::passes::ReadAnchor;
use bettermemory_core::verify_anchoring::report::PathDriftReport;
use common::written;

fn id(n: u32) -> String {
    format!("01JA{n:022}")
}

fn memory(n: u32, body: &str, updated: &str) -> Memory {
    let text = format!(
        "{{\"id\":\"{}\",\"created\":\"2026-01-01T00:00:00Z\",\"updated\":\"{updated}\",\
         \"scopes\":[\"ops\"],\"confidence\":\"high\",\"source\":\"inferred\",\"body\":\"{body}\"}}",
        id(n)
    );
    Memory::from_payload(&written::payload(&text)).expect("a valid record")
}

fn now() -> DateTime {
    DateTime::from_isoformat(&cps("2026-03-12T09:30:00+00:00")).expect("now")
}

fn settings(mode: &str) -> Settings {
    Settings {
        search_mode: cps(mode),
        half_life_days: 30.0,
        conversational: true,
        telemetry_enabled: true,
    }
}

struct All;

impl Admission for All {
    fn prime(&mut self, _: &[String]) -> Result<(), EffectError> {
        Ok(())
    }
    fn home(&mut self, _: &str) -> Result<Option<PyStr>, EffectError> {
        Ok(None)
    }
    fn admits_row(&mut self, _: &[PyStr], _: Option<&[u32]>) -> Result<bool, EffectError> {
        Ok(true)
    }
}

struct NoPaths;

impl AnchorPaths for NoPaths {
    fn expected_home(&self, _: &str, _: &[PyStr]) -> bool {
        panic!("paths read")
    }
    fn relative_under(&self, _: &str, _: Option<&str>) -> Option<String> {
        panic!("paths read")
    }
    fn inside(&self, _: &str, _: &str) -> bool {
        panic!("paths read")
    }
}

struct NoDrift;

impl Drift for NoDrift {
    fn detect(
        &mut self,
        _: &[u32],
        _: &Paths,
        _: &Paths,
        _: Option<&[u32]>,
        _: Option<&dyn ReadAnchor>,
    ) -> Result<PathDriftReport, DriftError> {
        panic!("drift read")
    }
}

fn pool() -> Vec<Memory> {
    vec![
        memory(
            0,
            "deploy pipeline uses blue green rollout",
            "2026-03-01T00:00:00Z",
        ),
        memory(1, "cache warmup after deploy", "2026-03-10T00:00:00Z"),
        memory(2, "tests run offline with cargo", "2026-03-11T00:00:00Z"),
        memory(
            3,
            "release notes are written by hand",
            "2026-02-01T00:00:00Z",
        ),
    ]
}

fn run(
    memories: &[Memory],
    probe: &str,
    limit: i64,
    mode: &str,
) -> Result<Vec<String>, OuterError> {
    let got = ranked(
        memories,
        &cps(probe),
        limit,
        &mut All,
        None,
        &settings(mode),
        &now(),
        &NoPaths,
        &mut NoDrift,
    )?;
    Ok(got
        .iter()
        .map(|m| {
            m.fields
                .id
                .iter()
                .map(|&c| char::from_u32(c).unwrap())
                .collect()
        })
        .collect())
}

#[test]
fn the_browse_fill_skips_the_ids_the_probe_picked() {
    // "deploy" hits records 0 and 1; the browse (newest first: 2, 1, 0,
    // 3) fills after them without repeating 1 or 0.
    let got = run(&pool(), "deploy", 4, "").expect("ranked");
    assert_eq!(got.len(), 4);
    assert_eq!(&got[2..], &[id(2), id(3)]);
    let mut sorted = got.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), 4, "no id twice: {got:?}");
}

#[test]
fn a_blank_probe_browses_newest_first_and_cuts_at_the_limit() {
    assert_eq!(run(&pool(), " \t", 2, "").expect("ranked"), [id(2), id(1)]);
    assert_eq!(
        run(&pool(), "", 0, "").expect("ranked"),
        Vec::<String>::new()
    );
    // A negative limit is a Python slice: the fill is not run (0 < -1 is
    // false) and the cut of nothing is nothing.
    assert_eq!(
        run(&pool(), "", -1, "").expect("ranked"),
        Vec::<String>::new()
    );
}

#[test]
fn the_provider_reaches_the_probe_s_search_only() {
    let calls: Rc<RefCell<usize>> = Rc::default();
    let seen = calls.clone();
    let provider = move |_: &[String]| -> Option<CorpusStats> {
        *seen.borrow_mut() += 1;
        None
    };
    let probe = cps("deploy");
    let got = ranked(
        &pool(),
        &probe,
        4,
        &mut All,
        Some(&provider),
        &settings(""),
        &now(),
        &NoPaths,
        &mut NoDrift,
    )
    .expect("ranked");
    assert_eq!(got.len(), 4);
    assert_eq!(*calls.borrow(), 1, "the browse fill asks no statistics");
}

#[test]
fn the_mode_is_checked_only_by_a_search_that_runs() {
    assert_eq!(
        run(&pool(), "", 3, "fuzzy").unwrap_err(),
        OuterError::Search(SearchError::ValueError)
    );
    assert_eq!(
        run(&pool(), "deploy", 3, "Hybrid").unwrap_err(),
        OuterError::Search(SearchError::ValueError)
    );
    // A limit of 0 runs no search, so the mode is never read.
    assert_eq!(
        run(&pool(), "", 0, "fuzzy").expect("ranked"),
        Vec::<String>::new()
    );
    assert_eq!(
        run(&[], "deploy", 3, "fuzzy").expect("ranked"),
        Vec::<String>::new()
    );
    let mut lone = settings("");
    lone.search_mode = vec![0xd800];
    let got = ranked(
        &pool(),
        &[],
        3,
        &mut All,
        None,
        &lone,
        &now(),
        &NoPaths,
        &mut NoDrift,
    );
    assert_eq!(
        got.unwrap_err(),
        OuterError::Search(SearchError::ValueError)
    );
}

#[test]
fn a_repeated_id_answers_its_last_record() {
    let memories = vec![
        memory(5, "first body", "2026-03-02T00:00:00Z"),
        memory(5, "second body", "2026-03-01T00:00:00Z"),
    ];
    let got = ranked(
        &memories,
        &[],
        5,
        &mut All,
        None,
        &settings(""),
        &now(),
        &NoPaths,
        &mut NoDrift,
    )
    .expect("ranked");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].fields.body, cps("second body"));
}

#[test]
fn ranked_by_reads_unicode_whitespace() {
    assert_eq!(ranked_by(&cps("\u{85}\u{a0}\u{3000}")), "recency");
    assert_eq!(ranked_by(&cps("\u{200b}")), "probe");
    assert_eq!(ranked_by(&[0xd800]), "probe");
}

struct Store {
    asked: Vec<Vec<String>>,
    answer: Result<Option<Vec<(String, TrustRow)>>, &'static str>,
}

impl TrustRead for Store {
    type Error = &'static str;
    fn trust_rows(
        &mut self,
        ids: &[&str],
    ) -> Result<Option<Vec<(String, TrustRow)>>, &'static str> {
        self.asked
            .push(ids.iter().map(|s| (*s).to_owned()).collect());
        self.answer.clone()
    }
}

fn label(id: String, label: &str) -> (String, TrustRow) {
    (
        id,
        TrustRow {
            label: label.into(),
            verified_at: None,
        },
    )
}

#[test]
fn an_empty_input_reads_no_store() {
    let mut store = Store {
        asked: Vec::new(),
        answer: Err("never"),
    };
    assert_eq!(delivered(&mut store, &[]), Ok(Some(Vec::new())));
    assert!(store.asked.is_empty());
}

#[test]
fn a_store_error_passes_through_unchanged() {
    let mut store = Store {
        asked: Vec::new(),
        answer: Err("OperationalError"),
    };
    assert_eq!(
        delivered(&mut store, &pool()),
        Err(DeliveredError::Store("OperationalError"))
    );
    assert_eq!(store.asked.len(), 1);
}

#[test]
fn only_the_labels_of_the_owners_records_are_delivered_and_none_stays_none() {
    let mut store = Store {
        asked: Vec::new(),
        answer: Ok(Some(vec![
            label(id(0), "imported"),
            label(id(1), "foreign"),
            label(id(2), "synced"),
            label(id(3), "Local"),
            // A later row of an id stands, as a dict's assignment does.
            label(id(1), "local"),
        ])),
    };
    let kept = delivered(&mut store, &pool())
        .expect("read")
        .expect("verified");
    let ids: Vec<PyStr> = kept.iter().map(|m| m.fields.id.clone()).collect();
    assert_eq!(ids, [cps(&id(0)), cps(&id(1)), cps(&id(2))]);
    let mut unverified = Store {
        asked: Vec::new(),
        answer: Ok(None),
    };
    assert_eq!(delivered(&mut unverified, &pool()), Ok(None));
}

#[test]
fn a_lone_surrogate_id_is_declined_before_the_read() {
    let mut odd = pool();
    odd[2].fields.id = vec![0x30, 0xd800];
    let mut store = Store {
        asked: Vec::new(),
        answer: Ok(Some(Vec::new())),
    };
    assert_eq!(delivered(&mut store, &odd), Err(DeliveredError::NotUnicode));
    assert!(store.asked.is_empty());
}

fn item(id: &str, text: &str) -> Item {
    Item {
        id: cps(id),
        text: cps(text),
        short: PyStr::new(),
        more: false,
        name: PyStr::new(),
        said: 1,
        disputed: false,
        source: PyStr::new(),
        changed: false,
        waits: false,
        untrue: PyStr::new(),
    }
}

fn printed(lists: [&[Item]; 4]) -> (String, usize) {
    let layout = lay_out(lists).expect("a layout");
    let text = layout.text(None);
    assert!(text.len() <= CEILING);
    let text = text.iter().map(|&c| char::from_u32(c).unwrap()).collect();
    (text, layout.left_out)
}

#[test]
fn an_item_s_name_and_marks_stand_around_its_text() {
    let mut value = item("a", "Two of five.\n\nNext: docs.");
    value.name = cps("release");
    value.said = 2;
    value.disputed = true;
    let (text, _) = printed([&[], &[], &[value], &[]]);
    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!(lines[..3], [HEADER, LABELS[2], "- release: Two of five."]);
    assert_eq!(
        lines[3],
        format!("  Next: docs. (said 2 times) {DISPUTED_MARK}")
    );
    assert_eq!(lines.len(), 4, "an empty list prints no label");
    let mut rule = item("r", "Never push.");
    rule.source = cps("inferred");
    let (text, _) = printed([&[rule], &[], &[], &[]]);
    assert!(text.ends_with("\n- Never push. [source: inferred]"));
}

#[test]
fn empty_lists_print_nothing_not_the_header() {
    let blank = [item("a", " \n\t")];
    assert_eq!(
        printed([&[], &[], &[], &[]]),
        (String::new(), 0),
        "no lists"
    );
    assert_eq!(printed([&blank, &[], &[], &blank]), (String::new(), 0));
}

#[test]
fn a_long_rule_is_cut_after_a_sentence_and_only_when_the_brief_is_full() {
    let long = "This says what is to be done here. ".repeat(100);
    let (text, _) = printed([&[item("a", &long)], &[], &[], &[]]);
    assert!(!text.contains(CUT_MARK) && text.contains(long.trim_end()));
    let longer = long.repeat(2);
    let short = item("b", "Short.");
    let (text, left_out) = printed([&[item("a", &longer), short], &[], &[], &[]]);
    assert!(text.contains(&format!("to be done here. {CUT_MARK}\n- Short.")));
    assert_eq!(left_out, 0);
}

#[test]
fn the_rules_left_out_are_counted_and_the_values_keep_their_room() {
    let rules: Vec<Item> = (0..40)
        .map(|i| item(&format!("r{i}"), &format!("{i} {}.", "x".repeat(400))))
        .collect();
    let value = item("v", &"Step one of the release is done. ".repeat(60));
    let (text, left_out) = printed([&rules, &rules, &[value], &[item("n", "A note.")]]);
    assert!(text.contains(&format!("\n{left_out} more rules did not fit. ")));
    assert!(text.contains("\nCurrent values:\n- Step one"));
    assert!(left_out > 60 && left_out < 80);
    let endless = [item("x", &"x".repeat(9_000))];
    let (text, left_out) = printed([&endless, &[], &[], &[]]);
    assert_eq!(left_out, 1);
    assert!(text.contains("\n1 rule did not fit. Before you change something, "));
}
