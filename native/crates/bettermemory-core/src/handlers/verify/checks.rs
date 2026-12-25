//! The checks `memory_verify` runs between its snapshot and its stamp
//! (unit h_verify-2b of `handlers/verify.py`): `_verify_read_site`
//! (451-487), `_refuse_unseen_attestations` (490-555), `_verify_claims`
//! (558-596) and `_verified_head` (599-639).
//!
//! Every effect is an argument, as in the gates of unit h_verify-1 they
//! stand on. The store's `has_home`, `request_cwd`, `caller_anchoring`,
//! `Anchoring.for_record`, `_worktree_root_is_live`,
//! `unverifiable_attestations`, `record_paths`, `_validate_declared_claims`
//! and `origin.head_sha` are closures, each called where the reference
//! calls it and not otherwise; `_refuse_stale_stored_claims` is a closure
//! too, which a caller binds to [`refuse_stale_stored_claims`]
//! (`super`). The anchoring and the anchor are the caller's own types
//! (`A`, `S`), read through closures for the two things these checks ask
//! of them.

use super::{
    record_root, refuse_unverifiable_stored_attestations, within, AnchorFacts, Machine, ReadAt,
    Refused,
};
use crate::fsdata::Fs;
use crate::pyvalue::PyStr;
use crate::unicode::cps;

/// The `surface` `_verify_claims` names to `_validate_declared_claims`.
pub const SURFACE: &str = "memory_verify";

/// `anchoring.for_record(memory_id, origin_root=...)`, given the anchoring
/// and the origin root.
pub type ForRecord<'a, A, S> = &'a mut dyn FnMut(&mut A, Option<&[u32]>) -> Option<S>;

/// `unverifiable_attestations(entries, anchor=... | worktree_root=...)`,
/// its `stored=True` the last argument.
pub type Unverifiable<'a> = &'a mut dyn FnMut(&[PyStr], ReadAt<'_>, bool) -> Vec<PyStr>;

/// What `_verify_read_site` answers but for the caller, which the
/// anchoring `A` carries (`caller_anchoring`'s pair).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadSite<A, S> {
    pub origin_root: Option<PyStr>,
    pub anchoring: Option<A>,
    pub anchor: Option<S>,
    pub live_root: Option<PyStr>,
}

/// The effects of [`verify_read_site`], in the order the reference first
/// reaches them.
pub struct SiteEffects<'a, A, S> {
    /// `has_home(deps.store, memory_id)`.
    pub has_home: &'a mut dyn FnMut() -> bool,
    /// `request_cwd()`.
    pub request_cwd: &'a mut dyn FnMut() -> Option<PyStr>,
    /// `caller_anchoring(deps.store, deps.config)`.
    pub caller_anchoring: &'a mut dyn FnMut() -> A,
    /// `anchoring.for_record(memory_id, origin_root=...)`.
    pub for_record: ForRecord<'a, A, S>,
    /// `anchor.root`.
    pub anchor_root: &'a dyn Fn(&S) -> Option<PyStr>,
    /// `_worktree_root_is_live(origin_root)`.
    pub root_is_live: &'a mut dyn FnMut(&[u32]) -> bool,
}

/// `_verify_read_site(deps, memory_id, snapshot)`. `origin` is whether
/// the snapshot has an origin, `worktree_root` its `worktree_root` (None
/// without an origin).
pub fn verify_read_site<F: Fs + ?Sized, A, S>(
    m: &Machine<'_, F>,
    worktree_root: Option<&[u32]>,
    fx: SiteEffects<'_, A, S>,
) -> Result<ReadSite<A, S>, Refused> {
    let homed = (fx.has_home)();
    // `_record_root(snapshot, None)`: the recorded worktree.
    let origin_root = if homed {
        None
    } else {
        worktree_root.map(<[u32]>::to_vec)
    };
    let resolve = homed || {
        let cwd = (fx.request_cwd)();
        within(m, cwd.as_deref(), origin_root.as_deref())?
    };
    let mut anchoring = resolve.then(|| (fx.caller_anchoring)());
    let anchor = match anchoring.as_mut() {
        Some(a) => (fx.for_record)(a, worktree_root),
        None => None,
    };
    let live_root = match &anchor {
        Some(anchor) => (fx.anchor_root)(anchor),
        None => match &origin_root {
            Some(root) if (fx.root_is_live)(root) => Some(root.clone()),
            _ => None,
        },
    };
    Ok(ReadSite {
        origin_root,
        anchoring,
        anchor,
        live_root,
    })
}

/// `_refuse_unseen_attestations(verified_paths, snapshot, origin_root,
/// anchor, live_root)`. `record_paths` is `record_paths(snapshot)`, read
/// only where no list was passed; `unverifiable(entries, at, stored)` is
/// `unverifiable_attestations` with `anchor=` or `worktree_root=`, its
/// `stored=True` the last argument.
pub fn refuse_unseen_attestations<F: Fs + ?Sized>(
    m: &Machine<'_, F>,
    verified_paths: Option<&[PyStr]>,
    record_paths: impl FnOnce() -> Vec<PyStr>,
    origin_root: Option<&[u32]>,
    anchor: Option<&AnchorFacts>,
    live_root: Option<&[u32]>,
    unverifiable: Unverifiable<'_>,
) -> Result<(), Refused> {
    match verified_paths {
        Some(paths) if !paths.is_empty() => {
            let at = match anchor {
                Some(anchor) => ReadAt::Anchor(anchor),
                None => ReadAt::WorktreeRoot(live_root),
            };
            let unseen = unverifiable(paths, at, false);
            if unseen.is_empty() {
                return Ok(());
            }
            let mut msg = cps(&format!(
                "cannot attest {} path(s) that do not exist on this machine: ",
                unseen.len()
            ));
            for (i, path) in unseen.iter().enumerate() {
                if i > 0 {
                    msg.extend(cps(", "));
                }
                msg.extend_from_slice(path);
            }
            msg.extend(cps(
                ". Attest only paths you actually checked here; if a path is intentionally absent, pass it as verified_absent_paths instead.",
            ));
            Err(Refused::ValueError(msg))
        }
        Some(_) => Ok(()),
        None => {
            let stored = record_paths();
            if stored.is_empty() {
                return Ok(());
            }
            refuse_unverifiable_stored_attestations(
                m,
                &stored,
                origin_root,
                anchor,
                |entries, at| unverifiable(entries, at, true),
            )
        }
    }
}

/// What `_verify_claims` reads of a `ClaimAnchor`: `declared_root` and
/// `rule`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declared {
    pub declared_root: Option<PyStr>,
    pub rule: PyStr,
}

/// `_verify_claims(claims, snapshot, origin_root, anchor)`: the claims to
/// store. `validate(claims, worktree_root, anchor_rule)` is
/// `_validate_declared_claims` with `surface=`[`SURFACE`];
/// `stored_claims` is whether `snapshot.claims` holds any, and `stale`
/// `_refuse_stale_stored_claims(snapshot.claims, origin_root,
/// anchor=anchor)`.
pub fn verify_claims(
    claims: Option<&[PyStr]>,
    stored_claims: bool,
    origin_root: Option<&[u32]>,
    anchor: Option<&Declared>,
    validate: impl FnOnce(&[PyStr], Option<&[u32]>, Option<&[u32]>) -> Result<Vec<PyStr>, Refused>,
    stale: impl FnOnce() -> Result<(), Refused>,
) -> Result<Option<Vec<PyStr>>, Refused> {
    match claims {
        Some([]) => Ok(Some(Vec::new())),
        Some(claims) => {
            let (root, rule) = match anchor {
                Some(a) => (a.declared_root.as_deref(), Some(a.rule.as_slice())),
                None => (origin_root, None),
            };
            validate(claims, root, rule).map(Some)
        }
        None => {
            if stored_claims {
                stale()?;
            }
            Ok(None)
        }
    }
}

/// The two fields of the snapshot's origin `_verified_head` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OriginFacts<'a> {
    /// `origin.repo is not None`.
    pub repo: bool,
    pub worktree_root: Option<&'a [u32]>,
}

/// `_verified_head(snapshot, anchoring, anchor, origin_root)`: the HEAD
/// the stamp names. `origin` is None for a snapshot without one;
/// `for_record` is `anchoring.for_record(snapshot.id)` (None for no
/// anchoring), asked only by `_record_root` for a record that recorded no
/// worktree; `head_sha(root)` is `origin.head_sha(Path(root))`.
pub fn verified_head(
    origin: Option<OriginFacts<'_>>,
    record_id: &[u32],
    for_record: Option<impl FnOnce(&[u32]) -> Option<AnchorFacts>>,
    anchor: Option<&AnchorFacts>,
    origin_root: Option<&[u32]>,
    root_is_live: impl FnOnce(&[u32]) -> bool,
    head_sha: impl FnOnce(&[u32]) -> Option<PyStr>,
) -> Option<PyStr> {
    let names_a_tree = |o: &OriginFacts<'_>| o.repo || o.worktree_root.is_some();
    if let Some(anchor) = anchor {
        if !anchor.convicting {
            return None;
        }
        let root = anchor.root.as_deref()?;
        let origin = origin.filter(names_a_tree)?;
        record_root(origin.worktree_root, record_id, for_record)?;
        return head_sha(root);
    }
    let root = origin_root?;
    origin.filter(names_a_tree)?;
    if !root_is_live(root) {
        return None;
    }
    head_sha(root)
}
