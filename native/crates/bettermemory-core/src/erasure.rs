//! What a forgotten memory leaves in the signed log, and what replaces it
//! (`erasure.py`): one question asked of each log row whose payload names
//! a memory being forgotten, answered from the row's kind and payload.
//!
//! A row about the memory itself keeps nothing ([`ERASED_PAYLOAD`]). A
//! version of another memory keeps everything but its links to the
//! forgotten one. An event that names the memory among others keeps its
//! ids, scores and codes and loses its free text. A row that carries only
//! the id stays as it is, and so does a row the chain is read from.
//!
//! The reference's log export shares its field names and `record_ids`;
//! the export itself is not ported.

use std::collections::BTreeSet;

use crate::json;
use crate::log::erased::{EMPTIED, ERASED, ERASED_PAYLOAD};
use crate::log::replaced::HISTORY_REPLACED;
use crate::pyvalue::{PyError, PyStr, PyValue};
use crate::records::is_valid_ulid;
use crate::store::rows::is_mutation;
use crate::unicode;

/// `REDACTED_FIELDS`: the payload fields that hold free text, by name at
/// any depth.
pub const REDACTED_FIELDS: [&str; 14] = [
    "body",
    "claim_excerpts",
    "claim_phrases",
    "claims",
    "note",
    "probe_query",
    "query",
    "reason",
    "removed_reason",
    "said",
    "snippet",
    "summary_a",
    "summary_b",
    "takeaway",
];

/// `_KEPT_KINDS` less `log.HISTORY_REPLACED`: the control rows that are
/// about the store and not about a record.
const KEPT_KINDS: [&str; 8] = [
    EMPTIED,
    ERASED,
    "index_rebuilt",
    "key_adopted",
    "key_imported",
    "migrate_v8",
    "rekey",
    "store_created",
];

/// `_OWN_PUTS`: the mutation rows that go whole when the record they are
/// about does.
const OWN_PUTS: [&str; 8] = [
    "memory_put",
    "tombstone_put",
    "verification_put",
    "conflict_put",
    "import_put",
    "home_put",
    "standing_put",
    "version_put",
];

fn text(value: Option<&PyValue>) -> Option<PyStr> {
    match value {
        Some(PyValue::Str(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    }
}

/// `record_ids(kind, payload)`: the memory, tombstone and episode ids a
/// row names, in order and without repeats.
pub fn record_ids(kind: &str, payload: &PyValue) -> Vec<PyStr> {
    if !matches!(payload, PyValue::Dict(_)) {
        return Vec::new();
    }
    let of = |holder: &str, name: &str| {
        let record = payload.get(holder)?;
        text(record.get(name))
    };
    let found = match kind {
        "memory_put" => vec![of("memory", "id")],
        "tombstone_put" => vec![of("tombstone", "id")],
        "episode_put" => vec![of("episode", "id")],
        "memory_delete" | "tombstone_delete" | "episode_delete" => vec![text(payload.get("id"))],
        "verification_put" | "verification_delete" | "import_put" => {
            vec![text(payload.get("memory_id"))]
        }
        "conflict_put" => vec![of("conflict", "a_id"), of("conflict", "b_id")],
        "home_put" => vec![of("home", "record_id")],
        "standing_put" => vec![of("standing", "record_id")],
        "returned_put" => vec![of("returned", "record_id")],
        "home_delete" | "standing_delete" | "returned_delete" => {
            vec![text(payload.get("record_id"))]
        }
        "version_put" => vec![of("version", "memory_id")],
        "forget_put" => vec![of("forget", "memory_id")],
        "version_delete" | "forget_delete" => vec![text(payload.get("memory_id"))],
        "import_homed" => vec![text(payload.get("record"))],
        other if is_mutation(other) => Vec::new(),
        _ => ["id", "memory_id", "record_id"]
            .iter()
            .map(|name| text(payload.get(name)))
            .collect(),
    };
    let mut out: Vec<PyStr> = Vec::new();
    for id in found.into_iter().flatten() {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// `without_links(links, ids)`: a link list less the links to `ids`, or
/// None when that takes nothing out (a value that is no list included).
pub fn without_links(links: Option<&PyValue>, ids: &BTreeSet<PyStr>) -> Option<PyValue> {
    let Some(PyValue::List(links)) = links else {
        return None;
    };
    let gone =
        |link: &&PyValue| matches!(link.get("target_id"), Some(PyValue::Str(t)) if ids.contains(t));
    if !links.iter().any(|link| gone(&link)) {
        return None;
    }
    Some(PyValue::List(
        links.iter().filter(|link| !gone(link)).cloned().collect(),
    ))
}

/// `value` with `name` set to `item`, in its place, or added last.
pub(crate) fn with_field(value: &PyValue, name: &str, item: PyValue) -> PyValue {
    let PyValue::Dict(items) = value else {
        return value.clone();
    };
    let key = PyValue::str(name);
    let mut items = items.clone();
    match items.iter_mut().rev().find(|(k, _)| *k == key) {
        Some(slot) => slot.1 = item,
        None => items.push((key, item)),
    }
    PyValue::Dict(items)
}

/// `_without_text(value, digests)`: `value` less every field
/// [`REDACTED_FIELDS`] names, at any depth, and less every string in
/// `digests` a list holds; and whether anything went.
pub(crate) fn without_text(value: &PyValue, digests: &BTreeSet<PyStr>) -> (PyValue, bool) {
    let mut changed = false;
    let mut part = |item: &PyValue| {
        let (kept, went) = without_text(item, digests);
        changed |= went;
        kept
    };
    match value {
        PyValue::Dict(items) => {
            let named = |key: &PyValue| {
                matches!(key, PyValue::Str(k)
                    if REDACTED_FIELDS.iter().any(|f| unicode::cps(f) == *k))
            };
            let kept: Vec<_> = items
                .iter()
                .filter(|(key, _)| !named(key))
                .map(|(key, item)| (key.clone(), part(item)))
                .collect();
            let went = kept.len() != items.len();
            (PyValue::Dict(kept), changed || went)
        }
        PyValue::List(items) => {
            let kept: Vec<_> = items
                .iter()
                .filter(|item| !matches!(item, PyValue::Str(s) if digests.contains(s)))
                .map(part)
                .collect();
            let went = kept.len() != items.len();
            (PyValue::List(kept), changed || went)
        }
        _ => (value.clone(), false),
    }
}

/// `without_told_text(kind, payload, gone)`: an event's payload once `gone`
/// says that a record was forgotten: nothing of one under that record's own
/// id, a `remove` row aside, and no free text of one that names it among
/// others; None when it stays as it is.
pub(crate) fn without_told_text<E>(
    kind: &[u32],
    payload: &PyValue,
    mut gone: impl FnMut(&[u32]) -> Result<bool, E>,
) -> Result<Option<PyValue>, E> {
    // A kind that is no text is no kind `record_ids` knows by name.
    let kind = unicode::to_string(kind).unwrap_or_default();
    if kind != "remove" {
        for id in record_ids(&kind, payload) {
            if is_valid_ulid(&id) && gone(&id)? {
                let erased = json::loads(&unicode::cps(ERASED_PAYLOAD));
                return Ok(Some(erased.expect("the constant is JSON")));
            }
        }
    }
    let (left, went) = without_text(payload, &BTreeSet::new());
    if went {
        let mut ids = Vec::new();
        named_ids(payload, &mut ids);
        for id in ids {
            if gone(id)? {
                return Ok(Some(left));
            }
        }
    }
    Ok(None)
}

/// `_named_ids(value)`: every record's id `value` holds as a whole string, at
/// any depth, as a value or as a key.
fn named_ids<'v>(value: &'v PyValue, out: &mut Vec<&'v PyStr>) {
    match value {
        PyValue::Str(s) if is_valid_ulid(s) => out.push(s),
        PyValue::Dict(items) => {
            for (key, item) in items {
                named_ids(key, out);
                named_ids(item, out);
            }
        }
        PyValue::List(items) | PyValue::Tuple(items) => {
            for item in items {
                named_ids(item, out);
            }
        }
        _ => {}
    }
}

/// `_names(value, ids)`: does `value` hold one of `ids` as a whole string,
/// at any depth, as a value or as a key?
fn names(value: &PyValue, ids: &BTreeSet<PyStr>) -> bool {
    match value {
        PyValue::Str(s) => ids.contains(s),
        PyValue::Dict(items) => items
            .iter()
            .any(|(key, item)| names(key, ids) || names(item, ids)),
        PyValue::List(items) => items.iter().any(|item| names(item, ids)),
        _ => false,
    }
}

/// Is a row of `kind` one the chain itself is read from, which no forget
/// touches (`_KEPT_KINDS`)?
pub(crate) fn is_kept(kind: &str) -> bool {
    KEPT_KINDS.contains(&kind) || HISTORY_REPLACED.iter().any(|(k, _)| *k == kind)
}

/// `erased_payload(kind, payload, ids, digests)`: what the row of `kind`
/// holding `payload` holds once the memories `ids` are forgotten, or None
/// when it stays as it is. `digests` are hashes of the forgotten bodies.
/// The caller asks only about rows whose payload contains one of `ids`.
pub fn erased_payload(
    kind: &str,
    payload: &str,
    ids: &BTreeSet<PyStr>,
    digests: &BTreeSet<PyStr>,
) -> Result<Option<String>, PyError> {
    let erased = || Ok(Some(ERASED_PAYLOAD.to_owned()));
    if is_kept(kind) || payload == ERASED_PAYLOAD {
        return Ok(None);
    }
    let fields = match json::loads(&unicode::cps(payload)) {
        Ok(fields @ PyValue::Dict(_)) => fields,
        // No store writes one. It contains the id, so it goes.
        _ => return erased(),
    };
    let own = record_ids(kind, &fields).iter().any(|id| ids.contains(id));
    let kept = if is_mutation(kind) {
        if own && OWN_PUTS.contains(&kind) {
            return erased();
        }
        match kind {
            "memory_put" => fields.get("memory").and_then(|record| {
                let links = without_links(record.get("links"), ids)?;
                Some(with_field(
                    &fields,
                    "memory",
                    with_field(record, "links", links),
                ))
            }),
            "tombstone_put" => without_links(fields.get("links"), ids)
                .map(|links| with_field(&fields, "links", links)),
            _ => None,
        }
    } else if own {
        return erased();
    } else if names(&fields, ids) {
        let (kept, went) = without_text(&fields, digests);
        went.then_some(kept)
    } else {
        None
    };
    kept.map(|kept| json::canonical_payload(&kept)).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(ids: &[&str]) -> BTreeSet<PyStr> {
        ids.iter().map(|id| unicode::cps(id)).collect()
    }

    fn left(kind: &str, payload: &str) -> Option<String> {
        erased_payload(kind, payload, &set(&["a"]), &set(&["d1"])).unwrap()
    }

    #[test]
    fn a_row_about_the_memory_itself_keeps_nothing() {
        for (kind, payload) in [
            ("memory_put", r#"{"memory":{"id":"a","body":"x"}}"#),
            ("tombstone_put", r#"{"tombstone":{"id":"a"}}"#),
            ("verification_put", r#"{"memory_id":"a"}"#),
            ("conflict_put", r#"{"conflict":{"a_id":"b","b_id":"a"}}"#),
            ("import_put", r#"{"memory_id":"a","source":"/x"}"#),
            ("home_put", r#"{"home":{"record_id":"a"}}"#),
            ("standing_put", r#"{"standing":{"record_id":"a"}}"#),
            ("import_homed", r#"{"record":"a"}"#),
            ("show", r#"{"id":"a","hits":1}"#),
            ("capture_member", r#"{"memory_id":"a"}"#),
            ("search", "a"),
            ("search", r#"["a"]"#),
        ] {
            assert_eq!(
                left(kind, payload).as_deref(),
                Some(ERASED_PAYLOAD),
                "{kind} {payload}"
            );
        }
    }

    #[test]
    fn a_row_that_carries_only_the_id_stays() {
        for (kind, payload) in [
            ("memory_delete", r#"{"id":"a"}"#),
            ("tombstone_delete", r#"{"id":"a"}"#),
            ("verification_delete", r#"{"memory_id":"a"}"#),
            ("home_delete", r#"{"record_id":"a"}"#),
            ("returned_put", r#"{"returned":{"record_id":"a"}}"#),
            (
                "returned_put",
                r#"{"returned":{"record_id":"b","via":"a"}}"#,
            ),
            (
                "episode_put",
                r#"{"episode":{"id":"e","memory_ids":["a"]}}"#,
            ),
            ("rekey", r#"{"id":"a"}"#),
            ("store_restored", r#"{"id":"a"}"#),
            ("erased", r#"{"ids":["a"],"rows":[]}"#),
            ("show", ERASED_PAYLOAD),
            // The id is only part of a longer string.
            ("search", r#"{"query":"about a thing"}"#),
            ("search", r#"{"returned":["a"]}"#),
        ] {
            assert_eq!(left(kind, payload), None, "{kind} {payload}");
        }
    }

    #[test]
    fn another_record_loses_only_its_links_to_it() {
        assert_eq!(
            left(
                "memory_put",
                r#"{"filename":null,"memory":{"body":"y","id":"b","links":[{"note":"x","target_id":"a"},{"target_id":"c"}]}}"#
            )
            .as_deref(),
            Some(r#"{"filename":null,"memory":{"body":"y","id":"b","links":[{"target_id":"c"}]}}"#)
        );
        assert_eq!(
            left(
                "tombstone_put",
                r#"{"links":[{"target_id":"a"}],"tombstone":{"body":"y","id":"b"}}"#
            )
            .as_deref(),
            Some(r#"{"links":[],"tombstone":{"body":"y","id":"b"}}"#)
        );
        for payload in [
            r#"{"memory":{"body":"a","id":"b","links":[{"target_id":"c"}]}}"#,
            r#"{"memory":{"body":"a","id":"b","links":null}}"#,
            r#"{"memory":"a"}"#,
        ] {
            assert_eq!(left("memory_put", payload), None, "{payload}");
        }
    }

    #[test]
    fn an_event_that_names_it_among_others_loses_its_free_text() {
        assert_eq!(
            left(
                "prompt_recall",
                r#"{"n":2,"query":{"sha":"q"},"top_hits":[{"id":"a","score":1.5,"snippet":"x"},{"id":"b","snippet":"y"}]}"#
            )
            .as_deref(),
            Some(r#"{"n":2,"top_hits":[{"id":"a","score":1.5},{"id":"b"}]}"#)
        );
        assert_eq!(
            left("use", r#"{"claim_excerpts":{"a":"x"},"used":{"a":1}}"#).as_deref(),
            Some(r#"{"used":{"a":1}}"#)
        );
        assert_eq!(
            left("capture_undo", r#"{"bodies":["d1","d2"],"removed":["a"]}"#).as_deref(),
            Some(r#"{"bodies":["d2"],"removed":["a"]}"#)
        );
    }

    #[test]
    fn record_ids_are_text_and_without_repeats() {
        let of = |kind: &str, payload: &str| {
            record_ids(kind, &json::loads(&unicode::cps(payload)).unwrap())
        };
        assert_eq!(
            of("show", r#"{"id":"a","memory_id":"a","record_id":"b"}"#),
            [unicode::cps("a"), unicode::cps("b")]
        );
        for (kind, payload) in [
            ("show", r#"{"id":7,"memory_id":""}"#),
            ("show", "[]"),
            ("quarantine_put", r#"{"id":"a"}"#),
            ("conflict_delete", r#"{"id":"a"}"#),
            ("memory_put", r#"{"memory":["a"]}"#),
        ] {
            assert!(of(kind, payload).is_empty(), "{kind} {payload}");
        }
    }
}
