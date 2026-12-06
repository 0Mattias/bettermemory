//! `eval_render.py`, unit eval_render-3a: the markdown report's cell
//! escape, rate cell, counted phrases, denominator note and the recall
//! surfaces section with its rule split (`_MD_CELL_SPECIALS`,
//! `_md_escape_cell`, `_md_rate_cell`, `_count_phrase`,
//! `_md_denominator_note`, `_surface_markdown_lines`,
//! `_rule_split_markdown_lines`), lines 654-918 of the reference.
//!
//! The surfaces dicts are read as the parent module reads them:
//! subscription (KeyError, TypeError), `.get` on a dict only
//! (AttributeError on anything else), `isinstance(x, dict)`, `group in
//! part` under Python's `==` of keys, and the class of what the reference
//! raises as [`RenderError`]. The lines are markdown and are not passed
//! through `printable`; only `_md_escape_cell` prints.

use std::collections::HashMap;

use super::{as_str, fixed2, rate_fields, rate_from_dict, sub, Answer, Line, RateFields};
use super::{RenderError, SURFACE_RATES};
use crate::eval::EvalReport;
use crate::eval_model::RateCI;
use crate::location_witness::py_eq;
use crate::printable::printable;
use crate::pyvalue::{integer, PyStr, PyValue};
use crate::recall_settle::RULE;
use crate::unicode::cps;

/// `_MD_CELL_SPECIALS`: each is written backslash-escaped in a cell.
pub const MD_CELL_SPECIALS: &str = "\\|`*_~[]!<>&";

/// `_md_escape_cell(text)`: every special backslash-escaped, then the
/// whole through `printable`, so the backslashes `printable` writes are
/// not escaped again.
pub fn md_escape_cell(text: &[u32]) -> PyStr {
    let mut escaped = Vec::with_capacity(text.len());
    for &c in text {
        if c < 0x80 && MD_CELL_SPECIALS.as_bytes().contains(&(c as u8)) {
            escaped.push(u32::from(b'\\'));
        }
        escaped.push(c);
    }
    printable(&escaped)
}

/// `_md_rate_cell(rate, bold=bold)` of a `RateCI`; its ints and floats
/// cannot raise.
pub fn md_rate_cell(rate: &RateCI, bold: bool) -> PyStr {
    rate_fields(rate, |fields| md_rate_cell_fields(fields, bold)).unwrap_or_default()
}

/// `_md_rate_cell(rate, bold=bold)` of the values `_rate_from_dict` read,
/// which may be of any type: `n/a` when `rate`, `lower` or `upper` is
/// None, else `rate` through `'0.2f'` first, then the counts' `str()`
/// and the two bounds' `'0.2f'` in the order the f-string writes them.
pub fn md_rate_cell_fields(rate: &RateFields<'_>, bold: bool) -> Answer<PyStr> {
    let none = |v: &PyValue| matches!(v, PyValue::None);
    if none(rate.rate) || none(rate.lower) || none(rate.upper) {
        return Ok(Line::new("n/a (k=")
            .v(rate.numerator)?
            .t(", n=")
            .v(rate.denominator)?
            .t(")")
            .0);
    }
    let value = fixed2(rate.rate)?;
    let value = if bold { format!("**{value}**") } else { value };
    Ok(Line::new("")
        .v(rate.numerator)?
        .t("/")
        .v(rate.denominator)?
        .t(" = ")
        .t(&value)
        .t(" [")
        .t(&fixed2(rate.lower)?)
        .t(", ")
        .t(&fixed2(rate.upper)?)
        .t("]")
        .0)
}

/// `_count_phrase(n, singular, plural)`: `f"{n}"`, then the singular
/// where Python's `n == 1` holds (1, 1.0 and True).
pub fn count_phrase(n: &PyValue, singular: &str, plural: &str) -> Answer<PyStr> {
    let line = Line::new("").v(n)?.t(" ");
    let one = py_eq(n, &PyValue::int(1));
    Ok(line.t(if one { singular } else { plural }).0)
}

/// Python's `a + b` over two dict values: `int` and bool exactly, past
/// `i64`; a float with a float, or with an `int` through `float()`
/// (OverflowError past the doubles); `str`, list and tuple concatenated;
/// TypeError for every other pair.
pub fn py_add(a: &PyValue, b: &PyValue) -> Answer<PyValue> {
    use PyValue::{Bool, Float, Int, List, Str, Tuple};
    let int_text = |v: &PyValue| match v {
        Bool(x) => Some(if *x { "1" } else { "0" }.to_owned()),
        Int(digits) => Some(digits.clone()),
        _ => None,
    };
    let to_float = |v: &PyValue| -> Answer<f64> {
        match (v, int_text(v)) {
            (Float(f), _) => Ok(*f),
            (_, Some(digits)) => {
                let f: f64 = digits.parse().map_err(|_| RenderError::TypeError)?;
                if f.is_infinite() {
                    return Err(RenderError::OverflowError);
                }
                Ok(f)
            }
            _ => Err(RenderError::TypeError),
        }
    };
    Ok(match (a, b) {
        (Str(x), Str(y)) => Str([x.as_slice(), y].concat()),
        (List(x), List(y)) => List([x.as_slice(), y].concat()),
        (Tuple(x), Tuple(y)) => Tuple([x.as_slice(), y].concat()),
        (Float(_), _) | (_, Float(_)) => Float(to_float(a)? + to_float(b)?),
        _ => match (int_text(a), int_text(b)) {
            (Some(x), Some(y)) => Int(integer::sum(&x, &y)),
            _ => return Err(RenderError::TypeError),
        },
    })
}

/// A count as `_count_phrase` takes it from an `EvalReport` field.
fn phrase(n: i64, singular: &str, plural: &str) -> PyStr {
    count_phrase(&PyValue::int(n.into()), singular, plural).unwrap_or_default()
}

/// `"- {label}: " + " · ".join(parts) + "."`.
fn counts_line(label: &[u32], parts: &[PyStr]) -> PyStr {
    Line::new("- ")
        .p(label)
        .t(": ")
        .p(&super::join_texts(" · ", parts))
        .t(".")
        .0
}

/// `_md_denominator_note(label, report)`: window-scoped counts, the
/// leading one `events_in_window` (never `total_events_scanned`); the
/// no-signal and repeat parts only when non-zero.
pub fn md_denominator_note(label: &[u32], report: &EvalReport) -> PyStr {
    let mut parts = vec![
        phrase(report.events_in_window, "event scanned", "events scanned"),
        phrase(
            report.retrieval_occurrences,
            "retrieval occurrence",
            "retrieval occurrences",
        ),
        phrase(
            report.applied_total,
            "applied use event",
            "applied use events",
        ),
        phrase(report.turns_audited, "turn audited", "turns audited"),
    ];
    if report.turns_no_signal != 0 {
        parts.push(phrase(
            report.turns_no_signal,
            "no-signal turn excluded",
            "no-signal turns excluded",
        ));
    }
    if report.repeat_audits != 0 {
        parts.push(phrase(
            report.repeat_audits,
            "repeat audit deduped",
            "repeat audits deduped",
        ));
    }
    counts_line(label, &parts)
}

/// A column that is present: `x is not None`, a `PyValue::None` included.
fn present(value: Option<&PyValue>) -> Option<&PyValue> {
    value.filter(|v| !matches!(v, PyValue::None))
}

/// `value.get(key)`: AttributeError on anything but a dict.
fn get<'a>(value: &'a PyValue, key: &str) -> Answer<Option<&'a PyValue>> {
    match value {
        PyValue::Dict(_) => Ok(value.get(key)),
        _ => Err(RenderError::AttributeError),
    }
}

/// The columns the counts lines walk: the window's unless
/// `single_window`, then all time.
fn columns<'a>(
    window: Option<&'a PyValue>,
    alltime: &'a PyValue,
    window_label: &[u32],
    single_window: bool,
) -> Vec<(PyStr, Option<&'a PyValue>)> {
    let mut out = Vec::new();
    if !single_window {
        out.push((window_label.to_vec(), window));
    }
    out.push((cps("all time"), Some(alltime)));
    out
}

/// The table's head, `first` its leading cells: the window's column
/// unless `single_window`, then all time, and the separator row.
fn table_head(first: &str, window_label: &[u32], single_window: bool) -> [PyStr; 2] {
    let mut cells = first.matches('|').count() + 2;
    let head = if single_window {
        cps(&format!("| {first} rate | all time |"))
    } else {
        cells += 1;
        Line::new(&format!("| {first} rate | "))
            .p(window_label)
            .t(" | all time |")
            .0
    };
    [head, cps(&format!("{}|", "|---".repeat(cells)))]
}

/// `RateCI(0, 0, None, None, None)` as the fields a cell reads.
fn with_empty<T>(f: impl FnOnce(&RateFields<'_>) -> T) -> T {
    let (zero, none) = (PyValue::int(0), PyValue::None);
    f(&RateFields {
        numerator: &zero,
        denominator: &zero,
        rate: &none,
        lower: &none,
        upper: &none,
    })
}

/// One rate row: `| {head} | `{name}` | ` then the window's cell in bold
/// and the total's, or the total's alone in bold.
fn rate_row(
    head: &[u32],
    name: &str,
    part: Option<&RateFields<'_>>,
    whole: &RateFields<'_>,
) -> Answer<PyStr> {
    let line = Line(head.to_vec()).t(&format!(" | `{name}` | "));
    Ok(match part {
        None => line.p(&md_rate_cell_fields(whole, true)?).t(" |").0,
        Some(part) => {
            line.p(&md_rate_cell_fields(part, true)?)
                .t(" | ")
                .p(&md_rate_cell_fields(whole, false)?)
                .t(" |")
                .0
        }
    })
}

/// `_surface_markdown_lines(window, alltime, window_label=...,
/// single_window=...)`: nothing when `alltime` is None (an identity test,
/// so an empty dict is read and raises KeyError).
pub fn surface_markdown_lines(
    window: Option<&PyValue>,
    alltime: Option<&PyValue>,
    window_label: &[u32],
    single_window: bool,
) -> Answer<Vec<PyStr>> {
    let Some(alltime) = present(alltime) else {
        return Ok(Vec::new());
    };
    let window = present(window);
    let mut lines = vec![cps("## Recall surfaces"), Vec::new()];
    lines.extend(table_head("surface |", window_label, single_window));
    for surface in ["brief", "recall"] {
        for name in SURFACE_RATES {
            let whole = rate_from_dict(sub(sub(alltime, surface)?, name)?)?;
            let head = cps(&format!("| {surface}"));
            if single_window {
                lines.push(rate_row(&head, name, None, &whole)?);
                continue;
            }
            let line = match window {
                Some(w) => {
                    let part = rate_from_dict(sub(sub(w, surface)?, name)?)?;
                    rate_row(&head, name, Some(&part), &whole)?
                }
                None => with_empty(|empty| rate_row(&head, name, Some(empty), &whole))?,
            };
            lines.push(line);
        }
    }
    lines.push(Vec::new());
    for (label, surfaces) in columns(window, alltime, window_label, single_window) {
        let Some(surfaces) = surfaces else { continue };
        let (brief, recall) = (sub(surfaces, "brief")?, sub(surfaces, "recall")?);
        let settled = sub(surfaces, "settlements")?;
        let parts = [
            count_phrase(sub(brief, "deliveries")?, "brief", "briefs")?,
            count_phrase(
                sub(recall, "deliveries")?,
                "recall delivery",
                "recall deliveries",
            )?,
            count_phrase(
                &py_add(sub(brief, "shown")?, sub(recall, "shown")?)?,
                "pointer shown",
                "pointers shown",
            )?,
            count_phrase(
                &py_add(sub(settled, "brief")?, sub(settled, "recall")?)?,
                "pointer settled",
                "pointers settled",
            )?,
            count_phrase(
                sub(sub(surfaces, "segments")?, "opened")?,
                "segment opened",
                "segments opened",
            )?,
            count_phrase(
                sub(sub(surfaces, "review_unanswered")?, "chains")?,
                "review chain unanswered",
                "review chains unanswered",
            )?,
        ];
        lines.push(counts_line(&label, &parts));
    }
    lines.push(Vec::new());
    lines.push(
        Line::new(
            "Use after a show, not because of it: an open is a `memory_show` of a shown id \
             later in the same conversation, a use an attested applied `use` of it. ",
        )
        .p(as_str(sub(alltime, "note")?)?)
        .0,
    );
    lines.push(Vec::new());
    lines.extend(rule_split_markdown_lines(
        window,
        alltime,
        window_label,
        single_window,
    )?);
    Ok(lines)
}

/// A dict's keys for `key in d` and `d[key]` under Python's `==`, by
/// hash as Python finds them: a `str` (it equals only a `str`), and a
/// number by its value (`True`, `1` and `1.0` are one key); any other key
/// by a scan. A repeated key reads its last value; a NaN finds nothing.
struct Keys<'a> {
    hashed: HashMap<(bool, PyStr), &'a PyValue>,
    others: Vec<(&'a PyValue, &'a PyValue)>,
}

/// A key's hash class: `(true, text)` for a `str`, `(false, value)` for a
/// number that is not a NaN, its whole value in decimal (zero for -0.0)
/// or a fraction by its bits.
fn hashed(key: &PyValue) -> Option<(bool, PyStr)> {
    let number = |text: String| Some((false, cps(&text)));
    match key {
        PyValue::Str(s) => Some((true, s.clone())),
        PyValue::Bool(b) => number(u8::from(*b).to_string()),
        PyValue::Int(digits) => number(digits.clone()),
        PyValue::Float(f) if *f == 0.0 => number("0".to_owned()),
        PyValue::Float(f) if f.is_finite() && f.fract() == 0.0 => number(format!("{f:.0}")),
        PyValue::Float(f) if !f.is_nan() => number(format!("f{}", f.to_bits())),
        _ => None,
    }
}

impl<'a> Keys<'a> {
    fn of(pairs: &'a [(PyValue, PyValue)]) -> Keys<'a> {
        let mut keys = Keys {
            hashed: HashMap::new(),
            others: Vec::new(),
        };
        for (k, v) in pairs {
            match hashed(k) {
                Some(h) => {
                    keys.hashed.insert(h, v);
                }
                None => keys.others.push((k, v)),
            }
        }
        keys
    }

    fn find(&self, key: &PyValue) -> Option<&'a PyValue> {
        match hashed(key) {
            Some(h) => self.hashed.get(&h).copied(),
            None => self
                .others
                .iter()
                .rev()
                .find(|(k, _)| py_eq(k, key))
                .map(|(_, v)| *v),
        }
    }
}

/// `_rule_split_markdown_lines(window, alltime, window_label=...,
/// single_window=...)`: nothing when `alltime.get("by_rule")` is not a
/// dict; a window's `by_rule` that is not a dict, or lacks the group,
/// reads as `RateCI(0, 0, None, None, None)`.
pub fn rule_split_markdown_lines(
    window: Option<&PyValue>,
    alltime: &PyValue,
    window_label: &[u32],
    single_window: bool,
) -> Answer<Vec<PyStr>> {
    let whole = match get(alltime, "by_rule")? {
        Some(PyValue::Dict(pairs)) => pairs,
        _ => return Ok(Vec::new()),
    };
    let window = present(window);
    let part = match window {
        Some(w) => get(w, "by_rule")?,
        None => None,
    };
    let part = match part {
        Some(PyValue::Dict(pairs)) => Some(Keys::of(pairs)),
        _ => None,
    };
    let mut lines = vec![cps("### By rule"), Vec::new()];
    lines.extend(table_head("rule | surface |", window_label, single_window));
    for (group, split) in whole {
        for surface in ["brief", "recall"] {
            for name in SURFACE_RATES {
                let total = rate_from_dict(sub(sub(split, surface)?, name)?)?;
                if single_window {
                    let head = Line::new("| ").v(group)?.t(&format!(" | {surface}")).0;
                    lines.push(rate_row(&head, name, None, &total)?);
                    continue;
                }
                let windowed = match part.as_ref().and_then(|p| p.find(group)) {
                    Some(at) => Some(rate_from_dict(sub(sub(at, surface)?, name)?)?),
                    None => None,
                };
                let head = Line::new("| ").v(group)?.t(&format!(" | {surface}")).0;
                let line = match &windowed {
                    Some(fields) => rate_row(&head, name, Some(fields), &total)?,
                    None => with_empty(|empty| rate_row(&head, name, Some(empty), &total))?,
                };
                lines.push(line);
            }
        }
    }
    lines.push(Vec::new());
    for (label, surfaces) in columns(window, alltime, window_label, single_window) {
        let delta = match surfaces {
            Some(s) => get(s, "membership_delta")?,
            None => None,
        };
        let Some(delta @ PyValue::Dict(_)) = delta else {
            continue;
        };
        let parts = [
            count_phrase(sub(delta, "rows")?, "row compared", "rows compared")?,
            count_phrase(
                sub(delta, "rows_differing")?,
                "row differing",
                "rows differing",
            )?,
            count_phrase(
                sub(delta, "delivered_not_rc3")?,
                "pointer delivered and not rc3-admitted",
                "pointers delivered and not rc3-admitted",
            )?,
            count_phrase(
                sub(delta, "rc3_not_delivered")?,
                "pointer rc3-admitted and not delivered",
                "pointers rc3-admitted and not delivered",
            )?,
        ];
        let label = Line::new("membership_delta, ").p(&label).0;
        lines.push(counts_line(&label, &parts));
    }
    lines.push(Vec::new());
    lines.push(cps(&format!(
        "Split on each show row's rule, never on a clock: `{RULE}` delivers by membership, \
         the earlier rules by the origin columns. The delta compares a row's delivered \
         pointers with the ones rc3's rule would have delivered (`rc3_admitted`)."
    )));
    lines.push(Vec::new());
    Ok(lines)
}
