//! `doctor_model.py`: the statuses of `bettermemory doctor` and the exit
//! code each maps to, what a check found ([`Finding`]), its verdict
//! ([`Check`]), what an earlier check leaves for a later one
//! ([`Context`]), and the helpers a check builds its verdict with
//! ([`not_checked`], [`worst`], [`from_findings`]).

use std::path::PathBuf;

use crate::config::Config;
use crate::index_check::IndexReport;
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

/// `OK`, `WARN` and `FAIL`, ranked in that order (`_RANK`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Ok,
    Warn,
    Fail,
}

impl Status {
    /// The status's text in the `--json` shape.
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Fail => "fail",
        }
    }

    /// `_RANK[status]`.
    pub fn rank(self) -> u8 {
        self as u8
    }

    /// `EXIT_CODES[status]`: 0 when every check is ok, 1 on any failure,
    /// 2 when only warnings remain.
    pub fn exit_code(self) -> i32 {
        match self {
            Status::Ok => 0,
            Status::Fail => 1,
            Status::Warn => 2,
        }
    }
}

/// One thing a check found.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub status: Status,
    pub summary: PyStr,
    pub remedy: Option<PyStr>,
}

fn text_or_none(text: &Option<PyStr>) -> PyValue {
    text.clone().map_or(PyValue::None, PyValue::Str)
}

fn entry(key: &str, value: PyValue) -> (PyValue, PyValue) {
    (PyValue::str(key), value)
}

impl Finding {
    /// `Finding.to_dict`.
    pub fn to_dict(&self) -> PyValue {
        PyValue::Dict(vec![
            entry("status", PyValue::str(self.status.as_str())),
            entry("summary", PyValue::Str(self.summary.clone())),
            entry("remedy", text_or_none(&self.remedy)),
        ])
    }
}

/// One check's verdict, in the `--json` shape. `details` is a dict's
/// items in insertion order.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub id: String,
    pub status: Status,
    pub summary: PyStr,
    pub remedy: Option<PyStr>,
    pub details: Vec<(PyValue, PyValue)>,
}

impl Check {
    /// `Check.to_dict`.
    pub fn to_dict(&self) -> PyValue {
        PyValue::Dict(vec![
            entry("id", PyValue::str(&self.id)),
            entry("status", PyValue::str(self.status.as_str())),
            entry("summary", PyValue::Str(self.summary.clone())),
            entry("remedy", text_or_none(&self.remedy)),
            entry("details", PyValue::Dict(self.details.clone())),
        ])
    }
}

/// `_Context`: what an earlier check established that a later one
/// reads. None where the earlier check could not establish it.
#[derive(Clone, Debug, Default)]
pub struct Context {
    pub cwd: Option<PathBuf>,
    pub config: Option<Config>,
    pub config_failed: bool,
    pub directory: Option<PathBuf>,
    pub index: Option<IndexReport>,
}

/// `_not_checked(check_id, why, remedy)`: a warning reading
/// `not checked: <why>`.
pub fn not_checked(check_id: &str, why: &str, remedy: &str) -> Check {
    Check {
        id: check_id.to_owned(),
        status: Status::Warn,
        summary: cps(&format!("not checked: {why}")),
        remedy: Some(cps(remedy)),
        details: Vec::new(),
    }
}

/// `_worst(statuses)`: the highest ranked, ok for none.
pub fn worst(statuses: &[Status]) -> Status {
    statuses.iter().copied().max().unwrap_or(Status::Ok)
}

/// `dict[key] = value`: an existing key keeps its place.
pub(crate) fn set_item(details: &mut Vec<(PyValue, PyValue)>, key: &str, value: PyValue) {
    let wanted = cps(key);
    match details
        .iter_mut()
        .find(|(k, _)| matches!(k, PyValue::Str(s) if *s == wanted))
    {
        Some(slot) => slot.1 = value,
        None => details.push((PyValue::Str(wanted), value)),
    }
}

/// `_from_findings`: ok when no finding is worse than ok, else the first
/// of the worst, with a count of the others raised in the summary. Every
/// finding is listed under `details["findings"]`.
pub fn from_findings(
    check_id: &str,
    findings: &[Finding],
    ok_summary: PyStr,
    details: &[(PyValue, PyValue)],
) -> Check {
    let mut details = details.to_vec();
    if !findings.is_empty() {
        let listed = findings.iter().map(Finding::to_dict).collect();
        set_item(&mut details, "findings", PyValue::List(listed));
    }
    let raised: Vec<&Finding> = findings.iter().filter(|f| f.status != Status::Ok).collect();
    let Some(status) = raised.iter().map(|f| f.status).max() else {
        return Check {
            id: check_id.to_owned(),
            status: Status::Ok,
            summary: ok_summary,
            remedy: None,
            details,
        };
    };
    let first = raised
        .iter()
        .find(|f| f.status == status)
        .expect("the worst status is one a finding has");
    let mut summary = first.summary.clone();
    if raised.len() > 1 {
        summary.extend(cps(&format!(" (and {} more)", raised.len() - 1)));
    }
    Check {
        id: check_id.to_owned(),
        status,
        summary,
        remedy: first.remedy.clone(),
        details,
    }
}
