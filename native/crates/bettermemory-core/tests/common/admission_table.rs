//! A homes source over a table held in memory for the admission handle's
//! kills and robustness tests: every read logged with the ids asked, a
//! failure injected at chosen reads, and a project table of its own whose
//! reads are counted and which a test may change between reads.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use bettermemory_core::admission_handle::{AdmissionHandle, HomesSource, ProjectsRead, Sources};
use bettermemory_core::membership::queries::HomeRow;
use bettermemory_core::pyvalue::{PyStr, PyValue};
use bettermemory_core::search::outer::EffectError;
use bettermemory_core::store::caller::{Home, Membership, Project, Resolution, Surface, Val};
use bettermemory_core::unicode::cps;

/// The reads a table answered, and which of them fail (by number from 1);
/// the project reads made, and the project table they read (`projects()`
/// when None).
#[derive(Default)]
pub struct Reads {
    pub asked: Vec<Vec<String>>,
    pub fail_at: Vec<usize>,
    pub projects_read: usize,
    pub projects: Option<Membership>,
}

/// The project read over `reads`: counted, of the table it holds.
pub fn read_projects(reads: &Rc<RefCell<Reads>>) -> ProjectsRead {
    let reads = Rc::clone(reads);
    Box::new(move || {
        let mut r = reads.borrow_mut();
        r.projects_read += 1;
        r.projects.clone().unwrap_or_else(projects)
    })
}

pub struct Table {
    pub rows: HashMap<PyStr, HomeRow>,
    pub reads: Rc<RefCell<Reads>>,
}

impl HomesSource for Table {
    fn homes(&mut self, ids: &[PyStr]) -> Result<Vec<(PyStr, HomeRow)>, EffectError> {
        let mut reads = self.reads.borrow_mut();
        reads.asked.push(ids.iter().map(|i| text(i)).collect());
        if reads.fail_at.contains(&reads.asked.len()) {
            return Err(EffectError("RuntimeError".into()));
        }
        Ok(ids
            .iter()
            .filter_map(|i| self.rows.get(i).map(|r| (i.clone(), r.clone())))
            .collect())
    }
}

fn text(t: &[u32]) -> String {
    t.iter().filter_map(|&c| char::from_u32(c)).collect()
}

pub fn t(s: &str) -> Val {
    Val::Text(cps(s))
}

pub fn project(id: &str, name: &str, merged: Option<&str>, parent: Option<&str>) -> Project {
    Project {
        id: cps(id),
        name: cps(name),
        merged_into: merged.map_or(Val::Null, t),
        provisional: Val::Null,
        parent: parent.map_or(Val::Null, t),
        tenant: Val::Null,
    }
}

/// The projects: alpha (P001), beta merged into it (P002), gamma below it
/// (P003), plain (P006).
pub fn projects() -> Membership {
    Membership::from_projects(vec![
        project("P001", "alpha", None, None),
        project("P002", "beta", Some("P001"), None),
        project("P003", "gamma", None, Some("P001")),
        project("P006", "plain", None, None),
    ])
}

/// A homes row naming `recorded`, its home as `_home_from` builds it.
pub fn row(id: &str, recorded: &str, named: &[&str]) -> HomeRow {
    let (project, chain) = match recorded {
        "P002" | "P001" => ("P001", vec![cps("P001")]),
        "P003" => ("P003", vec![cps("P003"), cps("P001")]),
        "global" => ("global", vec![]),
        other => (other, vec![cps(other)]),
    };
    HomeRow {
        record_id: cps(id),
        kind: cps("memory"),
        checkout: PyValue::None,
        rule: cps("file"),
        decided: cps("2026-01-01T00:00:00Z"),
        recorded_project: cps(recorded),
        home: Home {
            project: t(project),
            chain,
            tenant: Val::Null,
            unresolved: false,
            named: named.iter().map(|n| t(n)).collect(),
        },
    }
}

pub fn caller(project: Option<&str>, chain: &[&str], outcome: &str) -> Resolution {
    Resolution {
        outcome: cps(outcome),
        project: project.map(cps),
        checkout: None,
        rule: cps("file"),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain: chain.iter().map(|c| cps(c)).collect(),
        tenant: None,
        lines: Vec::new(),
        rows: Vec::new(),
        remint_token: false,
    }
}

pub fn alpha() -> Resolution {
    caller(Some("P001"), &["P001"], "silent")
}

/// A handle over `rows` for `who` on `surface`, and its reads.
pub fn handle(
    surface: Surface,
    who: Option<Resolution>,
    rows: Vec<HomeRow>,
) -> (AdmissionHandle, Rc<RefCell<Reads>>) {
    let reads = Rc::new(RefCell::new(Reads::default()));
    let table = Table {
        rows: rows.into_iter().map(|r| (r.record_id.clone(), r)).collect(),
        reads: Rc::clone(&reads),
    };
    let sources = Sources::new(read_projects(&reads), Box::new(table));
    (AdmissionHandle::new(surface, who, Some(sources)), reads)
}

/// The usual rows: R1 alpha, R2 beta (merged into alpha), R3 gamma, R4
/// global naming alpha, R5 global naming nothing, R6 plain.
pub fn rows() -> Vec<HomeRow> {
    vec![
        row("R1", "P001", &[]),
        row("R2", "P002", &[]),
        row("R3", "P003", &[]),
        row("R4", "global", &["P001"]),
        row("R5", "global", &[]),
        row("R6", "P006", &[]),
    ]
}

pub fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}
