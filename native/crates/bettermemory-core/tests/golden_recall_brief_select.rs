//! Every case of `recall_brief_select.jsonl` (not gated) and
//! `recall_brief_select_ranked.jsonl` (Unicode and platform) against
//! `recall_brief`: `ranked_by`, `suppressed_reason` over a scripted
//! admission, `delivered` over a scripted store, `ranked` over a
//! scripted admission and pool provider, and `render_brief`, each call
//! the fakes saw compared with the reference's.

mod common;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use bettermemory_core::attestation_paths::Paths;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::membership::queries::HomeRow;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::recall_brief::{
    delivered, ranked, ranked_by, render_brief, suppressed_reason, BriefAdmission, DeliveredError,
    Marks, TrustRead, BRIEF_HEADER, BRIEF_STANDING_LABEL, BRIEF_SUMMARY_CHARS, BRIEF_WORK_LABEL,
};
use bettermemory_core::recall_settle::interrupted::Settings;
use bettermemory_core::records::Memory;
use bettermemory_core::search::hit::Drift;
use bettermemory_core::search::outer::{Admission, EffectError, OuterError};
use bettermemory_core::search::CorpusStats;
use bettermemory_core::store::caller::{Home, Relation, Val};
use bettermemory_core::store::provenance::TrustRow;
use bettermemory_core::unicode::{cps, is_space, to_string};
use bettermemory_core::verify_anchoring::anchor::AnchorPaths;
use bettermemory_core::verify_anchoring::detect::DriftError;
use bettermemory_core::verify_anchoring::passes::ReadAnchor;
use bettermemory_core::verify_anchoring::report::PathDriftReport;
use common::parity::Ledger;
use common::{assert_count, jsonl, str_output, text_field, written};
use serde_json::{json, Value};

const FILE: &str = "recall_brief_select.jsonl";
const RANKED_FILE: &str = "recall_brief_select_ranked.jsonl";

/// A `\uXXXX` spelling of every code point past printable ASCII, lone
/// surrogates included, as `json.dumps` writes them.
fn escaped(text: &[u32]) -> String {
    let mut out = String::new();
    for &c in text {
        match c {
            0x20..=0x7e if c != 0x22 && c != 0x5c => out.push(char::from_u32(c).unwrap()),
            0..=0xffff => out.push_str(&format!("\\u{c:04x}")),
            _ => {
                let v = c - 0x10000;
                out.push_str(&format!(
                    "\\u{:04x}\\u{:04x}",
                    0xd800 + (v >> 10),
                    0xdc00 + (v & 0x3ff)
                ));
            }
        }
    }
    out
}

fn memory(rec: &Value) -> Memory {
    let body = text_field(rec, "body");
    let mut fields = rec.as_object().expect("a record").clone();
    fields.remove("body");
    fields.remove("body_cps");
    let mut text = serde_json::to_string(&fields).expect("fields");
    text.pop();
    text.push_str(&format!(",\"body\":\"{}\"}}", escaped(&body)));
    Memory::from_payload(&written::payload(&text)).expect("a valid record")
}

fn records(header: &Value) -> Vec<Memory> {
    header["recs"]
        .as_array()
        .expect("recs")
        .iter()
        .map(memory)
        .collect()
}

fn pick(pool: &[Memory], at: &Value) -> Vec<Memory> {
    at.as_array()
        .expect("indices")
        .iter()
        .map(|i| pool[i.as_u64().expect("an index") as usize].clone())
        .collect()
}

fn ids_of(memories: &[Memory]) -> Value {
    memories
        .iter()
        .map(|m| Value::from(to_string(&m.fields.id).expect("an id")))
        .collect()
}

// -- suppressed_reason ------------------------------------------------------

struct Scripted {
    home: Value,
    rel: Relation,
    log: RefCell<Vec<Value>>,
}

fn relation_named(name: &str) -> Relation {
    [
        Relation::Unknown,
        Relation::GlobalNamed,
        Relation::Global,
        Relation::OtherTenant,
        Relation::SameProject,
        Relation::SubProject,
        Relation::OtherProject,
    ]
    .into_iter()
    .find(|r| r.name() == name)
    .expect("a relation")
}

pub fn home_row(unresolved: bool) -> HomeRow {
    HomeRow {
        record_id: cps("r"),
        kind: cps("project"),
        checkout: PyValue::None,
        rule: cps("rule"),
        decided: cps("now"),
        recorded_project: cps("proj"),
        home: Home {
            project: Val::Text(cps("proj")),
            chain: vec![cps("proj")],
            tenant: Val::Null,
            unresolved,
            named: Vec::new(),
        },
    }
}

impl BriefAdmission for Scripted {
    type Error = &'static str;

    fn home(&self, id: &str) -> Result<Option<Rc<HomeRow>>, &'static str> {
        self.log.borrow_mut().push(json!(["home", id]));
        match &self.home {
            Value::Null => Ok(None),
            Value::String(_) => Err("LookupError"),
            h => Ok(Some(Rc::new(home_row(
                h["unresolved"].as_bool().expect("unresolved"),
            )))),
        }
    }

    fn relation(&self, home: Option<&Home>) -> Relation {
        let home = home.expect("a home");
        self.log
            .borrow_mut()
            .push(json!(["relation", home.unresolved]));
        self.rel
    }
}

fn suppressed_row(row: &Value) {
    let adm = Scripted {
        home: row["home"].clone(),
        rel: relation_named(row["rel"].as_str().expect("rel")),
        log: RefCell::new(Vec::new()),
    };
    let o = match suppressed_reason(&adm, "01JA0000000000000000000003") {
        Ok(reason) => json!(reason),
        Err(class) => json!({ "err": class }),
    };
    assert_eq!(o, row["o"], "{row}");
    assert_eq!(Value::from(adm.log.into_inner()), row["log"], "{row}");
}

// -- delivered --------------------------------------------------------------

struct Store {
    trust: Value,
    fail: bool,
    log: Vec<Value>,
}

impl TrustRead for Store {
    type Error = &'static str;

    fn trust_rows(
        &mut self,
        ids: &[&str],
    ) -> Result<Option<Vec<(String, TrustRow)>>, &'static str> {
        self.log.push(json!(["trust", ids]));
        if self.fail {
            return Err("OSError");
        }
        let Some(trust) = self.trust.as_object() else {
            return Ok(None);
        };
        Ok(Some(
            ids.iter()
                .filter_map(|&id| {
                    trust.get(id).map(|label| {
                        let row = TrustRow {
                            label: label.as_str().expect("a label").to_owned(),
                            verified_at: None,
                        };
                        (id.to_owned(), row)
                    })
                })
                .collect(),
        ))
    }
}

fn delivered_row(row: &Value, template: &Memory) {
    let memories: Vec<Memory> = row["ids"]
        .as_array()
        .expect("ids")
        .iter()
        .map(|id| {
            let mut m = template.clone();
            m.fields.id = cps(id.as_str().expect("an id"));
            m
        })
        .collect();
    let mut store = Store {
        trust: row["trust"].clone(),
        fail: row["raise"].as_bool().expect("raise"),
        log: Vec::new(),
    };
    let o = match delivered(&mut store, &memories) {
        Ok(None) => Value::Null,
        Ok(Some(kept)) => ids_of(&kept),
        Err(DeliveredError::Store(class)) => json!({ "err": class }),
        Err(DeliveredError::NotUnicode) => panic!("no fixture id holds a surrogate"),
    };
    assert_eq!(o, row["o"], "{row}");
    assert_eq!(Value::from(store.log), row["log"], "{row}");
}

// -- ranked -----------------------------------------------------------------

type Log = Rc<RefCell<Vec<Value>>>;

struct RankAdmission {
    log: Log,
    deny: String,
}

impl RankAdmission {
    fn bump(&self, at: usize) {
        let mut log = self.log.borrow_mut();
        let last = log.last_mut().expect("a prime before");
        last[at] = json!(last[at].as_u64().expect("a count") + 1);
    }
}

impl Admission for RankAdmission {
    fn prime(&mut self, ids: &[String]) -> Result<(), EffectError> {
        self.log
            .borrow_mut()
            .push(json!(["prime", ids.len(), 0, 0]));
        Ok(())
    }

    fn home(&mut self, _: &str) -> Result<Option<PyStr>, EffectError> {
        self.bump(2);
        Ok(Some(cps("proj")))
    }

    fn admits_row(&mut self, scopes: &[PyStr], _: Option<&[u32]>) -> Result<bool, EffectError> {
        self.bump(3);
        Ok(!scopes.contains(&cps(&self.deny)))
    }
}

pub struct NoPaths;

impl AnchorPaths for NoPaths {
    fn expected_home(&self, _: &str, _: &[PyStr]) -> bool {
        panic!("no path is read")
    }
    fn relative_under(&self, _: &str, _: Option<&str>) -> Option<String> {
        panic!("no path is read")
    }
    fn inside(&self, _: &str, _: &str) -> bool {
        panic!("no path is read")
    }
}

pub struct NoDrift;

impl Drift for NoDrift {
    fn detect(
        &mut self,
        _: &[u32],
        _: &Paths,
        _: &Paths,
        _: Option<&[u32]>,
        _: Option<&dyn ReadAnchor>,
    ) -> Result<PathDriftReport, DriftError> {
        panic!("no drift is read")
    }
}

fn first_word(body: &[u32]) -> String {
    let word: PyStr = body
        .iter()
        .copied()
        .skip_while(|&c| is_space(c))
        .take_while(|&c| !is_space(c))
        .collect();
    to_string(&word).expect("a word")
}

fn ranked_row(row: &Value, pool: &[Memory], now: &DateTime) {
    let memories = pick(pool, &row["recs"]);
    let log: Log = Rc::default();
    let stats = row["stats"].as_bool().expect("stats");
    let seen = log.clone();
    let provider = move |terms: &[String]| -> Option<CorpusStats> {
        seen.borrow_mut().push(json!(["stats", terms]));
        stats.then(|| CorpusStats {
            size: 40,
            body_df: terms.iter().map(|t| (t.clone(), 3)).collect(),
            scope_df: terms.iter().map(|t| (t.clone(), 4)).collect(),
            avgdl: Some(12.5),
        })
    };
    let mut admission = RankAdmission {
        log: log.clone(),
        deny: row["deny"].as_str().expect("deny").to_owned(),
    };
    let settings = Settings {
        search_mode: text_field(row, "mode"),
        half_life_days: row["half"].as_f64().expect("half"),
        conversational: row["conv"].as_bool().expect("conv"),
        telemetry_enabled: true,
    };
    let got = ranked(
        &memories,
        &text_field(row, "probe"),
        row["limit"].as_i64().expect("limit"),
        &mut admission,
        Some(&provider),
        None,
        &settings,
        now,
        &NoPaths,
        &mut NoDrift,
    );
    let o = match got {
        Ok(kept) => kept
            .iter()
            .map(|m| {
                json!([
                    to_string(&m.fields.id).expect("an id"),
                    first_word(&m.fields.body)
                ])
            })
            .collect(),
        Err(OuterError::Search(e)) => json!({ "err": e.name() }),
        Err(e) => panic!("{e:?}"),
    };
    assert_eq!(o, row["o"], "{row}");
    assert_eq!(Value::from(log.take()), row["log"], "{row}");
}

// -- render -----------------------------------------------------------------

fn render_row(row: &Value, pool: &[Memory]) {
    let marks: Option<Marks> = row["marks"].as_array().map(|pairs| {
        pairs
            .iter()
            .map(|p| (cps(p[0].as_str().expect("an id")), text_field(&p[1], "m")))
            .collect::<HashMap<_, _>>()
    });
    let (text, ids) = render_brief(
        &pick(pool, &row["standing"]),
        &pick(pool, &row["work"]),
        marks.as_ref(),
    );
    assert_eq!(str_output(&text), row["o"], "{row}");
    let ids: Value = ids
        .iter()
        .map(|id| Value::from(to_string(id).expect("an id")))
        .collect();
    assert_eq!(ids, row["ids"], "{row}");
}

fn row_case(row: &Value, pool: &[Memory], now: &DateTime) {
    match row["k"].as_str().expect("k") {
        "ranked_by" => assert_eq!(ranked_by(&text_field(row, "probe")), row["o"], "{row}"),
        "suppressed" => suppressed_row(row),
        "delivered" => delivered_row(row, &pool[0]),
        "ranked" => ranked_row(row, pool, now),
        "render" => render_row(row, pool),
        other => panic!("unknown kind {other}"),
    }
}

fn header_holds(header: &Value, name: &str) -> (Vec<Memory>, DateTime) {
    assert_eq!(header["fixture"], name.trim_end_matches(".jsonl"));
    assert_eq!(text_field(header, "header"), cps(BRIEF_HEADER));
    assert_eq!(header["standing_label"], BRIEF_STANDING_LABEL);
    assert_eq!(header["work_label"], BRIEF_WORK_LABEL);
    assert_eq!(header["summary_chars"], BRIEF_SUMMARY_CHARS);
    assert_eq!(header["delivered"], json!(["imported", "local"]));
    let now = DateTime::from_isoformat(&cps(header["now"].as_str().expect("now"))).expect("now");
    (records(header), now)
}

#[test]
fn every_case() {
    let rows = jsonl(FILE);
    let (pool, now) = header_holds(&rows[0], FILE);
    let mut checked = 0;
    for row in &rows[1..] {
        row_case(row, &pool, &now);
        checked += 1;
    }
    assert_eq!(rows[0]["cases"], checked);
    assert_count(FILE, checked, rows.len() - 1);
}

#[test]
fn every_ranked_case() {
    let rows = jsonl(RANKED_FILE);
    let (pool, now) = header_holds(&rows[0], RANKED_FILE);
    let mut ledger = Ledger::new("golden_recall_brief_select", RANKED_FILE);
    let mut checked = 0;
    for row in &rows[1..] {
        ledger.case(row.to_string(), || row_case(row, &pool, &now));
        checked += 1;
    }
    assert_eq!(rows[0]["cases"], checked);
    ledger.finish(checked);
    assert_count(RANKED_FILE, checked, rows.len() - 1);
}
