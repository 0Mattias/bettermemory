//! The end of `memory_verify` over a real store (`handlers/verify.py`
//! 866-885, unit h_verify-2e): `_stamp_or_stale` whole and
//! `_verify_response` with its event recorded, from what the handler's
//! body holds when it reaches them.
//!
//! [`stamp_or_stale`] is `_stamp_or_stale` (642-714): `home_it` decided
//! from the anchor, the anchoring's `caller_root` and the live root
//! ([`home_it`]), the body's lists and target maps handed to
//! `Store.mark_verified` as the values it takes ([`Attested`]), and the
//! stamp under its `try` ([`stamp::stamp_or_stale`]). [`respond`] is
//! `_verify_response` (717-773): the event recorded, then the response.
//! The store is the [`MembershipBinding`] the handler and the caller's
//! model share; the recorder is a closure, as it is one for the stale
//! event.
//!
//! [`verify_claims`] is `_verify_claims` (558-596) over the tree, unit
//! h_verify-2f: `checks::verify_claims` with `_validate_declared_claims`
//! bound to `handler_claims`, `_refuse_stale_stored_claims` to the gate
//! of unit h_verify-1, and `check_claim` under both to `claims::oracle`.
//! The disk is the machine's [`Fs`]; the parsed module still comes
//! through `ModuleBindings`.
//!
//! [`symbol_drift`] is the handler's `check_symbol_citations(snapshot.body,
//! worktree_root=origin_root, anchor=anchor)` (862-864), unit h_verify-2g:
//! the parser of unit symbols-1b and the checker over the same disk, the
//! anchor read as its `root` and `convicting`.
//!
//! [`refuse_evidence_free`] is `_refuse_evidence_free_stamp` (220-285)
//! over the host, unit h_verify-2h: the gate of unit h_verify-1 with
//! `_worktree_root_is_live` and `detect_path_drift` bound to
//! [`HostDrift`].
//!
//! [`refuse_unseen`] is `_refuse_unseen_attestations` (490-555) over the
//! host, unit h_verify-2i: the gate of unit h_verify-2b with
//! `unverifiable_attestations` bound to [`HostDrift::unverifiable`].

use std::cell::{Cell, RefCell};

use super::checks::{self, refuse_unseen_attestations, Declared, SURFACE};
use super::handler::{Evidence, Refusal};
use super::respond::{home_it, verify_response, Stamped, Targets};
use super::stamp::{self, Attested, Catch, Homeless, Outcome};
use super::{
    refuse_evidence_free_stamp, refuse_stale_stored_claims, AnchorFacts, DriftLists, Machine,
    ReadAt as GateReadAt, Refused,
};
use crate::anchor_host::{ClaimRead, HostDrift};
use crate::attestation_paths::{Kind as PathsKind, Paths};
use crate::claims::oracle::{check_claim, ModuleBindings};
use crate::claims::{claim_reason_is_indeterminate, load_claims, Claim};
use crate::fsdata::{Fs, Kind};
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::follow::Records;
use crate::handler_claims::{validate_declared_claims, ClaimsError};
use crate::location_resolve::{Caller, CallerModel};
use crate::membership_lines::Raised;
use crate::pysyntax::literal::LiteralError;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Memory;
use crate::search::hit::Drift;
use crate::store::membership_binding::MembershipBinding;
use crate::store::write::WriteError;
use crate::store::writers::RecordWriteError;
use crate::symbols::extract::{check_body, BodyError};
use crate::symbols::{self, fsencode, ModuleNames, SymbolDriftReport};
use crate::unicode::cps;
use crate::use_tokens::Row;
use crate::verify_anchoring::anchor::ClaimAnchor;
use crate::verify_anchoring::detect::DriftError;
use crate::verify_anchoring::passes::ReadAnchor;

/// Where the record was read, as `_stamp_or_stale` asks it for `home_it`.
pub struct ReadAt<'a> {
    /// `anchor is not None`.
    pub anchor: bool,
    /// `anchoring.caller_root`, None for no anchoring; read only without
    /// an anchor.
    pub caller_root: Option<&'a mut dyn FnMut() -> Option<PyStr>>,
    pub live_root: Option<&'a [u32]>,
}

/// What `memory_verify` attests, as its body holds it: each None where
/// the tool's argument was not passed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Given<'a> {
    pub verified_paths: Option<&'a [PyStr]>,
    pub verified_commits: Option<&'a [PyStr]>,
    pub verified_versions: Option<&'a [PyStr]>,
    pub verified_absent_paths: Option<&'a [PyStr]>,
    pub verified_path_targets: Option<&'a Targets>,
    pub verified_absent_path_targets: Option<&'a Targets>,
    pub claims: Option<&'a [PyStr]>,
    pub verified_head: Option<&'a [u32]>,
}

fn list(values: &[PyStr]) -> PyValue {
    PyValue::List(values.iter().map(|v| PyValue::Str(v.clone())).collect())
}

fn map(targets: &Targets) -> PyValue {
    PyValue::Dict(
        targets
            .iter()
            .map(|(path, target)| {
                let target = target.clone().map_or(PyValue::None, PyValue::Str);
                (PyValue::Str(path.clone()), target)
            })
            .collect(),
    )
}

/// `_stamp_or_stale(deps, memory_id, caller, snapshot, anchoring=...,
/// anchor=..., live_root=..., ...)`: the stamped record or the stale
/// payload. `homeless` and `catch` are [`stamp::stamp_or_stale`]'s.
#[allow(clippy::too_many_arguments)]
pub fn stamp_or_stale<F, M, E>(
    m: &Machine<'_, F>,
    store: &MembershipBinding,
    memory_id: &[u32],
    caller: Option<&mut Caller<M>>,
    snapshot: &Memory,
    at: ReadAt<'_>,
    given: Given<'_>,
    homeless: Homeless<'_, M, E>,
    catch: Catch<'_, E>,
) -> Result<Outcome, E>
where
    F: Fs + ?Sized,
    M: CallerModel,
    E: From<RecordWriteError>
        + From<WriteError>
        + From<Raised>
        + From<M::Error>
        + From<Refusal>
        + From<Refused>,
{
    let home_it = home_it(m, at.anchor, at.caller_root, at.live_root)?;
    let values = [
        given.verified_paths.map(list),
        given.verified_commits.map(list),
        given.verified_versions.map(list),
        given.verified_absent_paths.map(list),
        given.verified_path_targets.map(map),
        given.verified_absent_path_targets.map(map),
        given.claims.map(list),
        given.verified_head.map(|h| PyValue::Str(h.to_vec())),
    ];
    let attested = Attested {
        verified_paths: values[0].as_ref(),
        verified_commits: values[1].as_ref(),
        verified_versions: values[2].as_ref(),
        verified_absent_paths: values[3].as_ref(),
        verified_path_targets: values[4].as_ref(),
        verified_absent_path_targets: values[5].as_ref(),
        claims: values[6].as_ref(),
        verified_head: values[7].as_ref(),
    };
    stamp::stamp_or_stale(
        store, memory_id, caller, snapshot, home_it, attested, homeless, catch,
    )
}

/// `_verify_response(deps, memory, note, symbol_drift)`: the event
/// recorded (`deps.recorder.record("verify", **event)`), then the
/// response.
pub fn respond<E>(
    stamped: &Memory,
    note: Option<&[u32]>,
    symbol_drift: &SymbolDriftReport,
    record: &mut dyn FnMut(Row) -> Result<(), E>,
) -> Result<PyValue, E> {
    let said = verify_response(Stamped::from(stamped), note, symbol_drift);
    record(said.event)?;
    Ok(said.response)
}

/// What [`verify_claims`] gives in place of the claims to store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimsStopped {
    /// The reference's ValueError, or the Windows decline.
    Refused(Refused),
    /// A claim's value needs a table the crate does not hold: the
    /// reference answers, the port cannot say how.
    Gap(LiteralError),
}

/// `_verify_claims(claims, snapshot, origin_root, anchor)` over the
/// machine's disk: the claims to store. `stored` is `snapshot.claims`.
///
/// Where the working directory cannot be read (`m.cwd` None), a relative
/// root is no directory and no claim resolves under it, as `os.stat` and
/// `Path.resolve` raise OSError there.
pub fn verify_claims<F, B>(
    m: &Machine<'_, F>,
    modules: &B,
    claims: Option<&[PyStr]>,
    stored: &[PyStr],
    origin_root: Option<&[u32]>,
    anchor: Option<&ClaimAnchor>,
) -> Result<Option<Vec<PyStr>>, ClaimsStopped>
where
    F: Fs + ?Sized,
    B: ModuleBindings + ?Sized,
{
    // A working directory holding a NUL resolves nothing: every relative
    // path under it raises ValueError, which each reader here catches as
    // it catches the OSError of a directory that is gone.
    let tree = symbols::Machine {
        fs: m.fs,
        flavour: m.flavour,
        cwd: m.cwd.unwrap_or(b"\0"),
    };
    let declined = Cell::new(false);
    let gap: RefCell<Option<LiteralError>> = RefCell::new(None);
    let oracle = |claim: &Claim, root: &[u32], annotated: bool| match check_claim(
        claim, root, &tree, modules, annotated,
    ) {
        Ok(reason) => reason,
        Err(symbols::Declined::NotPorted) => {
            declined.set(true);
            None
        }
    };
    let declaring = |claim: &Claim, root: &[u32]| oracle(claim, root, false);
    let stored_one = |claim: &Claim, root: &[u32]| oracle(claim, root, true);
    let isdir = |root: &[u32]| {
        let mut path = fsencode(root);
        if path.first() != Some(&b'/') {
            let Some(cwd) = m.cwd else { return false };
            let mut joined = cwd.to_vec();
            joined.push(b'/');
            joined.append(&mut path);
            path = joined;
        }
        m.fs.stat(&path).is_ok_and(|st| st.kind == Kind::Directory)
    };
    let facts = anchor.map(|a| AnchorFacts {
        root: a.root.as_deref().map(cps),
        convicting: a.convicting(),
    });
    let declared = anchor.map(|a| Declared {
        declared_root: a.declared_root().map(cps),
        rule: cps(&a.rule),
    });
    let out = checks::verify_claims(
        claims,
        !stored.is_empty(),
        origin_root,
        declared.as_ref(),
        |claims, root, rule| {
            validate_declared_claims(
                m.flavour, claims, root, SURFACE, rule, None, isdir, declaring,
            )
            .map_err(|e| match e {
                ClaimsError::Value(message) => Refused::ValueError(message),
                ClaimsError::NotPorted => Refused::NotPorted,
                ClaimsError::Gap(g) => {
                    *gap.borrow_mut() = Some(g);
                    Refused::NotPorted
                }
            })
        },
        || {
            refuse_stale_stored_claims(
                m,
                stored,
                origin_root,
                facts.as_ref(),
                |stored| {
                    let values: Vec<PyValue> =
                        stored.iter().map(|c| PyValue::Str(c.clone())).collect();
                    load_claims(&values).unwrap_or_else(|g| {
                        *gap.borrow_mut() = Some(g);
                        Vec::new()
                    })
                },
                |claim: &Claim, root: &[u32]| {
                    stored_one(claim, root).map(|reason| claim.in_refusal(&reason))
                },
                Claim::stated,
                claim_reason_is_indeterminate,
            )
        },
    );
    if let Some(g) = gap.take() {
        return Err(ClaimsStopped::Gap(g));
    }
    if declined.get() {
        return Err(ClaimsStopped::Refused(Refused::NotPorted));
    }
    out.map_err(ClaimsStopped::Refused)
}

/// `check_symbol_citations(snapshot.body, worktree_root=origin_root,
/// anchor=anchor)` over the machine's disk.
///
/// Where the working directory cannot be read (`m.cwd` None), a relative
/// root is not confirmed and the report is empty, as `Path.resolve`
/// raises OSError there.
pub fn symbol_drift<F, N>(
    m: &Machine<'_, F>,
    names: &N,
    body: &[u32],
    origin_root: Option<&[u32]>,
    anchor: Option<&ClaimAnchor>,
) -> Result<SymbolDriftReport, BodyError>
where
    F: Fs + ?Sized,
    N: ModuleNames + ?Sized,
{
    let tree = symbols::Machine {
        fs: m.fs,
        flavour: m.flavour,
        cwd: m.cwd.unwrap_or(b"\0"),
    };
    let anchor = anchor.map(|a| symbols::Anchor {
        root: a.root.as_deref().map(cps),
        convicting: a.convicting(),
    });
    check_body(body, origin_root, anchor.as_ref(), &tree, names)
}

/// What [`refuse_evidence_free`] or [`refuse_unseen`] gives in place of
/// letting the stamp go on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostStopped {
    /// The reference's ValueError, or the Windows decline of a
    /// suggestion's path.
    Refused(Refused),
    /// What `_worktree_root_is_live`, `detect_path_drift` or
    /// `unverifiable_attestations` raised, or its decline.
    Drift(DriftError),
}

/// `_refuse_evidence_free_stamp(id, snapshot.body, origin_root, ...,
/// anchor=anchor)` over the host `drift` reads, which is the disk `m`
/// names.
///
/// The gate's two readers answer plain values, so the first raise of
/// either is kept, nothing is read after it, and it is raised once the
/// gate returns: the gate writes nothing, so the class is the
/// reference's.
pub fn refuse_evidence_free<F, A, R>(
    m: &Machine<'_, F>,
    drift: &mut HostDrift<'_, F, A, R>,
    memory_id: &[u32],
    body: &[u32],
    origin_root: Option<&[u32]>,
    evidence: Evidence,
    anchor: Option<&ClaimAnchor>,
) -> Result<(), HostStopped>
where
    F: Fs,
    A: Answers + ?Sized,
    R: Records + ?Sized,
{
    let facts = anchor.map(|a| AnchorFacts {
        root: a.root.as_deref().map(cps),
        convicting: a.convicting(),
    });
    let raised: RefCell<Option<DriftError>> = RefCell::new(None);
    let paths = drift.paths;
    let drift = RefCell::new(drift);
    let none = Paths {
        kind: PathsKind::Plain,
        items: Vec::new(),
    };
    let texts = |list: Vec<String>| list.iter().map(|p| cps(p)).collect::<Vec<PyStr>>();
    let gate = refuse_evidence_free_stamp(
        m,
        memory_id,
        body,
        origin_root,
        evidence.attests_paths,
        evidence.attests_absence,
        evidence.declares_claims,
        facts.as_ref(),
        |root| match drift.borrow().root_is_live(root) {
            Ok(live) => live,
            Err(e) => {
                *raised.borrow_mut() = Some(DriftError::Raised(e));
                false
            }
        },
        |body, at| {
            if raised.borrow().is_some() {
                return DriftLists::default();
            }
            let read = anchor.map(|anchor| ClaimRead { anchor, paths });
            let (root, read) = match at {
                GateReadAt::Anchor(_) => (None, read.as_ref().map(|r| r as &dyn ReadAnchor)),
                GateReadAt::WorktreeRoot(root) => (root, None),
            };
            match drift.borrow_mut().detect(body, &none, &none, root, read) {
                Ok(report) => DriftLists {
                    checked: texts(report.checked),
                    missing: texts(report.missing),
                    expected_absent: texts(report.expected_absent),
                },
                Err(e) => {
                    *raised.borrow_mut() = Some(e);
                    DriftLists::default()
                }
            }
        },
    );
    if let Some(e) = raised.into_inner() {
        return Err(HostStopped::Drift(e));
    }
    gate.map_err(HostStopped::Refused)
}

/// `_refuse_unseen_attestations(checked_paths, snapshot, origin_root,
/// anchor, live_root)` over the host `drift` reads, which is the disk `m`
/// names. `checked_paths` is the handler's `LiteralPaths` of the targets
/// it compiled (None: no list passed); `stored` is
/// `record_paths(snapshot)`, read only where none was.
///
/// The first raise of `unverifiable_attestations` is kept and raised once
/// the gate returns, as [`refuse_evidence_free`] keeps its readers'.
pub fn refuse_unseen<F, A, R>(
    m: &Machine<'_, F>,
    drift: &mut HostDrift<'_, F, A, R>,
    checked_paths: Option<&[PyStr]>,
    stored: &Paths,
    origin_root: Option<&[u32]>,
    anchor: Option<&ClaimAnchor>,
    live_root: Option<&[u32]>,
) -> Result<(), HostStopped>
where
    F: Fs,
    A: Answers + ?Sized,
    R: Records + ?Sized,
{
    let facts = anchor.map(|a| AnchorFacts {
        root: a.root.as_deref().map(cps),
        convicting: a.convicting(),
    });
    let mut raised: Option<DriftError> = None;
    let gate = refuse_unseen_attestations(
        m,
        checked_paths,
        || stored.items.clone(),
        origin_root,
        facts.as_ref(),
        live_root,
        &mut |entries, at, of_record| {
            if raised.is_some() {
                return Vec::new();
            }
            let paths = Paths {
                kind: if of_record {
                    stored.kind
                } else {
                    PathsKind::Literal
                },
                items: entries.to_vec(),
            };
            let (root, anchor) = match at {
                GateReadAt::Anchor(_) => (None, anchor),
                GateReadAt::WorktreeRoot(root) => (root, None),
            };
            drift
                .unverifiable(&paths, root, anchor, of_record)
                .unwrap_or_else(|e| {
                    raised = Some(e);
                    Vec::new()
                })
        },
    );
    if let Some(e) = raised {
        return Err(HostStopped::Drift(e));
    }
    gate.map_err(HostStopped::Refused)
}
