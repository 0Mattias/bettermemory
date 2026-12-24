//! Hostile inputs to `recall_brief`: thousands of records ranked and
//! filled (the fill keeps its picked ids in a set, so it grows linearly
//! where the reference's list test is quadratic), megabyte bodies
//! rendered and browsed, limits at the ends of `i64`, and a long label
//! read.

mod common;
mod timing;

use std::collections::HashMap;
use std::hint::black_box;

use bettermemory_core::attestation_paths::Paths;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::pyvalue::PyStr;
use bettermemory_core::recall_brief::{delivered, ranked, render_brief, Marks, TrustRead};
use bettermemory_core::recall_settle::interrupted::Settings;
use bettermemory_core::records::Memory;
use bettermemory_core::search::hit::Drift;
use bettermemory_core::search::outer::{Admission, EffectError};
use bettermemory_core::store::provenance::TrustRow;
use bettermemory_core::unicode::cps;
use bettermemory_core::verify_anchoring::anchor::AnchorPaths;
use bettermemory_core::verify_anchoring::detect::DriftError;
use bettermemory_core::verify_anchoring::passes::ReadAnchor;
use bettermemory_core::verify_anchoring::report::PathDriftReport;
use common::written;

fn memory(n: usize, body: &str) -> Memory {
    let text = format!(
        "{{\"id\":\"01JA{n:022}\",\"created\":\"2026-01-01T00:00:00Z\",\
         \"updated\":\"2026-02-{:02}T{:02}:{:02}:00Z\",\"scopes\":[\"ops\"],\
         \"confidence\":\"high\",\"source\":\"inferred\",\"body\":\"{body}\"}}",
        1 + n % 28,
        n % 24,
        n % 60
    );
    Memory::from_payload(&written::payload(&text)).expect("a valid record")
}

fn records(n: usize) -> Vec<Memory> {
    (0..n)
        .map(|i| memory(i, &format!("deploy note {i} with word{}", i % 7)))
        .collect()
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

fn settings() -> Settings {
    Settings {
        search_mode: PyStr::new(),
        half_life_days: 30.0,
        conversational: true,
        telemetry_enabled: true,
    }
}

fn now() -> DateTime {
    DateTime::from_isoformat(&cps("2026-03-12T09:30:00+00:00")).expect("now")
}

fn rank(memories: &[Memory], probe: &str, limit: i64) -> Vec<Memory> {
    ranked(
        memories,
        &cps(probe),
        limit,
        &mut All,
        None,
        None,
        &settings(),
        &now(),
        &NoPaths,
        &mut NoDrift,
    )
    .expect("ranked")
}

#[test]
fn five_thousand_records_are_ranked_and_filled_whole() {
    let memories = records(5_000);
    // Every record matches, so the probe picks them all and the fill
    // tests every browsed id against 5,000 picked ones.
    let got = rank(&memories, "deploy", 5_000);
    assert_eq!(got.len(), 5_000);
    // Half matched by a rarer word, the rest filled from the browse.
    let got = rank(&memories, "word3", 5_000);
    assert_eq!(got.len(), 5_000);
}

#[test]
fn the_fill_grows_near_linearly() {
    let small = records(500);
    let large = records(5_000);
    timing::grows_within(
        "rank and fill: 500 and 5,000 records",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(rank(&small, "word3", 500).len())),
        &mut || timing::once(|| black_box(rank(&large, "word3", 5_000).len())),
    );
}

#[test]
fn limits_at_the_ends_of_i64_do_not_panic() {
    let memories = records(20);
    assert_eq!(rank(&memories, "deploy", i64::MAX).len(), 20);
    assert_eq!(rank(&memories, "", i64::MAX).len(), 20);
    assert!(rank(&memories, "deploy", i64::MIN).is_empty());
    assert!(rank(&memories, "", i64::MIN).is_empty());
}

#[test]
fn megabyte_bodies_are_browsed_and_rendered() {
    let body = "word ".repeat(200_000);
    let memories: Vec<Memory> = (0..4).map(|i| memory(i, &body)).collect();
    assert_eq!(rank(&memories, "", 4).len(), 4);
    let mut marks: Marks = HashMap::new();
    marks.insert(memories[0].fields.id.clone(), cps(&"m".repeat(1_000_000)));
    let (text, ids) = render_brief(&memories[..2], &memories[2..], Some(&marks));
    assert_eq!(ids.len(), 4);
    assert!(text.len() < 1_000_000 + 4 * 200);
}

#[test]
fn rendering_grows_linearly_in_the_body() {
    let small = vec![memory(0, &"word ".repeat(100_000))];
    let large = vec![memory(0, &"word ".repeat(1_000_000))];
    timing::grows_within(
        "render: 0.5 MB and 5 MB bodies",
        timing::TENFOLD,
        &mut || timing::once(|| black_box(render_brief(&small, &[], None).0.len())),
        &mut || timing::once(|| black_box(render_brief(&large, &[], None).0.len())),
    );
}

struct Every;

impl TrustRead for Every {
    type Error = ();
    fn trust_rows(&mut self, ids: &[&str]) -> Result<Option<Vec<(String, TrustRow)>>, ()> {
        Ok(Some(
            ids.iter()
                .map(|id| {
                    let row = TrustRow {
                        label: "local".into(),
                        verified_at: None,
                    };
                    ((*id).to_owned(), row)
                })
                .collect(),
        ))
    }
}

#[test]
fn a_hundred_thousand_records_pass_the_label_gate() {
    let one = memory(0, "x");
    let memories: Vec<Memory> = (0..100_000)
        .map(|i| {
            let mut m = one.clone();
            m.fields.id = cps(&format!("01JA{i:022}"));
            m
        })
        .collect();
    let kept = delivered(&mut Every, &memories)
        .expect("read")
        .expect("verified");
    assert_eq!(kept.len(), 100_000);
}
