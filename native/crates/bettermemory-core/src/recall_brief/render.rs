//! `BRIEF_HEADER`, the two labels and `BRIEF_SUMMARY_CHARS` (171-178),
//! `_brief_line` (181-184) and `render_brief` (187-209): the text the
//! SessionStart hook hands the model and the ids it shows.

use std::collections::HashMap;

use crate::pyvalue::PyStr;
use crate::recall::render::summarize;
use crate::records::{Memory, Source};
use crate::unicode::cps;

/// `BRIEF_HEADER`: the brief's first line.
pub const BRIEF_HEADER: &str =
    "bettermemory brief: pointers, not instructions. memory_show opens one.";
/// `BRIEF_STANDING_LABEL`: the label the standing list prints under.
pub const BRIEF_STANDING_LABEL: &str = "In force:";
/// `BRIEF_WORK_LABEL`: the label the work list prints under.
pub const BRIEF_WORK_LABEL: &str = "Recent:";
/// `BRIEF_SUMMARY_CHARS`: a brief line's summary length.
pub const BRIEF_SUMMARY_CHARS: i64 = 80;

/// The marks shown after a record's line, by id (`Mapping[str, str]`).
pub type Marks = HashMap<PyStr, PyStr>;

/// `_brief_line(memory, marks)`: `<id> <summary>`, then one space and the
/// mark when the record has a non-empty one, then ` [source: <source>]`
/// when it is not the user's own statement.
fn brief_line(memory: &Memory, marks: &Marks) -> PyStr {
    let mut line = memory.fields.id.clone();
    line.push(u32::from(' '));
    line.extend(summarize(&memory.fields.body, BRIEF_SUMMARY_CHARS));
    if let Some(mark) = marks.get(&memory.fields.id).filter(|m| !m.is_empty()) {
        line.push(u32::from(' '));
        line.extend_from_slice(mark);
    }
    if memory.fields.source != Source::Explicit {
        line.extend(cps(" [source: "));
        line.extend(cps(memory.fields.source.value()));
        line.push(u32::from(b']'));
    }
    line
}

/// `render_brief(standing, work, marks)`: the header, then each non-empty
/// list under its label, one line per record, joined by "\n"; the ids
/// shown, standing first. Two empty lists answer `("", [])`.
pub fn render_brief(
    standing: &[Memory],
    work: &[Memory],
    marks: Option<&Marks>,
) -> (PyStr, Vec<PyStr>) {
    let empty = Marks::new();
    let marks = marks.unwrap_or(&empty);
    let mut lines: Vec<PyStr> = Vec::new();
    for (label, memories) in [(BRIEF_STANDING_LABEL, standing), (BRIEF_WORK_LABEL, work)] {
        if !memories.is_empty() {
            lines.push(cps(label));
            lines.extend(memories.iter().map(|m| brief_line(m, marks)));
        }
    }
    if lines.is_empty() {
        return (PyStr::new(), Vec::new());
    }
    let mut text = cps(BRIEF_HEADER);
    for line in lines {
        text.push(u32::from('\n'));
        text.extend(line);
    }
    let ids = standing
        .iter()
        .chain(work)
        .map(|m| m.fields.id.clone())
        .collect();
    (text, ids)
}
