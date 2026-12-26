//! Cases a plausible wrong composition fails: the leg set only when
//! truthy, the relations read nothing for no row, `_contradicted_by` on
//! every row, the excluded and the disabled scopes told apart, the held
//! flag only while the review is in force, non-text and unhashable ids as
//! the reference's dicts read them, the passes in the reference's order,
//! the links admission and the caller's origin handed to the commit legs
//! and to the expansion's verdict, an admission raise inside either
//! ending the call before the `search` event, the anchoring lent whole,
//! and the admission handle's link reads with their errors.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use bettermemory_core::admission::DriftScope;
use bettermemory_core::admission_handle::{AdmissionHandle, Sources};
use bettermemory_core::datetime::DateTime;
use bettermemory_core::handlers::search_request::hits::{
    attach_hit_relations, attach_matched_legs, attach_sources, KeptError, Lent, Relations,
    SearchError,
};
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::summaries::MemoryHit;
use bettermemory_core::records::{Confidence, Memory, Origin, Source};
use bettermemory_core::response_objections::{AdmissionError, ObjectionAdmission};
use bettermemory_core::response_reason::Raised;
use bettermemory_core::response_trust::{get, Row};
use bettermemory_core::store::caller::{Membership, Surface};
use bettermemory_core::verdict::VerdictAnchoring;
use common::admission_table::{self as at, alpha, handle, ids, Reads, Table};
use common::handler_search::{run, run_as, Caller, Links, Ran, Scripted, FILE};
use common::jsonl;
use common::search_front::{self as sf, cps};
use serde_json::{json, Value};

fn row(id: &str) -> Row {
    vec![(PyValue::str("id"), PyValue::str(id))]
}

fn now() -> DateTime {
    DateTime::from_isoformat(&cps("2026-06-01T12:00:00+00:00")).expect("now")
}

fn sourced(id: &str, source: Source) -> Memory {
    let mut memory =
        common::conflicts_queue::memory(cps(id), cps("b"), "2024-03-01T12:00:00+00:00");
    memory.fields.source = source;
    memory
}

#[test]
fn a_source_is_named_only_when_it_is_not_the_users_statement() {
    let mut out = vec![row("a"), row("b"), row("c"), row("d")];
    let memories = [
        sourced("a", Source::Inferred),
        sourced("b", Source::Explicit),
        sourced("c", Source::Correction),
    ];
    attach_sources(&mut out, &memories).expect("sources");
    assert_eq!(get(&out[0], "source"), Some(&PyValue::str("inferred")));
    assert_eq!(get(&out[1], "source"), None, "the user's own statement");
    assert_eq!(
        get(&out[2], "source"),
        Some(&PyValue::str("user-correction"))
    );
    assert_eq!(get(&out[3], "source"), None, "no record in the side list");
}

#[test]
fn the_last_record_given_for_an_id_names_the_source() {
    // The dict keeps the last value given for an id.
    let mut out = vec![row("a"), row("b")];
    let memories = [
        sourced("a", Source::Inferred),
        sourced("a", Source::Explicit),
        sourced("b", Source::Explicit),
        sourced("b", Source::Inferred),
    ];
    attach_sources(&mut out, &memories).expect("sources");
    assert_eq!(get(&out[0], "source"), None);
    assert_eq!(get(&out[1], "source"), Some(&PyValue::str("inferred")));
}

#[test]
fn a_source_pass_reads_ids_as_the_dict_does() {
    let memories = [sourced("a", Source::Inferred)];
    // `row["id"]` of a row with no id raises KeyError.
    let mut none: Vec<Row> = vec![Vec::new()];
    assert_eq!(attach_sources(&mut none, &memories), Err(Raised::KeyError));
    // `dict.get` of an unhashable key raises TypeError.
    let mut list = vec![vec![(PyValue::str("id"), PyValue::List(Vec::new()))]];
    assert_eq!(attach_sources(&mut list, &memories), Err(Raised::TypeError));
    // A hashable id that is no text names no record.
    let mut int = vec![vec![(PyValue::str("id"), PyValue::int(7))]];
    attach_sources(&mut int, &memories).expect("an int id");
    assert_eq!(get(&int[0], "source"), None);
    // A row before the raise keeps what it was given.
    let mut mixed = vec![row("a"), Vec::new()];
    assert_eq!(attach_sources(&mut mixed, &memories), Err(Raised::KeyError));
    assert_eq!(get(&mixed[0], "source"), Some(&PyValue::str("inferred")));
}

#[test]
fn a_leg_is_set_only_when_truthy() {
    let mut out = vec![row("a"), row("b"), row("c")];
    let legs = vec![
        ("a".to_owned(), "lexical".to_owned()),
        ("b".to_owned(), String::new()),
        ("a".to_owned(), "expansion".to_owned()),
    ];
    attach_matched_legs(&mut out, &legs).expect("legs");
    // The dict keeps the last value given for an id.
    assert_eq!(
        get(&out[0], "matched_leg"),
        Some(&PyValue::str("expansion"))
    );
    assert_eq!(get(&out[1], "matched_leg"), None, "an empty leg is falsy");
    assert_eq!(get(&out[2], "matched_leg"), None, "no leg");
}

#[test]
fn a_row_without_an_id_raises_key_error() {
    let mut out = vec![vec![(PyValue::str("snippet"), PyValue::str("x"))]];
    assert_eq!(
        attach_matched_legs(&mut out, &Vec::new()),
        Err(Raised::KeyError)
    );
}

fn relations(
    out: &mut [Row],
    script: Value,
    excluded: &[PyStr],
    disabled: &[PyStr],
    tau_set: bool,
) -> (Value, Value) {
    let opened = sf::open("main", &[]);
    let conn = opened.store.connection();
    let reads = Rc::new(RefCell::new(Vec::new()));
    let mut objections = Scripted {
        conn,
        script: script.clone(),
        reads: Rc::clone(&reads),
    };
    let mut standing = Scripted {
        conn,
        script,
        reads: Rc::clone(&reads),
    };
    let mut links = Links {
        hidden: Rc::default(),
        log: Rc::default(),
    };
    let mut rel = Relations {
        objections: &mut objections,
        standing: &mut standing,
        tau_set,
    };
    let memories = Vec::new();
    let hits: Vec<MemoryHit> = out
        .iter()
        .filter_map(|r| {
            let Some(PyValue::Str(id)) = get(r, "id") else {
                return None;
            };
            Some(MemoryHit::new(
                id.clone(),
                vec![],
                Confidence::Medium,
                vec![],
                0.0,
                now(),
                now(),
            ))
        })
        .collect();
    let got: Result<(), SearchError<(), ()>> = attach_hit_relations(
        out,
        &hits,
        &memories,
        &mut rel,
        &mut links,
        excluded,
        disabled,
        &now(),
    );
    if let Err(e) = got {
        panic!("relations: {e:?}");
    }
    let r = Value::Array(reads.borrow().clone());
    let l = Value::Array(links.log.borrow().clone());
    (r, l)
}

#[test]
fn no_row_reads_nothing() {
    let (reads, links) = relations(&mut [], json!({}), &[], &[], true);
    assert_eq!(reads, json!([]));
    assert_eq!(links, json!([]));
}

#[test]
fn every_row_carries_its_contradictions() {
    let a = "01J00000000000000000000000";
    let b = "01J00000000000000000000001";
    let mut out = vec![row(a), row(b)];
    let script = json!({"links": [["01J00000000000000000000003", "contradicts", b, null]]});
    relations(&mut out, script, &[], &[], true);
    assert_eq!(
        get(&out[0], "_contradicted_by"),
        Some(&PyValue::List(vec![]))
    );
    assert_eq!(
        get(&out[1], "_contradicted_by"),
        Some(&PyValue::List(vec![PyValue::str(
            "01J00000000000000000000003"
        )]))
    );
}

#[test]
fn an_excluded_scope_hides_the_annotation_but_still_objects() {
    let b = "01J00000000000000000000001";
    let mut out = vec![row(b)];
    // Record 3 is scoped `db`.
    let script = json!({"links": [["01J00000000000000000000003", "contradicts", b, null]]});
    relations(&mut out, script.clone(), &[cps("db")], &[], true);
    assert_eq!(get(&out[0], "contradicts"), None);
    assert_eq!(
        get(&out[0], "_contradicted_by"),
        Some(&PyValue::List(vec![PyValue::str(
            "01J00000000000000000000003"
        )]))
    );
    let mut out = vec![row(b)];
    relations(&mut out, script, &[cps("db")], &[cps("db")], true);
    assert_eq!(
        get(&out[0], "_contradicted_by"),
        Some(&PyValue::List(vec![]))
    );
}

#[test]
fn held_only_while_the_review_is_in_force() {
    let b = "01J00000000000000000000001";
    let script = json!({"returned": [b], "standing": [{
        "id": b, "category": "ambient", "updated": "2026-05-28T12:00:00+00:00",
        "scopes": ["tools"], "recorded": null, "log_mac": null,
        "probability": null, "body_sha256": null}]});
    let mut out = vec![row(b)];
    relations(&mut out, script.clone(), &[], &[], true);
    assert_eq!(get(&out[0], "held"), Some(&PyValue::Bool(true)));
    let mut out = vec![row(b)];
    let (reads, _) = relations(&mut out, script, &[], &[], false);
    assert_eq!(get(&out[0], "held"), None);
    assert!(
        !reads.to_string().contains("returned_rows"),
        "no mark read while the review is off"
    );
}

#[test]
fn a_fact_whose_replacement_was_removed_is_held() {
    let b = "01J00000000000000000000001";
    let script = json!({"returned": [b], "standing": [{
        "id": b, "category": "fact", "updated": "2026-05-28T12:00:00+00:00",
        "scopes": ["tools"], "recorded": null, "log_mac": null,
        "probability": null, "body_sha256": null}]});
    let mut out = vec![row(b)];
    relations(&mut out, script, &[], &[], true);
    assert_eq!(get(&out[0], "held"), Some(&PyValue::Bool(true)));
}

#[test]
fn the_passes_run_in_the_reference_order() {
    let rows = jsonl(FILE);
    let header = &rows[0];
    let opened = sf::open("main", &[]);
    let case = rows
        .iter()
        .find(|r| r["label"] == "recent negative outcomes")
        .expect("the case");
    let ran = run(&opened, header, case, now());
    let kinds: Vec<&str> = ran
        .reads
        .as_array()
        .expect("reads")
        .iter()
        .map(|r| r[0].as_str().expect("kind"))
        .collect();
    assert_eq!(
        kinds,
        [
            "trust_rows",
            "negative_uses",
            "events_of_kinds",
            "links_for_many",
            "open_conflict_pairs",
            "returned_rows"
        ]
    );
    let answer = ran.answer.expect("an answer");
    let first = &answer[0]["d"];
    let keys: Vec<&str> = first
        .as_array()
        .expect("pairs")
        .iter()
        .map(|p| p[0].as_str().expect("key"))
        .collect();
    assert_eq!(keys.last(), Some(&"use_token"), "tokens after every field");
    assert!(
        !keys.contains(&"matched_leg"),
        "the wire shape drops the leg"
    );
    assert!(!keys.contains(&"_contradicted_by"));
    // The event reads the leg the signals set.
    let event = ran
        .recorded
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r[0] == "search")
        .expect("the event");
    let legs = event[1]["d"]
        .as_array()
        .expect("pairs")
        .iter()
        .find(|p| p[0] == "matched_leg")
        .expect("legs");
    assert!(legs[1]
        .as_array()
        .expect("list")
        .iter()
        .all(|l| l.is_string()));
}

#[test]
fn the_handle_reads_links_as_a_link_read_asks() {
    // No caller, no model: nothing admitted, nothing read, nothing raised.
    let mut h = AdmissionHandle::new(Surface::SearchAutoScope, None, None).on(Surface::Links);
    ObjectionAdmission::prime(&mut h, &[cps("a"), cps("b")]).expect("prime");
    assert_eq!(ObjectionAdmission::admits_id(&mut h, &cps("a")), Ok(false));
    assert_eq!(h.surface, Surface::Links);
}

#[test]
fn a_non_text_id_is_looked_up_as_the_reference_dicts_do() {
    // `str(5)` is asked for, but `dict.get(5)` and `5 in held` miss the
    // text keys: no contradiction and no held flag land on the row.
    let five = "5";
    let script = json!({
        "links": [["01J00000000000000000000003", "contradicts", five, null]],
        "returned": [five],
        "standing": [{
            "id": five, "category": "ambient", "updated": "2026-05-28T12:00:00+00:00",
            "scopes": ["tools"], "recorded": null, "log_mac": null,
            "probability": null, "body_sha256": null}],
    });
    let mut out = vec![vec![(PyValue::str("id"), PyValue::int(5))]];
    let (reads, _) = relations(&mut out, script, &[], &[], true);
    assert_eq!(
        get(&out[0], "_contradicted_by"),
        Some(&PyValue::List(vec![]))
    );
    assert_eq!(get(&out[0], "held"), None);
    assert!(
        reads.to_string().contains(r#"["standing_rows",["5"]]"#),
        "str(5) is asked for: {reads}"
    );
}

#[test]
fn an_unhashable_id_raises_type_error_at_the_rejections() {
    let opened = sf::open("main", &[]);
    let conn = opened.store.connection();
    let reads = Rc::new(RefCell::new(Vec::new()));
    let mut objections = Scripted {
        conn,
        script: json!({}),
        reads: Rc::clone(&reads),
    };
    let mut standing = Scripted {
        conn,
        script: json!({}),
        reads: Rc::clone(&reads),
    };
    let mut rel = Relations {
        objections: &mut objections,
        standing: &mut standing,
        tau_set: true,
    };
    let mut links = Links {
        hidden: Rc::default(),
        log: Rc::default(),
    };
    let mut out = vec![vec![(PyValue::str("id"), PyValue::List(vec![]))]];
    let got: Result<(), SearchError<(), ()>> =
        attach_hit_relations(&mut out, &[], &[], &mut rel, &mut links, &[], &[], &now());
    assert!(matches!(got, Err(SearchError::Row(Raised::TypeError))));
    assert_eq!(links.log.borrow().len(), 0, "no link read after the raise");
}

fn origin() -> Option<Origin> {
    Some(Origin {
        cwd: Some(cps("/work/x")),
        repo: Some(cps("git@example.invalid:x.git")),
        branch: None,
        worktree_root: None,
        source: None,
    })
}

fn case(label: &str) -> (Value, Value) {
    let rows = jsonl(FILE);
    let row = rows
        .iter()
        .find(|r| r["label"] == label)
        .expect("the case")
        .clone();
    (rows[0].clone(), row)
}

fn search_event(ran: &Ran) -> bool {
    ran.recorded
        .as_array()
        .expect("rows")
        .iter()
        .any(|r| r[0] == "search")
}

fn served_ids(ran: &Ran) -> Value {
    let event = ran
        .recorded
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r[0] == "search")
        .expect("the event");
    event[1]["d"]
        .as_array()
        .expect("pairs")
        .iter()
        .find(|p| p[0] == "returned")
        .expect("returned")[1]
        .clone()
}

#[test]
fn the_legs_and_the_verdict_read_the_links_admission_at_the_caller() {
    // A caller in a repository: the commit legs (a caller's pass) and the
    // expansion's verdict each prime the links admission with what they
    // read, the hits' ids and the top hit's id.
    let (header, row) = case("expand the top hit");
    let opened = sf::open("main", &[]);
    let links = Links {
        hidden: Rc::default(),
        log: Rc::default(),
    };
    let log = Rc::clone(&links.log);
    let ran = run_as(
        &opened,
        &header,
        &row,
        now(),
        Caller {
            links,
            origin: origin(),
        },
    );
    assert!(ran.answer.is_ok(), "{:?}", ran.answer);
    let served = served_ids(&ran);
    let top = served[0].clone();
    let log = log.borrow();
    assert_eq!(log.first(), Some(&json!(["prime", served])), "{log:?}");
    assert_eq!(log.last(), Some(&json!(["prime", [top]])), "{log:?}");
    // The caller outside a repository: neither primes it with those.
    let ran = run(&opened, &header, &row, now());
    let calls = ran.links.as_array().expect("calls");
    assert!(!calls.contains(&json!(["prime", served])), "{calls:?}");
    assert!(!calls.contains(&json!(["prime", [top]])), "{calls:?}");
}

/// A links admission whose `n`th `DriftScope::prime` keeps an error, as
/// the handle keeps a failed homes read; the link reads never fail.
#[derive(Clone)]
struct FailsAt {
    primes: Rc<RefCell<usize>>,
    fail_at: usize,
    kept: Rc<RefCell<Option<AdmissionError>>>,
}

impl ObjectionAdmission for FailsAt {
    fn prime(&mut self, _ids: &[PyStr]) -> Result<(), AdmissionError> {
        Ok(())
    }
    fn admits_id(&mut self, _id: &[u32]) -> Result<bool, AdmissionError> {
        Ok(true)
    }
}

impl DriftScope for FailsAt {
    fn prime(&mut self, _ids: &[String]) {
        *self.primes.borrow_mut() += 1;
        if *self.primes.borrow() == self.fail_at {
            *self.kept.borrow_mut() = Some(AdmissionError("RuntimeError".into()));
        }
    }
    fn drift_counts(&mut self, _id: &str) -> bool {
        false
    }
}

impl KeptError for FailsAt {
    fn kept(&self) -> Option<AdmissionError> {
        self.kept.borrow().clone()
    }
}

#[test]
fn an_admission_raise_in_the_legs_or_the_verdict_ends_the_call() {
    let (header, row) = case("expand the top hit");
    let opened = sf::open("main", &[]);
    // Fails at the legs' prime (1) and at the verdict's (2).
    for fail_at in [1, 2] {
        let links = FailsAt {
            primes: Rc::default(),
            fail_at,
            kept: Rc::default(),
        };
        let ran = run_as(
            &opened,
            &header,
            &row,
            now(),
            Caller {
                links,
                origin: origin(),
            },
        );
        assert_eq!(
            ran.answer,
            Err(r#"Admission(AdmissionError("RuntimeError"))"#.to_owned()),
            "failing at prime {fail_at}"
        );
        assert!(!search_event(&ran), "no search event after the raise");
        if fail_at == 1 {
            // Raised out of the legs: no trust, use or link row is read.
            assert_eq!(ran.reads, json!([]), "nothing read after the legs");
        }
    }
    // Past both primes nothing fails.
    let links = FailsAt {
        primes: Rc::default(),
        fail_at: 3,
        kept: Rc::default(),
    };
    let primes = Rc::clone(&links.primes);
    let ran = run_as(
        &opened,
        &header,
        &row,
        now(),
        Caller {
            links,
            origin: origin(),
        },
    );
    assert!(ran.answer.is_ok());
    assert!(search_event(&ran));
    assert_eq!(*primes.borrow(), 2);
}

#[test]
fn a_homes_read_that_raises_in_the_legs_ends_the_call() {
    // The handle keeps the legs' failed homes read as the request's
    // error; the reference raised it out of `CommitLegs.prime`, before the
    // link reads, the tokens and the `search` event.
    let (header, row) = case("plain");
    let opened = sf::open("main", &[]);
    let (searcher, reads) = handle(Surface::SearchUnscoped, Some(alpha()), at::rows());
    reads.borrow_mut().fail_at = vec![1];
    let links = searcher.on(Surface::Links);
    let ran = run_as(
        &opened,
        &header,
        &row,
        now(),
        Caller {
            links,
            origin: origin(),
        },
    );
    assert_eq!(
        ran.answer,
        Err(r#"Admission(AdmissionError("RuntimeError"))"#.to_owned())
    );
    assert!(!search_event(&ran));
    assert_eq!(reads.borrow().asked.len(), 1, "nothing read after it");
    // The same caller with no repository opens no legs: no read fails.
    let (searcher, reads) = handle(Surface::SearchUnscoped, Some(alpha()), at::rows());
    reads.borrow_mut().fail_at = vec![1];
    let ran = run_as(
        &opened,
        &header,
        &row,
        now(),
        Caller {
            links: searcher.on(Surface::Links),
            origin: None,
        },
    );
    assert!(ran.answer.is_ok(), "{:?}", ran.answer);
    assert!(search_event(&ran));
}

#[test]
fn the_anchoring_is_lent_whole() {
    let log = Rc::new(RefCell::new(Vec::new()));
    let mut anchors = common::commit_legs::Anchors {
        table: json!({"R1": {"root": "/r", "rule": "home_checkout"}}),
        log: Rc::clone(&log),
    };
    let mut lent = Lent(&mut anchors);
    VerdictAnchoring::prime(&mut lent, &ids(&["R1"]));
    let anchor = lent.for_record("R1", Some(&cps("/o")));
    let anchor = anchor.expect("the borrowed anchoring's anchor");
    assert_eq!(anchor.root.as_deref(), Some("/r"));
    assert_eq!(anchor.rule, "home_checkout");
    assert!(lent.for_record("R2", None).is_none());
    assert_eq!(
        *log.borrow(),
        vec![
            json!(["anc_prime", ["R1"]]),
            json!(["for_record", "R1", "/o"]),
            json!(["for_record", "R2", null]),
        ]
    );
}

#[test]
fn the_handle_passes_a_raise_up_by_its_class() {
    // A homes read that raises: its class.
    let (h, reads) = handle(Surface::SearchUnscoped, Some(alpha()), at::rows());
    let mut links = h.on(Surface::Links);
    reads.borrow_mut().fail_at = vec![1];
    assert_eq!(
        ObjectionAdmission::prime(&mut links, &[cps("R1")]),
        Err(AdmissionError("RuntimeError".into()))
    );
    assert_eq!(links.kept(), None, "a fallible read keeps nothing");
    assert_eq!(
        ObjectionAdmission::admits_id(&mut links, &cps("R1")),
        Ok(true)
    );
    // A projects read that raises: the model error's class.
    let reads = Rc::new(RefCell::new(Reads::default()));
    let table = Table {
        rows: at::rows()
            .into_iter()
            .map(|r| (r.record_id.clone(), r))
            .collect(),
        reads: Rc::clone(&reads),
    };
    let broken = Membership::read(&rusqlite::Connection::open_in_memory().expect("memory"));
    let mut links = AdmissionHandle::new(
        Surface::Links,
        Some(alpha()),
        Some(Sources::new(
            Box::new(move || broken.clone()),
            Box::new(table),
        )),
    );
    assert_eq!(
        ObjectionAdmission::admits_id(&mut links, &cps("R1")),
        Err(AdmissionError("OperationalError".into()))
    );
    // An infallible view's error is kept, and read back by its class.
    DriftScope::prime(&mut links, &ids(&["R2"]));
    let _ = DriftScope::drift_counts(&mut links, "R2");
    assert_eq!(
        links.kept(),
        Some(AdmissionError("OperationalError".into()))
    );
}

#[test]
fn a_lone_surrogate_id_is_keyed_as_u_fffd() {
    let (h, reads) = handle(Surface::SearchUnscoped, Some(alpha()), at::rows());
    let mut links = h.on(Surface::Links);
    ObjectionAdmission::prime(&mut links, &[vec![0xD800], cps("R1")]).expect("prime");
    assert_eq!(
        reads.borrow().asked,
        vec![ids(&["\u{FFFD}", "R1"])],
        "the memo key of a lone surrogate"
    );
}

#[test]
fn the_verdict_reads_its_own_stale_days() {
    // Two records verified sixty days back, the response builder's 30
    // stale days and the verdict's 90, a path a claim cites missing: the
    // verdict reads the record as within its 90 days and recommends a
    // check; read with 30 it would be stale and require one.
    let (header, row) = case("stale days apart");
    let recipe = row["extra"]["recipe"].as_array().expect("recipe").clone();
    let opened = sf::open("main", &recipe);
    let ran = run(&opened, &header, &row, now());
    let answer = ran.answer.expect("an answer");
    let top = answer[0]["d"].as_array().expect("pairs");
    let verdict = top
        .iter()
        .find(|p| p[0] == "staleness_verdict")
        .expect("a verdict");
    assert_eq!(verdict[1], "spot_check_recommended", "{top:?}");
}
