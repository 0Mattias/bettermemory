//! The memories a use marked wrong (`recall_admission.py`'s `marked_wrong`):
//! what the session brief and the prompt recall leave out, so a search and a
//! show say so.

use crate::admission::EveryRecord;
use crate::datetime::DateTime;
use crate::pyvalue::{PyStr, PyValue};
use crate::recall::choose::open_since;
use crate::records::Memory;
use crate::standing::{standing_ids, ReadError, StandingStore};
use crate::unicode;

/// `marked_wrong(store, memories)`, `marks` being the store's
/// `contradicted_at` of their ids: each memory marked ``contradicted`` and
/// neither changed nor checked since, less the standing ones, with the
/// mark's time as the row holds it.
pub fn marked_wrong<S: StandingStore + ?Sized>(
    store: &mut S,
    marks: Vec<(PyStr, DateTime)>,
    memories: &[Memory],
) -> Result<Vec<(PyStr, PyValue)>, ReadError> {
    if marks.is_empty() {
        return Ok(Vec::new());
    }
    // A stored id is ASCII; one that is no text names no standing record.
    let ids: Vec<String> = marks
        .iter()
        .filter_map(|(id, _)| unicode::to_string(id))
        .collect();
    let standing = standing_ids(store, &mut EveryRecord, Some(&ids), false)?;
    let standing: Vec<PyStr> = standing.iter().map(|id| unicode::cps(id)).collect();
    Ok(marks
        .into_iter()
        .filter(|(id, at)| {
            !standing.contains(id)
                && memories.iter().any(|m| {
                    let f = &m.fields;
                    f.id == *id && open_since(at, Some(&f.updated), f.last_verified_at.as_ref())
                })
        })
        .map(|(id, at)| (id, PyValue::str(&at.isoformat_utc())))
        .collect())
}
