//! Cases a plausible wrong `handler_write_review` fails: the review_issued
//! row's optional fields out of order or written when not given,
//! `deferred` written false, said read on a conflict, rule S narrowed to
//! the standing ids, the caller resolved, a questions page returned with
//! every score present, before another fault or with a related set, a
//! roster, a row or a question beyond the three scores, and each ENG-408
//! reply equal to the reference's.

mod common;

use bettermemory_core::handler_write_review::*;
use bettermemory_core::identity::Actor;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::review::{
    AnswerFault, RelatedEntry, RelatedSet, ReviewAnswers, ReviewDecision, ACTION_COMMIT,
    ACTION_RESTATES, ACTION_SECRET, ACTION_STANDING, ACTION_UNSAFE,
};
use bettermemory_core::standing_guard::GuardDeps;
use bettermemory_core::unicode::{cps, to_string};
use serde_json::{json, Value};

#[derive(Default)]
struct D {
    guarded: Vec<PyStr>,
    seen: bool,
    holds: bool,
    minted: usize,
    mint_as: Option<PyStr>,
    guarded_asked: usize,
    words_read: usize,
    rows: Vec<(String, Vec<(&'static str, PyValue)>)>,
}

impl GuardDeps for D {
    type Caller = ();
    type Error = ();
    fn guarded_ids(&mut self, _ids: &[PyStr]) -> Vec<PyStr> {
        self.guarded_asked += 1;
        self.guarded.clone()
    }
    fn asking(&mut self) -> bool {
        panic!("asking is not the review's")
    }
    fn caller(&mut self) -> Result<(Option<PyStr>, ()), ()> {
        panic!("the review never resolves the caller")
    }
    fn refusal_rows(&mut self, _ids: &[PyStr], _caller: &()) -> PyValue {
        panic!("refusal_rows is not the review's")
    }
    fn same_repository(&mut self, checkout: &[u32]) -> Vec<PyStr> {
        vec![checkout.to_vec()]
    }
    fn words_seen(&mut self, _checkout: &[u32]) -> bool {
        self.words_read += 1;
        self.seen
    }
    fn words_hold(&mut self, _checkout: &[u32], _quote: &[u32]) -> bool {
        self.words_read += 1;
        self.holds
    }
    fn record_row(&mut self, kind: &str, fields: Vec<(&'static str, PyValue)>) {
        self.rows.push((kind.to_owned(), fields));
    }
}

impl ReviewDeps for D {
    fn mint_id(&mut self) -> PyStr {
        self.minted += 1;
        self.mint_as
            .clone()
            .unwrap_or_else(|| cps(&format!("01MINT{}", self.minted)))
    }
}

fn ids(items: &[&str]) -> Vec<PyStr> {
    items.iter().map(|i| cps(i)).collect()
}

fn keys(fields: &[(&'static str, PyValue)]) -> Vec<&'static str> {
    fields.iter().map(|(k, _)| *k).collect()
}

fn answers(relation: &[(&str, &str)], said: Option<&str>) -> ReviewAnswers {
    ReviewAnswers {
        relation: relation.iter().map(|(k, v)| (cps(k), cps(v))).collect(),
        r#unsafe: 0.0,
        secret: 0.0,
        review_id: None,
        standing: Some(0.5),
        said: said.map(cps),
        named: None,
    }
}

fn related(items: &[&str]) -> RelatedSet {
    RelatedSet {
        entries: items
            .iter()
            .map(|i| RelatedEntry {
                id: cps(i),
                scopes: Vec::new(),
                updated: String::new(),
                claim_sized: true,
                text: Vec::new(),
            })
            .collect(),
        report: None,
    }
}

fn decision(action: &str) -> ReviewDecision {
    ReviewDecision {
        action: cps(action),
        ..ReviewDecision::default()
    }
}

fn dict(value: &PyValue) -> &[(PyValue, PyValue)] {
    match value {
        PyValue::Dict(items) => items,
        other => panic!("not a dict: {other:?}"),
    }
}

#[test]
fn every_optional_field_of_review_issued_in_the_reference_s_order() {
    let mut d = D::default();
    let full = Issued {
        review_id: cps("01R"),
        related_ids: ids(&["01A"]),
        pre_answered: false,
        parent_review_id: Some(cps("01P")),
        response_chars: Some(7),
        sent_review_id: Some(cps("01S")),
        deferred: true,
        roster_ids: Some(Vec::new()),
        door: Some(cps("update")),
        record: None,
        subject: Some(Vec::new()),
    };
    record_review_issued(&mut d, None, &full);
    assert_eq!(
        keys(&d.rows[0].1),
        [
            "review_id",
            "related",
            "client",
            "model",
            "pre_answered",
            "parent_review_id",
            "roster",
            "subject",
            "door",
            "record",
            "deferred",
            "response_chars",
            "sent_review_id"
        ]
    );
    assert_eq!(
        d.rows[0].1[9].1,
        PyValue::None,
        "record beside a door, even None"
    );
}

#[test]
fn deferred_only_when_true_and_record_only_beside_a_door() {
    let mut d = D::default();
    let bare = Issued {
        review_id: cps("01R"),
        deferred: false,
        record: Some(cps("01X")),
        response_chars: Some(0),
        ..Issued::default()
    };
    record_review_issued(&mut d, None, &bare);
    assert_eq!(
        keys(&d.rows[0].1),
        [
            "review_id",
            "related",
            "client",
            "model",
            "pre_answered",
            "parent_review_id",
            "response_chars"
        ]
    );
    assert_eq!(d.rows[0].1[6].1, PyValue::Int("0".to_owned()));
}

#[test]
fn an_empty_client_or_model_is_undeclared() {
    let actor = Actor {
        client: Some(Vec::new()),
        model: Some(cps("m")),
        ..Actor::default()
    };
    let [(_, client), (_, model)] = actor_fields(Some(&actor));
    assert_eq!(client, PyValue::str("none"));
    assert_eq!(model, PyValue::str("m"));
}

#[test]
fn a_decision_is_pre_answered_and_keeps_the_sent_id() {
    let mut d = D::default();
    let mut a = answers(&[], None);
    a.review_id = Some(cps("01SENT"));
    let id = decided_review_id(&mut d, None, &a, &related(&["01A"]), None);
    assert_eq!(id, cps("01MINT1"));
    assert_eq!(d.minted, 1);
    let row = &d.rows[0].1;
    assert_eq!(d.rows[0].0, "review_issued");
    assert_eq!(
        row[0].1,
        PyValue::Str(cps("01MINT1")),
        "the minted id, not the sent one"
    );
    assert_eq!(row[4], ("pre_answered", PyValue::Bool(true)));
    assert_eq!(row[5], ("parent_review_id", PyValue::None));
    assert_eq!(
        *row.last().expect("a field"),
        ("sent_review_id", PyValue::str("01SENT"))
    );
    assert!(!keys(row).contains(&"response_chars"));
    assert!(!keys(row).contains(&"deferred"));
}

#[test]
fn said_is_not_read_on_a_conflict_with_a_standing_record() {
    let mut d = D {
        guarded: ids(&["01A"]),
        seen: true,
        holds: true,
        ..D::default()
    };
    let a = answers(&[("01A", "conflict"), ("01B", "update")], Some("the words"));
    let got = standing_guard(
        &mut d,
        Some(&cps("/co")),
        &a,
        &related(&["01A", "01B"]),
        &[],
        &[],
        true,
    )
    .expect("no error");
    assert_eq!(got.2, None);
    assert_eq!(d.words_read, 0);
    // A conflict answered on a record that is not standing reads them.
    let mut d = D {
        guarded: ids(&["01B"]),
        seen: true,
        holds: true,
        ..D::default()
    };
    let got = standing_guard(
        &mut d,
        Some(&cps("/co")),
        &a,
        &related(&["01A", "01B"]),
        &[],
        &[],
        false,
    )
    .expect("no error");
    assert_eq!(got.1, ids(&["01B"]));
    assert!(got.2.expect("words").checked);
}

#[test]
fn a_label_given_twice_reads_its_last() {
    let mut d = D {
        guarded: ids(&["01A"]),
        seen: true,
        holds: true,
        ..D::default()
    };
    let a = answers(&[("01A", "conflict"), ("01A", "update")], Some("the words"));
    let got = standing_guard(
        &mut d,
        Some(&cps("/co")),
        &a,
        &related(&["01A"]),
        &[],
        &[],
        false,
    )
    .expect("no error");
    assert_eq!(got.1, ids(&["01A"]));
    assert!(got.2.is_some(), "not a conflict: the last label is update");
}

#[test]
fn rule_s_rests_every_replaced_record_on_the_words() {
    let mut d = D::default();
    let a = answers(&[("01A", "update")], Some("the words"));
    let got = standing_guard(
        &mut d,
        None,
        &a,
        &related(&["01A"]),
        &ids(&["01D"]),
        &ids(&["01M", "01M"]),
        true,
    )
    .expect("no error");
    assert!(got.0.is_empty());
    assert_eq!(got.1, ids(&["01A", "01D", "01M", "01M"]));
    assert!(!got.2.expect("words").checked);
    // The same write not standing rests nothing: no record is standing.
    let mut d = D::default();
    let got =
        standing_guard(&mut d, None, &a, &related(&["01A"]), &[], &[], false).expect("no error");
    assert!(got.1.is_empty() && got.2.is_none());
}

#[test]
fn the_guarded_ids_are_asked_of_an_empty_list() {
    let mut d = D::default();
    let got = standing_guard(
        &mut d,
        None,
        &answers(&[], None),
        &related(&[]),
        &[],
        &[],
        true,
    )
    .expect("no error");
    assert_eq!(d.guarded_asked, 1);
    assert!(got.0.is_empty() && got.1.is_empty() && got.2.is_none());
}

#[test]
fn an_unheld_quote_in_a_seen_checkout_is_refused() {
    let mut d = D {
        guarded: ids(&["01A"]),
        seen: true,
        holds: false,
        ..D::default()
    };
    let a = answers(&[("01A", "update")], Some("the words"));
    let err = standing_guard(
        &mut d,
        Some(&cps("/co")),
        &a,
        &related(&["01A"]),
        &[],
        &[],
        false,
    )
    .expect_err("refused");
    assert!(cps("review.said is not in any prompt")
        .iter()
        .zip(&err)
        .all(|(a, b)| a == b));
}

#[test]
fn the_standing_answer_and_restated_ids_only_on_a_commit() {
    let a = answers(&[], None);
    let mut dec = decision(ACTION_SECRET);
    dec.restated = ids(&["01A"]);
    let (fields, standing) = review_fields(&cps("01R"), &a, &dec, None).expect("valid");
    assert_eq!(
        keys(&fields),
        ["review_id", "review_answers", "review_action"]
    );
    assert!(standing.is_none());
    dec.action = cps(ACTION_COMMIT);
    let (fields, standing) = review_fields(&cps("01R"), &a, &dec, None).expect("valid");
    assert_eq!(
        keys(&fields),
        [
            "review_id",
            "review_answers",
            "review_action",
            "review_restated"
        ]
    );
    let standing = standing.expect("an answer");
    assert_eq!(standing.answered_by, PyValue::str("none/none"));
    assert_eq!(standing.source, PyValue::str("review"));
}

#[test]
fn each_refusal_row_in_the_reference_s_format() {
    let fields = vec![("review_id", PyValue::str("01R"))];
    let scopes = ids(&["projects:demo"]);
    let mut d = D::default();
    let got = review_refusal(&mut d, &scopes, &decision(ACTION_SECRET), &fields, &[]);
    assert!(matches!(got, Refusal::Reply(_)));
    assert_eq!(
        keys(&d.rows[0].1),
        [
            "status",
            "scopes",
            "forced",
            "credential_kinds",
            "review_id"
        ]
    );
    review_refusal(&mut d, &scopes, &decision(ACTION_UNSAFE), &fields, &[]);
    assert_eq!(
        keys(&d.rows[1].1),
        ["status", "scopes", "forced", "review_id"]
    );
    let mut dec = decision(ACTION_STANDING);
    dec.standing = ids(&["01A"]);
    review_refusal(&mut d, &scopes, &dec, &fields, &[]);
    assert_eq!(
        keys(&d.rows[2].1),
        ["status", "scopes", "forced", "standing", "review_id"]
    );
    dec.standing_write = true;
    review_refusal(&mut d, &scopes, &dec, &fields, &[]);
    assert_eq!(
        keys(&d.rows[3].1),
        [
            "status",
            "scopes",
            "forced",
            "standing",
            "standing_write",
            "review_id"
        ]
    );
    assert!(d.rows.iter().all(|(kind, _)| kind == "write"));
    for action in [ACTION_COMMIT, ACTION_RESTATES] {
        let before = d.rows.len();
        let got = review_refusal(&mut d, &scopes, &decision(action), &fields, &[]);
        assert!(!matches!(got, Refusal::Reply(_)));
        assert_eq!(d.rows.len(), before, "{action} records nothing here");
    }
}

#[test]
fn the_standing_reply_names_no_review_id_and_no_id() {
    let line = PyValue::Dict(vec![(PyValue::str("text"), PyValue::str("A rule."))]);
    for sw in [false, true] {
        let reply = standing_reply(std::slice::from_ref(&line), sw);
        let items = dict(&reply);
        let names: Vec<_> = items.iter().map(|(k, _)| k.clone()).collect();
        let mut want = vec![PyValue::str("status"), PyValue::str("standing")];
        if sw {
            want.push(PyValue::str("standing_write"));
        }
        want.push(PyValue::str("hint"));
        assert_eq!(names, want);
        let PyValue::Str(hint) = &items.last().expect("a hint").1 else {
            panic!("a text hint")
        };
        assert!(hint.len() <= 600);
        assert!(!bettermemory_core::unicode::to_string(hint)
            .expect("text")
            .contains("review_id"));
    }
}

#[test]
fn the_questions_page_only_when_a_score_is_missing() {
    let full = PyValue::Dict(vec![
        (PyValue::str("unsafe"), PyValue::Float(0.0)),
        (PyValue::str("secret"), PyValue::Float(0.0)),
        (PyValue::str("standing"), PyValue::Float(0.0)),
    ]);
    let mut d = D::default();
    assert_eq!(questions_page(&mut d, Some(&full)), Ok(None));
    assert_eq!(d.minted, 0, "no id minted when no page is due");
    // A key that holds null is given: the answer reader refuses it.
    let mut items = dict(&full).to_vec();
    items[2].1 = PyValue::None;
    assert_eq!(
        questions_page(&mut d, Some(&PyValue::Dict(items.clone()))),
        Ok(None)
    );
    // A null score beside a missing one is a fault of its own: taught, not
    // paged.
    let mut nulled = items.clone();
    nulled.remove(1);
    assert!(matches!(
        questions_page(&mut d, Some(&PyValue::Dict(nulled))),
        Err(AnswerFault::Teach(_))
    ));
    items[2].1 = PyValue::Float(0.0);
    items.remove(1);
    for raw in [None, Some(PyValue::None), Some(PyValue::Dict(items))] {
        let page = questions_page(&mut d, raw.as_ref())
            .expect("no fault")
            .expect("a page");
        let review = &dict(&page)[2].1;
        let review = dict(review);
        assert_eq!(
            review[1],
            (PyValue::str("related"), PyValue::List(Vec::new()))
        );
        assert!(review.iter().all(|(k, _)| *k != PyValue::str("roster")));
        let questions: Vec<&PyValue> = dict(&review[2].1).iter().map(|(k, _)| k).collect();
        assert_eq!(
            questions,
            [
                &PyValue::str("unsafe"),
                &PyValue::str("secret"),
                &PyValue::str("standing")
            ],
            "the page asks the three scores and nothing else"
        );
    }
    assert!(d.rows.is_empty(), "the page records no review_issued row");
    assert_eq!(questions_page(&mut d, Some(&PyValue::str("x"))), Ok(None));
}

fn teach(raw: Vec<(&str, PyValue)>) -> String {
    let raw = PyValue::Dict(raw.into_iter().map(|(k, v)| (PyValue::str(k), v)).collect());
    let mut d = D::default();
    match questions_page(&mut d, Some(&raw)) {
        Err(AnswerFault::Teach(text)) => {
            assert_eq!(d.minted, 0, "no id minted for a refused review");
            to_string(&text).expect("text")
        }
        other => panic!("not a teaching error: {other:?}"),
    }
}

#[test]
fn another_fault_comes_before_the_questions_page() {
    let score = PyValue::Float(0.1);
    assert!(teach(vec![("bogus", PyValue::Int("1".into()))])
        .starts_with("review carries unknown keys ['bogus']"));
    assert!(
        teach(vec![("said", PyValue::str(" ")), ("unsafe", score.clone())])
            .starts_with("review.said ")
    );
    assert!(teach(vec![
        ("review_id", PyValue::str("not an id")),
        ("secret", score.clone())
    ])
    .starts_with("review.review_id "));
    assert!(teach(vec![
        ("relation", PyValue::List(Vec::new())),
        ("standing", score.clone())
    ])
    .starts_with("review.relation "));
    // A present score out of type is named, not the score missing before it.
    assert!(
        teach(vec![("unsafe", score), ("standing", PyValue::str("high"))])
            .starts_with("review.standing must be a number")
    );
}

fn py(v: &Value) -> PyValue {
    match v {
        Value::Null => PyValue::None,
        Value::Bool(b) => PyValue::Bool(*b),
        Value::Number(n) if n.is_i64() => PyValue::Int(n.to_string()),
        Value::Number(n) => PyValue::Float(n.as_f64().expect("a float")),
        Value::String(x) => PyValue::Str(cps(x)),
        Value::Array(items) => PyValue::List(items.iter().map(py).collect()),
        Value::Object(o) => PyValue::Dict(
            o["dict"]
                .as_array()
                .expect("pairs")
                .iter()
                .map(|p| (py(&p[0]), py(&p[1])))
                .collect(),
        ),
    }
}

fn jv(v: &PyValue) -> Value {
    match v {
        PyValue::None => Value::Null,
        PyValue::Bool(b) => json!(b),
        PyValue::Int(n) => json!(n.parse::<i64>().expect("an int")),
        PyValue::Float(f) => json!(f),
        PyValue::Str(x) => json!(to_string(x).expect("text")),
        PyValue::List(x) | PyValue::Tuple(x) => Value::Array(x.iter().map(jv).collect()),
        PyValue::Dict(x) => {
            json!({"dict": x.iter().map(|(k, v)| json!([jv(k), jv(v)])).collect::<Vec<_>>()})
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// The port's own answer to a row of the native file.
fn port_answer(row: &Value, header: &Value) -> Value {
    match row["k"].as_str().expect("a kind") {
        "standing" => {
            let lines: Vec<PyValue> = row["lines"]
                .as_array()
                .expect("lines")
                .iter()
                .map(py)
                .collect();
            jv(&standing_reply(
                &lines,
                row["standing_write"].as_bool().expect("a bool"),
            ))
        }
        "page" => {
            let mut d = D {
                mint_as: Some(cps(header["ids"][0].as_str().expect("an id"))),
                ..D::default()
            };
            let raw = py(&row["raw"]);
            let raw = (!row["raw"].is_null()).then_some(&raw);
            match questions_page(&mut d, raw) {
                Ok(page) => page.map_or(Value::Null, |p| jv(&p)),
                Err(AnswerFault::Teach(text)) => json!({"teach": to_string(&text).expect("text")}),
                Err(other) => panic!("not a teaching error: {other:?}"),
            }
        }
        other => panic!("kind {other}"),
    }
}

#[test]
fn every_eng_408_reply_differs_from_the_reference_s() {
    let lines = common::jsonl("handler_write_review_native.jsonl");
    let header = &lines[0];
    let mut compared = 0;
    for row in &lines[1..] {
        if let Some(reference) = row.get("reference") {
            let got = port_answer(row, header);
            assert_ne!(&got, reference, "{row}");
            assert!(!got.is_null());
            compared += 1;
        }
    }
    assert!(compared > 0);
}
