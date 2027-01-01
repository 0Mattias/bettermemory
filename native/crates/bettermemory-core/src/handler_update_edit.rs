//! What an edit leaves, from `handlers/update.py` (unit h_update-2): the
//! category, the body after the five write gates (credential, control
//! token, transient, user claim, truncation), the links, the guard on the
//! change and whether the edit owes its standing answer.
//!
//! Each refusal is a dict whose first key is [`ROW`], the fields of the
//! ``update`` row h_update-4 records and never sends, then the response.
//! The detectors are the crate's; the store's reads, the standing switch
//! and the guard's collaborators come through [`UpdateReads`] and
//! [`GuardDeps`]. No pattern is matched here.

use std::collections::hash_map::{Entry, HashMap};

use crate::answer_size::Room;
use crate::control_tokens::{
    find_control_tokens, refuse_control_tokens, BARE_NAME_REMEDY, FIELD_WHY,
};
use crate::credentials::find_credential_markers;
use crate::durability::{find_transient_markers, MarkerError};
use crate::handler_update::{
    guarded_change, Acknowledge, BodyEdit, Change, UpdateError, UpdateReads, CONTROL_TOKEN_HINT,
    TOOL,
};
use crate::models_text::looks_truncated;
use crate::pyvalue::{
    py_str_limited, repr_limited_within, repr_str, type_name, PyError, PyStr, PyValue,
};
use crate::records::{Category, LinkType, Memory, MemoryLink};
use crate::response_write::{credential_to_dict, transient_to_dict};
use crate::standing::ReadError;
use crate::standing_guard::{check, GuardDeps, GuardError, Held};
use crate::unicode::{cps, py_strip};
use crate::user_claims::{find_user_claims, UserClaimError};
use crate::write_gates::{control_token_to_dict, slot_lifts};

/// `_ROW`: the key under which a refusal carries its ``update`` row's
/// fields to the owed reply.
pub const ROW: &str = "_row";

/// `_LINK_FORMAT`: the shape of one entry of `links`, as its errors state it.
pub const LINK_FORMAT: &str = "{\"type\": \"supersedes\" | \"contradicts\" | \"extends\" | \
\"depends_on\", \"target_id\": \"<memory id>\", \"note\": \"<optional why>\"}";

/// `models._PROPOSABLE_CATEGORIES`, sorted by value: the categories an
/// update may retag a record into.
pub const PROPOSABLE_CATEGORIES: [Category; 3] =
    [Category::Ambient, Category::Fact, Category::UserInference];

/// The links cap `Memory._check_links` holds.
pub const MAX_LINKS: usize = 64;

static NONE: PyValue = PyValue::None;

const CREDENTIAL_HINT: &str = "The updated body contains a secret-shaped token (API key, \
private-key PEM, JWT, or a `password=\u{2026}`-style assignment). Describe the secret without \
embedding it, or pass acknowledge_credential=True if the value is a documented public/example \
credential. The value is redacted from this warning and the event log regardless.";

const TRANSIENT_HINT: &str = "The updated body contains transient-state markers that won't be \
true in a week. Either rephrase to the durable level-up version (extract the architectural \
decision, the why, what-was-built \u{2014} discard the timestamp/state) or pass \
acknowledge_transient=True if the marker is genuinely durable in context.";

/// The truncation hint: how it opens for a text cut inside a sentence and for
/// one that may be a part of a long memory, then the rest of both.
const TRUNCATION_HINT: [&str; 3] = [
    "Not updated. The new text is shorter and ends in the middle of a sentence, as one cut off \
on its way here does.",
    "Not updated. This memory is too long for one answer, and the new text is shorter and \
starts with words of it, as a part of it does.",
    " Send the whole text again. If it does end there, send this call again with \
acknowledge_truncation=True.",
];

/// The user-claim hint, around the category's value.
const USER_CLAIM_HINT: [&str; 2] = [
    "Not updated. The new text reads as a claim about a person, and this memory is filed as `",
    "`, which would store it as an established fact. If it is about the user, send this call \
again with category='user-inference', which keeps it as an inference about them. If it is about \
someone or something else (a teammate, a tool that 'prefers' a setting), send it again with \
acknowledge_user_claim=True.",
];

/// What the unit's functions raise: the tool's own `ValueError` (or the
/// `TypeError` of an unhashable link type), a detector's fault, a store
/// read's, or the guard's.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditError<E> {
    Update(UpdateError),
    Marker(MarkerError),
    Claim(UserClaimError),
    Read(ReadError),
    Guard(GuardError<E>),
}

impl<E> From<UpdateError> for EditError<E> {
    fn from(e: UpdateError) -> Self {
        EditError::Update(e)
    }
}

fn value_error(text: PyStr) -> UpdateError {
    UpdateError {
        class: PyError::ValueError,
        text,
    }
}

fn s(text: &str) -> PyValue {
    PyValue::str(text)
}

fn texts<'a>(items: impl IntoIterator<Item = &'a [u32]>) -> PyValue {
    PyValue::List(
        items
            .into_iter()
            .map(|t| PyValue::Str(t.to_vec()))
            .collect(),
    )
}

fn int(n: usize) -> PyValue {
    PyValue::Int(n.to_string())
}

/// A refusal: `{_row: row, status, *rest, hint}`.
fn refusal(
    status: &str,
    row: Vec<(&str, PyValue)>,
    rest: Vec<(&str, PyValue)>,
    hint: PyValue,
) -> PyValue {
    let mut row_items = vec![(s("status"), s(status))];
    row_items.extend(row.into_iter().map(|(k, v)| (s(k), v)));
    let mut items = vec![(s(ROW), PyValue::Dict(row_items)), (s("status"), s(status))];
    items.extend(rest.into_iter().map(|(k, v)| (s(k), v)));
    items.push((s("hint"), hint));
    PyValue::Dict(items)
}

/// `_new_category`: the record's category when the call gives none; else
/// every category but `hunch`, and any other text refused.
pub fn new_category(
    existing: &Memory,
    category: Option<&[u32]>,
) -> Result<Option<Category>, UpdateError> {
    let Some(given) = category else {
        return Ok(existing.fields.category);
    };
    if let Some(c) = PROPOSABLE_CATEGORIES
        .iter()
        .find(|c| cps(c.value()) == given)
    {
        return Ok(Some(*c));
    }
    let mut text = cps("category must be one of [");
    for (i, c) in PROPOSABLE_CATEGORIES.iter().enumerate() {
        if i > 0 {
            text.extend(cps(", "));
        }
        text.extend(repr_str(&cps(c.value())));
    }
    text.extend(cps("] on update"));
    Err(value_error(text))
}

/// `_gate_body_edit`: the record's body and empty evidence when the call
/// gives no content; else `content.strip() + "\n"` through the gates in
/// order, each run only when the earlier ones passed.
pub fn gate_body_edit<E>(
    existing: &Memory,
    content: Option<&[u32]>,
    new_scopes: &[PyStr],
    new_category: Option<Category>,
    ack: Acknowledge,
) -> Result<BodyEdit, EditError<E>> {
    let mut edit = BodyEdit {
        body: existing.fields.body.clone(),
        refusal: None,
        credentials_acknowledged: Vec::new(),
        user_claims_acknowledged: Vec::new(),
        truncation_acknowledged: false,
        markers_acknowledged: Vec::new(),
    };
    // The category the edit leaves, and whether each side's slot lifts the
    // durability check.
    let had = existing.fields.category;
    let category = new_category.or(had);
    let lifted = slot_lifts(new_scopes, category);
    let Some(content) = content else {
        if slot_lifts(&existing.fields.scopes, had) && !lifted {
            // The value leaves its slot, or becomes a rule, so it lasts from
            // here on and meets the check its slot had lifted.
            let (refused, acknowledged) =
                transient_gate(&edit.body, ack.transient).map_err(EditError::Marker)?;
            edit.refusal = refused;
            edit.markers_acknowledged = acknowledged;
        }
        return Ok(edit);
    };
    let mut body = py_strip(content).to_vec();
    body.push(0x0A);
    edit.body = body;
    let body = &edit.body;
    let (refused, acknowledged) = credential_gate(body, ack.credential);
    edit.refusal = refused;
    edit.credentials_acknowledged = acknowledged;
    if edit.refusal.is_none() {
        edit.refusal = control_token_gate(body);
    }
    // A slot (a `key:` scope) holds work in progress, as at a write.
    if edit.refusal.is_none() && !lifted {
        let (refused, acknowledged) =
            transient_gate(body, ack.transient).map_err(EditError::Marker)?;
        edit.refusal = refused;
        edit.markers_acknowledged = acknowledged;
    }
    if edit.refusal.is_none() {
        let (refused, acknowledged) =
            user_claim_gate(body, new_category, ack.user_claim).map_err(EditError::Claim)?;
        edit.refusal = refused;
        edit.user_claims_acknowledged = acknowledged;
    }
    if edit.refusal.is_none() {
        let (refused, acknowledged) = truncation_gate(existing, body, ack.truncation);
        edit.refusal = refused;
        edit.truncation_acknowledged = acknowledged;
    }
    Ok(edit)
}

/// `_credential_gate`: the refusal, or None and the kinds the flag waved
/// through (empty unless hits and the flag).
pub fn credential_gate(new_body: &[u32], acknowledge: bool) -> (Option<PyValue>, Vec<PyStr>) {
    let hits = find_credential_markers(new_body);
    let kinds: Vec<PyStr> = hits.iter().map(|h| cps(h.kind)).collect();
    if !hits.is_empty() && !acknowledge {
        let markers = hits
            .iter()
            .zip(&kinds)
            .map(|(h, k)| credential_to_dict(k, &h.snippet));
        let row = vec![("credential_kinds", texts(kinds.iter().map(Vec::as_slice)))];
        let rest = vec![("markers", PyValue::List(markers.collect()))];
        return (
            Some(refusal("credential_warning", row, rest, s(CREDENTIAL_HINT))),
            Vec::new(),
        );
    }
    (None, if acknowledge { kinds } else { Vec::new() })
}

/// `_control_token_gate`: the refusal, which no flag passes, or None. The
/// row's kinds are deduplicated in first-seen order.
pub fn control_token_gate(new_body: &[u32]) -> Option<PyValue> {
    let hits = find_control_tokens(new_body);
    if hits.is_empty() {
        return None;
    }
    let mut kinds: Vec<&str> = Vec::new();
    for h in &hits {
        if !kinds.contains(&h.kind) {
            kinds.push(h.kind);
        }
    }
    let row = vec![(
        "control_token_kinds",
        PyValue::List(kinds.into_iter().map(s).collect()),
    )];
    let rest = vec![(
        "markers",
        PyValue::List(hits.iter().map(control_token_to_dict).collect()),
    )];
    Some(refusal(
        "control_token_warning",
        row,
        rest,
        s(CONTROL_TOKEN_HINT),
    ))
}

/// `_transient_gate`: the refusal, or None and the markers the flag waved
/// through.
pub fn transient_gate(
    new_body: &[u32],
    acknowledge: bool,
) -> Result<(Option<PyValue>, Vec<PyStr>), MarkerError> {
    let hits = find_transient_markers(new_body)?;
    let markers: Vec<PyStr> = hits.iter().map(|h| h.marker.clone()).collect();
    if !hits.is_empty() && !acknowledge {
        let row = vec![("markers", texts(markers.iter().map(Vec::as_slice)))];
        let rest = vec![(
            "markers",
            PyValue::List(hits.iter().map(transient_to_dict).collect()),
        )];
        return Ok((
            Some(refusal("transient_warning", row, rest, s(TRANSIENT_HINT))),
            Vec::new(),
        ));
    }
    Ok((None, if acknowledge { markers } else { Vec::new() }))
}

/// `_user_claim_gate`: skipped (no hits) when the record is left
/// `user-inference`; else the refusal, or None and the phrases the flag
/// waved through. The hint names the category left, `fact` for None.
pub fn user_claim_gate(
    new_body: &[u32],
    new_category: Option<Category>,
    acknowledge: bool,
) -> Result<(Option<PyValue>, Vec<PyStr>), UserClaimError> {
    let hits = if new_category == Some(Category::UserInference) {
        Vec::new()
    } else {
        find_user_claims(new_body)?
    };
    let phrases: Vec<PyStr> = hits.iter().map(|h| h.phrase.clone()).collect();
    if !hits.is_empty() && !acknowledge {
        let category = new_category.map_or(PyValue::None, |c| s(c.value()));
        let row = vec![
            ("category", category),
            ("claim_phrases", texts(phrases.iter().map(Vec::as_slice))),
        ];
        let markers = hits.iter().map(|h| {
            PyValue::Dict(vec![
                (s("phrase"), PyValue::Str(h.phrase.clone())),
                (s("sentence"), PyValue::Str(h.sentence.clone())),
            ])
        });
        let rest = vec![("markers", PyValue::List(markers.collect()))];
        let named = new_category.unwrap_or(Category::Fact).value();
        let hint = format!("{}{named}{}", USER_CLAIM_HINT[0], USER_CLAIM_HINT[1]);
        return Ok((
            Some(refusal("user_claim_warning", row, rest, s(&hint))),
            Vec::new(),
        ));
    }
    Ok((None, if acknowledge { phrases } else { Vec::new() }))
}

/// `_PART_START`: how much of the start of an edit is looked for in the text
/// it replaces.
const PART_START: usize = 200;

/// `_is_a_part(held, new)`: whether `new` may be a part of `held` that one
/// answer carried, the first or a later one.
fn is_a_part(held: &[u32], new: &[u32]) -> bool {
    let new = py_strip(new);
    let start = &new[..new.len().min(PART_START)];
    let whole = Room::default()
        .take(&[], held, 0)
        .is_ok_and(|(_, part)| part.is_none());
    !whole && (start.is_empty() || held.windows(start.len()).any(|at| at == start))
}

/// `_truncation_gate`: refused when the stripped body is shorter (in code
/// points) than the record's and reads cut off, or may be a part of a text
/// too long for one answer, unless acknowledged; the flag counts only when
/// the gate would have refused.
pub fn truncation_gate(
    existing: &Memory,
    new_body: &[u32],
    acknowledge: bool,
) -> (Option<PyValue>, bool) {
    let previous = py_strip(&existing.fields.body).len();
    let stripped = py_strip(new_body);
    let inside = looks_truncated(new_body);
    let fires = stripped.len() < previous && (inside || is_a_part(&existing.fields.body, new_body));
    if fires && !acknowledge {
        let lengths = || {
            vec![
                ("previous_length", int(previous)),
                ("new_length", int(stripped.len())),
            ]
        };
        let mut rest = lengths();
        let tail = &stripped[stripped.len().saturating_sub(60)..];
        rest.push(("ends_with", PyValue::Str(tail.to_vec())));
        return (
            Some(refusal(
                "truncation_warning",
                lengths(),
                rest,
                s(&[TRUNCATION_HINT[usize::from(!inside)], TRUNCATION_HINT[2]].concat()),
            )),
            false,
        );
    }
    (None, fires && acknowledge)
}

/// Nested objects CPython 3.13 spells for an f-string's `!r` in the
/// reference's frame: one more than a call to `repr()` leaves room for.
const FSTRING_REPR_LEVELS: usize = crate::json::MAX_DEPTH + 1;

/// Nested objects CPython 3.13 spells for `str(k)` inside the generator
/// that `sorted()` drains: one fewer than a call to `repr()`.
const SORTED_STR_LEVELS: usize = crate::json::MAX_DEPTH - 1;

/// The `int` text limit and the recursion limit as CPython words them.
fn limit_error(class: PyError) -> UpdateError {
    let text = match class {
        PyError::ValueError => {
            "Exceeds the limit (4300 digits) for integer string conversion; use \
sys.set_int_max_str_digits() to increase the limit"
        }
        PyError::RecursionError => {
            "maximum recursion depth exceeded while getting the repr of an object"
        }
        _ => "",
    };
    UpdateError {
        class,
        text: cps(text),
    }
}

/// `repr(value)` as an f-string's `!r` raises it: the `int` text limit and
/// the recursion limit, with CPython's words.
fn repr_raising(value: &PyValue) -> Result<PyStr, UpdateError> {
    repr_limited_within(value, FSTRING_REPR_LEVELS).map_err(limit_error)
}

/// `str(k)` of a link key that is not text, as `sorted(str(k) for k in
/// entry ...)` raises it.
fn key_text(key: &PyValue) -> Result<PyStr, UpdateError> {
    match key {
        PyValue::Tuple(_) | PyValue::List(_) | PyValue::Dict(_) => {
            repr_limited_within(key, SORTED_STR_LEVELS)
        }
        other => py_str_limited(other),
    }
    .map_err(limit_error)
}

/// `type(value).__name__`: `datetime` where CPython's error texts spell
/// `datetime.datetime`.
fn class_name(value: &PyValue) -> &'static str {
    match value {
        PyValue::DateTime(_) => "datetime",
        other => type_name(other),
    }
}

/// Whether `hash(value)` raises: a list or a dict, also inside a tuple.
fn unhashable(value: &PyValue) -> Option<&'static str> {
    let mut work = vec![value];
    while let Some(v) = work.pop() {
        match v {
            PyValue::List(_) | PyValue::Dict(_) => return Some(type_name(v)),
            // A stack pops last-first; CPython's tuplehash hashes items
            // in order and raises on the first unhashable one.
            PyValue::Tuple(items) => work.extend(items.iter().rev()),
            _ => {}
        }
    }
    None
}

fn link_error(i: usize, middle: &[u32]) -> UpdateError {
    let mut text = cps(&format!("links[{i}] invalid: "));
    text.extend_from_slice(middle);
    value_error(text)
}

fn each_link() -> PyStr {
    cps(&format!("; each link is {LINK_FORMAT}"))
}

/// `_parse_link(i, entry)`: the link, or the teaching error naming the
/// format and the first offending key, in the reference's order.
pub fn parse_link(i: usize, entry: &PyValue) -> Result<MemoryLink, UpdateError> {
    let PyValue::Dict(items) = entry else {
        let got = format!(
            "it must be an object {LINK_FORMAT}, got {}",
            class_name(entry)
        );
        return Err(link_error(i, &cps(&got)));
    };
    let known = ["type", "target_id", "note"];
    let mut unknown: Vec<PyStr> = Vec::new();
    for (k, _) in items {
        match k {
            PyValue::Str(t) if known.iter().any(|n| cps(n) == *t) => {}
            PyValue::Str(t) => unknown.push(t.clone()),
            other => unknown.push(key_text(other)?),
        }
    }
    if let Some(first) = unknown.iter().min() {
        let mut m = cps("key ");
        m.extend(repr_str(first));
        m.extend(cps(&format!(
            " is not a link key; each link is {LINK_FORMAT}"
        )));
        return Err(link_error(i, &m));
    }
    for key in ["type", "target_id"] {
        if entry.get(key).is_none() {
            let m = format!("key '{key}' is missing; each link is {LINK_FORMAT}");
            return Err(link_error(i, &cps(&m)));
        }
    }
    let link_type = entry.get("type").unwrap_or(&NONE);
    if let Some(name) = unhashable(link_type) {
        return Err(UpdateError {
            class: PyError::TypeError,
            text: cps(&format!("unhashable type: '{name}'")),
        });
    }
    let is_type =
        matches!(link_type, PyValue::Str(t) if LinkType::MEMBERS.iter().any(|(v, _)| cps(v) == *t));
    if !is_type {
        let mut m = cps("key 'type' is ");
        m.extend(repr_raising(link_type)?);
        m.extend(each_link());
        return Err(link_error(i, &m));
    }
    if !matches!(
        entry.get("note"),
        None | Some(PyValue::None | PyValue::Str(_))
    ) {
        let m = format!("key 'note' must be text; each link is {LINK_FORMAT}");
        return Err(link_error(i, &cps(&m)));
    }
    MemoryLink::from_value(entry).or_else(|_| {
        let target = entry.get("target_id").unwrap_or(&NONE);
        let mut m = cps("key 'target_id': target_id must be a valid ULID, a memory id, got ");
        m.extend(repr_raising(target)?);
        m.extend(each_link());
        Err(link_error(i, &m))
    })
}

/// `_new_links(id, existing, links)`: the record's links when the call
/// gives none; else each entry parsed, its note checked for control
/// tokens, the self-link refused, one link said twice kept once with its last
/// note, and after the loop the 64-entry cap.
pub fn new_links(
    id: &[u32],
    existing: &Memory,
    links: Option<&[PyValue]>,
) -> Result<Vec<MemoryLink>, UpdateError> {
    let Some(links) = links else {
        return Ok(existing.links.clone());
    };
    let mut parsed: Vec<MemoryLink> = Vec::with_capacity(links.len().min(MAX_LINKS + 1));
    let mut places = HashMap::new();
    for (i, entry) in links.iter().enumerate() {
        let link = parse_link(i, entry)?;
        let field = cps(&format!("links[{i}].note"));
        refuse_control_tokens(
            &field,
            link.note.as_deref(),
            &cps(BARE_NAME_REMEDY),
            &cps(FIELD_WHY),
        )
        .map_err(|e| value_error(e.message))?;
        if link.target_id == id {
            return Err(value_error(cps(&format!(
                "links[{i}].target_id cannot equal the memory's own id (self-links are incoherent)"
            ))));
        }
        match places.entry((link.link_type, link.target_id.clone())) {
            Entry::Occupied(place) => parsed[*place.get()] = link,
            Entry::Vacant(place) => {
                place.insert(parsed.len());
                parsed.push(link);
            }
        }
    }
    if parsed.len() > MAX_LINKS {
        return Err(value_error(cps(&format!(
            "links list capped at 64 entries (got {})",
            parsed.len()
        ))));
    }
    Ok(parsed)
}

/// What [`guard_change`] answers: the refusal with its row, or the words
/// the change rests on.
pub type Guarded = (Option<PyValue>, Option<Held>);

/// `_guard_change`: `_guarded_change`, then the guard's `check` through
/// the door `memory_update` with rule S. A refusal gains its row first:
/// `{"status": "refused_standing"}`, with `"standing_write": True` when
/// the refusal holds it; else the words the change rests on, if any.
pub fn guard_change<D: UpdateReads + GuardDeps + ?Sized>(
    deps: &mut D,
    existing: &Memory,
    change: &Change<'_>,
    said: Option<&[u32]>,
) -> Result<Guarded, EditError<D::Error>> {
    let (records, rule_s) = guarded_change(deps, existing, change).map_err(EditError::Read)?;
    let (refused, held) =
        check(deps, &cps(TOOL), &records, said, Some(&rule_s)).map_err(EditError::Guard)?;
    let Some(PyValue::Dict(items)) = &refused else {
        return Ok((None, held));
    };
    let mut row = vec![(s("status"), s("refused_standing"))];
    let writes = items
        .iter()
        .any(|(k, v)| *k == s("standing_write") && *v == PyValue::Bool(true));
    if writes {
        row.push((s("standing_write"), PyValue::Bool(true)));
    }
    let mut out = vec![(s(ROW), PyValue::Dict(row))];
    out.extend(items.iter().cloned());
    Ok((Some(PyValue::Dict(out)), None))
}

/// `_asks_standing`: no answer given, the body edited, and the question
/// asked (`asking` read last, only when the first two hold).
pub fn asks_standing<D: GuardDeps + ?Sized>(
    deps: &mut D,
    existing: &Memory,
    new_body: &[u32],
    standing_answer: Option<f64>,
) -> bool {
    standing_answer.is_none() && new_body != existing.fields.body.as_slice() && deps.asking()
}
