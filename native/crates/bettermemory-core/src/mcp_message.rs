//! How mcp 2.3.0 reads one incoming JSON-RPC message:
//! `jsonrpc_message_adapter.validate_python(raw, by_name=False)` over the
//! value `pydantic_core.from_json` gave (`streamable_http`'s POST body),
//! with pydantic-core 2.50.1's smart union over `JSONRPCRequest`,
//! `JSONRPCNotification`, `JSONRPCResponse` and `JSONRPCError`: the
//! message, or the `ValidationError`'s `str()` the transport puts after
//! `Validation error: ` (see the README's "How an incoming JSON-RPC
//! message is read"). No regular expression is used.

use std::collections::HashSet;

use crate::mcp_call::RpcError;
use crate::pyvalue::{py_str_limited, repr_str, type_name, PyStr, PyValue};
use crate::unicode::{cps, to_string};

/// The `TypeAdapter`'s title, which heads the error text.
pub const TITLE: &str = "union[JSONRPCRequest,JSONRPCNotification,JSONRPCResponse,JSONRPCError]";
/// Each error's URL before its type: pydantic 2.14's.
pub const URL_PREFIX: &str = "https://errors.pydantic.dev/2.14/v/";
/// The longest repr an error shows whole, in UTF-8 bytes
/// (`write_truncated_to_limited_bytes`).
pub const REPR_LIMIT: usize = 50;
/// The longest integer text `from_json` reads, its sign counted (jiter's
/// `NumberOutOfRange` past it), and `str_as_int`'s size limit.
pub const INT_TEXT_LIMIT: usize = 4300;

/// `RequestId`: a strict `int` (no bool) or a `str`.
#[derive(Clone, Debug, PartialEq)]
pub enum RequestId {
    /// Canonical decimal text.
    Int(String),
    Str(PyStr),
}

impl RequestId {
    pub fn value(&self) -> PyValue {
        match self {
            RequestId::Int(digits) => PyValue::Int(digits.clone()),
            RequestId::Str(text) => PyValue::Str(text.clone()),
        }
    }
}

/// `ErrorData`: `code` a lax `int`, `message` a `str`, `data` anything
/// (None: the key was absent; its value is then `None`).
#[derive(Clone, Debug, PartialEq)]
pub struct ErrorData {
    /// Canonical decimal text: any size, as a Python `int`.
    pub code: String,
    pub message: PyStr,
    pub data: Option<PyValue>,
}

impl ErrorData {
    /// The kernel's error object, where the code fits an `i64`.
    pub fn rpc_error(&self) -> Option<RpcError> {
        Some(RpcError {
            code: self.code.parse().ok()?,
            message: self.message.clone(),
            data: self.data.clone(),
        })
    }
}

/// The member the union chose. An optional field is None where its key
/// was absent (unset); `Some(PyValue::None)` is an explicit `null`.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Request {
        id: RequestId,
        method: PyStr,
        params: Option<PyValue>,
    },
    Notification {
        method: PyStr,
        params: Option<PyValue>,
    },
    Response {
        id: RequestId,
        result: PyValue,
    },
    Error {
        id: Option<RequestId>,
        error: ErrorData,
    },
}

impl Message {
    /// The member's class name.
    pub fn kind(&self) -> &'static str {
        match self {
            Message::Request { .. } => "JSONRPCRequest",
            Message::Notification { .. } => "JSONRPCNotification",
            Message::Response { .. } => "JSONRPCResponse",
            Message::Error { .. } => "JSONRPCError",
        }
    }

    /// `model_dump(exclude_unset=True)`: the fields set, in the model's
    /// order, `ErrorData`'s likewise.
    pub fn dump(&self) -> PyValue {
        let mut out = vec![("jsonrpc", PyValue::str("2.0"))];
        match self {
            Message::Request { id, method, params } => {
                out.push(("id", id.value()));
                out.push(("method", PyValue::Str(method.clone())));
                out.extend(params.clone().map(|p| ("params", p)));
            }
            Message::Notification { method, params } => {
                out.push(("method", PyValue::Str(method.clone())));
                out.extend(params.clone().map(|p| ("params", p)));
            }
            Message::Response { id, result } => {
                out.push(("id", id.value()));
                out.push(("result", result.clone()));
            }
            Message::Error { id, error } => {
                out.push(("id", id.as_ref().map_or(PyValue::None, RequestId::value)));
                let mut fields = vec![
                    ("code", PyValue::Int(error.code.clone())),
                    ("message", PyValue::Str(error.message.clone())),
                ];
                fields.extend(error.data.clone().map(|d| ("data", d)));
                out.push(("error", dict(fields)));
            }
        }
        dict(out)
    }
}

fn dict(items: Vec<(&str, PyValue)>) -> PyValue {
    PyValue::Dict(
        items
            .into_iter()
            .map(|(k, v)| (PyValue::str(k), v))
            .collect(),
    )
}

/// Why a value is not read.
#[derive(Clone, Debug, PartialEq)]
pub enum Refused {
    /// The `ValidationError`'s `str()`.
    Invalid(PyStr),
    /// A value `from_json` never gives (a tuple, a datetime, a path, a key
    /// that is not a `str`, a key given twice, a lone surrogate, a code
    /// point past U+10FFFF, an int past [`INT_TEXT_LIMIT`] characters), so
    /// the reference never sees it.
    NotPorted(&'static str),
}

/// A pydantic-core error type of the union.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorType {
    Missing,
    /// The class named in the message.
    ModelType(&'static str),
    /// `Literal["2.0"]`.
    LiteralError,
    IntType,
    StringType,
    DictType,
    IntParsing,
    IntFromFloat,
    FiniteNumber,
    IntParsingSize,
}

impl ErrorType {
    pub fn type_string(self) -> &'static str {
        match self {
            ErrorType::Missing => "missing",
            ErrorType::ModelType(_) => "model_type",
            ErrorType::LiteralError => "literal_error",
            ErrorType::IntType => "int_type",
            ErrorType::StringType => "string_type",
            ErrorType::DictType => "dict_type",
            ErrorType::IntParsing => "int_parsing",
            ErrorType::IntFromFloat => "int_from_float",
            ErrorType::FiniteNumber => "finite_number",
            ErrorType::IntParsingSize => "int_parsing_size",
        }
    }

    pub fn message(self) -> String {
        let valid_int = "Input should be a valid integer";
        match self {
            ErrorType::Missing => "Field required".into(),
            ErrorType::ModelType(class) => {
                format!("Input should be a valid dictionary or instance of {class}")
            }
            ErrorType::LiteralError => "Input should be '2.0'".into(),
            ErrorType::IntType => valid_int.into(),
            ErrorType::StringType => "Input should be a valid string".into(),
            ErrorType::DictType => "Input should be a valid dictionary".into(),
            ErrorType::IntParsing => format!("{valid_int}, unable to parse string as an integer"),
            ErrorType::IntFromFloat => {
                format!("{valid_int}, got a number with a fractional part")
            }
            ErrorType::FiniteNumber => "Input should be a finite number".into(),
            ErrorType::IntParsingSize => {
                "Unable to parse input string as an integer, exceeded maximum size".into()
            }
        }
    }
}

/// One line of a `ValidationError`: its location, type and input.
#[derive(Clone, Debug, PartialEq)]
pub struct LineError<'a> {
    pub loc: Vec<&'static str>,
    pub kind: ErrorType,
    pub input: &'a PyValue,
}

type Lines<'a> = Vec<LineError<'a>>;

fn line(kind: ErrorType, input: &PyValue) -> Lines<'_> {
    vec![LineError {
        loc: Vec::new(),
        kind,
        input,
    }]
}

/// The pretty text of `ValidationError.__str__`.
pub fn render(errors: &[LineError<'_>]) -> PyStr {
    let n = errors.len();
    let plural = if n == 1 { "" } else { "s" };
    let mut out = format!("{n} validation error{plural} for {TITLE}");
    for e in errors {
        out.push('\n');
        // A location item holding a dot is quoted; none of these does.
        out.push_str(&e.loc.join("."));
        out.push_str("\n  ");
        out.push_str(&e.kind.message());
        out.push_str(" [type=");
        out.push_str(e.kind.type_string());
        out.push_str(", input_value=");
        out.push_str(&truncated(&safe_repr(e.input)));
        out.push_str(", input_type=");
        out.push_str(type_name(e.input));
        out.push_str("]\n    For further information visit ");
        out.push_str(URL_PREFIX);
        out.push_str(e.kind.type_string());
    }
    cps(&out)
}

/// pydantic-core's `safe_repr`: `repr`, or `<unprintable T object>` where
/// `repr` raises (an int past `str`'s digit limit, nesting past the
/// recursion limit).
pub fn safe_repr(v: &PyValue) -> String {
    let text = match v {
        PyValue::Str(s) => Ok(repr_str(s)),
        _ => py_str_limited(v),
    };
    // A repr escapes every surrogate, so its text is always UTF-8.
    match text.ok().and_then(|t| to_string(&t)) {
        Some(text) => text,
        None => format!("<unprintable {} object>", type_name(v)),
    }
}

/// `write_truncated_to_limited_bytes(text, 50)`: past 50 bytes, the first
/// 25 and the last 24 around `...`, each cut at a character's edge.
pub fn truncated(text: &str) -> String {
    if text.len() <= REPR_LIMIT {
        return text.to_owned();
    }
    let mid = REPR_LIMIT.div_ceil(2);
    let mut head = mid;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - (mid - 1);
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}...{}", &text[..head], &text[tail..])
}

/// A model's fields as `ModelFieldsValidator` reads them: each looked up
/// by name, validated, its errors under its name; the count of fields set
/// (a nested model's own count added) for the union's choice.
struct Model<'a> {
    input: &'a PyValue,
    errors: Lines<'a>,
    set: usize,
}

impl<'a> Model<'a> {
    fn new(input: &'a PyValue, class: &'static str) -> Result<Self, Lines<'a>> {
        match input {
            PyValue::Dict(_) => Ok(Model {
                input,
                errors: Vec::new(),
                set: 0,
            }),
            _ => Err(line(ErrorType::ModelType(class), input)),
        }
    }

    fn required<T>(&mut self, name: &'static str, check: Check<'a, T>) -> Option<T> {
        match self.input.get(name) {
            Some(value) => self.run(name, value, check),
            None => {
                self.errors.push(LineError {
                    loc: vec![name],
                    kind: ErrorType::Missing,
                    input: self.input,
                });
                None
            }
        }
    }

    /// A field with a default: Some(None) where the key is absent, which
    /// is not counted as set, as in pydantic-core. Counting it would not
    /// change the choice (the request and the notification would gain
    /// one each without `params`, the error one without `data`, and the
    /// order of the valid members over every reachable shape stays), so
    /// no input tells the two apart.
    fn optional<T>(&mut self, name: &'static str, check: Check<'a, T>) -> Option<Option<T>> {
        match self.input.get(name) {
            Some(value) => self.run(name, value, check).map(Some),
            None => Some(None),
        }
    }

    fn run<T>(&mut self, name: &'static str, value: &'a PyValue, check: Check<'a, T>) -> Option<T> {
        match check(value) {
            Ok(v) => {
                self.set += 1;
                Some(v)
            }
            Err(lines) => {
                for mut e in lines {
                    e.loc.insert(0, name);
                    self.errors.push(e);
                }
                None
            }
        }
    }

    fn done<T>(self, class: &'static str, value: Option<T>) -> Result<(T, usize), Lines<'a>> {
        match value {
            Some(v) if self.errors.is_empty() => Ok((v, self.set)),
            _ => Err(self
                .errors
                .into_iter()
                .map(|mut e| {
                    e.loc.insert(0, class);
                    e
                })
                .collect()),
        }
    }
}

type Check<'a, T> = fn(&'a PyValue) -> Result<T, Lines<'a>>;

fn jsonrpc(v: &PyValue) -> Result<(), Lines<'_>> {
    match v {
        PyValue::Str(s) if *s == cps("2.0") => Ok(()),
        _ => Err(line(ErrorType::LiteralError, v)),
    }
}

/// `Annotated[int, Field(strict=True)] | str`: its choices labelled.
fn request_id(v: &PyValue) -> Result<RequestId, Lines<'_>> {
    match v {
        PyValue::Int(digits) => Ok(RequestId::Int(digits.clone())),
        PyValue::Str(s) => Ok(RequestId::Str(s.clone())),
        _ => Err(vec![
            LineError {
                loc: vec!["int"],
                kind: ErrorType::IntType,
                input: v,
            },
            LineError {
                loc: vec!["str"],
                kind: ErrorType::StringType,
                input: v,
            },
        ]),
    }
}

fn nullable_id(v: &PyValue) -> Result<Option<RequestId>, Lines<'_>> {
    match v {
        PyValue::None => Ok(None),
        _ => request_id(v).map(Some),
    }
}

fn string(v: &PyValue) -> Result<PyStr, Lines<'_>> {
    match v {
        PyValue::Str(s) => Ok(s.clone()),
        _ => Err(line(ErrorType::StringType, v)),
    }
}

/// `dict[str, Any]` (`from_json`'s keys are all `str`), borrowed until the
/// union has chosen.
fn mapping(v: &PyValue) -> Result<&PyValue, Lines<'_>> {
    match v {
        PyValue::Dict(_) => Ok(v),
        _ => Err(line(ErrorType::DictType, v)),
    }
}

fn nullable_mapping(v: &PyValue) -> Result<&PyValue, Lines<'_>> {
    match v {
        PyValue::None => Ok(v),
        _ => mapping(v),
    }
}

fn any(v: &PyValue) -> Result<&PyValue, Lines<'_>> {
    Ok(v)
}

/// A lax `int` from Python: an int, a bool, a str (`str_as_int`), a
/// float (`float_as_int`).
fn lax_int(v: &PyValue) -> Result<String, Lines<'_>> {
    let text = match v {
        PyValue::Int(digits) => Ok(digits.clone()),
        PyValue::Bool(b) => Ok(if *b { "1" } else { "0" }.to_owned()),
        // `validate` has declined every code point that is not a char (a
        // lone surrogate, one past U+10FFFF: `unseen`), so the text
        // converts; were it not to, no answer is guessed.
        PyValue::Str(s) => match to_string(s) {
            Some(text) => str_as_int(&text),
            None => unreachable!("a code point that is not a char passed `unseen`"),
        },
        PyValue::Float(f) => float_as_int(*f),
        _ => Err(ErrorType::IntType),
    };
    text.map_err(|kind| line(kind, v))
}

/// `float_as_int`: finite, whole and strictly between -2**63 and 2**63.
pub fn float_as_int(f: f64) -> Result<String, ErrorType> {
    if !f.is_finite() {
        Err(ErrorType::FiniteNumber)
    } else if f % 1.0 != 0.0 {
        Err(ErrorType::IntFromFloat)
    } else if (i64::MIN as f64) < f && f < (i64::MAX as f64) {
        Ok((f as i64).to_string())
    } else {
        Err(ErrorType::IntParsingSize)
    }
}

/// Why jiter's `NumberInt::try_from` refused a text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotInt {
    Invalid,
    OutOfRange,
}

/// jiter's `NumberInt::try_from(bytes)`: a JSON integer and nothing after
/// it, as canonical decimal text. A run of digits whose end lies past
/// [`INT_TEXT_LIMIT`] (the sign counted) is out of range, whatever
/// follows it.
pub fn number_int(b: &[u8]) -> Result<String, NotInt> {
    let negative = b.first() == Some(&b'-');
    let at = usize::from(negative);
    match b.get(at) {
        Some(b'0') => {
            return if b.len() == at + 1 {
                Ok("0".into())
            } else {
                Err(NotInt::Invalid)
            }
        }
        Some(b'1'..=b'9') => {}
        _ => return Err(NotInt::Invalid),
    }
    let end = at + b[at..].iter().take_while(|c| c.is_ascii_digit()).count();
    if end > INT_TEXT_LIMIT {
        return Err(NotInt::OutOfRange);
    }
    if end != b.len() {
        return Err(NotInt::Invalid);
    }
    Ok(String::from_utf8_lossy(b).into_owned())
}

/// `str_as_int`: the text as jiter reads it (out of range is
/// `int_parsing_size`), else cleaned (`clean_int_str`) and read again
/// (any refusal is `int_parsing`).
pub fn str_as_int(s: &str) -> Result<String, ErrorType> {
    match number_int(s.as_bytes()) {
        Ok(text) => return Ok(text),
        Err(NotInt::OutOfRange) => return Err(ErrorType::IntParsingSize),
        Err(NotInt::Invalid) => {}
    }
    let cleaned = clean_int_str(s).ok_or(ErrorType::IntParsing)?;
    number_int(cleaned.as_bytes()).map_err(|_| ErrorType::IntParsing)
}

/// pydantic-core's `clean_int_str`: trimmed (Rust's `trim`), one `+`
/// dropped, the sign held aside, leading zeros stripped, a `.0…` tail
/// dropped, underscores between digits removed; None where nothing
/// changed or the shape is refused.
pub fn clean_int_str(s: &str) -> Option<String> {
    let before = s.len();
    let mut s = s.trim();
    if let Some(rest) = s.strip_prefix('+') {
        if rest.starts_with('-') {
            return None;
        }
        s = rest;
    }
    let mut negative = false;
    if let Some(rest) = s.strip_prefix('-') {
        // The `+` test mirrors pydantic-core and is unreachable here:
        // `strip_leading_zeros` refuses a leading `+` anyway.
        if rest.starts_with('-') || rest.starts_with('+') {
            return None;
        }
        negative = true;
        s = rest;
    }
    s = strip_leading_zeros(s)?;
    if let Some(i) = s.find('.') {
        let decimals = &s[i + 1..];
        if !decimals.is_empty() && decimals.chars().all(|c| c == '0') {
            s = &s[..i];
        }
    }
    let sign = if negative { "-" } else { "" };
    if !(s.starts_with('_') || s.ends_with('_') || !s.contains('_') || s.contains("__")) {
        return Some(format!("{sign}{}", s.replace('_', "")));
    }
    if before == s.len() {
        return None;
    }
    Some(format!("{sign}{s}"))
}

/// `strip_leading_zeros`: one zero kept for all zeros or before a dot.
fn strip_leading_zeros(s: &str) -> Option<&str> {
    let mut chars = s.char_indices();
    match chars.next() {
        Some((_, '0')) => {}
        // `c == '-'` mirrors pydantic-core and is unreachable here:
        // `clean_int_str` has taken off the sign before this runs.
        Some((_, c)) if ('1'..='9').contains(&c) || c == '-' => return Some(s),
        _ => return None,
    }
    for (i, c) in chars {
        match c {
            '0' | '_' => {}
            '1'..='9' | '-' => return Some(&s[i..]),
            '.' => return Some(&s[i - 1..]),
            _ => return None,
        }
    }
    Some(&s[s.len() - 1..])
}

/// A member validated with its value still borrowed.
enum Draft<'a> {
    Request(RequestId, PyStr, Option<&'a PyValue>),
    Notification(PyStr, Option<&'a PyValue>),
    Response(RequestId, &'a PyValue),
    Error(Option<RequestId>, ErrorData),
}

impl Draft<'_> {
    fn owned(self) -> Message {
        match self {
            Draft::Request(id, method, params) => Message::Request {
                id,
                method,
                params: params.cloned(),
            },
            Draft::Notification(method, params) => Message::Notification {
                method,
                params: params.cloned(),
            },
            Draft::Response(id, result) => Message::Response {
                id,
                result: result.clone(),
            },
            Draft::Error(id, error) => Message::Error { id, error },
        }
    }
}

type Member<'a> = Result<(Draft<'a>, usize), Lines<'a>>;

fn request(raw: &PyValue) -> Member<'_> {
    const CLASS: &str = "JSONRPCRequest";
    let mut m = Model::new(raw, CLASS).map_err(|e| prefixed(e, CLASS))?;
    let version = m.required("jsonrpc", jsonrpc);
    let id = m.required("id", request_id);
    let method = m.required("method", string);
    let params = m.optional("params", nullable_mapping);
    let value = (|| Some(Draft::Request(id?, method?, params?)))();
    m.done(CLASS, version.and(value))
}

fn notification(raw: &PyValue) -> Member<'_> {
    const CLASS: &str = "JSONRPCNotification";
    let mut m = Model::new(raw, CLASS).map_err(|e| prefixed(e, CLASS))?;
    let version = m.required("jsonrpc", jsonrpc);
    let method = m.required("method", string);
    let params = m.optional("params", nullable_mapping);
    let value = (|| Some(Draft::Notification(method?, params?)))();
    m.done(CLASS, version.and(value))
}

fn response(raw: &PyValue) -> Member<'_> {
    const CLASS: &str = "JSONRPCResponse";
    let mut m = Model::new(raw, CLASS).map_err(|e| prefixed(e, CLASS))?;
    let version = m.required("jsonrpc", jsonrpc);
    let id = m.required("id", request_id);
    let result = m.required("result", mapping);
    let value = (|| Some(Draft::Response(id?, result?)))();
    m.done(CLASS, version.and(value))
}

/// `ErrorData`, with its count of fields set.
fn error_data(raw: &PyValue) -> Result<(ErrorData, usize), Lines<'_>> {
    let mut m = Model::new(raw, "ErrorData")?;
    let code = m.required("code", lax_int);
    let message = m.required("message", string);
    let data = m.optional("data", any);
    let value = (|| {
        Some(ErrorData {
            code: code?,
            message: message?,
            data: data?.cloned(),
        })
    })();
    match value {
        Some(v) if m.errors.is_empty() => Ok((v, m.set)),
        _ => Err(m.errors),
    }
}

fn error(raw: &PyValue) -> Member<'_> {
    const CLASS: &str = "JSONRPCError";
    let mut m = Model::new(raw, CLASS).map_err(|e| prefixed(e, CLASS))?;
    let version = m.required("jsonrpc", jsonrpc);
    let id = m.required("id", nullable_id);
    let error = m.required("error", error_data);
    let value = match (id, error) {
        (Some(id), Some((error, nested))) => {
            m.set += nested;
            Some(Draft::Error(id, error))
        }
        _ => None,
    };
    m.done(CLASS, version.and(value))
}

fn prefixed<'a>(lines: Lines<'a>, class: &'static str) -> Lines<'a> {
    lines
        .into_iter()
        .map(|mut e| {
            e.loc.insert(0, class);
            e
        })
        .collect()
}

/// The smart union's choice: every member tried in order; the one with
/// the most fields set (nested models counted) wins, the first on a tie.
/// The exactness tie-break never decides here: the only members that can
/// tie (a request without params and a response) share `jsonrpc` and `id`
/// and are both strict (a model built from a dict). With no member valid,
/// every member's errors in order. Private: it assumes `unseen` has
/// passed `raw` (`lax_int` reads only a str of chars), so the
/// one way in is `validate`.
fn line_errors(raw: &PyValue) -> Result<Message, Lines<'_>> {
    let mut best: Option<(Draft<'_>, usize)> = None;
    let mut errors = Vec::new();
    for member in [request, notification, response, error] {
        match member(raw) {
            Ok((draft, count)) => {
                if best.as_ref().is_none_or(|(_, c)| *c < count) {
                    best = Some((draft, count));
                }
            }
            Err(lines) => errors.extend(lines),
        }
    }
    match best {
        Some((draft, _)) => Ok(draft.owned()),
        None => Err(errors),
    }
}

/// `jsonrpc_message_adapter.validate_python(raw, by_name=False)`: the
/// message, or the error's text; a value `from_json` never gives is
/// declined.
pub fn validate(raw: &PyValue) -> Result<Message, Refused> {
    if let Some(reason) = unseen(raw) {
        return Err(Refused::NotPorted(reason));
    }
    line_errors(raw).map_err(|errors| Refused::Invalid(render(&errors)))
}

/// What in `raw` `pydantic_core.from_json` cannot give, walked without
/// recursion.
pub fn unseen(raw: &PyValue) -> Option<&'static str> {
    // A str no Python str holds: a code point past U+10FFFF (no Python
    // str holds one, so it is checked first) or a lone surrogate
    // (`from_json` never gives one). Either is all `char::from_u32` refuses.
    let foreign = |s: &PyStr| {
        if s.iter().any(|&c| c > 0x10FFFF) {
            Some("a code point past U+10FFFF")
        } else if s.iter().any(|c| (0xD800..=0xDFFF).contains(c)) {
            Some("a lone surrogate")
        } else {
            None
        }
    };
    let mut work = vec![raw];
    while let Some(v) = work.pop() {
        match v {
            PyValue::Tuple(_) | PyValue::DateTime(_) | PyValue::Path(_) => {
                return Some("a tuple, a datetime or a path")
            }
            PyValue::Str(s) if foreign(s).is_some() => return foreign(s),
            PyValue::Int(digits) if digits.len() > INT_TEXT_LIMIT => {
                return Some("an int past from_json's 4,300 characters")
            }
            PyValue::List(items) => work.extend(items),
            PyValue::Dict(items) => {
                // A Python dict holds each key once; the pairs here may not.
                let mut keys: HashSet<&PyStr> = HashSet::with_capacity(items.len());
                for (k, v) in items {
                    match k {
                        PyValue::Str(s) if foreign(s).is_some() => return foreign(s),
                        PyValue::Str(s) if !keys.insert(s) => return Some("a key given twice"),
                        PyValue::Str(_) => work.push(v),
                        _ => return Some("a key that is not a str"),
                    }
                }
            }
            _ => {}
        }
    }
    None
}
