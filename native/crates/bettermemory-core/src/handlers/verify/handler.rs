//! `memory_verify` (`handlers/verify.py` 783-885), unit h_verify-2d: the
//! handler's own body, the order of its steps and what each is given.
//!
//! Every step is a method of [`Steps`], which a caller binds to the
//! units that port it (`use_tokens::advance_turn`, `check_verify_args`,
//! `record_reads::load_one`, [`checks`](super::checks),
//! `attestation_paths::compile_targets`, `refuse_evidence_free_stamp`,
//! `symbols::check_symbol_citations`, [`stamp`](super::stamp) and
//! [`respond`](super::respond)). The body here is what the reference's
//! body is: the order, the root the targets are compiled at, the checked
//! paths, the three evidence flags and when `record_paths` is read for
//! them, and the stale answer returned in place of the response. The
//! first error ends the call.

use super::Arg;
use crate::attestation_paths::{Mode, Targets};
use crate::handler_claims::CLAIMS_TYPE_REFUSAL;
use crate::pyvalue::{PyStr, PyValue};
use crate::unicode::cps;

/// The ValueError for a `path_mode` that is none of the three.
pub const PATH_MODE_REFUSAL: &str = "path_mode must be auto, literal or reference";

/// The tool's arguments after its id: each list None where not passed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Args<'a> {
    pub note: Option<&'a [u32]>,
    pub verified_paths: Option<&'a [PyStr]>,
    pub verified_commits: Option<&'a [PyStr]>,
    pub verified_versions: Option<&'a [PyStr]>,
    pub verified_absent_paths: Option<&'a [PyStr]>,
    pub claims: Option<&'a [PyStr]>,
    /// `path_mode` as it came; `auto` where not passed.
    pub path_mode: &'a [u32],
}

/// What `_verify_read_site` answers.
pub struct Site<A, C, S> {
    pub origin_root: Option<PyStr>,
    pub anchoring: Option<A>,
    pub caller: Option<C>,
    pub anchor: Option<S>,
    pub live_root: Option<PyStr>,
}

/// What the stamp is given past the snapshot.
pub struct Stamp<'a, A, C, S> {
    pub caller: Option<C>,
    pub anchoring: Option<&'a A>,
    pub anchor: Option<&'a S>,
    pub live_root: Option<&'a [u32]>,
    pub verified_paths: Option<Vec<PyStr>>,
    pub verified_commits: Option<&'a [PyStr]>,
    pub verified_versions: Option<&'a [PyStr]>,
    pub verified_absent_paths: Option<Vec<PyStr>>,
    pub verified_path_targets: Option<Targets>,
    pub verified_absent_path_targets: Option<Targets>,
    pub claims: Option<Vec<PyStr>>,
    pub verified_head: Option<PyStr>,
}

/// `_stamp_or_stale`'s answer: the stamped record, or the stale payload.
pub enum Outcome<M> {
    Stamped(M),
    Stale(PyValue),
}

/// The three evidence flags of `_refuse_evidence_free_stamp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub attests_paths: bool,
    pub attests_absence: bool,
    pub declares_claims: bool,
}

/// The handler's steps, each named for what the reference calls.
pub trait Steps {
    /// The snapshot, the anchoring, the caller, the anchor, the symbol
    /// report and the stamped record, as the bound units hold them.
    type Snapshot;
    type Anchoring;
    type Caller;
    type Anchor;
    type Symbols;
    type Stamped;
    /// What a step raises; a [`Refusal`] is the handler's own ValueError.
    type Error: From<Refusal>;

    /// `deps.sessions.for_request(ctx)` and `_advance_turn(state,
    /// deps.recorder)`.
    fn advance_turn(&mut self) -> Result<(), Self::Error>;
    /// `_check_verify_args(note, verified_paths, verified_commits,
    /// verified_versions, verified_absent_paths)`: the note and the four
    /// lists in that order, each absent, of its type or of another
    /// (which it refuses).
    fn check_args(
        &mut self,
        note: Arg<&[u32]>,
        lists: [Arg<&[PyStr]>; 4],
    ) -> Result<(), Self::Error>;
    /// `_load_verify_snapshot(deps, id)`.
    fn load(&mut self, id: &[u32]) -> Result<Self::Snapshot, Self::Error>;
    /// `_verify_read_site(deps, id, snapshot)`.
    #[allow(clippy::type_complexity)]
    fn read_site(
        &mut self,
        id: &[u32],
        snapshot: &Self::Snapshot,
    ) -> Result<Site<Self::Anchoring, Self::Caller, Self::Anchor>, Self::Error>;
    /// `anchor.root`.
    fn anchor_root(&self, anchor: &Self::Anchor) -> Option<PyStr>;
    /// `compile_targets(values, root=root, mode=mode, absent=absent)`.
    fn compile_targets(
        &mut self,
        values: &[PyStr],
        root: Option<&[u32]>,
        mode: Mode,
        absent: bool,
    ) -> Result<(Vec<PyStr>, Targets), Self::Error>;
    /// `_refuse_unseen_attestations(checked_paths, snapshot, origin_root,
    /// anchor, live_root)`.
    fn refuse_unseen(
        &mut self,
        checked_paths: Option<&[PyStr]>,
        snapshot: &Self::Snapshot,
        origin_root: Option<&[u32]>,
        anchor: Option<&Self::Anchor>,
        live_root: Option<&[u32]>,
    ) -> Result<(), Self::Error>;
    /// `_verify_claims(claims, snapshot, origin_root, anchor)`.
    fn verify_claims(
        &mut self,
        claims: Option<&[PyStr]>,
        snapshot: &Self::Snapshot,
        origin_root: Option<&[u32]>,
        anchor: Option<&Self::Anchor>,
    ) -> Result<Option<Vec<PyStr>>, Self::Error>;
    /// `bool(record_paths(snapshot, absent=absent))`.
    fn stores_paths(
        &mut self,
        snapshot: &Self::Snapshot,
        absent: bool,
    ) -> Result<bool, Self::Error>;
    /// `bool(snapshot.claims)`.
    fn stores_claims(&mut self, snapshot: &Self::Snapshot) -> bool;
    /// `_refuse_evidence_free_stamp(id, snapshot.body, origin_root, ...,
    /// anchor=anchor)`.
    fn refuse_evidence_free(
        &mut self,
        id: &[u32],
        snapshot: &Self::Snapshot,
        origin_root: Option<&[u32]>,
        evidence: Evidence,
        anchor: Option<&Self::Anchor>,
    ) -> Result<(), Self::Error>;
    /// `check_symbol_citations(snapshot.body, worktree_root=origin_root,
    /// anchor=anchor)`.
    fn symbols(
        &mut self,
        snapshot: &Self::Snapshot,
        origin_root: Option<&[u32]>,
        anchor: Option<&Self::Anchor>,
    ) -> Result<Self::Symbols, Self::Error>;
    /// `_verified_head(snapshot, anchoring, anchor, origin_root)`.
    fn verified_head(
        &mut self,
        snapshot: &Self::Snapshot,
        anchoring: Option<&Self::Anchoring>,
        anchor: Option<&Self::Anchor>,
        origin_root: Option<&[u32]>,
    ) -> Result<Option<PyStr>, Self::Error>;
    /// `_stamp_or_stale(deps, id, caller, snapshot, ...)`.
    fn stamp_or_stale(
        &mut self,
        id: &[u32],
        snapshot: &Self::Snapshot,
        stamp: Stamp<'_, Self::Anchoring, Self::Caller, Self::Anchor>,
    ) -> Result<Outcome<Self::Stamped>, Self::Error>;
    /// `_verify_response(deps, stamped, note, symbol_drift)`.
    fn respond(
        &mut self,
        stamped: Self::Stamped,
        note: Option<&[u32]>,
        symbols: Self::Symbols,
    ) -> Result<PyValue, Self::Error>;
}

/// The handler's own ValueError: its message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal(pub PyStr);

fn mode_of(text: &[u32]) -> Option<Mode> {
    [
        ("auto", Mode::Auto),
        ("literal", Mode::Literal),
        ("reference", Mode::Reference),
    ]
    .into_iter()
    .find_map(|(name, mode)| (text == cps(name).as_slice()).then_some(mode))
}

/// `memory_verify(deps, id, note, verified_paths, verified_commits,
/// verified_versions, verified_absent_paths, claims, ctx, path_mode)`:
/// the response, or the stale payload.
pub fn memory_verify<T: Steps>(
    steps: &mut T,
    id: &[u32],
    args: Args<'_>,
) -> Result<PyValue, T::Error> {
    fn arg<T>(value: Option<T>) -> Arg<T> {
        value.map_or(Arg::Absent, Arg::Given)
    }
    steps.advance_turn()?;
    steps.check_args(
        arg(args.note),
        [
            arg(args.verified_paths),
            arg(args.verified_commits),
            arg(args.verified_versions),
            arg(args.verified_absent_paths),
        ],
    )?;
    checked(steps, id, args, false, None)
}

/// `memory_verify` from `_load_verify_snapshot` on, its arguments past
/// `_check_verify_args`. `claims_mistyped`: `claims` was given as
/// something `_validate_declared_claims` refuses for its type (a value
/// that is true and no list of `str`), which it does where the claims
/// step runs; `args.claims` is then not read. `found`: the snapshot
/// `memory_confirm` read its lists from, so they are not read again and an
/// edit in between is stale.
pub(super) fn checked<T: Steps>(
    steps: &mut T,
    id: &[u32],
    args: Args<'_>,
    claims_mistyped: bool,
    found: Option<T::Snapshot>,
) -> Result<PyValue, T::Error> {
    let confirms = found.is_some();
    let snapshot = match found {
        Some(snapshot) => snapshot,
        None => steps.load(id)?,
    };
    let site = steps.read_site(id, &snapshot)?;
    let Some(mode) = mode_of(args.path_mode) else {
        return Err(Refusal(cps(PATH_MODE_REFUSAL)).into());
    };
    let origin_root = site.origin_root.as_deref();
    let live_root = site.live_root.as_deref();
    let anchor = site.anchor.as_ref();
    let target_root = match anchor {
        Some(anchor) => steps.anchor_root(anchor),
        None => site.live_root.clone(),
    };
    let (legacy_paths, path_targets) = match args.verified_paths {
        Some(paths) => {
            let (legacy, targets) =
                steps.compile_targets(paths, target_root.as_deref(), mode, false)?;
            (Some(legacy), Some(targets))
        }
        None => (None, None),
    };
    let (legacy_absent, absent_targets) = match args.verified_absent_paths {
        Some(paths) => {
            let (legacy, targets) =
                steps.compile_targets(paths, target_root.as_deref(), mode, true)?;
            (Some(legacy), Some(targets))
        }
        None => (None, None),
    };
    let checked_paths: Option<Vec<PyStr>> = path_targets
        .as_ref()
        .map(|targets| targets.iter().filter_map(|(_, t)| t.clone()).collect());
    if !confirms {
        steps.refuse_unseen(
            checked_paths.as_deref(),
            &snapshot,
            origin_root,
            anchor,
            live_root,
        )?;
    }
    if claims_mistyped {
        return Err(Refusal(cps(CLAIMS_TYPE_REFUSAL)).into());
    }
    let claims = steps.verify_claims(args.claims, &snapshot, origin_root, anchor)?;
    let attests_paths = match args.verified_paths {
        Some(paths) => !paths.is_empty(),
        None => steps.stores_paths(&snapshot, false)?,
    };
    let attests_absence = match args.verified_absent_paths {
        Some(paths) => !paths.is_empty(),
        None => steps.stores_paths(&snapshot, true)?,
    };
    let declares_claims = match args.claims {
        Some(claims) => !claims.is_empty(),
        None => steps.stores_claims(&snapshot),
    };
    steps.refuse_evidence_free(
        id,
        &snapshot,
        origin_root,
        Evidence {
            attests_paths,
            attests_absence,
            declares_claims,
        },
        anchor,
    )?;
    let symbols = steps.symbols(&snapshot, origin_root, anchor)?;
    let verified_head =
        steps.verified_head(&snapshot, site.anchoring.as_ref(), anchor, origin_root)?;
    let outcome = steps.stamp_or_stale(
        id,
        &snapshot,
        Stamp {
            caller: site.caller,
            anchoring: site.anchoring.as_ref(),
            anchor,
            live_root,
            verified_paths: legacy_paths,
            verified_commits: args.verified_commits,
            verified_versions: args.verified_versions,
            verified_absent_paths: legacy_absent,
            verified_path_targets: path_targets,
            verified_absent_path_targets: absent_targets,
            claims,
            verified_head,
        },
    )?;
    match outcome {
        Outcome::Stale(payload) => Ok(payload),
        Outcome::Stamped(stamped) => steps.respond(stamped, args.note, symbols),
    }
}
