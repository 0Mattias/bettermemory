//! The rows whose payload a forget replaced, and the `erased` rows that
//! name them (`log.py`, "Erased rows").
//!
//! `Store.forget` leaves every field of such a row but its payload as it
//! was, so the chain still links and the row's own MAC no longer verifies.
//! One signed `erased` row per forget names each of them by its seq, the
//! MAC it keeps and the SHA-256 of the payload that stands there now, and
//! a verifier takes a named row on those terms and no others.
//!
//! The rows of old usage are replaced too (`store_usage.py`), and one signed
//! `emptied` row vouches for them a block at a time, by the digest of what is
//! left of the block. This build reads such rows and writes none.

use std::collections::{BTreeSet, HashMap};

use sha2::{Digest, Sha256};

use super::{row_verifies, same_mac, Key, LogRow, LogSource};
use crate::json;
use crate::lexicon::hex;
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode;

/// `log.ERASED`: the control row a forget appends. Its payload is
/// `{"ids": [...], "rows": [[seq, mac, sha256], ...]}`.
pub const ERASED: &str = "erased";

/// `log.EMPTIED`: the control row that `store_usage.empty_old` appends. Its
/// payload is `{"blocks": [[first, last, sha256], ...], "kinds": [...],
/// "repeats": [[seq, mac], ...]}`.
pub const EMPTIED: &str = "emptied";

/// `log.ERASED_PAYLOAD`: what an erased row's payload becomes when nothing
/// in it outlives the record it was about.
pub const ERASED_PAYLOAD: &str = r#"{"erased":true}"#;

/// `log.Erasure`: the MAC a named row keeps and the SHA-256 of the payload
/// that stands there now, each as the `erased` row spells it, and the kind of
/// the row that says it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Erasure {
    pub mac: PyStr,
    pub payload_sha256: PyStr,
    pub by: &'static str,
}

/// `log.Erasures`: the rows that the `erased` and `emptied` rows name one by
/// one, by seq, and for each kind the blocks of emptied rows whose digest
/// held, each its first and its last seq.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Erasures {
    pub rows: HashMap<i64, Erasure>,
    pub blocks: HashMap<String, Vec<(i64, i64)>>,
}

impl Erasures {
    pub fn new() -> Self {
        Self::default()
    }

    /// `Erasures.replaced_by`: the kind of the row that `row` stands by, None
    /// for its own MAC.
    pub fn replaced_by(&self, row: &LogRow) -> Option<&'static str> {
        if let Some(named) = self.rows.get(&row.seq) {
            return Some(named.by);
        }
        let blocks = self.blocks.get(&row.kind)?;
        let at = blocks.partition_point(|(first, _)| *first <= row.seq);
        let (_, last) = blocks.get(at.checked_sub(1)?)?;
        (row.seq <= *last).then_some(EMPTIED)
    }

    /// Sort each kind's blocks, those that meet made one.
    fn join(&mut self) {
        for blocks in self.blocks.values_mut() {
            blocks.sort_unstable();
            blocks.dedup_by(|next, kept| {
                let meet = next.0 <= kept.1;
                if meet {
                    kept.1 = kept.1.max(next.1);
                }
                meet
            });
        }
    }
}

/// `log.block_sha256`: of the JSON list of each row's seq, stamp, session,
/// kind and MAC.
pub fn block_sha256(rows: &[LogRow]) -> String {
    let left = rows.iter().map(|row| {
        PyValue::List(vec![
            PyValue::int(i128::from(row.seq)),
            PyValue::str(&row.ts),
            row.session.as_deref().map_or(PyValue::None, PyValue::str),
            PyValue::str(&row.kind),
            PyValue::str(&row.mac),
        ])
    });
    json::canonical_payload(&PyValue::List(left.collect()))
        .map(|text| payload_sha256(&text))
        .unwrap_or_default()
}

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

/// `log.erasures_from`: a row that does not verify under a held key says
/// nothing, and neither does an entry of another shape, one naming a row that
/// does not come before it, or a block whose digest is not that of the rows
/// there. A row named twice is held to the later one.
pub fn erasures_from<S: LogSource + ?Sized>(
    source: &S,
    mut key_of: impl FnMut(&LogRow) -> Option<Key>,
) -> Result<Erasures, S::Error> {
    let mut found = Erasures::new();
    for row in source.erased()? {
        if !key_of(&row).is_some_and(|key| row_verifies(key.bytes(), &row)) {
            continue;
        }
        // `0 < seq < row.seq`: past i64 is past any row's seq.
        let before = |seq: &str| seq.parse().ok().filter(|s: &i64| *s > 0 && *s < row.seq);
        if row.kind == ERASED {
            for entry in listed(&row.payload, "rows").unwrap_or_default() {
                let PyValue::List(ref parts) = entry else {
                    continue;
                };
                if let [PyValue::Int(seq), PyValue::Str(mac), PyValue::Str(digest)] =
                    parts.as_slice()
                {
                    if let Some(seq) = before(seq) {
                        let named = Erasure {
                            mac: mac.clone(),
                            payload_sha256: digest.clone(),
                            by: ERASED,
                        };
                        found.rows.insert(seq, named);
                    }
                }
            }
            continue;
        }
        for entry in listed(&row.payload, "repeats").unwrap_or_default() {
            let PyValue::List(ref parts) = entry else {
                continue;
            };
            if let [PyValue::Int(seq), PyValue::Str(mac)] = parts.as_slice() {
                if let Some(seq) = before(seq) {
                    let named = Erasure {
                        mac: mac.clone(),
                        payload_sha256: unicode::cps(&payload_sha256(ERASED_PAYLOAD)),
                        by: EMPTIED,
                    };
                    found.rows.insert(seq, named);
                }
            }
        }
        let kinds: Vec<String> = listed(&row.payload, "kinds")
            .unwrap_or_default()
            .iter()
            .filter_map(|kind| match kind {
                PyValue::Str(kind) => unicode::to_string(kind),
                _ => None,
            })
            .collect();
        for entry in listed(&row.payload, "blocks").unwrap_or_default() {
            let PyValue::List(ref parts) = entry else {
                continue;
            };
            let [PyValue::Int(first), PyValue::Int(last), PyValue::Str(digest)] = parts.as_slice()
            else {
                continue;
            };
            let (Some(first), Some(last)) = (before(first), before(last)) else {
                continue;
            };
            if first > last {
                continue;
            }
            let mut held = source.between(first, last)?;
            held.retain(|row| kinds.contains(&row.kind));
            if !same_mac(digest, &unicode::cps(&block_sha256(&held))) {
                continue;
            }
            for row in &held {
                found.rows.remove(&row.seq);
            }
            for kind in &kinds {
                let blocks = found.blocks.entry(kind.clone()).or_default();
                blocks.push((first, last));
            }
        }
    }
    found.join();
    Ok(found)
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

/// `log.row_stands`: the row's MAC verifies under `key`, or an `erased` or
/// `emptied` row names it and it carries the MAC and the payload named there. A
/// named row is held to its erasure alone, so one whose old payload was
/// put back does not stand.
pub fn row_stands(key: &[u8], row: &LogRow, erasures: &Erasures) -> bool {
    match erasures.rows.get(&row.seq) {
        None if erasures.replaced_by(row).is_some() => is_erased(&row.payload),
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

    /// What `last` alone says of the rows before it.
    fn says(last: &LogRow, key: Option<&Key>) -> Erasures {
        match erasures_from(std::slice::from_ref(last), |_| key.cloned()) {
            Ok(found) => found,
            Err(never) => match never {},
        }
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
        let found = says(&last, Some(&key));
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
        assert_eq!(says(&last, Some(&key)).rows.len(), 1);
        assert_eq!(says(&last, None), Erasures::new());
        last.ts = "u".to_owned();
        assert_eq!(says(&last, Some(&key)), Erasures::new());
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
            assert_eq!(says(&last, Some(&key)), Erasures::new(), "{rows}");
            assert!(forgotten_ids(std::slice::from_ref(&last)).is_empty());
        }
    }

    /// A log of `kinds`, each row emptied but the `write` ones, and the
    /// `emptied` row that `said` makes of them.
    fn emptied(key: &Key, kinds: &[&str], said: impl Fn(&[LogRow]) -> String) -> Vec<LogRow> {
        let mut rows: Vec<LogRow> = Vec::new();
        for kind in kinds {
            let payload = PyValue::Dict(vec![(PyValue::str("id"), PyValue::str("a"))]);
            let session = rows.len().is_multiple_of(2).then_some("s");
            let row = next_row(rows.last(), key.bytes(), kind, &payload, session, "t").unwrap();
            rows.push(row);
        }
        for row in rows.iter_mut().filter(|row| row.kind != "write") {
            row.payload = ERASED_PAYLOAD.to_owned();
        }
        let payload = json::loads(&unicode::cps(&said(&rows))).unwrap();
        rows.push(next_row(rows.last(), key.bytes(), EMPTIED, &payload, None, "t").unwrap());
        rows
    }

    fn block(rows: &[LogRow], first: usize, last: usize) -> String {
        let of: Vec<LogRow> = rows[first - 1..last]
            .iter()
            .filter(|row| row.kind != "write")
            .cloned()
            .collect();
        format!(r#"[{first},{last},"{}"]"#, block_sha256(&of))
    }

    fn standing(rows: &[LogRow], key: &Key) -> Vec<bool> {
        let found = match erasures_from(rows, |_| Some(key.clone())) {
            Ok(found) => found,
            Err(never) => match never {},
        };
        let stands = |row: &LogRow| row_stands(key.bytes(), row, &found);
        rows.iter().map(stands).collect()
    }

    const LOG: [&str; 6] = ["show", "use", "write", "show", "use", "show"];

    #[test]
    fn a_block_vouches_for_its_emptied_rows() {
        let key = key();
        let said = |rows: &[LogRow]| {
            let (a, b) = (block(rows, 1, 4), block(rows, 5, 6));
            format!(r#"{{"blocks":[{a},{b}],"kinds":["show","use"],"repeats":[]}}"#)
        };
        let rows = emptied(&key, &LOG, said);
        assert_eq!(standing(&rows, &key), [true; 7]);
        let changes: [fn(&mut LogRow); 5] = [
            |row| row.payload = r#"{"id":"a"}"#.to_owned(),
            |row| row.ts = "u".to_owned(),
            |row| row.session = Some("another".to_owned()),
            |row| row.kind = "search".to_owned(),
            |row| row.mac = "0".repeat(64),
        ];
        for (n, change) in changes.iter().enumerate() {
            let mut changed = rows.clone();
            change(&mut changed[1]);
            let stands = standing(&changed, &key);
            assert!(!stands[1], "{n}");
            // A block falls whole, but for a payload put back; the other stands.
            assert_eq!(stands[0], n == 0, "{n}");
            assert_eq!(stands[2..], [true, n == 0, true, true, true], "{n}");
        }
        // A kept row in the range is held to its own MAC.
        let mut changed = rows.clone();
        changed[2].payload = ERASED_PAYLOAD.to_owned();
        assert_eq!(standing(&changed, &key).iter().filter(|s| !**s).count(), 1);
    }

    #[test]
    fn a_repeat_and_a_later_block_are_held_to_the_last_word() {
        let key = key();
        let said = |rows: &[LogRow]| {
            let mac = &rows[1].mac;
            format!(r#"{{"blocks":[],"kinds":[],"repeats":[[2,"{mac}"]]}}"#)
        };
        let rows = emptied(&key, &LOG[..2], said);
        assert_eq!(standing(&rows, &key), [false, true, true]);
        // The first two overlap: what is said twice is said once.
        let twice = |rows: &[LogRow]| {
            let (a, b, c) = (block(rows, 1, 5), block(rows, 4, 6), block(rows, 1, 2));
            format!(r#"{{"blocks":[{b},{a},{c}],"kinds":["use","show"],"repeats":[]}}"#)
        };
        let rows = emptied(&key, &LOG, twice);
        assert_eq!(standing(&rows, &key), [true; 7]);
        let found = match erasures_from(rows.as_slice(), |_| Some(key.clone())) {
            Ok(found) => found,
            Err(never) => match never {},
        };
        assert_eq!(found.blocks["show"], [(1, 6)]);
        assert_eq!(found.replaced_by(&rows[0]), Some(EMPTIED));
        assert_eq!(found.replaced_by(&rows[2]), None);
        assert_eq!(found.replaced_by(&rows[6]), None);
    }

    #[test]
    fn a_block_of_another_shape_says_nothing() {
        let key = key();
        let good = |rows: &[LogRow]| block(rows, 1, 2);
        for (from, to) in [
            ("[1,2", "[2,1"),
            ("[1,2", "[0,2"),
            ("[1,2", "[1,3"),
            ("[1,2", "[true,2"),
            ("[1,2,", "[1,2,3,"),
            ("\"]", "0\"]"),
        ] {
            let said = |rows: &[LogRow]| {
                let block = good(rows).replace(from, to);
                format!(r#"{{"blocks":[{block}],"kinds":["show","use"],"repeats":[[2]]}}"#)
            };
            let rows = emptied(&key, &LOG[..2], said);
            assert_eq!(standing(&rows, &key), [false, false, true], "{from} {to}");
        }
    }
}
