//! Rungs 4 to 6 for a checkout seen for the first time
//! (`membership_resolve.py`): the choice among a silent join, a question
//! and a new project (`_first_sight`, 954-1064) and the silent join with
//! its re-key (`_join`, 1067-1144).
//!
//! Effects are arguments. `loc.history` is [`SightReads::history`], and
//! where it is an `IndependentReader` the same reader is
//! [`SightReads::git`]; the remote keys' iteration order and the
//! history's are the caller's, as the tally takes them. The rungs not
//! built here (`_ask`, `_new`, `_content_candidates`, `_observe` and
//! `_caller`) are the caller's [`SightRungs`].
//!
//! The most-specific rule may want git's reading of tied witnesses,
//! which runs outside the write transaction: that is
//! [`Sight::Need`], carried out of both functions whole. The caller
//! (`resolve`, `membership_resolve.py` 388) catches it, lets the
//! transaction roll back, has git read the commits, sets the model's
//! `ancestry` and resolves again. The model's own [`Error`] is unchanged.

use super::history::HistoryOrder;
use super::shared_heal::MembershipLog;
use super::vocab::{A, B, C, CONTENT_MAX, F, HISTORY, R, SILENT};
use super::{key_error, Error, Membership};
use crate::capture::location::Location;
use crate::membership_lines::{line_across_boundary, line_content_crowded, WORDS};
use crate::membership_records::records::{
    Checkout, HistoryReader, IndependentReader, NeedIndependent, Specific,
};
use crate::membership_records::same_number;
use crate::membership_resolve::tally::{strength, tally_in_order, unordered};
use crate::membership_rows::Tally;
use crate::pyvalue::{PyStr, PyValue};
use crate::store::caller::Resolution;
use crate::unicode::cps;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// `{project: codes}` in the order the reference's dict holds them.
pub type Witnesses = Vec<(PyStr, Vec<PyStr>)>;

/// What a sighting fails with: the model's error, or the git reading the
/// most-specific rule wants first (`NeedIndependent`).
#[derive(Clone, Debug, PartialEq)]
pub enum Sight<E> {
    Model(Error<E>),
    Need(NeedIndependent),
}

impl<E> From<Error<E>> for Sight<E> {
    fn from(e: Error<E>) -> Self {
        Sight::Model(e)
    }
}

pub type SightResult<T, E> = Result<T, Sight<E>>;

/// `_ask`'s arguments past the location (rung 5).
pub struct Ask<'a> {
    pub pids: &'a [PyStr],
    pub witnesses: &'a Witnesses,
    pub reason: &'a [u32],
    pub evidence: &'a [u32],
    pub enclosing: &'a [PyStr],
    pub tenant: Option<&'a [u32]>,
    pub lines: &'a [PyStr],
}

/// `_caller`'s arguments past the checkout and the location.
pub struct Call<'a> {
    pub rule: &'a [u32],
    pub outcome: &'a str,
    pub enclosing: &'a [PyStr],
    pub tenant: Option<&'a [u32]>,
    pub lines: &'a [PyStr],
    pub proposal: Option<&'a [u32]>,
    pub candidates: &'a [PyStr],
    pub witnesses: Option<&'a Witnesses>,
}

/// The rungs `_first_sight` and `_join` call that later units build:
/// each is given the model, as the reference's are its methods.
pub trait SightRungs<S: MembershipLog> {
    /// `_ask(loc, pids, witnesses, reason, evidence, enclosing, tenant, lines)`.
    fn ask(
        &mut self,
        m: &mut Membership<S>,
        loc: &Location,
        ask: Ask<'_>,
    ) -> SightResult<Resolution, S::Error>;
    /// `_new(loc, enclosing, tenant, lines, apart)` (rung 6).
    fn new_project(
        &mut self,
        m: &mut Membership<S>,
        loc: &Location,
        enclosing: &[PyStr],
        tenant: Option<&[u32]>,
        lines: &[PyStr],
        apart: &[PyStr],
    ) -> SightResult<Resolution, S::Error>;
    /// `_content_candidates(loc, tenant)`: project ids.
    fn content_candidates(
        &mut self,
        m: &mut Membership<S>,
        loc: &Location,
        tenant: Option<&[u32]>,
    ) -> SightResult<Vec<PyStr>, S::Error>;
    /// `_observe(k, loc, tenant, first=..., strict=...)`: the checkout and
    /// the lines the sighting adds.
    fn observe(
        &mut self,
        m: &mut Membership<S>,
        k: Checkout,
        loc: &Location,
        tenant: Option<&[u32]>,
        first: bool,
        strict: bool,
    ) -> SightResult<(Checkout, Vec<PyStr>), S::Error>;
    /// `_caller(k, loc, rule, outcome, enclosing, tenant, lines, ...)`.
    fn caller(
        &mut self,
        m: &mut Membership<S>,
        k: &Checkout,
        loc: &Location,
        call: Call<'_>,
    ) -> SightResult<Resolution, S::Error>;
}

/// What a first sighting reads past the store: `loc.history`, the same
/// reader where it can ask git, and the iteration orders of the
/// location's remote keys and of the history's sets.
pub struct SightReads<'a, E> {
    pub history: Option<&'a dyn HistoryReader<E>>,
    pub git: Option<&'a dyn IndependentReader<E>>,
    pub remote_order: &'a [PyStr],
    pub order: &'a HistoryOrder,
}

impl<E> Clone for SightReads<'_, E> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<E> Copy for SightReads<'_, E> {}

/// The arguments `_first_sight` passes on to `_join`.
struct Joining<'a> {
    witnesses: &'a Witnesses,
    enclosing: &'a [PyStr],
    tenant: Option<&'a [u32]>,
    lines: &'a [PyStr],
}

fn word(code: &[u32]) -> Option<&'static str> {
    WORDS.iter().find(|(k, _)| cps(k) == code).map(|(_, w)| *w)
}

/// `", ".join(WORDS[c] for c in codes if c in WORDS)`.
pub(crate) fn words<'a>(codes: impl IntoIterator<Item = &'a PyStr>) -> PyStr {
    let found: Vec<PyStr> = codes.into_iter().filter_map(|c| word(c)).map(cps).collect();
    found.join(cps(", ").as_slice())
}

fn joined(parts: &[PyStr], sep: &str) -> PyStr {
    parts.join(cps(sep).as_slice())
}

fn has(codes: &BTreeSet<PyStr>, code: &str) -> bool {
    codes.contains(&cps(code))
}

fn codes_of<'a>(t: &'a Tally, pid: &[u32]) -> Option<&'a BTreeSet<PyStr>> {
    t.cands
        .iter()
        .find(|(p, _)| p.as_slice() == pid)
        .map(|(_, c)| c)
}

fn opt(v: Option<&PyStr>) -> PyValue {
    v.map_or(PyValue::None, |s| PyValue::Str(s.clone()))
}

fn root_or_cwd(loc: &Location) -> &PyStr {
    match &loc.root {
        Some(r) if !r.is_empty() => r,
        _ => &loc.cwd,
    }
}

impl<S: MembershipLog> Membership<S> {
    /// `_first_sight(loc, enclosing, tenant, strict)` (954-1064): rungs 4
    /// to 6 for a checkout seen for the first time, and whether the token
    /// it carries was superseded.
    pub fn first_sight(
        &mut self,
        rungs: &mut dyn SightRungs<S>,
        loc: &Location,
        enclosing: &[PyStr],
        tenant: Option<&[u32]>,
        strict: bool,
        reads: SightReads<'_, S::Error>,
    ) -> SightResult<(Resolution, bool), S::Error> {
        let t = tally_in_order(
            self,
            loc,
            reads.history,
            tenant,
            &[],
            reads.remote_order,
            reads.order,
        )?;
        let mut lines: Vec<PyStr> = Vec::new();
        for pid in &t.superseded {
            self.event(
                "token_superseded",
                vec![
                    ("project", PyValue::Str(pid.clone())),
                    ("path", opt(loc.root.as_ref())),
                    ("evidence", PyValue::str("history disagrees")),
                ],
            )?;
        }
        let superseded = !t.superseded.is_empty() && loc.token.is_some();
        // Kept out by the boundary the repository's own file declares alone: a
        // join opens no other wall.
        let own = !t.dropped.is_empty() && self.declares_boundary(loc)?;
        let mut apart: Vec<PyStr> = Vec::new();
        let mut rest: Vec<PyStr> = Vec::new();
        for p in &t.dropped {
            if own && self.project(p)?.tenant.as_deref() == tenant {
                apart.push(p.clone());
            } else {
                rest.push(p.clone());
            }
        }
        for (pids, joins) in [(&rest, &[][..]), (&apart, &apart[..])] {
            if !pids.is_empty() {
                let mut named = Vec::with_capacity(pids.len());
                for p in pids {
                    named.push(self.name(p)?);
                }
                lines.push(line_across_boundary(root_or_cwd(loc), &named, joins));
            }
        }
        let mut witnesses: Witnesses = t
            .cands
            .iter()
            .map(|(p, c)| (p.clone(), c.iter().cloned().collect()))
            .collect();
        let history_held = |c: &BTreeSet<PyStr>| HISTORY.iter().any(|h| has(c, h));
        if let Some(first) = t.contradictions.first() {
            let mut pids: BTreeSet<PyStr> = t.contradictions.iter().map(|c| c.1.clone()).collect();
            pids.extend(
                t.cands
                    .iter()
                    .filter(|(_, c)| history_held(c))
                    .map(|(p, _)| p.clone()),
            );
            let pids: Vec<PyStr> = pids.into_iter().collect();
            let parts: Vec<PyStr> = t.contradictions.iter().map(|c| c.2.clone()).collect();
            let evidence = joined(&parts, "; ");
            let res = rungs.ask(
                self,
                loc,
                Ask {
                    pids: &pids,
                    witnesses: &witnesses,
                    reason: &first.0,
                    evidence: &evidence,
                    enclosing,
                    tenant,
                    lines: &lines,
                },
            )?;
            return Ok((res, superseded));
        }
        // The tally's projects are distinct: each one's place in it, so a
        // project's codes and strength are read as the reference's dicts do.
        let at: HashMap<&[u32], usize> = t
            .cands
            .iter()
            .enumerate()
            .map(|(i, (p, _))| (p.as_slice(), i))
            .collect();
        let mut strength_of: Vec<usize> = Vec::with_capacity(t.cands.len());
        for (p, c) in &t.cands {
            let codes: Vec<PyStr> = c.iter().cloned().collect();
            strength_of.push(strength(self, loc, p, &codes)?);
        }
        let level = |p: &[u32]| at.get(p).map_or(0, |&i| strength_of[i]);
        let codes = |p: &[u32]| &t.cands[at[p]].1;
        let mut strong: Vec<PyStr> = t
            .cands
            .iter()
            .zip(&strength_of)
            .filter(|(_, n)| **n >= 2)
            .map(|((p, _), _)| p.clone())
            .collect();
        if strict {
            strong.retain(|p| {
                let c = codes(p);
                !history_held(c) || has(c, F) || has(c, B) || has(c, A)
            });
        }
        // What 8.x left at the caller's own address against a project seen
        // here since: one at that address too goes first, one known to have
        // another address does not count, and of one that may be either
        // nothing says which of the two the caller is.
        let left_here: Vec<PyStr> = strong
            .iter()
            .filter(|p| has(codes(p), A))
            .cloned()
            .collect();
        let mut unsure = false;
        if !left_here.is_empty() {
            let keys = loc.main_keys();
            let mut taken = false;
            for (p, _) in &t.cands {
                if !left_here.contains(p) && self.at_address(p, &keys)? {
                    taken = true;
                    break;
                }
            }
            if taken {
                strong.retain(|p| !left_here.contains(p));
            } else {
                let mut kept = Vec::with_capacity(strong.len());
                for p in strong {
                    let shared = codes(&p)
                        .iter()
                        .all(|w| [R, C].iter().chain(&HISTORY).any(|h| *w == cps(h)));
                    let mut apart = !left_here.contains(&p) && shared;
                    if apart && !self.away_from(&p, &keys)? {
                        for left in &left_here {
                            if !self.told_apart_from(&p, left)? {
                                apart = false;
                                break;
                            }
                        }
                    }
                    if !apart {
                        kept.push(p);
                    }
                }
                strong = kept;
                unsure = strong.len() > 1;
            }
        }
        let mut unsettled: Option<Specific> = None;
        if strong.len() > 1 && !unsure {
            let top = strong.iter().map(|p| level(p)).max().unwrap_or(0);
            let mut best: Vec<PyStr> = strong.iter().filter(|p| level(p) == top).cloned().collect();
            if best.len() > 1 {
                let wanted: HashSet<&PyStr> = best.iter().collect();
                let held: BTreeMap<PyStr, BTreeSet<PyStr>> = t
                    .held
                    .iter()
                    .filter(|(p, _)| wanted.contains(p))
                    .map(|(p, c)| (p.clone(), c.clone()))
                    .collect();
                if held.len() == best.len() {
                    let spec = self.specific(reads.history, reads.git, &held)?;
                    best = spec.best.clone();
                    if best.len() > 1 && reads.history.is_some() {
                        unsettled = Some(spec);
                    }
                }
            }
            if best.len() == 1 {
                strong = best;
            }
        }
        if strong.len() == 1 {
            let joining = Joining {
                witnesses: &witnesses,
                enclosing,
                tenant,
                lines: &lines,
            };
            let res = self.join_in(rungs, loc, &strong[0], &t, joining)?;
            return Ok((res, superseded));
        }
        if strong.len() > 1 {
            strong.sort();
            let mut parts = Vec::with_capacity(strong.len());
            for p in &strong {
                let mut part = self.name(p)?;
                part.extend(cps(": "));
                part.extend(words(codes(p)));
                parts.push(part);
            }
            let mut evidence = joined(&parts, "; ");
            if let Some(spec) = &unsettled {
                let mut names = Vec::with_capacity(spec.best.len());
                for p in &spec.best {
                    names.push(self.name(p)?);
                }
                evidence.extend(cps("; "));
                evidence.extend(unordered(spec, &names));
            }
            let res = rungs.ask(
                self,
                loc,
                Ask {
                    pids: &strong,
                    witnesses: &witnesses,
                    reason: &cps("several_projects"),
                    evidence: &evidence,
                    enclosing,
                    tenant,
                    lines: &lines,
                },
            )?;
            return Ok((res, superseded));
        }
        let mut weak: Vec<PyStr> = t
            .cands
            .iter()
            .zip(&strength_of)
            .filter(|((_, c), n)| **n >= 1 || (strict && !c.is_empty()))
            .map(|((p, _), _)| p.clone())
            .collect();
        weak.sort();
        let mut content = if weak.is_empty() {
            rungs.content_candidates(self, loc, tenant)?
        } else {
            Vec::new()
        };
        if content.len() > CONTENT_MAX {
            lines.push(line_content_crowded(
                root_or_cwd(loc),
                content.len() as i64,
                CONTENT_MAX as i64,
            ));
            content = Vec::new();
        }
        if weak.is_empty() && content.is_empty() {
            let res = rungs.new_project(self, loc, enclosing, tenant, &lines, &apart)?;
            return Ok((res, superseded));
        }
        let pids = if weak.is_empty() { &content } else { &weak };
        // `witnesses.setdefault(p, []).append(C)`: the witnesses are the
        // tally's projects in its order, each at the place `at` gives.
        let mut placed: HashMap<PyStr, usize> = HashMap::new();
        for p in &content {
            let i = match at.get(p.as_slice()).or_else(|| placed.get(p)) {
                Some(&i) => i,
                None => {
                    witnesses.push((p.clone(), Vec::new()));
                    placed.insert(p.clone(), witnesses.len() - 1);
                    witnesses.len() - 1
                }
            };
            witnesses[i].1.push(cps(C));
        }
        let shown = |p: &[u32]| match at.get(p).or_else(|| placed.get(p)) {
            Some(&i) => words(&witnesses[i].1),
            None => Vec::new(),
        };
        let mut parts = Vec::with_capacity(pids.len());
        for p in pids {
            let mut part = self.name(p)?;
            part.extend(cps(": "));
            part.extend(shown(p));
            parts.push(part);
        }
        let mut evidence = joined(&parts, "; ");
        if pids.len() == 1 {
            evidence = shown(&pids[0]);
        }
        let mut reason = if weak.is_empty() {
            "content_only"
        } else {
            "one_witness"
        };
        if strict && pids.iter().any(|p| level(p) >= 2) {
            reason = "a3_history_join";
        }
        let res = rungs.ask(
            self,
            loc,
            Ask {
                pids,
                witnesses: &witnesses,
                reason: &cps(reason),
                evidence: &evidence,
                enclosing,
                tenant,
                lines: &lines,
            },
        )?;
        Ok((res, superseded))
    }

    /// `_join(loc, pid, t, witnesses, enclosing, tenant, lines)`
    /// (1067-1144): rung 4, joined silently; with B the recorded checkout
    /// is re-keyed to this object instead of a new one registered.
    #[allow(clippy::too_many_arguments)]
    pub fn join(
        &mut self,
        rungs: &mut dyn SightRungs<S>,
        loc: &Location,
        pid: &[u32],
        t: &Tally,
        witnesses: &Witnesses,
        enclosing: &[PyStr],
        tenant: Option<&[u32]>,
        lines: &[PyStr],
    ) -> SightResult<Resolution, S::Error> {
        let joining = Joining {
            witnesses,
            enclosing,
            tenant,
            lines,
        };
        self.join_in(rungs, loc, pid, t, joining)
    }

    fn join_in(
        &mut self,
        rungs: &mut dyn SightRungs<S>,
        loc: &Location,
        pid: &[u32],
        t: &Tally,
        j: Joining<'_>,
    ) -> SightResult<Resolution, S::Error> {
        let Some(codes) = codes_of(t, pid) else {
            return Err(Sight::Model(key_error::<(), S::Error>(pid).unwrap_err()));
        };
        let codes: Vec<PyStr> = codes
            .iter()
            .filter(|c| c.as_slice() != cps(C).as_slice())
            .cloned()
            .collect();
        let plus = joined(&codes, "+");
        let with = |head: &str| {
            let mut rule = cps(head);
            rule.extend_from_slice(&plus);
            rule
        };
        let rekey = t.rekey.iter().find(|(p, _)| p.as_slice() == pid);
        if let Some((_, kid)) = rekey.filter(|_| codes.contains(&cps(B))) {
            let k = self.checkout(kid)?;
            let old = k.object_key.clone();
            let (k, rule) = if same_number(old.as_ref(), loc.object_key.as_ref()) {
                (self.refresh_object(k, loc)?, with("same_object:"))
            } else {
                let key = |k: Option<&crate::capture::location::ObjectKey>| {
                    k.map_or(PyValue::None, super::ladder::key_dict)
                };
                self.event(
                    "checkout_rekeyed",
                    vec![
                        ("checkout", PyValue::Str(k.id.clone())),
                        ("path", opt(loc.root.as_ref())),
                        ("old_object", key(old.as_ref())),
                        ("new_object", key(loc.object_key.as_ref())),
                        (
                            "evidence",
                            PyValue::str("same path, its commits, its own object live nowhere"),
                        ),
                    ],
                )?;
                let kind = loc.kind.map_or_else(|| k.kind.clone(), |x| cps(x.as_str()));
                let k = self.put_checkout(Checkout {
                    object_key: loc.object_key.clone(),
                    common_object_key: loc.common_object_key.clone(),
                    kind,
                    git_dir: loc.git_dir.clone(),
                    ..k
                })?;
                (k, with("rekeyed:"))
            };
            let (k, more) = rungs.observe(self, k, loc, j.tenant, false, false)?;
            self.tell_left(&k, loc)?;
            let all: Vec<PyStr> = j.lines.iter().chain(&more).cloned().collect();
            return rungs.caller(
                self,
                &k,
                loc,
                Call {
                    rule: &rule,
                    outcome: SILENT,
                    enclosing: j.enclosing,
                    tenant: j.tenant,
                    lines: &all,
                    proposal: None,
                    candidates: &[],
                    witnesses: Some(j.witnesses),
                },
            );
        }
        let rule = with("join:");
        let k = self.register(loc, pid, &rule)?;
        let (k, more) = rungs.observe(self, k, loc, j.tenant, false, false)?;
        self.event(
            "resolution_joined",
            vec![
                ("checkout", PyValue::Str(k.id.clone())),
                ("project", PyValue::Str(pid.to_vec())),
                (
                    "witnesses",
                    PyValue::List(codes.iter().cloned().map(PyValue::Str).collect()),
                ),
            ],
        )?;
        self.close_found(pid)?;
        self.tell_left(&k, loc)?;
        let all: Vec<PyStr> = j.lines.iter().chain(&more).cloned().collect();
        let mut candidates: Vec<PyStr> = t.cands.iter().map(|(p, _)| p.clone()).collect();
        candidates.sort();
        rungs.caller(
            self,
            &k,
            loc,
            Call {
                rule: &rule,
                outcome: SILENT,
                enclosing: j.enclosing,
                tenant: j.tenant,
                lines: &all,
                proposal: None,
                candidates: &candidates,
                witnesses: Some(j.witnesses),
            },
        )
    }
}
