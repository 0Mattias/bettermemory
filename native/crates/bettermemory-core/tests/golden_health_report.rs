//! Every row of `health_report.jsonl` against `health::compute_health`:
//! the report's buckets for records with no origin, as the text of its
//! `to_dict`. No repository is read for one, so a read here is a failure.

mod common;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Mutex;

use bettermemory_core::admission::CountedRecords;
use bettermemory_core::commit_anchors::PathHost;
use bettermemory_core::datetime::DateTime;
use bettermemory_core::git_read_budget::{Raise, Scope};
use bettermemory_core::health::estate::Candidate;
use bettermemory_core::health::{compute_health, Caller, EstateReads, Located, Settings};
use bettermemory_core::health_model::CROSS_REPO_MAX_ROOTS;
use bettermemory_core::health_roots::EstateProgress;
use bettermemory_core::json::{dumps, loads, DumpOptions};
use bettermemory_core::origin_dates::memo::Timestamps;
use bettermemory_core::origin_history::Walked;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::records::{Fields, Memory};
use bettermemory_core::unicode::{cps, to_string};
use bettermemory_core::verify::hit::HitDrift;
use bettermemory_core::verify_anchoring::anchor::{
    AnchorPaths, Anchoring, CallerView, Checkout, Home, MembershipModel, UnknownCheckout,
};
use bettermemory_core::verify_candidates::scan::UserHome;
use serde_json::Value;

const NAME: &str = "health_report.jsonl";

struct NoRepository;

impl EstateReads for NoRepository {
    type Error = ();
    fn dates(&mut self, _: &mut Scope, root: &[u32]) -> Result<Timestamps, Raise<()>> {
        panic!("read the dates of {root:?}")
    }
    fn located(&mut self, _: &mut Scope, root: &[u32]) -> Result<Located, Raise<()>> {
        panic!("read the head of {root:?}")
    }
    fn candidate(
        &mut self,
        _: &mut Scope,
        asked: &Candidate<'_>,
        _: &mut Walked,
        _: &Timestamps,
    ) -> Result<HitDrift, Raise<()>> {
        panic!("read the drift of {:?}", asked.root)
    }
    fn home(&mut self) -> Option<PyStr> {
        Some(cps("/home/fixture"))
    }
    fn user_home(&mut self, _: &[u32]) -> UserHome {
        UserHome::Unknown
    }
    fn path_host(&mut self) -> PathHost {
        PathHost::here(Ok(cps("/")))
    }
}

/// A store whose records have no home.
struct Homeless;

impl MembershipModel for Homeless {
    fn homes(&self, _: &[String]) -> HashMap<String, Home> {
        HashMap::new()
    }
    fn home(&self, _: &str) -> Option<Home> {
        None
    }
    fn live_view(&self, _: &Checkout) -> Option<String> {
        None
    }
    fn checkout(&self, id: &str) -> Result<Checkout, UnknownCheckout> {
        panic!("read the checkout {id}")
    }
    fn anchor(&self, _: &str, _: Option<&CallerView>) -> (Option<String>, String) {
        (None, "unanchored".to_owned())
    }
    fn checkouts(&self) -> Vec<Checkout> {
        Vec::new()
    }
    fn canonical(&self, _: Option<&str>) -> Option<String> {
        None
    }
    fn translate(&self, path: &str, _: Option<&CallerView>) -> (String, String) {
        (path.to_owned(), "as_is".to_owned())
    }
    fn machine(&self) -> String {
        String::new()
    }
}

impl AnchorPaths for Homeless {
    fn expected_home(&self, _: &str, _: &[PyStr]) -> bool {
        false
    }
    fn relative_under(&self, _: &str, _: Option<&str>) -> Option<String> {
        None
    }
    fn inside(&self, _: &str, _: &str) -> bool {
        false
    }
}

fn anchoring() -> Anchoring {
    Anchoring::new(
        Rc::new(Homeless),
        None,
        Rc::new(|_, _| false),
        Rc::new(Homeless),
        Rc::new(str::to_owned),
    )
}

fn value(v: &Value) -> PyValue {
    loads(&cps(&v.to_string())).expect("JSON")
}

fn memory(v: &Value) -> Memory {
    let v = value(v);
    let fields = Fields::of(&v).expect("a record is a dict");
    Memory::validate(&fields).expect("a record")
}

fn ids(v: &Value) -> Vec<PyStr> {
    let of = |i: &Value| cps(i.as_str().expect("text"));
    v.as_array().expect("a list").iter().map(of).collect()
}

fn settings(v: &Value) -> Settings {
    let int = |name: &str| v[name].as_i64().expect("a whole number");
    Settings {
        window_days: int("window_days"),
        heavily_used_top_k: int("heavily_used_top_k"),
        heavily_used_min_applied: int("heavily_used_min_applied"),
        verification_stale_days: int("verification_stale_days"),
        cold_endorsement_min_retrievals: int("cold_endorsement_min_retrievals"),
        cold_endorsement_ratio_threshold: v["cold_endorsement_ratio_threshold"].as_f64().unwrap(),
        hook_telemetry_events: v["hook_telemetry_events"].as_i64(),
        typo_scope_exceptions: ids(&v["typo_scope_exceptions"]),
        estate_root_limit: Some(CROSS_REPO_MAX_ROOTS),
    }
}

fn answer(row: &Value) -> String {
    let memories: Vec<Memory> = row["memories"]
        .as_array()
        .unwrap()
        .iter()
        .map(memory)
        .collect();
    let events: Vec<PyValue> = row["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(value)
        .collect();
    let removed: HashSet<PyStr> = ids(&row["tombstoned"]).into_iter().collect();
    let now = DateTime::from_isoformat(&cps(row["now"].as_str().unwrap())).unwrap();
    let report = compute_health(
        &mut Scope::default(),
        &memories,
        |visit| events.into_iter().for_each(visit),
        removed,
        &settings(&row["settings"]),
        &now,
        Caller {
            origin: None,
            anchoring: &mut anchoring(),
            admission: &mut CountedRecords::default(),
            progress: &Mutex::new(EstateProgress::default()),
            clock: &|| 0.0,
        },
        &mut NoRepository,
    )
    .expect("a report");
    let out = dumps(&report.to_dict().unwrap(), DumpOptions::DEFAULT).unwrap();
    to_string(&out).unwrap()
}

#[test]
fn every_report_is_the_references() {
    let rows = common::jsonl(NAME);
    let (header, rows) = rows.split_first().expect("a header");
    for (n, row) in rows.iter().enumerate() {
        let (got, want) = (answer(row), row["out"].as_str().unwrap());
        if got != want {
            let at = got.bytes().zip(want.bytes()).take_while(|(a, b)| a == b);
            let from = at.count().saturating_sub(200);
            let part = |s: &str| s.chars().skip(from).take(500).collect::<String>();
            panic!("row {n}\n got {}\nwant {}", part(&got), part(want));
        }
    }
    let count = header["rows"].as_u64().expect("a count");
    common::assert_count(NAME, rows.len(), usize::try_from(count).unwrap());
}
