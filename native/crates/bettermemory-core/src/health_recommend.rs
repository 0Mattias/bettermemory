//! `health_recommend.py` whole (unit health_recommend-1): the
//! recommendations `health.compute_health` distills from a finished
//! [`HealthReport`]. Each bucket that crosses its floor becomes one
//! [`Recommendation`], in the order of [`RECOMMENDATION_KINDS`]
//! (`crate::health_model::RECOMMENDATION_KINDS`), with the reference's
//! summary and action texts byte for byte, the bucket's own count (its
//! length or its total, never the capped list's) and at most
//! [`RECOMMENDATION_ROW_CAP`] ids.
//!
//! The reference's counts are Python ints, which do not wrap. Every count
//! here is a list's length or an `i64` field of the report, except the
//! unread total, a sum over the caller's debt and every estate group,
//! which is taken in `i128`: a total past `i64`, which
//! `Recommendation.count` cannot hold, is declined ([`Error::NotPorted`]).
//! No store reaches it. The per-cause sums the unread summary names are
//! `i128` as well and are written whole, past `i64` included.
//!
//! Nothing here reads the machine, and no pattern is involved.
//!
//! [`RECOMMENDATION_KINDS`]: crate::health_model::RECOMMENDATION_KINDS

use std::collections::BTreeMap;

use crate::health_model::{
    HealthReport, Recommendation, RECOMMENDATION_ROW_CAP, RECOMMENDATION_SIZE_FLOOR,
};
use crate::pyvalue::PyStr;
use crate::unicode;

/// Why [`compute_recommendations`] gives no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The unread total passes `i64`. The reference writes the int; the
    /// port's `Recommendation.count` is an `i64`, so it declines.
    NotPorted,
}

impl Error {
    /// The decline's name.
    pub fn name(self) -> &'static str {
        match self {
            Error::NotPorted => "NotPorted",
        }
    }
}

/// `_UNREAD_REMEDIES`: what the unread recommendation's action names for
/// each cause of a history not read, in the reference's order (that of
/// its keys by code point, the order the action lists them in).
pub const UNREAD_REMEDIES: [(&str, &str); 5] = [
    ("call_budget", "call_budget: run health again"),
    ("error", "error: git log in the checkout shows why"),
    ("over_budget", "over_budget: the re-stamp is the fix"),
    ("shallow", "shallow: git fetch --unshallow"),
    ("timeout", "timeout: run health again later"),
];

/// The remedy `_UNREAD_REMEDIES` holds for `cause`, if any: only a text
/// of exactly those code points is a key.
fn remedy(cause: &[u32]) -> Option<&'static str> {
    UNREAD_REMEDIES
        .iter()
        .find(|(k, _)| k.chars().map(u32::from).eq(cause.iter().copied()))
        .map(|(_, r)| *r)
}

/// A list's length as the reference's `len`: a `Vec` never holds more
/// than `isize::MAX` entries, so it always fits.
fn len_of<T>(rows: &[T]) -> i64 {
    i64::try_from(rows.len()).expect("a length fits i64")
}

/// The ids of the first `RECOMMENDATION_ROW_CAP` rows (`rows[:10]`).
fn capped<T>(rows: &[T], id: impl Fn(&T) -> &PyStr) -> Vec<PyStr> {
    rows.iter()
        .take(RECOMMENDATION_ROW_CAP)
        .map(|r| id(r).clone())
        .collect()
}

/// `", ".join(texts)`.
fn joined(texts: &[PyStr]) -> PyStr {
    let mut out = PyStr::new();
    for (i, t) in texts.iter().enumerate() {
        if i > 0 {
            out.extend(unicode::cps(", "));
        }
        out.extend_from_slice(t);
    }
    out
}

fn recommendation(
    kind: &str,
    summary: PyStr,
    action: &str,
    count: i64,
    memory_ids: Vec<PyStr>,
) -> Recommendation {
    let mut r = Recommendation::new(unicode::cps(kind), summary, unicode::cps(action), count);
    r.memory_ids = memory_ids;
    r
}

/// `_recommend_from_buckets`: the dead weight (at three or more), the
/// contradicted (at one or more) and the cold endorsements (a total of
/// three or more, whatever its rows hold), in that order.
pub fn recommend_from_buckets(report: &HealthReport) -> Vec<Recommendation> {
    let mut out = Vec::new();
    let dead = len_of(&report.dead_weight);
    if dead >= RECOMMENDATION_SIZE_FLOOR {
        out.push(recommendation(
            "remove_dead_weight",
            unicode::cps(&format!(
                "{dead} memories are retrieved but never applied \u{2014} the ranker \
keeps surfacing them but they don't shape replies."
            )),
            "memory_remove(id) the unhelpful ones; \
memory_record_use(applied) clears the rest.",
            dead,
            capped(&report.dead_weight, |s| &s.id),
        ));
    }
    if !report.contradicted.is_empty() {
        let n = len_of(&report.contradicted);
        out.push(recommendation(
            "resolve_contradicted",
            unicode::cps(&format!(
                "{n} memories carry an unresolved contradiction \u{2014} recorded as \
`contradicted` and not since updated or re-verified."
            )),
            "memory_update(id, content=...) the fact, then memory_verify(id) clears \
the flag.",
            n,
            capped(&report.contradicted, |s| &s.id),
        ));
    }
    let cold = &report.cold_endorsement_memories;
    if cold.total >= RECOMMENDATION_SIZE_FLOOR {
        out.push(recommendation(
            "cleanup_cold_endorsements",
            unicode::cps(&format!(
                "{} memories crossed the retrieval floor ({}+ retrievals) but were \
never explicitly endorsed \u{2014} the auto-applied pass has been closing the loop \
without the model deliberately reaching for them.",
                cold.total, cold.min_retrievals
            )),
            "memory_record_use(applied) the useful ones; memory_remove the rest.",
            cold.total,
            capped(&cold.rows, |s| &s.id),
        ));
    }
    out
}

/// `_recommend_from_drift_and_scopes`: the caller's drift (a total of
/// three or more), then the unread histories ([`recommend_unread`]), the
/// unaccounted records (a total of one or more) and the typo scopes (one
/// or more, named in `scope`, no ids), in that order.
pub fn recommend_from_drift_and_scopes(
    report: &HealthReport,
) -> Result<Vec<Recommendation>, Error> {
    let mut out = Vec::new();
    if let Some(debt) = report
        .commit_drift_debt
        .as_ref()
        .filter(|d| d.total_drifted >= RECOMMENDATION_SIZE_FLOOR)
    {
        out.push(recommendation(
            "verify_drifted",
            unicode::cps(&format!(
                "{} memories anchored in this repo are behind HEAD \u{2014} verified \
before recent commits landed.",
                debt.total_drifted
            )),
            "memory_verify(id, verified_paths=[...]) where the claims hold; \
memory_update where the body must track the code.",
            debt.total_drifted,
            capped(&debt.rows, |r| &r.id),
        ));
    }
    out.extend(recommend_unread(report)?);
    if let Some(p) = report
        .provenance
        .as_ref()
        .filter(|p| p.unaccounted_total >= 1)
    {
        out.push(recommendation(
            "review_unaccounted",
            unicode::cps(&format!(
                "{} memories entered the store outside every recorded path: the \
event log covers their creation, nothing wrote them, nothing pulled them.",
                p.unaccounted_total
            )),
            "memory_show(id) each. Keep one you recognise with \
memory_remove(id, restorable=True, reason=...) then \
memory_admin(action=\"restore\", id=...); remove the rest.",
            p.unaccounted_total,
            capped(&p.unaccounted, |r| &r.id),
        ));
    }
    if !report.rare_scopes.is_empty() {
        let n = len_of(&report.rare_scopes);
        let mut r = recommendation(
            "fix_typo_scopes",
            unicode::cps(&format!(
                "{n} singleton scopes look like typos of more common scopes."
            )),
            "memory_admin(action=\"rename_scope\", old_scope=..., new_scope=...) \
folds each into the intended scope.",
            n,
            Vec::new(),
        );
        let first = report.rare_scopes.len().min(RECOMMENDATION_ROW_CAP);
        r.scope = Some(joined(&report.rare_scopes[..first]));
        out.push(r);
    }
    Ok(out)
}

/// What the unread pass reads of the caller's debt or of a group: its
/// count, its causes and its ids.
type Unread<'a> = (i64, &'a [(PyStr, i64)], &'a [PyStr]);

/// `_recommend_unread`: one recommendation when the unread counts of the
/// caller's debt and of every estate group sum to one or more, none
/// below (a negative sum too).
///
/// Every bucket is read, one whose own count is zero included: the
/// causes are a `Counter` updated with each bucket's mapping (counts add;
/// a zero or negative count is kept), named and remedied in the code
/// point order of their texts; the ids are each bucket's in order, an id
/// already taken skipped, within a bucket as across them (`list.extend`
/// over a generator sees what it appended). Only the first
/// `RECOMMENDATION_ROW_CAP` ids are answered, so the walk stops there. A
/// key repeated within one bucket, which a dict cannot hold, adds as a
/// second bucket's would.
pub fn recommend_unread(report: &HealthReport) -> Result<Option<Recommendation>, Error> {
    let mut buckets: Vec<Unread> = Vec::new();
    if let Some(d) = &report.commit_drift_debt {
        buckets.push((d.unread, &d.unread_causes[..], &d.unread_ids[..]));
    }
    if let Some(x) = &report.cross_repo_drift {
        let groups = x.groups.iter();
        buckets.extend(groups.map(|g| (g.unread, &g.unread_causes[..], &g.unread_ids[..])));
    }
    let total: i128 = buckets.iter().map(|b| i128::from(b.0)).sum();
    if total < 1 {
        return Ok(None);
    }
    let count = i64::try_from(total).map_err(|_| Error::NotPorted)?;
    let mut causes: BTreeMap<&[u32], i128> = BTreeMap::new();
    let mut ids: Vec<PyStr> = Vec::new();
    for (_, bucket_causes, bucket_ids) in &buckets {
        for (cause, n) in bucket_causes.iter() {
            *causes.entry(cause).or_insert(0) += i128::from(*n);
        }
        for id in bucket_ids.iter() {
            if ids.len() == RECOMMENDATION_ROW_CAP {
                break;
            }
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
    }
    let mut named = PyStr::new();
    for (i, (cause, n)) in causes.iter().enumerate() {
        if i > 0 {
            named.extend(unicode::cps(", "));
        }
        named.extend_from_slice(cause);
        named.extend(unicode::cps(&format!(" {n}")));
    }
    let remedies: Vec<&str> = causes.keys().filter_map(|c| remedy(c)).collect();
    let mut summary = unicode::cps(&format!("{count} memories' commit history was not read ("));
    summary.extend(named);
    summary.extend(unicode::cps(
        "), so the commits since their verify are unknown and none reads as caught up.",
    ));
    let mut action =
        "Spot-check a claim of each, then memory_verify(id, verified_paths=[...]) stamps HEAD"
            .to_owned();
    if !remedies.is_empty() {
        action.push_str("; ");
        action.push_str(&remedies.join("; "));
    }
    action.push('.');
    Ok(Some(recommendation(
        "spot_check_unread",
        summary,
        &action,
        count,
        ids,
    )))
}

/// `_compute_recommendations`: [`recommend_from_buckets`], then
/// [`recommend_from_drift_and_scopes`], so the kinds come in the order of
/// `RECOMMENDATION_KINDS`. Declined ([`Error::NotPorted`]) only where the
/// unread total passes `i64`.
pub fn compute_recommendations(report: &HealthReport) -> Result<Vec<Recommendation>, Error> {
    let mut out = recommend_from_buckets(report);
    out.extend(recommend_from_drift_and_scopes(report)?);
    Ok(out)
}
