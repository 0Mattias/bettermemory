//! The rows whose payload a forget replaced, and the `erased` rows that
//! name them (`log.py`, "Erased rows").
//!
//! `Store.forget` leaves every field of such a row but its payload as it
//! was, so the chain still links and the row's own MAC no longer verifies.
//! One signed `erased` row per forget names each of them by its seq, the
//! MAC it keeps and the SHA-256 of the payload that stands there now, and
//! a verifier takes a named row on those terms and no others.

use std::collections::{BTreeSet, HashMap};

use sha2::{Digest, Sha256};

use super::{row_verifies, same_mac, Key, LogRow};
use crate::json;
use crate::lexicon::hex;
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode;

/// `log.ERASED`: the control row a forget appends. Its payload is
/// `{"ids": [...], "rows": [[seq, mac, sha256], ...]}`, and [`PRUNED`] where
/// a prune made it.
pub const ERASED: &str = "erased";

/// `log.PRUNED`: the field, true, by which an `erased` row says that a prune
/// took its memories and not an owner who named them. The store's other
/// devices are told so once it is paired.
pub const PRUNED: &str = "pruned";

/// `log.ERASED_PAYLOAD`: what an erased row's payload becomes when nothing
/// in it outlives the record it was about.
pub const ERASED_PAYLOAD: &str = r#"{"erased":true}"#;

/// `log.Erasure`: the MAC a named row keeps and the SHA-256 of the payload
/// that stands there now, each as the `erased` row spells it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Erasure {
    pub mac: PyStr,
    pub payload_sha256: PyStr,
}

/// What the `erased` rows say, by the seq of each row they name.
pub type Erasures = HashMap<i64, Erasure>;

/// `log.payload_sha256`.
pub fn payload_sha256(payload: &str) -> String {
    hex(&Sha256::digest(payload.as_bytes()))
}

/// The list a payload holds under `name`, or None for any other payload
/// (one nested past the interpreter's limit included).
fn listed(payload: &str, name: &str) -> Option<Vec<PyValue>> {
    let value = json::loads(&unicode::cps(payload)).ok()?;
    match value.get(name) {
        Some(PyValue::List(items)) => Some(items.clone()),
        _ => None,
    }
}

/// `log.erasures_from(rows, key_of)`: an `erased` row that does not verify
/// under a held key says nothing, and neither does an entry of another
/// shape or one naming a row that does not come before it. A row erased
/// twice is held to the later one.
pub fn erasures_from(rows: &[LogRow], mut key_of: impl FnMut(&LogRow) -> Option<Key>) -> Erasures {
    let mut found = Erasures::new();
    for row in rows.iter().filter(|r| r.kind == ERASED) {
        if !key_of(row).is_some_and(|key| row_verifies(key.bytes(), row)) {
            continue;
        }
        for entry in listed(&row.payload, "rows").unwrap_or_default() {
            let PyValue::List(ref parts) = entry else {
                continue;
            };
            let [PyValue::Int(seq), PyValue::Str(mac), PyValue::Str(digest)] = parts.as_slice()
            else {
                continue;
            };
            // `0 < seq < row.seq`: past i64 is past any row's seq.
            if let Some(seq) = seq.parse().ok().filter(|s: &i64| *s > 0 && *s < row.seq) {
                found.insert(
                    seq,
                    Erasure {
                        mac: mac.clone(),
                        payload_sha256: digest.clone(),
                    },
                );
            }
        }
    }
    found
}

/// `log.forgotten_ids` over the `erased` rows given: every id they name,
/// read without checking the rows.
pub fn forgotten_ids(rows: &[LogRow]) -> BTreeSet<PyStr> {
    rows.iter()
        .filter(|r| r.kind == ERASED)
        .filter_map(|r| listed(&r.payload, "ids"))
        .flatten()
        .filter_map(|id| match id {
            PyValue::Str(ref id) => Some(id.clone()),
            _ => None,
        })
        .collect()
}

/// `log.is_erased`.
pub fn is_erased(payload: &str) -> bool {
    payload == ERASED_PAYLOAD
}

/// `log.row_stands`: the row's MAC verifies under `key`, or an `erased`
/// row names it and it carries the MAC and the payload named there. A
/// named row is held to its erasure alone, so one whose old payload was
/// put back does not stand.
pub fn row_stands(key: &[u8], row: &LogRow, erasures: &Erasures) -> bool {
    match erasures.get(&row.seq) {
        None => row_verifies(key, row),
        Some(named) => {
            same_mac(&named.mac, &unicode::cps(&row.mac))
                && same_mac(
                    &named.payload_sha256,
                    &unicode::cps(&payload_sha256(&row.payload)),
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::next_row;

    fn key() -> Key {
        Key::from(vec![7; 32])
    }

    fn erased(previous: &LogRow, key: &Key, payload: &str) -> LogRow {
        let payload = json::loads(&unicode::cps(payload)).unwrap();
        next_row(Some(previous), key.bytes(), ERASED, &payload, None, "t").unwrap()
    }

    fn first(key: &Key) -> LogRow {
        let payload = PyValue::Dict(vec![(PyValue::str("id"), PyValue::str("a"))]);
        next_row(None, key.bytes(), "show", &payload, None, "t").unwrap()
    }

    #[test]
    fn a_named_row_is_held_to_its_erasure_alone() {
        let key = key();
        let mut row = first(&key);
        let old = row.payload.clone();
        row.payload = ERASED_PAYLOAD.to_owned();
        let named = format!(
            r#"{{"ids":["a"],"rows":[[1,"{}","{}"]]}}"#,
            row.mac,
            payload_sha256(ERASED_PAYLOAD)
        );
        let last = erased(&row, &key, &named);
        let found = erasures_from(std::slice::from_ref(&last), |_| Some(key.clone()));
        assert!(row_stands(key.bytes(), &row, &found));
        assert!(!row_stands(key.bytes(), &row, &Erasures::new()));
        let mut back = row.clone();
        back.payload = old;
        assert!(row_verifies(key.bytes(), &back));
        assert!(!row_stands(key.bytes(), &back, &found));
        let mut moved = row.clone();
        moved.mac = "0".repeat(64);
        assert!(!row_stands(key.bytes(), &moved, &found));
        assert_eq!(
            forgotten_ids(std::slice::from_ref(&last)),
            BTreeSet::from([unicode::cps("a")])
        );
    }

    #[test]
    fn an_erased_row_that_does_not_verify_says_nothing() {
        let key = key();
        let row = first(&key);
        let named = format!(r#"{{"ids":[],"rows":[[1,"{}","x"]]}}"#, row.mac);
        let mut last = erased(&row, &key, &named);
        assert_eq!(
            erasures_from(std::slice::from_ref(&last), |_| Some(key.clone())).len(),
            1
        );
        assert!(erasures_from(std::slice::from_ref(&last), |_| None).is_empty());
        last.ts = "u".to_owned();
        assert!(erasures_from(std::slice::from_ref(&last), |_| Some(key.clone())).is_empty());
    }

    #[test]
    fn an_entry_of_another_shape_is_skipped() {
        let key = key();
        let row = first(&key);
        for rows in [
            "7",
            "[1]",
            r#"[[1,"m"]]"#,
            r#"[["1","m","d"]]"#,
            r#"[[true,"m","d"]]"#,
            r#"[[0,"m","d"]]"#,
            r#"[[2,"m","d"]]"#,
            r#"[[99999999999999999999,"m","d"]]"#,
            r#"[[1,2,"d"]]"#,
        ] {
            let last = erased(&row, &key, &format!(r#"{{"ids":3,"rows":{rows}}}"#));
            let last = std::slice::from_ref(&last);
            assert!(
                erasures_from(last, |_| Some(key.clone())).is_empty(),
                "{rows}"
            );
            assert!(forgotten_ids(last).is_empty());
        }
    }
}
