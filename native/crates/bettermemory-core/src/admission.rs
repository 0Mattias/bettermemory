//! `admission.py` 59-163: the vocabulary around one request's admission
//! that `store::caller` does not already hold, and `recorded_caller`, the
//! caller a store recorded at a path. `NO_RESOLUTION` and `Admission`
//! (with `admits_row`) live in `store::caller` and are re-exported here,
//! not redefined.

use std::collections::HashSet;

use crate::fsdata::Flavour;
use crate::gitfile_rule::hostpath::text::{normpath, sep};
use crate::in_force::RecordView;
use crate::membership::vocab::SILENT;
use crate::membership::{Error, Membership, MembershipStore};
use crate::pyvalue::PyStr;
use crate::store::caller::{ModelError, Resolution};
use crate::unicode::cps;

pub use crate::store::caller::NO_RESOLUTION;

/// `admission.DriftScope`: which records' commit drift counts in the
/// caller's repository.
pub trait DriftScope {
    fn prime(&mut self, ids: &[String]);
    fn drift_counts(&mut self, id: &str) -> bool;
}

/// `admission.CountedRecords`: the records whose commit drift counts,
/// decided once.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CountedRecords {
    pub ids: HashSet<String>,
}

impl DriftScope for CountedRecords {
    /// Nothing to read: the records were decided.
    fn prime(&mut self, _ids: &[String]) {}

    fn drift_counts(&mut self, id: &str) -> bool {
        self.ids.contains(id)
    }
}

/// `admission.EveryRecord`: every record admitted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EveryRecord;

impl EveryRecord {
    /// `EveryRecord.admits_row`, with the signature of
    /// `store::caller::Admission::admits_row`. The crate's `RecordView`
    /// has no `admits_row` yet, so this stays inherent until a reader of
    /// it is ported.
    pub fn admits_row(
        &self,
        _scopes: &[PyStr],
        _recorded: Option<&[u32]>,
    ) -> Result<bool, ModelError> {
        Ok(true)
    }
}

impl RecordView for EveryRecord {
    /// Nothing to read: every record is admitted.
    fn prime(&mut self, _ids: &[String]) {}

    fn admits_id(&mut self, _id: &str) -> bool {
        true
    }
}

/// `admission.EVERY_RECORD`.
pub const EVERY_RECORD: EveryRecord = EveryRecord;

/// `admission.admitted_nothing`: the text a row carries when its caller
/// was admitted nothing.
pub fn admitted_nothing(outcome: &str) -> String {
    format!("admitted nothing: {outcome}")
}

/// `recorded_caller(model, path)` with the host's `os.path`.
pub fn recorded_caller<S: MembershipStore>(
    model: &mut Membership<S>,
    path: &[u32],
) -> Result<Option<Resolution>, Error<S::Error>> {
    recorded_caller_on(model, path, Flavour::host())
}

/// `recorded_caller(model, path)` with `os.path` (and `os.sep`) of
/// `flavour`: the checkout with a recorded view at `path` or at the
/// nearest directory above it, both read through `normpath`; of equal
/// roots the view of the higher order, and of a tie in both the first in
/// the model's order. Its project with merges followed (the recorded id
/// when `canonical` answers nothing or an empty text), that project's
/// chain and tenant (None for a project the model does not hold), outcome
/// SILENT, rule `recorded_view`. None when no view matched. The model's
/// errors pass through; only the missing project's KeyError is caught.
pub fn recorded_caller_on<S: MembershipStore>(
    model: &mut Membership<S>,
    path: &[u32],
    flavour: Flavour,
) -> Result<Option<Resolution>, Error<S::Error>> {
    let wanted = normpath(flavour, path);
    let sep = sep(flavour);
    let mut found: Option<(usize, i64, PyStr, PyStr)> = None;
    for k in model.checkouts(None)? {
        for v in &k.views {
            let root = normpath(flavour, &v.path);
            if !at_or_below(&wanted, &root, sep) {
                continue;
            }
            // `len(root)`: code points, as a `PyStr` holds them.
            let better = found
                .as_ref()
                .is_none_or(|(len, order, _, _)| (root.len(), v.order) > (*len, *order));
            if better {
                found = Some((root.len(), v.order, k.id.clone(), k.project.clone()));
            }
        }
    }
    let Some((_, _, checkout, recorded)) = found else {
        return Ok(None);
    };
    let project = match model.canonical(Some(&recorded))? {
        Some(p) if !p.is_empty() => p,
        _ => recorded,
    };
    let tenant = match model.project(&project) {
        Ok(p) => p.tenant,
        Err(Error::Raised(r)) if r.class == "KeyError" => None,
        Err(e) => return Err(e),
    };
    let chain = model.chain_of(Some(&project))?;
    Ok(Some(Resolution {
        outcome: cps(SILENT),
        project: Some(project),
        checkout: Some(checkout),
        rule: cps("recorded_view"),
        proposal: None,
        candidates: Vec::new(),
        witnesses: Vec::new(),
        chain,
        tenant,
        lines: Vec::new(),
        rows: Vec::new(),
        remint_token: false,
    }))
}

/// `wanted == root or wanted.startswith(root.rstrip(sep) + sep)`: only
/// `os.sep` is read, never `os.altsep`.
fn at_or_below(wanted: &[u32], root: &[u32], sep: u32) -> bool {
    if wanted == root {
        return true;
    }
    let end = root.iter().rposition(|&c| c != sep).map_or(0, |i| i + 1);
    wanted.len() > end && wanted[..end] == root[..end] && wanted[end] == sep
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vocabulary() {
        assert_eq!(NO_RESOLUTION, "no_resolution");
        assert_eq!(
            admitted_nothing(NO_RESOLUTION),
            "admitted nothing: no_resolution"
        );
        assert_eq!(admitted_nothing(""), "admitted nothing: ");
        let mut every = EVERY_RECORD;
        every.prime(&[]);
        assert!(every.admits_id(""));
        assert_eq!(every.admits_row(&[], None), Ok(true));
        assert_eq!(every.admits_row(&[vec![0xD800]], Some(&[0x67])), Ok(true));
        let mut counted = CountedRecords {
            ids: ["a".to_string()].into_iter().collect(),
        };
        counted.prime(&["b".to_string()]);
        assert!(counted.drift_counts("a"));
        assert!(!counted.drift_counts("b"));
        assert!(!counted.drift_counts("A"));
    }
}
