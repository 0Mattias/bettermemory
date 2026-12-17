//! The params models of the MCP handshake surface: whether mcp 2.3.0
//! accepts a client request's or notification's params under pydantic
//! 2.14.1's lax validation (see the README's "The MCP request kernel and
//! tool call"). Valid means the 2025 surface model accepts them and, for a
//! method the server serves, the handler's own model too. Every handshake
//! version maps a method to the same `_v2025_11_25` class, so no version
//! is taken; the `ValidationError`'s text never reaches the wire.

use crate::mcp_call::{Invalid, Judged, Params};
use crate::pyvalue::PyValue;
use crate::unicode::{cps, to_string};

/// A model's answer for a value, ordered so that all of several answers
/// is their least and any of them their greatest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    Refused,
    /// A `FileUrl` whose host needs IDNA (UTS 46) processing: a host past
    /// ASCII, or a label `xn--`. The crate has no UTS 46 tables.
    NotPorted,
    Valid,
}

use Verdict::{NotPorted, Refused, Valid};

fn is(ok: bool) -> Verdict {
    [Refused, Valid][usize::from(ok)]
}

/// A field's type as pydantic-core validates it in lax Python mode.
enum Ty {
    Any,
    Str,
    Int,
    Float,
    /// `Annotated[float, Field(ge=0.0, le=1.0)]`.
    Unit,
    Bool,
    /// `pydantic.FileUrl`.
    Url,
    Lit(&'static [&'static str]),
    /// `dict[str, T]`.
    Dict(&'static Ty),
    List(&'static Ty),
    /// A model or a `TypedDict`: its fields by alias; other keys pass.
    Model(&'static [F]),
    /// A smart union: valid when any member is.
    Union(&'static [Ty]),
    /// `T | None`.
    Opt(&'static Ty),
}

/// A field: its alias (`by_name=False` reads aliases only), its type, and
/// whether it is required.
struct F(&'static str, Ty, bool);

use Ty::{Dict, List, Lit, Model, Opt, Union};

/// An optional field that takes None.
macro_rules! o {
    ($name:literal, $ty:expr) => {
        F($name, Opt(&$ty), false)
    };
}

/// A required field.
macro_rules! r {
    ($name:literal, $ty:expr) => {
        F($name, $ty, true)
    };
}

const ANY_DICT: Ty = Dict(&Ty::Any);
const STR_INT: Ty = Union(&[Ty::Str, Ty::Int]);
const EMPTY: Ty = Model(&[]);
const S: Ty = Ty::Str;

// The surface: mcp_types/_v2025_11_25 (`WireModel`, explicit aliases).
const S_META: F = o!("_meta", Model(&[o!("progressToken", STR_INT)]));
static S_REQ: [F; 1] = [S_META];
static S_PAGE: [F; 2] = [S_META, o!("cursor", S)];
#[rustfmt::skip]
static S_INIT: [F; 4] = [S_META, r!("capabilities", Model(&S_CAPS)), r!("clientInfo", Model(&IMPL)),
    r!("protocolVersion", S)];
#[rustfmt::skip]
static S_CAPS: [F; 5] = [
    o!("elicitation", Model(&[o!("form", ANY_DICT), o!("url", ANY_DICT)])),
    o!("experimental", Dict(&ANY_DICT)),
    o!("roots", Model(&ROOTS)),
    o!("sampling", Model(&[o!("context", ANY_DICT), o!("tools", ANY_DICT)])),
    o!("tasks", Model(&[o!("cancel", ANY_DICT), o!("list", ANY_DICT), o!("requests", Model(&[
        o!("elicitation", Model(&[o!("create", ANY_DICT)])),
        o!("sampling", Model(&[o!("createMessage", ANY_DICT)])),
    ]))])),
];
static ROOTS: [F; 1] = [o!("listChanged", Ty::Bool)];
#[rustfmt::skip]
static IMPL: [F; 6] = [r!("name", S), o!("title", S), r!("version", S), o!("description", S),
    o!("websiteUrl", S), o!("icons", List(&Model(&ICON)))];
#[rustfmt::skip]
static ICON: [F; 4] = [r!("src", S), o!("mimeType", S), o!("sizes", List(&S)),
    o!("theme", Lit(&["light", "dark"]))];
static TASK: [F; 1] = [o!("ttl", Ty::Int)];
#[rustfmt::skip]
static S_CALL: [F; 4] = [S_META, o!("arguments", ANY_DICT), r!("name", S), o!("task", Model(&TASK))];
static S_PROMPT: [F; 3] = [S_META, o!("arguments", Dict(&S)), r!("name", S)];
static S_URI: [F; 2] = [S_META, r!("uri", S)];
#[rustfmt::skip]
static S_LEVEL: [F; 2] = [S_META, r!("level", Lit(&[
    "alert", "critical", "debug", "emergency", "error", "info", "notice", "warning",
]))];
#[rustfmt::skip]
static S_COMPLETE: [F; 4] = [
    S_META,
    r!("argument", Model(&[r!("name", S), r!("value", S)])),
    o!("context", Model(&[o!("arguments", Dict(&S))])),
    r!("ref", Union(&[
        Model(&[r!("name", S), o!("title", S), r!("type", Lit(&["ref/prompt"]))]),
        Model(&[r!("type", Lit(&["ref/resource"])), r!("uri", S)]),
    ])),
];
const META: F = o!("_meta", ANY_DICT);
static N_PLAIN: [F; 1] = [META];
static N_CANCEL: [F; 3] = [META, o!("reason", S), o!("requestId", STR_INT)];
#[rustfmt::skip]
static N_PROGRESS: [F; 5] = [META, o!("message", S), r!("progress", Ty::Float),
    r!("progressToken", STR_INT), o!("total", Ty::Float)];

// The handlers' models: mcp_types/_types.py (`MCPModel`, `to_camel`).
// `RequestParamsMeta` is a `TypedDict` that takes its model's camel alias,
// and its `progressToken` takes no None.
const M_META: F = o!("_meta", Model(&[F("progressToken", STR_INT, false)]));
static M_REQ: [F; 1] = [M_META];
static M_PAGE: [F; 2] = [M_META, o!("cursor", S)];
#[rustfmt::skip]
static M_INIT: [F; 4] = [M_META, r!("protocolVersion", S), r!("capabilities", Model(&M_CAPS)),
    r!("clientInfo", Model(&IMPL))];
#[rustfmt::skip]
static M_CAPS: [F; 6] = [
    o!("experimental", Dict(&ANY_DICT)),
    o!("sampling", Model(&[o!("context", EMPTY), o!("tools", EMPTY)])),
    o!("elicitation", Model(&[o!("form", EMPTY), o!("url", EMPTY)])),
    o!("roots", Model(&ROOTS)),
    o!("extensions", Dict(&ANY_DICT)),
    o!("tasks", Model(&[o!("list", EMPTY), o!("cancel", EMPTY), o!("requests", Model(&[
        o!("sampling", Model(&[o!("createMessage", EMPTY)])),
        o!("elicitation", Model(&[o!("create", EMPTY)])),
    ]))])),
];
const INPUTS: F = o!("inputResponses", Dict(&INPUT_RESPONSE));
const STATE: F = o!("requestState", S);
#[rustfmt::skip]
static M_CALL: [F; 6] = [M_META, INPUTS, STATE, r!("name", S), o!("arguments", ANY_DICT),
    o!("task", Model(&TASK))];
static M_PROMPT: [F; 5] = [
    M_META,
    INPUTS,
    STATE,
    r!("name", S),
    o!("arguments", Dict(&S)),
];
static M_READ: [F; 4] = [M_META, INPUTS, STATE, r!("uri", S)];

// `InputResponse`: `CreateMessageResult | CreateMessageResultWithTools |
// ListRootsResult | ElicitResult`, and the content blocks under them.
static INPUT_RESPONSE: Ty = Union(&[Model(&CMR), Model(&CMRT), Model(&LRR), Model(&ER)]);
const ROLE: Ty = Lit(&["user", "assistant"]);
#[rustfmt::skip]
static CMR: [F; 5] = [META, r!("role", ROLE),
    r!("content", Union(&[Model(&TEXT), Model(&IMAGE), Model(&AUDIO)])),
    r!("model", S), o!("stopReason", S)];
#[rustfmt::skip]
static SAMPLING: Ty = Union(&[Model(&TEXT), Model(&IMAGE), Model(&AUDIO), Model(&TOOL_USE),
    Model(&TOOL_RESULT)]);
#[rustfmt::skip]
static CMRT: [F; 5] = [META, r!("role", ROLE),
    r!("content", Union(&[Model(&TEXT), Model(&IMAGE), Model(&AUDIO), Model(&TOOL_USE),
        Model(&TOOL_RESULT), List(&SAMPLING)])),
    r!("model", S), o!("stopReason", S)];
static LRR: [F; 2] = [META, r!("roots", List(&Model(&ROOT)))];
static ROOT: [F; 3] = [r!("uri", Ty::Url), o!("name", S), META];
#[rustfmt::skip]
static ER: [F; 3] = [META, r!("action", Lit(&["accept", "decline", "cancel"])),
    o!("content", Dict(&Opt(&Union(&[S, Ty::Int, Ty::Float, Ty::Bool, List(&S)]))))];
#[rustfmt::skip]
const NOTES: F = o!("annotations", Model(&[o!("audience", List(&ROLE)), o!("priority", Ty::Unit),
    o!("lastModified", S)]));
#[rustfmt::skip]
static TEXT: [F; 4] = [F("type", Lit(&["text"]), false), r!("text", S), NOTES, META];
#[rustfmt::skip]
static IMAGE: [F; 5] = [F("type", Lit(&["image"]), false), r!("data", S), r!("mimeType", S),
    NOTES, META];
#[rustfmt::skip]
static AUDIO: [F; 5] = [F("type", Lit(&["audio"]), false), r!("data", S), r!("mimeType", S),
    NOTES, META];
#[rustfmt::skip]
static TOOL_USE: [F; 5] = [F("type", Lit(&["tool_use"]), false), r!("name", S), r!("id", S),
    r!("input", ANY_DICT), META];
#[rustfmt::skip]
static TOOL_RESULT: [F; 6] = [F("type", Lit(&["tool_result"]), false), r!("toolUseId", S),
    F("content", List(&BLOCK), false), F("structuredContent", Ty::Any, false),
    o!("isError", Ty::Bool), META];
#[rustfmt::skip]
static BLOCK: Ty = Union(&[Model(&TEXT), Model(&IMAGE), Model(&AUDIO), Model(&LINK),
    Model(&EMBEDDED)]);
#[rustfmt::skip]
static LINK: [F; 10] = [r!("name", S), o!("title", S), r!("uri", S), o!("description", S),
    o!("mimeType", S), o!("size", Ty::Int), o!("icons", List(&Model(&ICON))), NOTES, META,
    F("type", Lit(&["resource_link"]), false)];
#[rustfmt::skip]
static EMBEDDED: [F; 4] = [F("type", Lit(&["resource"]), false),
    r!("resource", Union(&[Model(&RESOURCE_TEXT), Model(&RESOURCE_BLOB)])), NOTES, META];
#[rustfmt::skip]
static RESOURCE_TEXT: [F; 4] = [r!("uri", S), o!("mimeType", S), META, r!("text", S)];
#[rustfmt::skip]
static RESOURCE_BLOB: [F; 4] = [r!("uri", S), o!("mimeType", S), META, r!("blob", S)];

/// The surface model of `method`'s params and whether `params` is
/// required; None for a method of no handshake surface.
fn surface_model(method: &str) -> Option<(&'static [F], bool)> {
    Some(match method {
        "initialize" => (&S_INIT, true),
        "ping" => (&S_REQ, false),
        "prompts/list" | "resources/list" | "resources/templates/list" | "tools/list" => {
            (&S_PAGE, false)
        }
        "tools/call" => (&S_CALL, true),
        "prompts/get" => (&S_PROMPT, true),
        "resources/read" | "resources/subscribe" | "resources/unsubscribe" => (&S_URI, true),
        "logging/setLevel" => (&S_LEVEL, true),
        "completion/complete" => (&S_COMPLETE, true),
        "notifications/initialized" | "notifications/roots/list_changed" => (&N_PLAIN, false),
        "notifications/cancelled" => (&N_CANCEL, true),
        "notifications/progress" => (&N_PROGRESS, true),
        _ => return None,
    })
}

/// The handler's params model (`build_server`'s registered handlers and
/// `_negotiate_initialize`); None where no handler validates.
fn handler_model(method: &str) -> Option<&'static [F]> {
    Some(match method {
        "initialize" => &M_INIT,
        "ping" => &M_REQ,
        "prompts/list" | "resources/list" | "resources/templates/list" | "tools/list" => &M_PAGE,
        "tools/call" => &M_CALL,
        "prompts/get" => &M_PROMPT,
        "resources/read" => &M_READ,
        _ => return None,
    })
}

/// Absent and JSON null are one: `_body` omits `params` that are None and
/// the handler validates them as `{}`.
fn given(params: Option<&PyValue>) -> Option<&PyValue> {
    params.filter(|p| !matches!(p, PyValue::None))
}

/// The surface model's answer (`validate_client_request` or
/// `validate_client_notification` at a handshake version); None for a
/// method of no surface.
pub fn surface(method: &str, params: Option<&PyValue>) -> Option<Verdict> {
    let (fields, required) = surface_model(method)?;
    Some(match given(params) {
        None => is(!required),
        Some(p) => model(fields, p),
    })
}

/// The handler model's answer over `{} if params is None else params`;
/// None for a method no handler of the server validates.
pub fn handler(method: &str, params: Option<&PyValue>) -> Option<Verdict> {
    let fields = handler_model(method)?;
    Some(match given(params) {
        None => model(fields, &PyValue::Dict(Vec::new())),
        Some(p) => model(fields, p),
    })
}

/// Both sides together: what decides between a result and -32602.
pub fn verdict(method: &str, params: Option<&PyValue>) -> Verdict {
    let side = |v: Option<Verdict>| v.unwrap_or(Valid);
    side(surface(method, params)).min(side(handler(method, params)))
}

/// `Params` over the SDK's models. A params object the port declines
/// ([`Verdict::NotPorted`]) is `Judged::NotPorted`, which the kernel
/// answers with `Reply::NotPorted`; `validate`, which has no decline,
/// refuses it.
pub struct SdkParams;

/// The reason a declined params object gives.
pub const IDNA_DECLINE: &str = "mcp_params: a FileUrl host that needs IDNA (UTS 46)";

impl Params for SdkParams {
    fn validate(&self, method: &str, params: Option<&PyValue>) -> Result<(), Invalid> {
        match verdict(method, params) {
            Valid => Ok(()),
            _ => Err(Invalid),
        }
    }

    fn judge(&self, method: &str, params: Option<&PyValue>) -> Judged {
        match verdict(method, params) {
            Valid => Judged::Valid,
            NotPorted => Judged::NotPorted(IDNA_DECLINE),
            Refused => Judged::Invalid,
        }
    }
}

fn model(fields: &[F], value: &PyValue) -> Verdict {
    if !matches!(value, PyValue::Dict(_)) {
        return Refused;
    }
    let field = |F(name, ty, required): &F| value.get(name).map_or(is(!required), |v| check(ty, v));
    fields.iter().map(field).min().unwrap_or(Valid)
}

fn check(ty: &Ty, v: &PyValue) -> Verdict {
    match ty {
        Ty::Any => Valid,
        Ty::Str => is(matches!(v, PyValue::Str(_))),
        Ty::Int => is(int_ok(v)),
        Ty::Float => is(float_of(v).is_some()),
        Ty::Unit => is(float_of(v).is_some_and(|f| (0.0..=1.0).contains(&f))),
        Ty::Bool => is(bool_ok(v)),
        Ty::Url => file_url(v),
        Lit(words) => is(matches!(v, PyValue::Str(s) if words.iter().any(|w| cps(w) == *s))),
        Dict(t) => match v {
            PyValue::Dict(items) => items
                .iter()
                .map(|(k, x)| check(t, x).min(is(matches!(k, PyValue::Str(_)))))
                .min()
                .unwrap_or(Valid),
            _ => Refused,
        },
        List(t) => match v {
            PyValue::List(xs) | PyValue::Tuple(xs) => {
                xs.iter().map(|x| check(t, x)).min().unwrap_or(Valid)
            }
            _ => Refused,
        },
        Model(fields) => model(fields, v),
        Union(members) => members.iter().map(|t| check(t, v)).max().unwrap_or(Refused),
        Opt(t) => match v {
            PyValue::None => Valid,
            _ => check(t, v),
        },
    }
}

/// Lax `int`: a bool, an int, a float with no fraction strictly inside
/// i64's range, or a text `str_as_int` reads.
fn int_ok(v: &PyValue) -> bool {
    match v {
        PyValue::Bool(_) | PyValue::Int(_) => true,
        PyValue::Float(f) => f.fract() == 0.0 && f.abs() < 2f64.powi(63),
        PyValue::Str(s) => int_text(s),
        _ => false,
    }
}

/// A text pydantic-core 2.50.1 reads as an int (`str_as_int`), read from
/// the code points in one pass that stops at the 4,301st digit. The text
/// is trimmed as Rust trims; a `.` followed only by one or more zeros
/// ends it. One sign may lead, and a digit must follow it. A leading `0`
/// and the run of `0` and `_` after it are dropped (`strip_leading_zeros`),
/// and what follows is read again, a `-` included: so `0-1` is -1 and
/// `0__1` is 1, while `-0-1` (two signs) and `0+1` are refused. The rest
/// is a JSON int (no leading zero) whose underscores, none doubled and
/// none last, are dropped, of at most 4,300 characters with a `-` counted.
/// A lone surrogate is no digit, space or sign, so it refuses.
fn int_text(text: &[u32]) -> bool {
    let at = |c: Option<&u32>, b: u8| c == Some(&u32::from(b));
    let digit = |c: Option<&u32>| c.is_some_and(|&c| (0x30..=0x39).contains(&c));
    let space = |c: &u32| char::from_u32(*c).is_some_and(char::is_whitespace);
    let Some(first) = text.iter().position(|c| !space(c)) else {
        return false;
    };
    let last = text.iter().rposition(|c| !space(c)).unwrap_or(first);
    let t = &text[first..=last];
    let mut i = usize::from(at(t.first(), b'-') || at(t.first(), b'+'));
    let mut minus = at(t.first(), b'-');
    if !digit(t.get(i)) {
        return false;
    }
    let mut digits = 0usize;
    if at(t.get(i), b'0') {
        while at(t.get(i), b'0') || at(t.get(i), b'_') {
            i += 1;
        }
        match t.get(i) {
            // Nothing but the zeros: the int 0, unless an underscore ends it.
            None => return !at(t.get(i - 1), b'_'),
            Some(_) if at(t.get(i), b'.') => {
                if at(t.get(i - 1), b'_') {
                    return false;
                }
                digits = 1;
            }
            Some(_) if at(t.get(i), b'-') && !minus => (minus, i) = (true, i + 1),
            Some(_) => {}
        }
    }
    // The JSON int after the sign: underscores dropped, none doubled.
    let (mut under, mut zero_led) = (false, false);
    while let Some(c) = t.get(i) {
        if at(Some(c), b'.') {
            break;
        } else if at(Some(c), b'_') {
            if under {
                return false;
            }
            under = true;
        } else if digit(Some(c)) {
            if zero_led {
                return false;
            }
            zero_led = digits == 0 && at(Some(c), b'0');
            digits += 1;
            under = false;
            if usize::from(minus) + digits > 4300 {
                return false;
            }
        } else {
            return false;
        }
        i += 1;
    }
    let tail = &t[(i + 1).min(t.len())..];
    let dot_ok = i == t.len() || (!tail.is_empty() && tail.iter().all(|c| at(Some(c), b'0')));
    digits > 0 && !under && dot_ok
}

/// Lax `float`: a bool, an int that converts without overflow, a float,
/// or a text Rust's `f64` parser reads trimmed, or untrimmed once
/// underscores are dropped (none first or last, none doubled).
fn float_of(v: &PyValue) -> Option<f64> {
    match v {
        PyValue::Bool(b) => Some(f64::from(u8::from(*b))),
        PyValue::Int(text) => text.parse::<f64>().ok().filter(|f| f.is_finite()),
        PyValue::Float(f) => Some(*f),
        PyValue::Str(s) => {
            let t = to_string(s)?;
            t.trim().parse().ok().or_else(|| {
                let loose = !t.starts_with('_') && !t.ends_with('_') && !t.contains("__");
                loose.then(|| t.replace('_', "").parse().ok()).flatten()
            })
        }
        _ => None,
    }
}

/// Lax `bool`: a bool, 0 or 1 as an int or a float, or one of the words.
fn bool_ok(v: &PyValue) -> bool {
    const WORDS: [&str; 12] = [
        "0", "off", "f", "false", "n", "no", "1", "on", "t", "true", "y", "yes",
    ];
    match v {
        PyValue::Bool(_) => true,
        PyValue::Int(t) => t == "0" || t == "1",
        PyValue::Float(f) => *f == 0.0 || *f == 1.0,
        PyValue::Str(s) => {
            to_string(s).is_some_and(|t| WORDS.iter().any(|w| t.eq_ignore_ascii_case(w)))
        }
        _ => false,
    }
}

/// `FileUrl`: the WHATWG parse the `url` crate makes, which for the `file`
/// scheme fails only on the host; a lone surrogate cannot be read.
fn file_url(v: &PyValue) -> Verdict {
    // A lone surrogate cannot be read: refused, as the empty text is.
    let text = match v {
        PyValue::Str(s) => to_string(s).unwrap_or_default(),
        _ => return Refused,
    };
    let text: String = text
        .trim_matches(|c: char| c <= ' ')
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    let rest = match text.split_once(':') {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("file") => rest,
        _ => return Refused,
    };
    let r = rest.as_bytes();
    let slash = |i: usize| r.get(i).is_some_and(|c| matches!(c, b'/' | b'\\'));
    if !(slash(0) && slash(1)) {
        return Valid;
    }
    let host = rest[2..].split(['/', '\\', '?', '#']).next().unwrap_or("");
    let h = host.as_bytes();
    let drive = h.len() == 2 && h[0].is_ascii_alphabetic() && matches!(h[1], b':' | b'|');
    if host.is_empty() || drive {
        return Valid;
    }
    host_verdict(host)
}

/// `Host::parse` for a special scheme.
fn host_verdict(host: &str) -> Verdict {
    if let Some(inner) = host.strip_prefix('[') {
        return is(inner.strip_suffix(']').is_some_and(|i| ipv6(i.as_bytes())));
    }
    let Ok(domain) = String::from_utf8(percent_decode(host.as_bytes())) else {
        // Lossy decoding gives U+FFFD, which UTS 46 disallows.
        return Refused;
    };
    let forbidden = |c: char| c <= '\u{1f}' || c == '\u{7f}' || " #%/:<>?@[\\]^|".contains(c);
    if domain.contains(forbidden) {
        return Refused;
    }
    let punycode = |l: &str| l.len() >= 4 && l[..4].eq_ignore_ascii_case("xn--");
    if !domain.is_ascii() || domain.split('.').any(punycode) {
        return NotPorted;
    }
    is(!ends_in_number(&domain) || ipv4(&domain))
}

fn percent_decode(b: &[u8]) -> Vec<u8> {
    let hex = |i: usize| b.get(i).and_then(|&c| (c as char).to_digit(16));
    let (mut out, mut i) = (Vec::with_capacity(b.len()), 0);
    while i < b.len() {
        let (byte, step) = match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => ((h * 16 + l) as u8, 3),
            (c, _, _) => (c, 1),
        };
        out.push(byte);
        i += step;
    }
    out
}

/// The last part, a final empty one dropped, reads as a number.
fn ends_in_number(domain: &str) -> bool {
    let last = domain
        .strip_suffix('.')
        .unwrap_or(domain)
        .rsplit('.')
        .next();
    let last = last.unwrap_or("");
    (!last.is_empty() && last.bytes().all(|b| b.is_ascii_digit())) || ipv4_number(last).is_some()
}

/// An IPv4 part: None when it is no number, Some(None) when it overflows.
fn ipv4_number(part: &str) -> Option<Option<u32>> {
    if part.is_empty() {
        return None;
    }
    let (digits, radix) = match part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        Some(hex) => (hex, 16),
        None if part.len() >= 2 && part.starts_with('0') => (&part[1..], 8),
        None => (part, 10),
    };
    if digits.is_empty() {
        return Some(Some(0));
    }
    if !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    Some(u32::from_str_radix(digits, radix).ok())
}

fn ipv4(domain: &str) -> bool {
    let d = domain
        .strip_suffix('.')
        .filter(|d| !d.is_empty())
        .unwrap_or(domain);
    let parts: Option<Vec<u32>> = d.split('.').map(|p| ipv4_number(p).flatten()).collect();
    let Some(mut numbers) = parts else {
        return false;
    };
    let last = numbers.pop().unwrap_or(0);
    numbers.len() < 4
        && last <= u32::MAX >> (8 * numbers.len())
        && numbers.iter().all(|n| *n <= 255)
}

/// The `url` crate's `parse_ipv6addr`, for its answer only.
fn ipv6(input: &[u8]) -> bool {
    let len = input.len();
    let (mut piece, mut compress, mut i) = (0usize, None, 0usize);
    if len < 2 {
        return false;
    }
    if input[0] == b':' {
        if input[1] != b':' {
            return false;
        }
        (i, piece, compress) = (2, 1, Some(1));
    }
    let mut v4 = false;
    while i < len {
        if piece == 8 {
            return false;
        }
        if input[i] == b':' {
            if compress.is_some() {
                return false;
            }
            i += 1;
            piece += 1;
            compress = Some(piece);
            continue;
        }
        let start = i;
        while i < len.min(start + 4) && input[i].is_ascii_hexdigit() {
            i += 1;
        }
        if i < len {
            match input[i] {
                b'.' if i != start && piece <= 6 => (i, v4) = (start, true),
                b':' if i + 1 < len => i += 1,
                _ => return false,
            }
        }
        if v4 {
            break;
        }
        piece += 1;
    }
    if v4 {
        // Four decimal parts of at most 255, no leading zero, after the
        // pieces read (at most six).
        for n in 0..4 {
            if n > 0 && input.get(i) != Some(&b'.') {
                return false;
            }
            i += usize::from(n > 0);
            let start = i;
            while i < len && input[i].is_ascii_digit() {
                i += 1;
            }
            let part = std::str::from_utf8(&input[start..i]).unwrap_or("");
            let zero_led = part.len() > 1 && part.starts_with('0');
            if part.is_empty() || part.len() > 3 || zero_led || (part.len() == 3 && part > "255") {
                return false;
            }
        }
        piece += 2;
    }
    i >= len && (compress.is_some() || piece == 8)
}
