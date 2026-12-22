//! `handlers/restore.py`: `memory_restore` over a live call, and the trust
//! check a restored record's fields pass first (`trust_strip_for`).

use std::cell::RefCell;

use crate::attestation_paths::{unverifiable_inputs, Paths, Record};
use crate::claims::claim_reason_is_indeterminate;
use crate::claims::literal::load_claims;
use crate::claims::oracle::check_claim;
use crate::git_read_budget::Scope;
use crate::live::caller::settled;
use crate::live::drift::LivePaths;
use crate::live::{dict, failure, host, not_ported, spelled, texts, Call};
use crate::origin_capture::std_getcwd;
use crate::pysyntax::names::ParsedModules;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::{LinkType, Memory, Tombstone};
use crate::request_caller::has_home;
use crate::response_write::{committed, CommittedExtras};
use crate::store::record_reads::ReadError;
use crate::store::tombstone_reads::{get_tombstone, load_tombstone, tombstone_links};
use crate::store::writers::{RecordWriteError, Relink, Trim};
use crate::symbols;
use crate::tool_handlers::Failure;
use crate::unicode::{cps, to_string};
use crate::verify_anchoring::anchor::ClaimAnchor;
use crate::verify_anchoring::detect::DriftError;

/// `_TRUST_STRIPPED_HINT`.
const TRUST_STRIPPED_HINT: &str = "The record came back without the trust it could not prove: the \
listed claims the origin tree now contradicts and the attested paths that no longer exist were \
dropped, and the verification stamp cleared with them. memory_update the body where it drifted, \
then memory_verify with fresh claims and attestations.";

/// `TrustStrip`: what a restore leaves behind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrustStrip {
    pub claims: Vec<PyStr>,
    pub verified_paths: Vec<PyStr>,
    /// The stamp's commit anchor, which clears no stamp.
    pub verified_head: bool,
}

impl TrustStrip {
    /// Whether the verification stamp goes too.
    pub fn any(&self) -> bool {
        !self.claims.is_empty() || !self.verified_paths.is_empty()
    }

    /// Whether the response says so.
    pub fn reported(&self) -> bool {
        self.any() || self.verified_head
    }

    /// `to_dict()`.
    pub fn to_dict(&self) -> PyValue {
        dict(vec![
            ("claims", texts(&self.claims)),
            ("verified_paths", texts(&self.verified_paths)),
            ("verification_cleared", PyValue::Bool(self.any())),
            ("verified_head_dropped", PyValue::Bool(self.verified_head)),
        ])
    }

    /// `event_fields()`: nothing where nothing was stripped.
    pub fn event_fields(&self) -> Vec<(&'static str, PyValue)> {
        let mut out = Vec::new();
        if !self.claims.is_empty() {
            out.push(("claims_dropped", texts(&self.claims)));
        }
        if !self.verified_paths.is_empty() {
            out.push(("attestations_dropped", texts(&self.verified_paths)));
        }
        if self.any() {
            out.push(("verification_cleared", PyValue::Bool(true)));
        }
        if self.verified_head {
            out.push(("verified_head_dropped", PyValue::Bool(true)));
        }
        out
    }
}

/// The stored claims the tree at `root` contradicts; one it could not read
/// stays, as one no parser reads does.
fn contradicted(claims: &[PyStr], root: &[u32]) -> Result<Vec<PyStr>, Failure> {
    let cwd = std_getcwd()
        .as_deref()
        .and_then(crate::gitfile_rule::follow::fsencode)
        .unwrap_or_else(|| b"/".to_vec());
    let machine = symbols::Machine {
        fs: &crate::fsdata::StdFs,
        flavour: host::FLAVOUR,
        cwd: &cwd,
    };
    let modules = ParsedModules::default();
    let declined = || not_ported("checking a stored claim");
    let mut out = Vec::new();
    for raw in claims {
        let parsed = load_claims(&[PyValue::Str(raw.clone())]).map_err(|_| declined())?;
        let Some(claim) = parsed.first() else {
            continue;
        };
        let reason = check_claim(claim, root, &machine, &modules).map_err(|_| declined())?;
        if modules.declined() {
            return Err(declined());
        }
        if reason.is_some_and(|r| !claim_reason_is_indeterminate(&r)) {
            out.push(raw.clone());
        }
    }
    Ok(out)
}

/// `trust_strip_for(tombstone, anchoring)`, the record's anchor given
/// where it has a home: each field judged there (`_anchored_strip`), else
/// at the recorded worktree where that is live.
fn trust_strip_for(
    call: Call<'_>,
    tombstone: &Tombstone,
    anchor: Option<&ClaimAnchor>,
) -> Result<TrustStrip, Failure> {
    let fields = &tombstone.fields;
    let recorded = fields
        .origin
        .as_ref()
        .and_then(|o| o.worktree_root.as_deref());
    let paths = LivePaths::new(std_getcwd());
    let raised: RefCell<Option<DriftError>> = RefCell::new(None);
    let record = Record {
        verified_paths: fields.verified_paths.clone(),
        verified_absent_paths: fields.verified_absent_paths.clone(),
        verified_path_targets: fields.verified_path_targets.clone(),
        verified_absent_path_targets: fields.verified_absent_path_targets.clone(),
    };
    let scope = Scope::default();
    let host = &call.tools.host;
    let (live_root, verified_paths) = host.with_drift_reads(&scope, &paths, |drift| {
        let live = recorded.filter(|root| {
            anchor.is_none()
                && drift.root_is_live(root).unwrap_or_else(|e| {
                    raised.borrow_mut().get_or_insert(e.into());
                    false
                })
        });
        let attests = !record.verified_paths.is_empty()
            || record
                .verified_path_targets
                .as_ref()
                .is_some_and(|t| !t.is_empty());
        let gone = if attests && raised.borrow().is_none() {
            unverifiable_inputs(&record, &mut |paths: &Paths| {
                drift
                    .unverifiable(paths, live, anchor, anchor.is_some())
                    .unwrap_or_else(|e| {
                        raised.borrow_mut().get_or_insert(e);
                        Vec::new()
                    })
            })
        } else {
            Vec::new()
        };
        (live, gone)
    });
    if let Some(e) = raised.into_inner() {
        return Err(failure::drift(e));
    }
    let read_at: Option<PyStr> = match anchor {
        Some(anchor) => anchor
            .root
            .as_deref()
            .filter(|_| anchor.convicting())
            .map(cps),
        None => live_root.map(<[u32]>::to_vec),
    };
    let claims = match &read_at {
        Some(root) if !fields.claims.is_empty() => contradicted(&fields.claims, root)?,
        _ => Vec::new(),
    };
    let head = fields.verified_head.as_deref();
    let counted_at = match (anchor, head) {
        (_, None) => None,
        (None, Some(_)) => read_at,
        (Some(anchor), Some(head)) => {
            let holds = host.anchor_host().holds_commit;
            let (root, rule) = anchor.commit_root(to_string(head).as_deref(), &*holds);
            root.filter(|_| rule == "home_checkout").map(|r| cps(&r))
        }
    };
    let verified_head = match (counted_at, head) {
        (Some(root), Some(head)) => host.commit_reachable(&scope, &root, head) == Some(false),
        _ => false,
    };
    Ok(TrustStrip {
        claims,
        verified_paths,
        verified_head,
    })
}

/// Whether the read found no such tombstone, which `restore_trimmed`
/// refuses in its own words.
fn absent(e: &ReadError) -> bool {
    matches!(
        e,
        ReadError::Raised {
            class: "NotFoundError" | "MemoryNotFoundError" | "NotTombstonedError",
            ..
        }
    )
}

/// `read` over the store, None where it finds no tombstone.
fn found<T>(read: Result<T, ReadError>) -> Result<Option<T>, Failure> {
    match read {
        Ok(value) => Ok(Some(value)),
        Err(e) if absent(&e) => Ok(None),
        Err(e) => Err(failure::read(e)),
    }
}

/// `restore_with_trust_check(store, memory_id, anchoring)`, a homed
/// record's anchoring resolved here.
fn restore_with_trust_check(call: Call<'_>, id: &PyStr) -> Result<(Memory, TrustStrip), Failure> {
    let binding = &call.deps.store.binding;
    let homed = binding
        .with_connection(|conn| has_home(conn, id))
        .map_err(failure::write)?;
    let resolved = match homed {
        true => Some(call.resolve_caller(&call.capture_origin()?)?),
        false => None,
    };
    let name = spelled(id);
    let strip = match found(binding.with_connection(|conn| load_tombstone(conn, id)))? {
        None => TrustStrip::default(),
        Some(tombstone) => {
            let anchor = match resolved {
                None => None,
                Some(mut resolved) => {
                    let root = tombstone.fields.origin.as_ref();
                    let root = root.and_then(|o| o.worktree_root.as_deref());
                    let anchor = resolved.anchoring.for_record_at(&name, root);
                    settled(&resolved.kept)?;
                    anchor
                }
            };
            trust_strip_for(call, &tombstone, anchor.as_ref())?
        }
    };
    let (claims, paths) = (texts(&strip.claims), texts(&strip.verified_paths));
    let (clear, head) = (
        PyValue::Bool(strip.any()),
        PyValue::Bool(strip.verified_head),
    );
    let strict = call.deps.config.get("security", "strict_provenance");
    let trim = Trim {
        drop_claims: Some(&claims),
        drop_verified_paths: Some(&paths),
        clear_verification: Some(&clear),
        drop_verified_head: Some(&head),
        session: None,
        relink: Relink {
            strict: strict.as_bool(),
            unaccounted: &[],
        },
    };
    let (memory, _) = binding
        .in_transaction(
            |tx| tx.restore_trimmed(&name, trim),
            |store, provider| {
                store
                    .restore_trimmed(provider, &name, trim)
                    .map(|done| (done.value, done.committed))
            },
        )
        .map_err(|e| not_restored(id, e))?;
    Ok((memory, strip))
}

/// An `OSError` as the ValueError that names the record; any other error
/// as the store raised it.
fn not_restored(id: &[u32], e: RecordWriteError) -> Failure {
    if e.class() != "OSError" {
        return failure::record_write(e);
    }
    let text = [
        cps("failed to restore memory "),
        id.to_vec(),
        cps(": "),
        e.text().unwrap_or_default(),
    ];
    Failure::Value(text.concat())
}

/// `memory_restore(deps, id, said=)`.
pub fn memory_restore(
    call: Call<'_>,
    id: &PyStr,
    said: Option<&PyStr>,
) -> Result<PyValue, Failure> {
    let state = call.state();
    call.advance(&state, None)?;
    let (binding, name) = (&call.deps.store.binding, spelled(id));
    let links = found(binding.with_connection(|conn| {
        get_tombstone(conn, &name)?;
        tombstone_links(conn, &name)
    }))?;
    // A record whose `supersedes` links name a standing record takes it
    // out of force again: that rests on the user's words.
    if let Some(links) = links {
        let targets: Vec<PyStr> = links
            .into_iter()
            .filter(|l| l.link_type == LinkType::Supersedes)
            .map(|l| l.target_id)
            .collect();
        if let Some(refusal) = call.guard_all("restore", &targets, said)? {
            call.record(
                "restore",
                vec![
                    ("id", PyValue::Str(id.clone())),
                    ("status", PyValue::str("refused_standing")),
                ],
            )?;
            return Ok(refusal);
        }
    }
    let (memory, strip) = restore_with_trust_check(call, id)?;
    let mut event = vec![
        ("id", PyValue::Str(memory.fields.id.clone())),
        ("scopes", texts(&memory.fields.scopes)),
    ];
    event.extend(strip.event_fields());
    call.record("restore", event)?;
    let mut response = committed(&memory, &CommittedExtras::default());
    if let PyValue::Dict(items) = &mut response {
        if strip.reported() {
            items.push((PyValue::str("trust_stripped"), strip.to_dict()));
        }
        if strip.any() {
            items.push((PyValue::str("hint"), PyValue::str(TRUST_STRIPPED_HINT)));
        }
    }
    call.with_held(response, &[spelled(&memory.fields.id)])
}
