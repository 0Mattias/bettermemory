//! Python's `json.dumps` and `json.loads`, as the reference calls them.
//!
//! [`dumps`] takes the options the reference's call sites pass (sorted
//! keys, ASCII escaping, separators, indent, `default=str`) and writes the
//! text CPython's encoder writes, byte for byte. [`loads`] reads what
//! CPython's decoder reads, including `NaN`/`Infinity` and lone surrogate
//! escapes. [`canonical_payload`] is the log's payload text.

use std::collections::HashMap;

use crate::float_repr;
use crate::pyvalue::key_objects::KeyObjects;
use crate::pyvalue::{lt_keys, py_str, PyError, PyStr, PyValue};
use crate::unicode;

/// The keyword arguments a `json.dumps` call site passes.
#[derive(Clone, Copy, Debug)]
pub struct DumpOptions {
    pub sort_keys: bool,
    pub ensure_ascii: bool,
    pub item_separator: &'static str,
    pub key_separator: &'static str,
    pub indent: Option<usize>,
    /// `default=str`: a value JSON has no spelling for is written as its
    /// `str()` (a datetime, a path); without it such a value is TypeError.
    pub default_str: bool,
}

impl DumpOptions {
    /// `json.dumps(value)`'s defaults.
    pub const DEFAULT: DumpOptions = DumpOptions {
        sort_keys: false,
        ensure_ascii: true,
        item_separator: ", ",
        key_separator: ": ",
        indent: None,
        default_str: false,
    };

    /// The log payload's options: sorted keys, compact, non-ASCII kept,
    /// `default=str` (`log.canonical_payload`, before its
    /// backslash-replace of surrogates).
    pub const LOG_PAYLOAD: DumpOptions = DumpOptions {
        sort_keys: true,
        ensure_ascii: false,
        item_separator: ",",
        key_separator: ":",
        indent: None,
        default_str: true,
    };

    /// Sorted, ASCII, compact: `native_text.encoded_json`, and with a line
    /// feed after it the anchor and audit-export lines.
    pub const SORTED_ASCII_COMPACT: DumpOptions = DumpOptions {
        sort_keys: true,
        ensure_ascii: true,
        item_separator: ",",
        key_separator: ":",
        indent: None,
        default_str: false,
    };

    /// Sorted, non-ASCII kept, default separators: record JSON columns
    /// (`store_rows._json_text`) and history values.
    pub const SORTED_UNICODE_SPACED: DumpOptions = DumpOptions {
        sort_keys: true,
        ensure_ascii: false,
        item_separator: ", ",
        key_separator: ": ",
        indent: None,
        default_str: false,
    };

    /// Sorted, ASCII, default separators: the store digest's fingerprint
    /// text, `schema_steps`, the restore-lock marker, the membership digest.
    pub const SORTED_ASCII_SPACED: DumpOptions = DumpOptions {
        sort_keys: true,
        ensure_ascii: true,
        item_separator: ", ",
        key_separator: ": ",
        indent: None,
        default_str: false,
    };

    /// Sorted, non-ASCII kept, compact: `review.canonical_json` (then
    /// UTF-8) and `search_lexicon._spelling_tables`.
    pub const SORTED_UNICODE_COMPACT: DumpOptions = DumpOptions {
        sort_keys: true,
        ensure_ascii: false,
        item_separator: ",",
        key_separator: ":",
        indent: None,
        default_str: false,
    };

    /// `indent=2, sort_keys=True` (then a line feed): backup manifests,
    /// mirror payloads, machine bodies, key-lifecycle and restore documents.
    pub const DOCUMENT_INDENT2: DumpOptions = DumpOptions {
        sort_keys: true,
        ensure_ascii: true,
        item_separator: ",",
        key_separator: ": ",
        indent: Some(2),
        default_str: false,
    };

    /// Insertion order, ASCII, compact (then a line feed): rollback
    /// report lines.
    pub const UNSORTED_ASCII_COMPACT: DumpOptions = DumpOptions {
        sort_keys: false,
        ensure_ascii: true,
        item_separator: ",",
        key_separator: ":",
        indent: None,
        default_str: false,
    };
}

fn push(out: &mut PyStr, text: &str) {
    out.extend(text.bytes().map(u32::from));
}

/// `\u` and four lowercase hex digits, written in place: a string
/// formatted per escape made a megabyte of control characters cost several
/// times its plain bytes.
fn push_hex4(out: &mut PyStr, unit: u32) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.extend([u32::from(b'\\'), u32::from(b'u')]);
    out.extend([12, 8, 4, 0].map(|shift| u32::from(HEX[((unit >> shift) & 0xF) as usize])));
}

fn encode_str(out: &mut PyStr, text: &[u32], ensure_ascii: bool) {
    out.push(u32::from(b'"'));
    for &cp in text {
        match cp {
            0x22 => push(out, "\\\""),
            0x5C => push(out, "\\\\"),
            0x0A => push(out, "\\n"),
            0x0D => push(out, "\\r"),
            0x09 => push(out, "\\t"),
            0x08 => push(out, "\\b"),
            0x0C => push(out, "\\f"),
            _ if cp < 0x20 => push_hex4(out, cp),
            _ if !ensure_ascii || cp < 0x7F => out.push(cp),
            _ if cp >= 0x10000 => {
                let v = cp - 0x10000;
                push_hex4(out, 0xD800 | (v >> 10));
                push_hex4(out, 0xDC00 | (v & 0x3FF));
            }
            _ => push_hex4(out, cp),
        }
    }
    out.push(u32::from(b'"'));
}

fn float_text(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
    } else {
        float_repr::repr(value)
    }
}

/// A dict key as the encoder spells it: str, float, bool, None or int.
fn key_text(key: &PyValue) -> Result<PyStr, PyError> {
    Ok(match key {
        PyValue::Str(s) => s.clone(),
        PyValue::Float(f) => unicode::cps(&float_text(*f)),
        PyValue::Bool(true) => unicode::cps("true"),
        PyValue::Bool(false) => unicode::cps("false"),
        PyValue::None => unicode::cps("null"),
        PyValue::Int(text) => unicode::cps(text),
        _ => return Err(PyError::TypeError),
    })
}

/// CPython sorts dict items before checking which key types JSON can encode.
/// Tuple comparison first tests corresponding elements for equality, then
/// orders the first unequal pair. Use a work list for nested tuple keys.
fn python_key_lt(
    a: &PyValue,
    b: &PyValue,
    same_nan: impl Fn(usize) -> bool,
) -> Result<bool, String> {
    if let Some(less) = lt_keys(a, b) {
        return Ok(less);
    }
    use std::cmp::Ordering;
    enum Step<'a> {
        Pair(&'a PyValue, &'a PyValue),
        Length(usize, usize),
    }

    let mut ordinal = 0;
    let mut work = vec![Step::Pair(a, b)];
    while let Some(step) = work.pop() {
        let order = match step {
            Step::Length(a, b) => a.cmp(&b),
            Step::Pair(a, b) => match (a, b) {
                (PyValue::Tuple(x), PyValue::Tuple(y)) => {
                    work.push(Step::Length(x.len(), y.len()));
                    work.extend(x.iter().zip(y).rev().map(|(x, y)| Step::Pair(x, y)));
                    continue;
                }
                (PyValue::Path(x), PyValue::Path(y)) => {
                    x.split(|&c| c == 47).cmp(y.split(|&c| c == 47))
                }
                (PyValue::DateTime(x), PyValue::DateTime(y)) => {
                    if x.offset_us.is_some() != y.offset_us.is_some() {
                        return Err("can't compare offset-naive and offset-aware datetimes".into());
                    }
                    let instant = |d: &crate::datetime::DateTime| {
                        d.wall_us() - i128::from(d.offset_us.unwrap_or(0))
                    };
                    instant(x).cmp(&instant(y))
                }
                (PyValue::None, PyValue::None) => Ordering::Equal,
                _ => {
                    let less = lt_keys(a, b).ok_or_else(|| {
                        format!(
                            "'<' not supported between instances of '{}' and '{}'",
                            crate::pyvalue::type_name(a),
                            crate::pyvalue::type_name(b)
                        )
                    })?;
                    let nan_a = matches!(a, PyValue::Float(f) if f.is_nan());
                    let nan_b = matches!(b, PyValue::Float(f) if f.is_nan());
                    if nan_a || nan_b {
                        if nan_a && nan_b && same_nan(ordinal) {
                            ordinal += 1;
                            continue;
                        }
                        return Ok(false);
                    }
                    if less {
                        Ordering::Less
                    } else if lt_keys(b, a) == Some(true) {
                        Ordering::Greater
                    } else {
                        Ordering::Equal
                    }
                }
            },
        };
        if order != Ordering::Equal {
            return Ok(order == Ordering::Less);
        }
    }
    Ok(false)
}

/// The deepest nesting of containers the reference reads or writes:
/// CPython 3.13's C JSON decoder and encoder and `repr` raise
/// RecursionError on the container one past it. It is the host's
/// [`crate::pylimits::C_RECURSION_LIMIT`] less [`MAX_DEPTH_OFFSET`]:
/// 9,998 on Linux and macOS, 2,998 on Windows x64 and 998 on Windows
/// arm64. The native reader and writer are iterative, so the limit is a
/// choice, made equal to the reference's: anything deeper is
/// RecursionError here too.
pub const MAX_DEPTH: usize = crate::pylimits::below_c_limit(MAX_DEPTH_OFFSET);

/// The C recursion budget the JSON call sites spend before the first
/// container: measured on CPython 3.13.13 for macOS arm64 at the top of a
/// fresh thread, where `json.loads`, `json.dumps` (compact, indented,
/// `default=str`), `log.canonical_payload`, `repr`, and the head file,
/// origin file and rekey payload reads under `verify_chain` all take
/// 9,998 nested containers and raise RecursionError at 9,999
/// (`json_edges.jsonl`) against a limit of 10,000. That the offset is the
/// same on Windows is a claim of this build, checked by
/// `depth_bounds_reference_cross` against a Windows reference.
pub const MAX_DEPTH_OFFSET: usize = 2;

enum Frame<'a> {
    List {
        items: &'a [PyValue],
        next: usize,
    },
    Dict {
        items: &'a [(PyValue, PyValue)],
        order: Vec<usize>,
        next: usize,
    },
}

struct Encoder<'k> {
    key_context: Option<(&'k PyValue, &'k KeyObjects)>,
    options: DumpOptions,
    out: PyStr,
    message: Option<String>,
}

impl Encoder<'_> {
    fn newline(&mut self, level: usize) {
        if let Some(indent) = self.options.indent {
            self.out.push(u32::from(b'\n'));
            self.out.extend(std::iter::repeat_n(
                u32::from(b' '),
                indent.saturating_mul(level),
            ));
        }
    }

    fn check_digits(&mut self, text: &str) -> Result<(), PyError> {
        if text.trim_start_matches('-').len() > crate::toml::INT_MAX_STR_DIGITS {
            self.message = Some(crate::toml::INT_STR_LIMIT_MESSAGE.into());
            return Err(PyError::ValueError);
        }
        Ok(())
    }

    fn max_depth(&self) -> usize {
        // With or without an indent: CPython 3.13's C encoder writes both.
        MAX_DEPTH
    }

    /// Writes a scalar, or an empty container, or opens a container and
    /// returns its frame.
    fn open<'a>(&mut self, value: &'a PyValue, depth: usize) -> Result<Option<Frame<'a>>, PyError> {
        match value {
            PyValue::None => push(&mut self.out, "null"),
            PyValue::Bool(true) => push(&mut self.out, "true"),
            PyValue::Bool(false) => push(&mut self.out, "false"),
            PyValue::Int(text) => {
                self.check_digits(text)?;
                push(&mut self.out, text);
            }
            PyValue::Float(f) => push(&mut self.out, &float_text(*f)),
            PyValue::Str(s) => encode_str(&mut self.out, s, self.options.ensure_ascii),
            PyValue::DateTime(_) | PyValue::Path(_) => {
                if !self.options.default_str {
                    return Err(PyError::TypeError);
                }
                let text = py_str(value)?;
                encode_str(&mut self.out, &text, self.options.ensure_ascii);
            }
            PyValue::List(items) | PyValue::Tuple(items) => {
                if depth + 1 > self.max_depth() {
                    return Err(PyError::RecursionError);
                }
                if items.is_empty() {
                    push(&mut self.out, "[]");
                } else {
                    push(&mut self.out, "[");
                    self.newline(depth + 1);
                    return Ok(Some(Frame::List { items, next: 0 }));
                }
            }
            PyValue::Dict(items) => {
                if depth + 1 > self.max_depth() {
                    return Err(PyError::RecursionError);
                }
                if items.is_empty() {
                    push(&mut self.out, "{}");
                } else {
                    let mut order: Vec<usize> = (0..items.len()).collect();
                    if self.options.sort_keys && order.len() > 1 {
                        if items.iter().all(|(key, _)| matches!(key, PyValue::Str(_))) {
                            order.sort_by(|&a, &b| match (&items[a].0, &items[b].0) {
                                (PyValue::Str(a), PyValue::Str(b)) => a.cmp(b),
                                _ => unreachable!("string keys"),
                            });
                        } else {
                            let context = self
                                .key_context
                                .filter(|(dictionary, _)| std::ptr::eq(*dictionary, value));
                            // NaNs have no ordering. Mixed keys may raise on a specific comparison.
                            // Both the signed text and the error depend on CPython's comparison sequence.
                            crate::pyvalue::list_sort::sort_by(&mut order, |&a, &b| {
                                python_key_lt(&items[a].0, &items[b].0, |ordinal| {
                                    context.is_some_and(|(_, keys)| keys.same(a, b, ordinal))
                                })
                            })
                            .map_err(|message| {
                                self.message = Some(message);
                                PyError::TypeError
                            })?;
                        }
                    }
                    push(&mut self.out, "{");
                    self.newline(depth + 1);
                    return Ok(Some(Frame::Dict {
                        items,
                        order,
                        next: 0,
                    }));
                }
            }
        }
        Ok(None)
    }

    /// The whole value, without native recursion.
    fn encode(&mut self, value: &PyValue) -> Result<(), PyError> {
        let mut stack: Vec<Frame> = Vec::new();
        if let Some(frame) = self.open(value, 0)? {
            stack.push(frame);
        }
        loop {
            let depth = stack.len();
            let Some(frame) = stack.last_mut() else {
                break;
            };
            let item = match frame {
                Frame::List { items, next } => {
                    let index = *next;
                    *next += 1;
                    items.get(index).map(|item| (index, None, item))
                }
                Frame::Dict { items, order, next } => {
                    let index = *next;
                    *next += 1;
                    order
                        .get(index)
                        .map(|&i| (index, Some(&items[i].0), &items[i].1))
                }
            };
            let Some((index, key, item)) = item else {
                let close = match stack.pop() {
                    Some(Frame::List { .. }) => "]",
                    _ => "}",
                };
                self.newline(depth - 1);
                push(&mut self.out, close);
                continue;
            };
            if index > 0 {
                push(&mut self.out, self.options.item_separator);
                self.newline(depth);
            }
            if let Some(key) = key {
                if let PyValue::Int(text) = key {
                    self.check_digits(text)?;
                }
                let key = key_text(key).inspect_err(|_| {
                    self.message = Some(format!(
                        "keys must be str, int, float, bool or None, not {}",
                        crate::pyvalue::type_name(key)
                    ));
                })?;
                encode_str(&mut self.out, &key, self.options.ensure_ascii);
                push(&mut self.out, self.options.key_separator);
            }
            if let Some(frame) = self.open(item, depth)? {
                stack.push(frame);
            }
        }
        Ok(())
    }
}

/// `json.dumps(value, **options)`: the returned `str` (which may hold a
/// lone surrogate when `ensure_ascii` is off), or the exception type.
pub fn dumps(value: &PyValue, options: DumpOptions) -> Result<PyStr, PyError> {
    let mut encoder = Encoder {
        key_context: None,
        options,
        out: Vec::new(),
        message: None,
    };
    encoder.encode(value)?;
    Ok(encoder.out)
}

/// Replay a failed canonical serialization for the error text its caller
/// displays. Successful store writes only encode the payload once.
pub(crate) fn payload_error_text(
    value: &PyValue,
    key_context: Option<(&PyValue, &KeyObjects)>,
) -> Option<String> {
    let mut encoder = Encoder {
        key_context,
        options: DumpOptions::LOG_PAYLOAD,
        out: Vec::new(),
        message: None,
    };
    let _ = encoder.encode(value);
    encoder.message
}

/// `text.encode("utf-8", "backslashreplace").decode("utf-8")`: each lone
/// surrogate as `\udXXX`, everything else unchanged
/// (`native_text.utf8_text`).
pub fn utf8_text(text: &[u32]) -> String {
    let mut out = String::with_capacity(text.len());
    for &cp in text {
        match char::from_u32(cp) {
            Some(c) => out.push(c),
            None => out.push_str(&format!("\\u{cp:04x}")),
        }
    }
    out
}

/// `log.canonical_payload`: the one text a log payload has and its MAC
/// covers.
pub fn canonical_payload(payload: &PyValue) -> Result<String, PyError> {
    Ok(utf8_text(&dumps(payload, DumpOptions::LOG_PAYLOAD)?))
}

/// `review._thawed` recurses in Python through directly nested dicts, so
/// `review.canonical_json` stops at `sys.getrecursionlimit()` (1000) less
/// the frames its caller holds, a limit with no fixed depth. Native takes
/// a chain of fewer than 1000 dicts, which the reference takes from a
/// shallow enough caller, and refuses 1000, which it refuses from any.
pub const REVIEW_THAW_LIMIT: usize = 1000;

/// The dict chain below `value`, counted iteratively and capped at
/// `limit` (only whether it reaches the limit matters).
fn dict_chain_bounded(value: &PyValue, limit: usize) -> usize {
    let mut stack: Vec<(&PyValue, usize)> = vec![(value, 1)];
    let mut best = 0;
    while let Some((v, d)) = stack.pop() {
        if let PyValue::Dict(items) = v {
            best = best.max(d);
            if best >= limit {
                return best;
            }
            stack.extend(
                items
                    .iter()
                    .filter(|(_, x)| matches!(x, PyValue::Dict(_)))
                    .map(|(_, x)| (x, d + 1)),
            );
        }
    }
    best
}

/// `review.canonical_json`: sorted keys, compact, non-ASCII kept, as UTF-8
/// bytes; RecursionError for a chain of [`REVIEW_THAW_LIMIT`] dicts
/// (`_thawed`), UnicodeEncodeError for a lone surrogate.
pub fn review_canonical_json(value: &PyValue) -> Result<Vec<u8>, PyError> {
    if dict_chain_bounded(value, REVIEW_THAW_LIMIT) >= REVIEW_THAW_LIMIT {
        return Err(PyError::RecursionError);
    }
    let text = dumps(value, DumpOptions::SORTED_UNICODE_COMPACT)?;
    unicode::to_string(&text)
        .map(String::into_bytes)
        .ok_or(PyError::UnicodeEncodeError)
}

enum Open {
    List(Vec<PyValue>),
    Dict {
        items: Vec<(PyValue, PyValue)>,
        index: HashMap<PyStr, usize>,
        key: PyStr,
    },
}

struct Decoder<'a> {
    text: &'a [u32],
    pos: usize,
    /// Set when an integer past 4300 digits stopped the parse: Python
    /// raises a plain ValueError there, not a `JSONDecodeError`.
    digits_limit: bool,
}

const WS: [u32; 4] = [0x20, 0x09, 0x0A, 0x0D];

impl Decoder<'_> {
    fn peek(&self) -> Option<u32> {
        self.text.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(|c| WS.contains(&c)) {
            self.pos += 1;
        }
    }

    fn starts_with(&self, word: &str) -> bool {
        word.bytes()
            .enumerate()
            .all(|(k, b)| self.text.get(self.pos + k) == Some(&u32::from(b)))
    }

    fn scalar(&mut self) -> Result<PyValue, PyError> {
        if self.peek() == Some(0x22) {
            self.pos += 1;
            return Ok(PyValue::Str(self.string()?));
        }
        for (word, value) in [
            ("null", PyValue::None),
            ("true", PyValue::Bool(true)),
            ("false", PyValue::Bool(false)),
            ("NaN", PyValue::Float(f64::NAN)),
            ("Infinity", PyValue::Float(f64::INFINITY)),
            ("-Infinity", PyValue::Float(f64::NEG_INFINITY)),
        ] {
            if self.starts_with(word) {
                self.pos += word.len();
                return Ok(value);
            }
        }
        self.number()
    }

    /// An object's key and its colon, the decoder at the key's quote.
    fn key(&mut self) -> Result<PyStr, PyError> {
        if self.peek() != Some(0x22) {
            return Err(PyError::ValueError);
        }
        self.pos += 1;
        let key = self.string()?;
        self.skip_ws();
        if self.peek() != Some(0x3A) {
            return Err(PyError::ValueError);
        }
        self.pos += 1;
        self.skip_ws();
        Ok(key)
    }

    /// The value at the decoder, without native recursion: containers are
    /// kept on an explicit stack, at most [`MAX_DEPTH`] deep.
    fn value(&mut self) -> Result<PyValue, PyError> {
        let mut stack: Vec<Open> = Vec::new();
        loop {
            // Read the start of a value: a scalar, an empty container, or
            // the opening of one (then read its first element).
            let mut value = match self.peek() {
                Some(0x5B) | Some(0x7B) => {
                    if stack.len() + 1 > MAX_DEPTH {
                        return Err(PyError::RecursionError);
                    }
                    let list = self.peek() == Some(0x5B);
                    self.pos += 1;
                    self.skip_ws();
                    if list {
                        if self.peek() == Some(0x5D) {
                            self.pos += 1;
                            PyValue::List(Vec::new())
                        } else {
                            stack.push(Open::List(Vec::new()));
                            continue;
                        }
                    } else if self.peek() == Some(0x7D) {
                        self.pos += 1;
                        PyValue::Dict(Vec::new())
                    } else {
                        let key = self.key()?;
                        stack.push(Open::Dict {
                            items: Vec::new(),
                            index: HashMap::new(),
                            key,
                        });
                        continue;
                    }
                }
                Some(_) => self.scalar()?,
                None => return Err(PyError::ValueError),
            };
            // Hand the finished value to the container it belongs to, closing
            // every container it completes.
            loop {
                match stack.last_mut() {
                    None => return Ok(value),
                    Some(Open::List(items)) => {
                        items.push(value);
                        self.skip_ws();
                        match self.peek() {
                            Some(0x2C) => {
                                self.pos += 1;
                                self.skip_ws();
                                break;
                            }
                            Some(0x5D) => {
                                self.pos += 1;
                                let Some(Open::List(items)) = stack.pop() else {
                                    return Err(PyError::ValueError);
                                };
                                value = PyValue::List(items);
                            }
                            _ => return Err(PyError::ValueError),
                        }
                    }
                    Some(Open::Dict { items, index, key }) => {
                        // A repeated key keeps its first place and its last
                        // value.
                        let key = std::mem::take(key);
                        match index.get(&key) {
                            Some(&at) => items[at].1 = value,
                            None => {
                                index.insert(key.clone(), items.len());
                                items.push((PyValue::Str(key), value));
                            }
                        }
                        self.skip_ws();
                        match self.peek() {
                            Some(0x2C) => {
                                self.pos += 1;
                                self.skip_ws();
                                let next = self.key()?;
                                if let Some(Open::Dict { key, .. }) = stack.last_mut() {
                                    *key = next;
                                }
                                break;
                            }
                            Some(0x7D) => {
                                self.pos += 1;
                                let Some(Open::Dict { items, .. }) = stack.pop() else {
                                    return Err(PyError::ValueError);
                                };
                                value = PyValue::Dict(items);
                            }
                            _ => return Err(PyError::ValueError),
                        }
                    }
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u32, PyError> {
        let digits = self
            .text
            .get(self.pos..self.pos + 4)
            .ok_or(PyError::ValueError)?;
        let mut value = 0;
        for &d in digits {
            let digit = char::from_u32(d)
                .and_then(|c| c.to_digit(16))
                .ok_or(PyError::ValueError)?;
            value = value * 16 + digit;
        }
        self.pos += 4;
        Ok(value)
    }

    fn string(&mut self) -> Result<PyStr, PyError> {
        let mut out = Vec::new();
        loop {
            let c = self.peek().ok_or(PyError::ValueError)?;
            self.pos += 1;
            match c {
                0x22 => return Ok(out),
                0x5C => {
                    let e = self.peek().ok_or(PyError::ValueError)?;
                    self.pos += 1;
                    let simple = match e {
                        0x22 => Some(0x22),
                        0x5C => Some(0x5C),
                        0x2F => Some(0x2F),
                        0x62 => Some(0x08),
                        0x66 => Some(0x0C),
                        0x6E => Some(0x0A),
                        0x72 => Some(0x0D),
                        0x74 => Some(0x09),
                        _ => None,
                    };
                    if let Some(s) = simple {
                        out.push(s);
                        continue;
                    }
                    if e != 0x75 {
                        return Err(PyError::ValueError);
                    }
                    let unit = self.hex4()?;
                    if (0xD800..0xDC00).contains(&unit) && self.starts_with("\\u") {
                        let save = self.pos;
                        self.pos += 2;
                        let low = self.hex4()?;
                        if (0xDC00..0xE000).contains(&low) {
                            out.push(0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00));
                            continue;
                        }
                        self.pos = save;
                    }
                    out.push(unit);
                }
                _ if c < 0x20 => return Err(PyError::ValueError),
                _ => out.push(c),
            }
        }
    }

    fn number(&mut self) -> Result<PyValue, PyError> {
        let start = self.pos;
        let digit = |c: Option<u32>| c.is_some_and(|c| (0x30..=0x39).contains(&c));
        if self.peek() == Some(0x2D) {
            self.pos += 1;
        }
        match self.peek() {
            Some(0x30) => self.pos += 1,
            Some(c) if (0x31..=0x39).contains(&c) => {
                while digit(self.peek()) {
                    self.pos += 1;
                }
            }
            _ => return Err(PyError::ValueError),
        }
        let mut is_float = false;
        if self.peek() == Some(0x2E) && digit(self.text.get(self.pos + 1).copied()) {
            is_float = true;
            self.pos += 1;
            while digit(self.peek()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(0x65 | 0x45)) {
            let save = self.pos;
            self.pos += 1;
            if matches!(self.peek(), Some(0x2B | 0x2D)) {
                self.pos += 1;
            }
            if digit(self.peek()) {
                is_float = true;
                while digit(self.peek()) {
                    self.pos += 1;
                }
            } else {
                self.pos = save;
            }
        }
        let text: String = self.text[start..self.pos]
            .iter()
            .filter_map(|&c| char::from_u32(c))
            .collect();
        if is_float {
            return text
                .parse::<f64>()
                .map(PyValue::Float)
                .map_err(|_| PyError::ValueError);
        }
        let digits = text.trim_start_matches('-').len();
        if digits > 4300 {
            self.digits_limit = true;
            return Err(PyError::ValueError);
        }
        PyValue::int_from_decimal(&text).ok_or(PyError::ValueError)
    }
}

/// `json.loads(text)` for a `str`: the value, or the exception type
/// (ValueError for every malformed text, as `JSONDecodeError` is one).
pub fn loads(text: &[u32]) -> Result<PyValue, PyError> {
    loads_detailed(text).map_err(LoadError::py_error)
}

/// `json.loads(data)` for bytes: `json.detect_encoding` (a UTF-8 BOM
/// read as `utf-8-sig`, UTF-16 and UTF-32 by their BOM or by the null
/// bytes of the first four), a `surrogatepass` decode whose failure is the
/// reference's UnicodeDecodeError (a ValueError, given here as
/// [`LoadError::Decode`]), then [`loads_detailed`].
pub fn loads_bytes(data: &[u8]) -> Result<PyValue, LoadError> {
    let text = crate::store::provenance::decode_json_bytes(data).ok_or(LoadError::Decode)?;
    loads_detailed(&text)
}

/// Why `json.loads` refused a text, by the exception class it raises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadError {
    /// `json.JSONDecodeError`.
    Decode,
    /// A plain ValueError: an integer longer than 4300 digits.
    IntDigits,
    /// RecursionError.
    Recursion,
}

impl LoadError {
    /// The class name the reference raises.
    pub fn name(self) -> &'static str {
        match self {
            LoadError::Decode => "JSONDecodeError",
            LoadError::IntDigits => "ValueError",
            LoadError::Recursion => "RecursionError",
        }
    }

    fn py_error(self) -> PyError {
        match self {
            LoadError::Recursion => PyError::RecursionError,
            LoadError::Decode | LoadError::IntDigits => PyError::ValueError,
        }
    }
}

/// [`loads`], naming which exception the reference raises.
pub fn loads_detailed(text: &[u32]) -> Result<PyValue, LoadError> {
    if text.first() == Some(&0xFEFF) {
        return Err(LoadError::Decode);
    }
    let mut decoder = Decoder {
        text,
        pos: 0,
        digits_limit: false,
    };
    let classify = |e: PyError, digits_limit: bool| match e {
        PyError::RecursionError => LoadError::Recursion,
        _ if digits_limit => LoadError::IntDigits,
        _ => LoadError::Decode,
    };
    decoder.skip_ws();
    let value = decoder
        .value()
        .map_err(|e| classify(e, decoder.digits_limit))?;
    decoder.skip_ws();
    if decoder.pos != text.len() {
        return Err(LoadError::Decode);
    }
    Ok(value)
}

/// A keyring read can exceed the limit in the JSON decoder or later,
/// while rendering a decoded field. Recover which operation raised only
/// on this error path; normal reads decode once.
pub(crate) fn reading_recursion_message(text: &[u32]) -> &'static str {
    let mut decoder = Decoder {
        text,
        pos: 0,
        digits_limit: false,
    };
    decoder.skip_ws();
    if matches!(decoder.value(), Err(PyError::RecursionError)) {
        return match decoder.peek() {
            Some(0x7B) => "maximum recursion depth exceeded while decoding a JSON object from a unicode string",
            _ => "maximum recursion depth exceeded while decoding a JSON array from a unicode string",
        };
    }
    "maximum recursion depth exceeded while getting the repr of an object"
}

/// Where and why `json.loads` refuses a text, as CPython 3.13's C scanner
/// (`Modules/_json.c`) finds it, in document order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecodeFailure {
    /// `JSONDecodeError(msg, doc, pos)`.
    At(&'static str, usize),
    /// ValueError: an integer of this many digits (past 4300).
    IntDigits(usize),
    /// RecursionError.
    Recursion,
}

impl DecodeFailure {
    /// `str(exc)`: a JSONDecodeError's `"{msg}: line {l} column {c} (char
    /// {pos})"`, the digit limit's ValueError text, RecursionError's.
    pub fn message(self, text: &[u32]) -> String {
        match self {
            DecodeFailure::At(msg, pos) => {
                let before = &text[..pos.min(text.len())];
                let line = before.iter().filter(|&&c| c == 0x0A).count() + 1;
                let column = match before.iter().rposition(|&c| c == 0x0A) {
                    Some(k) => pos - k,
                    None => pos + 1,
                };
                format!("{msg}: line {line} column {column} (char {pos})")
            }
            DecodeFailure::IntDigits(n) => format!(
                "Exceeds the limit (4300 digits) for integer string conversion: value has \
                 {n} digits; use sys.set_int_max_str_digits() to increase the limit"
            ),
            DecodeFailure::Recursion => {
                let mut kind = "array";
                decode_failure_in(text, &mut kind);
                format!("maximum recursion depth exceeded while decoding a JSON {kind} from a unicode string")
            }
        }
    }
}

fn is_ws(c: u32) -> bool {
    matches!(c, 0x20 | 0x09 | 0x0A | 0x0D)
}

fn is_ascii_digit(c: u32) -> bool {
    (0x30..=0x39).contains(&c)
}

fn hex4(s: &[u32], from: usize) -> Option<u32> {
    let mut v = 0u32;
    for &c in &s[from..from + 4] {
        let d = char::from_u32(c)?.to_digit(16)?;
        v = v * 16 + d;
    }
    Some(v)
}

/// `scanstring_unicode` from just after the opening quote: the index past
/// the closing quote.
fn scan_string(s: &[u32], start: usize) -> Result<usize, DecodeFailure> {
    let n = s.len();
    let begin = start - 1;
    let mut end = start;
    loop {
        let mut next = end;
        let mut c = 0u32;
        while next < n {
            c = s[next];
            if c == 0x22 || c == 0x5C {
                break;
            }
            if c <= 0x1F {
                return Err(DecodeFailure::At("Invalid control character at", next));
            }
            next += 1;
        }
        if next >= n || !(c == 0x22 || c == 0x5C) {
            return Err(DecodeFailure::At("Unterminated string starting at", begin));
        }
        if c == 0x22 {
            return Ok(next + 1);
        }
        next += 1;
        if next == n {
            return Err(DecodeFailure::At("Unterminated string starting at", begin));
        }
        let c = s[next];
        if c != u32::from(b'u') {
            end = next + 1;
            if !matches!(
                char::from_u32(c),
                Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't')
            ) {
                return Err(DecodeFailure::At("Invalid \\escape", end - 2));
            }
            continue;
        }
        next += 1;
        end = next + 4;
        if end >= n {
            return Err(DecodeFailure::At("Invalid \\uXXXX escape", next - 1));
        }
        let Some(high) = hex4(s, next) else {
            return Err(DecodeFailure::At("Invalid \\uXXXX escape", end - 5));
        };
        next = end;
        if (0xD800..=0xDBFF).contains(&high) && end + 6 < n {
            let backslash = s[next] == 0x5C;
            next += 1;
            if backslash && s[next] == u32::from(b'u') {
                next += 1;
                end += 6;
                let Some(low) = hex4(s, next) else {
                    return Err(DecodeFailure::At("Invalid \\uXXXX escape", end - 5));
                };
                if !(0xDC00..=0xDFFF).contains(&low) {
                    end -= 6;
                }
            }
        }
    }
}

/// [`DecodeFailure`] for a text `json.loads` refuses, None for one it
/// reads. Iterative: nesting is an explicit stack, at most [`MAX_DEPTH`].
pub fn decode_failure(s: &[u32]) -> Option<DecodeFailure> {
    decode_failure_in(s, &mut "array")
}

fn decode_failure_in(s: &[u32], deep_container: &mut &'static str) -> Option<DecodeFailure> {
    use DecodeFailure::At;
    if s.first() == Some(&0xFEFF) {
        return Some(At("Unexpected UTF-8 BOM (decode using utf-8-sig)", 0));
    }
    let n = s.len();
    let skip = |mut i: usize| {
        while i < n && is_ws(s[i]) {
            i += 1;
        }
        i
    };
    let word = |i: usize, w: &str| {
        let w: Vec<u32> = w.chars().map(u32::from).collect();
        i + w.len() <= n && s[i..i + w.len()] == w[..]
    };
    // true: an array, false: an object.
    let mut stack: Vec<bool> = Vec::new();
    let mut i = skip(0);
    'value: loop {
        // A value at i.
        if i >= n {
            return Some(At("Expecting value", i));
        }
        let c = s[i];
        let mut done = None;
        match char::from_u32(c) {
            Some('"') => match scan_string(s, i + 1) {
                Ok(end) => done = Some(end),
                Err(e) => return Some(e),
            },
            Some(open @ ('[' | '{')) => {
                if stack.len() + 1 > MAX_DEPTH {
                    *deep_container = if open == '[' { "array" } else { "object" };
                    return Some(DecodeFailure::Recursion);
                }
                let array = open == '[';
                stack.push(array);
                i = skip(i + 1);
                let close = if array { 0x5D } else { 0x7D };
                if i < n && s[i] == close {
                    stack.pop();
                    done = Some(i + 1);
                } else if array {
                    continue 'value;
                } else {
                    match key(s, i) {
                        Ok(next) => {
                            i = next;
                            continue 'value;
                        }
                        Err(e) => return Some(e),
                    }
                }
            }
            Some('n') if i + 3 < n && word(i, "null") => done = Some(i + 4),
            Some('t') if i + 3 < n && word(i, "true") => done = Some(i + 4),
            Some('f') if i + 4 < n && word(i, "false") => done = Some(i + 5),
            Some('N') if i + 2 < n && word(i, "NaN") => done = Some(i + 3),
            Some('I') if i + 7 < n && word(i, "Infinity") => done = Some(i + 8),
            Some('-') if i + 8 < n && word(i, "-Infinity") => done = Some(i + 9),
            _ => {}
        }
        let mut at = match done {
            Some(end) => end,
            None => {
                // `_match_number_unicode`.
                let start = i;
                let end_idx = n - 1;
                let mut j = i;
                if s[j] == u32::from(b'-') {
                    j += 1;
                    if j > end_idx {
                        return Some(At("Expecting value", start));
                    }
                }
                if (0x31..=0x39).contains(&s[j]) {
                    j += 1;
                    while j <= end_idx && is_ascii_digit(s[j]) {
                        j += 1;
                    }
                } else if s[j] == 0x30 {
                    j += 1;
                } else {
                    return Some(At("Expecting value", start));
                }
                let mut float = false;
                if j < end_idx && s[j] == u32::from(b'.') && is_ascii_digit(s[j + 1]) {
                    float = true;
                    j += 2;
                    while j <= end_idx && is_ascii_digit(s[j]) {
                        j += 1;
                    }
                }
                if j < end_idx && (s[j] == u32::from(b'e') || s[j] == u32::from(b'E')) {
                    let e_start = j;
                    j += 1;
                    if j < end_idx && (s[j] == u32::from(b'-') || s[j] == u32::from(b'+')) {
                        j += 1;
                    }
                    while j <= end_idx && is_ascii_digit(s[j]) {
                        j += 1;
                    }
                    if is_ascii_digit(s[j - 1]) {
                        float = true;
                    } else {
                        j = e_start;
                    }
                }
                if !float {
                    let digits = s[start..j].iter().filter(|&&c| is_ascii_digit(c)).count();
                    if digits > 4300 {
                        return Some(DecodeFailure::IntDigits(digits));
                    }
                }
                j
            }
        };
        // After a value: close containers or move to the next element.
        loop {
            let Some(&array) = stack.last() else {
                let end = skip(at);
                return if end != n {
                    Some(At("Extra data", end))
                } else {
                    None
                };
            };
            let close = if array { 0x5D } else { 0x7D };
            at = skip(at);
            if at < n && s[at] == close {
                stack.pop();
                at += 1;
                continue;
            }
            if at >= n || s[at] != u32::from(b',') {
                return Some(At("Expecting ',' delimiter", at));
            }
            let comma = at;
            at = skip(at + 1);
            if at < n && s[at] == close {
                return Some(At(
                    if array {
                        "Illegal trailing comma before end of array"
                    } else {
                        "Illegal trailing comma before end of object"
                    },
                    comma,
                ));
            }
            if array {
                i = at;
            } else {
                match key(s, at) {
                    Ok(next) => i = next,
                    Err(e) => return Some(e),
                }
            }
            continue 'value;
        }
    }
}

/// An object's key at `i`, its `:` and the whitespace after: where the
/// value starts.
fn key(s: &[u32], i: usize) -> Result<usize, DecodeFailure> {
    let n = s.len();
    if i >= n || s[i] != 0x22 {
        return Err(DecodeFailure::At(
            "Expecting property name enclosed in double quotes",
            i,
        ));
    }
    let mut j = scan_string(s, i + 1)?;
    while j < n && is_ws(s[j]) {
        j += 1;
    }
    if j >= n || s[j] != u32::from(b':') {
        return Err(DecodeFailure::At("Expecting ':' delimiter", j));
    }
    j += 1;
    while j < n && is_ws(s[j]) {
        j += 1;
    }
    Ok(j)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(text: &str) -> Result<PyValue, PyError> {
        loads(&unicode::cps(text))
    }

    #[test]
    fn loads_python_extensions() {
        assert!(matches!(load("NaN"), Ok(PyValue::Float(f)) if f.is_nan()));
        assert_eq!(load(r#""\ud800""#), Ok(PyValue::Str(vec![0xD800])));
        assert_eq!(load(r#""😀""#), Ok(PyValue::Str(vec![0x1F600])));
        assert_eq!(
            load("[1, 2.5e1]"),
            Ok(PyValue::List(vec![PyValue::int(1), PyValue::Float(25.0)]))
        );
        assert_eq!(load("1."), Err(PyError::ValueError));
        assert_eq!(load("01"), Err(PyError::ValueError));
        assert_eq!(load(" {} "), Ok(PyValue::Dict(vec![])));
        assert_eq!(
            load(r#"{"a":1,"b":2,"a":3}"#).unwrap().get("a"),
            Some(&PyValue::int(3))
        );
    }
}
