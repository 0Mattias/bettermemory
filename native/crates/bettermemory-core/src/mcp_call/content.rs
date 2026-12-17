//! A tool's return value as the `CallToolResult` mcp 2.3.0 builds from it
//! (`FuncMetadata.convert_result`, `_convert_to_content`) and dumps for
//! the wire (`serialize_server_result`): the content is pydantic-core's
//! JSON, not Python's, and `structuredContent` the value in JSON mode (the
//! README's "The MCP request kernel and tool call" spells out both).

use std::collections::HashMap;

use crate::float_repr;
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

/// The depth past which pydantic-core's serializer refuses a value (the
/// value itself at depth 1), with the text [`DEPTH_EXCEEDED`]: the
/// `RECURSION_GUARD_LIMIT` its `recursion_guard.rs` (2.50.1) compiles for
/// a release build of CPython, 99 on Windows ("Windows in general [has]
/// more restricted stack space", any architecture) and 255 elsewhere.
/// Its lower limit, 49, is for wasm and for PyPy on Windows, neither of
/// which this build serves.
pub const MAX_DEPTH: usize = if cfg!(windows) { 99 } else { 255 };
pub const DEPTH_EXCEEDED: &str = "Circular reference detected (depth exceeded)";

/// Why a return value gives no `CallToolResult`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unconverted {
    /// `UnexpectedToolError`: output validation or `to_json` failed.
    Unexpected,
    /// The wire's dump is past [`MAX_DEPTH`]: the dispatcher's code 0.
    TooDeepForTheWire,
    /// A `datetime` or a path, which no tool body returns.
    NotPorted,
}

/// `pydantic_core.to_json(value, fallback=str, indent=2).decode()`.
pub fn to_json(value: &PyValue) -> Result<PyStr, Unconverted> {
    let mut out = Vec::new();
    write(value, 1, false, &mut out)?;
    Ok(out)
}

/// A field's value in a model's `model_dump_json()` (the transport's
/// JSON-RPC response, `by_alias=True, exclude_unset=True`): the same
/// writer with no indent, `,` and `:` between items, a NaN or an infinity
/// written `null` (`ser_json_inf_nan="null"`), a key's text as in JSON
/// mode. The field's value sits at `depth`, the model itself counted at
/// none: a result 255 dicts deep with an int inside is written and 256 is
/// refused.
pub fn to_json_compact(value: &PyValue, depth: usize) -> Result<PyStr, Unconverted> {
    let mut out = Vec::new();
    write(value, depth, true, &mut out)?;
    Ok(out)
}

fn write(value: &PyValue, depth: usize, compact: bool, out: &mut PyStr) -> Result<(), Unconverted> {
    if depth > MAX_DEPTH {
        return Err(Unconverted::Unexpected);
    }
    match value {
        PyValue::None => out.extend(cps("null")),
        PyValue::Bool(b) => out.extend(cps(if *b { "true" } else { "false" })),
        PyValue::Int(digits) => out.extend(cps(digits)),
        PyValue::Float(f) if compact && !f.is_finite() => out.extend(cps("null")),
        PyValue::Float(f) => out.extend(cps(&float_text(*f))),
        PyValue::Str(s) => quoted(s, out)?,
        PyValue::DateTime(_) | PyValue::Path(_) => return Err(Unconverted::NotPorted),
        PyValue::List(items) | PyValue::Tuple(items) => container(
            out,
            depth,
            compact,
            '[',
            ']',
            items.iter(),
            |item, d, out| write(item, d, compact, out),
        )?,
        PyValue::Dict(pairs) => container(
            out,
            depth,
            compact,
            '{',
            '}',
            pairs.iter(),
            |(k, v), d, out| {
                quoted(&key_text(k, compact).ok_or(Unconverted::NotPorted)?, out)?;
                out.extend(cps(if compact { ":" } else { ": " }));
                write(v, d, compact, out)
            },
        )?,
    }
    Ok(())
}

fn container<T>(
    out: &mut PyStr,
    depth: usize,
    compact: bool,
    open: char,
    close: char,
    items: impl ExactSizeIterator<Item = T>,
    mut each: impl FnMut(T, usize, &mut PyStr) -> Result<(), Unconverted>,
) -> Result<(), Unconverted> {
    out.push(open as u32);
    let empty = items.len() == 0;
    for (i, item) in items.enumerate() {
        if compact {
            out.extend(cps(if i == 0 { "" } else { "," }));
        } else {
            out.extend(cps(if i == 0 { "\n" } else { ",\n" }));
            out.extend(std::iter::repeat_n(0x20, 2 * depth));
        }
        each(item, depth + 1, out)?;
    }
    if !empty && !compact {
        out.push(0x0A);
        out.extend(std::iter::repeat_n(0x20, 2 * (depth - 1)));
    }
    out.push(close as u32);
    Ok(())
}

/// A JSON string as serde_json writes it: `"`, `\` and the C0 controls
/// escaped (`\b \f \n \r \t` by name, the rest `\u00xx`), all else raw. A
/// lone surrogate cannot be UTF-8, so `to_json` raises.
fn quoted(text: &[u32], out: &mut PyStr) -> Result<(), Unconverted> {
    out.push(0x22);
    for &c in text {
        match c {
            0xD800..=0xDFFF => return Err(Unconverted::Unexpected),
            0x22 => out.extend(cps("\\\"")),
            0x5C => out.extend(cps("\\\\")),
            0x08 => out.extend(cps("\\b")),
            0x0C => out.extend(cps("\\f")),
            0x0A => out.extend(cps("\\n")),
            0x0D => out.extend(cps("\\r")),
            0x09 => out.extend(cps("\\t")),
            0..=0x1F => out.extend(cps(&format!("\\u{c:04x}"))),
            _ => out.push(c),
        }
    }
    out.push(0x22);
    Ok(())
}

/// A float as pydantic-core's JSON writes it: `ryu`'s digits, which are
/// Python's `repr`'s (the shortest that read back, the nearest of those,
/// an exact tie to the even digit), in `ryu`'s layout (plain decimal
/// while the decimal point falls within 16 digits of the first digit,
/// else one digit, the rest after a point, and the exponent), the
/// exponent's sign written when positive too.
pub fn float_text(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_owned();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let (digits, kk) = repr_digits(f);
    let len = digits.len() as i32;
    let sign = if f.is_sign_negative() { "-" } else { "" };
    let body = if len <= kk && kk <= 16 {
        format!("{digits}{}.0", "0".repeat((kk - len) as usize))
    } else if 0 < kk && kk <= 16 {
        let (int, frac) = digits.split_at(kk as usize);
        format!("{int}.{frac}")
    } else if -5 < kk && kk <= 0 {
        format!("0.{}{digits}", "0".repeat((-kk) as usize))
    } else {
        let (first, rest) = digits.split_at(1);
        let point = if rest.is_empty() { "" } else { "." };
        let plus = if kk > 1 { "+" } else { "" };
        format!("{first}{point}{rest}e{plus}{}", kk - 1)
    };
    format!("{sign}{body}")
}

/// The significant digits of [`float_repr::repr`]`(f)` for a finite `f`
/// and the place of the decimal point: `|f| == 0.<digits> * 10**kk`
/// (zero is `"0"` at 1).
fn repr_digits(f: f64) -> (String, i32) {
    let text = float_repr::repr(f.abs());
    let (mantissa, exp) = text.split_once('e').unwrap_or((&text, "0"));
    let exp: i32 = exp.parse().expect("an exponent");
    let point = mantissa.find('.').unwrap_or(mantissa.len()) as i32;
    let all: String = mantissa.chars().filter(|c| *c != '.').collect();
    let lead = all.len() - all.trim_start_matches('0').len();
    let digits = all.trim_matches('0');
    if digits.is_empty() {
        return ("0".to_owned(), 1);
    }
    (digits.to_owned(), point + exp - lead as i32)
}

/// A dict key's text: a `str` as it is, an int in decimal, a bool `true`
/// or `false`, None `None`, a float its `repr` (in JSON mode a NaN or an
/// infinity `None`), a tuple its items' texts joined by `,`, flattened at
/// any depth (pydantic-core puts no bound on a key's nesting). None for a
/// key no Python dict holds or a `datetime` or path.
fn key_text(key: &PyValue, json_mode: bool) -> Option<PyStr> {
    let mut out = Vec::new();
    // The items still to write, innermost tuple last; `true` before an
    // item that is not its tuple's first.
    let mut todo: Vec<(&PyValue, bool)> = vec![(key, false)];
    while let Some((item, comma)) = todo.pop() {
        if comma {
            out.push(0x2C);
        }
        match item {
            PyValue::Str(s) => out.extend_from_slice(s),
            PyValue::Int(digits) => out.extend(cps(digits)),
            PyValue::Bool(b) => out.extend(cps(if *b { "true" } else { "false" })),
            PyValue::None => out.extend(cps("None")),
            PyValue::Float(f) if json_mode && !f.is_finite() => out.extend(cps("None")),
            PyValue::Float(f) => out.extend(cps(&float_repr::repr(*f))),
            PyValue::Tuple(items) => todo.extend(
                items
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(i, item)| (item, i > 0)),
            ),
            _ => return None,
        }
    }
    Some(out)
}

/// The value dumped in JSON mode, `depth` being where it sits counted as
/// the serializer counts; refused past [`MAX_DEPTH`].
fn json_mode(value: &PyValue, depth: usize) -> Result<PyValue, Unconverted> {
    if depth > MAX_DEPTH {
        return Err(Unconverted::TooDeepForTheWire);
    }
    Ok(match value {
        PyValue::Float(f) if !f.is_finite() => PyValue::None,
        PyValue::List(items) | PyValue::Tuple(items) => PyValue::List(
            items
                .iter()
                .map(|v| json_mode(v, depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        PyValue::Dict(pairs) => {
            let mut out: Vec<(PyValue, PyValue)> = Vec::with_capacity(pairs.len());
            let mut seen: HashMap<PyStr, usize> = HashMap::new();
            for (k, v) in pairs {
                let key = key_text(k, true).ok_or(Unconverted::NotPorted)?;
                let v = json_mode(v, depth + 1)?;
                match seen.get(&key) {
                    Some(&at) => out[at].1 = v,
                    None => {
                        seen.insert(key.clone(), out.len());
                        out.push((PyValue::Str(key), v));
                    }
                }
            }
            PyValue::Dict(out)
        }
        PyValue::DateTime(_) | PyValue::Path(_) => return Err(Unconverted::NotPorted),
        other => other.clone(),
    })
}

/// A dict whose keys are all `str`: what `dict[str, Any]` admits.
fn str_keyed(value: &PyValue) -> bool {
    matches!(value, PyValue::Dict(pairs) if pairs.iter().all(|(k, _)| matches!(k, PyValue::Str(_))))
}

/// One `TextContent` as the wire dumps it.
pub fn text_block(text: PyStr) -> PyValue {
    PyValue::Dict(vec![
        (PyValue::str("text"), PyValue::Str(text)),
        (PyValue::str("type"), PyValue::str("text")),
    ])
}

/// The `CallToolResult` of a tool's value; `wrapped` is memory_search's
/// `list[dict]` under `result`, every other tool's output a `dict`. The
/// output is checked before the content is made, which answers as the
/// reference's order does: every value its flattening would reach beyond
/// a top list of dicts fails the check.
pub fn call_tool_result(value: &PyValue, wrapped: bool) -> Result<PyValue, Unconverted> {
    let (items, structured) = match value {
        PyValue::List(items) | PyValue::Tuple(items) if wrapped => {
            if !items.iter().all(str_keyed) {
                return Err(Unconverted::Unexpected);
            }
            (items.as_slice(), None)
        }
        v if !wrapped && str_keyed(v) => (std::slice::from_ref(v), Some(v)),
        _ => return Err(Unconverted::Unexpected),
    };
    let content = items
        .iter()
        .map(|item| to_json(item).map(text_block))
        .collect::<Result<Vec<_>, _>>()?;
    // The wire's dump (`CallToolResult.model_dump` in `_dump_result`)
    // counts the result itself at 1, so `structuredContent` sits at 2 and
    // memory_search's list under `result` at 3.
    let structured = match structured {
        Some(dict) => json_mode(dict, 1)?,
        None => PyValue::Dict(vec![(
            PyValue::str("result"),
            json_mode(&PyValue::List(items.to_vec()), 2)?,
        )]),
    };
    Ok(PyValue::Dict(vec![
        (PyValue::str("content"), PyValue::List(content)),
        (PyValue::str("isError"), PyValue::Bool(false)),
        (PyValue::str("structuredContent"), structured),
    ]))
}

/// The `CallToolResult` of a failed call: one block of `text`, `isError`.
pub fn error_result(text: PyStr) -> PyValue {
    PyValue::Dict(vec![
        (
            PyValue::str("content"),
            PyValue::List(vec![text_block(text)]),
        ),
        (PyValue::str("isError"), PyValue::Bool(true)),
    ])
}
