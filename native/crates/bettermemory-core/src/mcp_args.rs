//! The nine tools' argument models (unit mcp_args): mcp 2.3.0's
//! `FuncMetadata.validate_arguments` over the signatures of
//! `_handlers.ToolHandlers`, that is `pre_parse_json` (a text given to a
//! parameter whose annotation is not `str` is read as JSON, and the value
//! taken unless it is a text or a number) and then the argument model
//! under pydantic-core 2.50.1's lax validation, with the
//! `ValidationError`'s text.
//!
//! A key the signature lacks is ignored, `ctx` among them: the SDK leaves
//! the context out of the model. No regular expression is used.

use crate::json::loads;
use crate::mcp_call::{Arguments, Call};
use crate::mcp_message::{safe_repr, truncated, URL_PREFIX};
use crate::pyvalue::{type_name, PyStr, PyValue};
use crate::records::lax::{self, Arg};
use crate::tool_handlers::forwarders::{
    AdminArgs, EpisodeArgs, RecordUseArgs, RemoveArgs, SearchArgs, ShowArgs, UpdateArgs,
    VerifyArgs, WriteArgs,
};
use crate::unicode::{cps, to_string};

/// `EpisodeAction`.
pub const EPISODE_ACTIONS: &[&str] = &["write", "handoff"];
/// `AdminAction`.
pub const ADMIN_ACTIONS: &[&str] = &[
    "restore",
    "tombstones",
    "health",
    "rename_scope",
    "conflicts",
    "acknowledge_miss",
    "disable_scope",
    "enable_scope",
    "relations",
    "answer_question",
    "join_project",
    "unjoin_project",
    "answer_standing",
];
/// `memory_verify`'s `path_mode`.
pub const PATH_MODES: &[&str] = &["auto", "literal", "reference"];

/// A parameter's annotation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Str,
    OptStr,
    OptInt,
    OptFloat,
    Bool,
    /// `dict[str, Any]`.
    Dict,
    /// `list[str]`.
    Strs,
    OptStrs,
    /// `list[str | None] | None`.
    OptOptStrs,
    /// `list[dict[str, Any]] | None`.
    OptDicts,
    Literal(&'static [&'static str]),
}

type Fields = &'static [(&'static str, Kind)];

const SEARCH: Fields = &[
    ("query", Kind::Str),
    ("scopes", Kind::OptStrs),
    ("exclude_scopes", Kind::OptStrs),
    ("max_results", Kind::OptInt),
    ("expand_top", Kind::Bool),
    ("auto_scope", Kind::Bool),
    ("since_prior_session", Kind::Bool),
    ("mode", Kind::OptStr),
    ("client", Kind::OptStr),
    ("model", Kind::OptStr),
];
const SHOW: Fields = &[("id", Kind::Str)];
const WRITE: Fields = &[
    ("content", Kind::Str),
    ("scopes", Kind::Strs),
    ("confidence", Kind::Str),
    ("source", Kind::Str),
    ("force", Kind::Bool),
    ("acknowledge_transient", Kind::Bool),
    ("acknowledge_scope_mismatch", Kind::Bool),
    ("acknowledge_credential", Kind::Bool),
    ("acknowledge_user_claim", Kind::Bool),
    ("category", Kind::Str),
    ("claims", Kind::OptStrs),
    ("supersedes", Kind::OptStrs),
    ("review", Kind::Dict),
];
const UPDATE: Fields = &[
    ("id", Kind::Str),
    ("content", Kind::OptStr),
    ("scopes", Kind::OptStrs),
    ("confidence", Kind::OptStr),
    ("category", Kind::OptStr),
    ("links", Kind::OptDicts),
    ("acknowledge_credential", Kind::Bool),
    ("acknowledge_transient", Kind::Bool),
    ("acknowledge_user_claim", Kind::Bool),
    ("acknowledge_truncation", Kind::Bool),
    ("standing", Kind::OptFloat),
    ("said", Kind::OptStr),
    ("review", Kind::Dict),
];
const REMOVE: Fields = &[
    ("id", Kind::Str),
    ("reason", Kind::Str),
    ("said", Kind::OptStr),
    ("acknowledge_credential", Kind::Bool),
    ("restorable", Kind::Bool),
];
const VERIFY: Fields = &[
    ("id", Kind::Str),
    ("note", Kind::OptStr),
    ("verified_paths", Kind::OptStrs),
    ("verified_commits", Kind::OptStrs),
    ("verified_versions", Kind::OptStrs),
    ("verified_absent_paths", Kind::OptStrs),
    ("claims", Kind::OptStrs),
    ("path_mode", Kind::Literal(PATH_MODES)),
];
const RECORD_USE: Fields = &[
    ("memory_ids", Kind::Strs),
    ("outcome", Kind::Str),
    ("note", Kind::OptStr),
    ("claim_excerpts", Kind::OptOptStrs),
];
const EPISODE: Fields = &[
    ("action", Kind::Literal(EPISODE_ACTIONS)),
    ("body", Kind::OptStr),
    ("takeaway", Kind::OptStr),
    ("scopes", Kind::OptStrs),
    ("swarm_id", Kind::OptStr),
    ("prior_session_id", Kind::OptStr),
    ("max_episodes", Kind::OptInt),
    ("include_bodies", Kind::Bool),
];
const ADMIN: Fields = &[
    ("action", Kind::Literal(ADMIN_ACTIONS)),
    ("id", Kind::OptStr),
    ("scope", Kind::OptStr),
    ("scopes", Kind::OptStrs),
    ("old_scope", Kind::OptStr),
    ("new_scope", Kind::OptStr),
    ("scan", Kind::Bool),
    ("verdict", Kind::OptStr),
    ("note", Kind::OptStr),
    ("reason", Kind::OptStr),
    ("before", Kind::OptStr),
    ("relations", Kind::Dict),
    ("answer", Kind::OptStr),
    ("target", Kind::OptStr),
    ("said", Kind::OptStr),
    ("standing", Kind::Dict),
    ("section", Kind::OptStr),
    ("query", Kind::OptStr),
];

/// One line of the `ValidationError`.
pub(crate) struct Line<'a> {
    pub(crate) loc: String,
    pub(crate) kind: &'static str,
    pub(crate) message: String,
    pub(crate) input: &'a PyValue,
}

/// `Input should be 'a', 'b' or 'c'`.
fn expected(members: &[&str]) -> String {
    let quoted: Vec<String> = members.iter().map(|m| format!("'{m}'")).collect();
    let listed = match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => quoted.concat(),
    };
    format!("Input should be {listed}")
}

/// The message of an error type that names nothing of its own.
fn message(kind: &'static str) -> &'static str {
    match kind {
        "missing" => "Field required",
        "string_type" => "Input should be a valid string",
        "string_unicode" => {
            "Input should be a valid string, unable to parse raw data as a unicode string"
        }
        "int_type" => "Input should be a valid integer",
        "int_parsing" => "Input should be a valid integer, unable to parse string as an integer",
        "int_from_float" => "Input should be a valid integer, got a number with a fractional part",
        "int_parsing_size" => "Unable to parse input string as an integer, exceeded maximum size",
        "finite_number" => "Input should be a finite number",
        "bool_type" => "Input should be a valid boolean",
        "bool_parsing" => "Input should be a valid boolean, unable to interpret input",
        "float_type" => "Input should be a valid number",
        "float_parsing" => "Input should be a valid number, unable to parse string as a number",
        "list_type" => "Input should be a valid list",
        "dict_type" => "Input should be a valid dictionary",
        _ => unreachable!("an error type the argument models never give"),
    }
}

/// pydantic-core's `str_as_float`: Rust's own reading of the trimmed
/// text, tried again with single underscores between characters dropped.
fn str_as_float(text: &str) -> Option<f64> {
    let trimmed = text.trim();
    if let Ok(f) = trimmed.parse() {
        return Some(f);
    }
    if trimmed.starts_with('_')
        || trimmed.ends_with('_')
        || !trimmed.contains('_')
        || trimmed.contains("__")
    {
        return None;
    }
    trimmed.replace('_', "").parse().ok()
}

fn float(value: &PyValue) -> Result<f64, &'static str> {
    match value {
        PyValue::Float(f) => Ok(*f),
        PyValue::Bool(b) => Ok(f64::from(u8::from(*b))),
        // `float()` of an int past the double's range raises.
        PyValue::Int(digits) => digits
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .ok_or("float_type"),
        PyValue::Str(s) => {
            let text = to_string(s).ok_or("string_unicode")?;
            str_as_float(&text).ok_or("float_parsing")
        }
        _ => Err("float_type"),
    }
}

fn string(value: &PyValue) -> Result<PyValue, &'static str> {
    lax::string(Arg::Py(value)).map(PyValue::Str)
}

fn dict(value: &PyValue) -> Result<PyValue, &'static str> {
    match value {
        PyValue::Dict(_) => Ok(value.clone()),
        _ => Err("dict_type"),
    }
}

fn list<'a>(
    name: &str,
    value: &'a PyValue,
    item: impl Fn(&PyValue) -> Result<PyValue, &'static str>,
    lines: &mut Vec<Line<'a>>,
) -> Option<PyValue> {
    let PyValue::List(items) = value else {
        push(lines, name.to_owned(), "list_type", value);
        return None;
    };
    let before = lines.len();
    let mut out = Vec::with_capacity(items.len());
    for (i, given) in items.iter().enumerate() {
        match item(given) {
            Ok(v) => out.push(v),
            Err(kind) => push(lines, format!("{name}.{i}"), kind, given),
        }
    }
    (lines.len() == before).then_some(PyValue::List(out))
}

fn push<'a>(lines: &mut Vec<Line<'a>>, loc: String, kind: &'static str, input: &'a PyValue) {
    lines.push(Line {
        loc,
        kind,
        message: message(kind).to_owned(),
        input,
    });
}

/// One field's value, or its errors pushed.
fn field<'a>(
    name: &str,
    kind: Kind,
    value: &'a PyValue,
    lines: &mut Vec<Line<'a>>,
) -> Option<PyValue> {
    let optional = matches!(
        kind,
        Kind::OptStr
            | Kind::OptInt
            | Kind::OptFloat
            | Kind::OptStrs
            | Kind::OptOptStrs
            | Kind::OptDicts
    );
    if optional && *value == PyValue::None {
        return Some(PyValue::None);
    }
    let scalar = match kind {
        Kind::Str | Kind::OptStr => string(value),
        Kind::OptInt => lax::int(Arg::Py(value)).map(PyValue::Int),
        Kind::OptFloat => float(value).map(PyValue::Float),
        Kind::Bool => lax::boolean(Arg::Py(value)).map(PyValue::Bool),
        Kind::Dict => dict(value),
        Kind::Strs | Kind::OptStrs => return list(name, value, string, lines),
        Kind::OptOptStrs => {
            let item = |v: &PyValue| match v {
                PyValue::None => Ok(PyValue::None),
                other => string(other),
            };
            return list(name, value, item, lines);
        }
        Kind::OptDicts => return list(name, value, dict, lines),
        Kind::Literal(members) => match value {
            PyValue::Str(s) if to_string(s).is_none() => Err("string_unicode"),
            PyValue::Str(s) if members.iter().any(|m| cps(m) == *s) => Ok(value.clone()),
            _ => {
                lines.push(Line {
                    loc: name.to_owned(),
                    kind: "literal_error",
                    message: expected(members),
                    input: value,
                });
                return None;
            }
        },
    };
    match scalar {
        Ok(v) => Some(v),
        Err(kind) => {
            push(lines, name.to_owned(), kind, value);
            None
        }
    }
}

/// `str()` of the model `title`'s ValidationError.
pub(crate) fn render(title: &str, lines: &[Line<'_>]) -> PyStr {
    let n = lines.len();
    let plural = if n == 1 { "" } else { "s" };
    let mut out = format!("{n} validation error{plural} for {title}");
    for e in lines {
        out.push_str(&format!(
            "\n{}\n  {} [type={}, input_value={}, input_type={}]\n    For further information visit {URL_PREFIX}{}",
            e.loc,
            e.message,
            e.kind,
            truncated(&safe_repr(e.input)),
            type_name(e.input),
            e.kind,
        ));
    }
    cps(&out)
}

/// `pre_parse_json`: the dict with each text given to a parameter whose
/// annotation is not `str` read as JSON, kept as it was where it is no
/// JSON or reads as a text, a number or a bool.
fn pre_parsed(fields: Fields, given: &PyValue) -> PyValue {
    let PyValue::Dict(pairs) = given else {
        return given.clone();
    };
    let parsed = |key: &PyValue, value: &PyValue| {
        let (PyValue::Str(key), PyValue::Str(text)) = (key, value) else {
            return None;
        };
        let (_, kind) = fields.iter().find(|(name, _)| cps(name) == *key)?;
        if *kind == Kind::Str {
            return None;
        }
        match loads(text) {
            Ok(v @ (PyValue::None | PyValue::List(_) | PyValue::Dict(_))) => Some(v),
            _ => None,
        }
    };
    PyValue::Dict(
        pairs
            .iter()
            .map(|(k, v)| (k.clone(), parsed(k, v).unwrap_or_else(|| v.clone())))
            .collect(),
    )
}

/// The validated fields that were given, in the model's order, or the
/// error's text.
fn validated(
    tool: &str,
    fields: Fields,
    required: &[&str],
    given: &PyValue,
) -> Result<Vec<(&'static str, PyValue)>, PyStr> {
    let input = pre_parsed(fields, given);
    let mut lines = Vec::new();
    let mut out = Vec::with_capacity(fields.len());
    for &(name, kind) in fields {
        match input.get(name) {
            Some(value) => out.extend(field(name, kind, value, &mut lines).map(|v| (name, v))),
            None if required.contains(&name) => {
                push(&mut lines, name.to_owned(), "missing", &input);
            }
            None => {}
        }
    }
    if lines.is_empty() {
        Ok(out)
    } else {
        Err(render(&format!("{tool}Arguments"), &lines))
    }
}

/// The SDK's argument models of the nine tools.
#[derive(Clone, Copy, Debug, Default)]
pub struct ToolArguments;

macro_rules! call {
    ($args:ident, $variant:ident, $fields:expr, $given:expr, [$($req:ident),+]) => {{
        let mut values = validated($args::TOOL, $fields, $args::REQUIRED, $given)?;
        let mut take = |name: &str| {
            let at = values
                .iter()
                .position(|(n, _)| *n == name)
                .expect("a required argument passed validation");
            values.remove(at).1
        };
        $(let $req = take(stringify!($req));)+
        let mut args = $args::new($($req),+);
        for (name, value) in values {
            assert!(args.set(name, value), "a field the signature lacks: {name}");
        }
        Ok(Call::$variant(args))
    }};
}

impl Arguments for ToolArguments {
    fn validate(&self, tool: &'static str, given: &PyValue) -> Result<Call, PyStr> {
        match tool {
            SearchArgs::TOOL => call!(SearchArgs, Search, SEARCH, given, [query]),
            ShowArgs::TOOL => call!(ShowArgs, Show, SHOW, given, [id]),
            WriteArgs::TOOL => call!(WriteArgs, Write, WRITE, given, [content, scopes]),
            UpdateArgs::TOOL => call!(UpdateArgs, Update, UPDATE, given, [id]),
            RemoveArgs::TOOL => call!(RemoveArgs, Remove, REMOVE, given, [id]),
            VerifyArgs::TOOL => call!(VerifyArgs, Verify, VERIFY, given, [id]),
            RecordUseArgs::TOOL => {
                call!(
                    RecordUseArgs,
                    RecordUse,
                    RECORD_USE,
                    given,
                    [memory_ids, outcome]
                )
            }
            EpisodeArgs::TOOL => call!(EpisodeArgs, Episode, EPISODE, given, [action]),
            AdminArgs::TOOL => call!(AdminArgs, Admin, ADMIN, given, [action]),
            _ => unreachable!("the kernel looks the tool up first"),
        }
    }
}
