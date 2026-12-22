//! `commit_legs.py` whole (unit commit_legs-1): where each record's commit
//! leg is read for one caller. The why constants and the recommendations,
//! `CommitLegUnchecked`, `unchecked_recommendation`, `unchecked_verdict`,
//! `names_a_repository`, `counted_at_caller`, `_AtHome`, and
//! [`CommitLegs`]: the caller's drift pass and one pass per other root a
//! record's leg resolves to, the gates in the reference's order,
//! `read_root` and `store`.
//!
//! The passes are the trait [`Passes`], which [`DriftPasses`] implements
//! over `response_drift::DriftPass`; the anchoring is [`LegAnchoring`],
//! which `verify_anchoring::Anchoring` implements. The passes, the call's
//! `git_read_budget::Scope` and the home and process the anchors read are
//! arguments of each call, and `Path` is the flavour the legs are opened
//! with. [`Bound`] is the legs with those arguments, the verdict's
//! [`verdict::CommitLegs`].

use std::collections::hash_map::Entry;
use std::collections::HashMap;

use crate::admission::DriftScope;
use crate::attestation_paths::{commit_paths, Raised};
use crate::claims::literal::load_claims;
use crate::commit_anchors::{project_commit_anchors, Failure, PathHost, UNMAPPED_ANCHOR};
use crate::datetime::DateTime;
use crate::fsdata::Flavour;
use crate::git_read_budget::{read, reading, Raise, Scope};
use crate::origin_dates::memo::Timestamps;
use crate::origin_history::HistoryUnread;
use crate::pysyntax::literal::LiteralError;
use crate::pyvalue::{PyStr, PyValue};
use crate::records::Origin;
use crate::response_drift::{DriftPass, DriftReads, LookupError, Memo, Resolve, Row};
use crate::response_history::Read;
use crate::unicode::cps;
use crate::verdict::{self, Resolved, VerdictAnchoring, VerdictMemory};
use crate::verify::anchors::{commit_drift_anchor_paths, AnchorError};
use crate::verify_anchoring::anchor::{Anchoring, ClaimAnchor, GLOBAL_RECORD};
use crate::verify_anchoring::attest::pure_text;
use crate::verify_candidates::scan::UserHome;

/// `UNCONFIRMED`: no live checkout here holds the cited commit.
pub const UNCONFIRMED: &str = "unconfirmed";
/// `NO_HISTORY`: no history applies at the root the leg resolves to.
pub const NO_HISTORY: &str = "no_history";
/// `NO_HOME`: the record has no home row.
pub const NO_HOME: &str = "no_home";

/// `_UNCHECKED_RECOMMENDATIONS`, in the dict's order.
pub const RECOMMENDATIONS: [(&str, &str); 4] = [
    (
        UNMAPPED_ANCHOR,
        concat!(
            "A recorded path anchor could not be placed in this memory's home ",
            "repository, so the commits since verification were not counted. ",
            "Spot-check the claim or restore its recorded checkout view before ",
            "relying on the memory."
        ),
    ),
    (
        UNCONFIRMED,
        concat!(
            "This memory's home checkout has no live view on this machine, and ",
            "the checkout you are in does not hold the commit it was verified at ",
            "(a bare clone or a folder outside any checkout is not searched), so ",
            "the commits since were not counted. Spot-check a claim before ",
            "relying on the memory, or read it from a checkout of its project."
        ),
    ),
    (
        NO_HISTORY,
        concat!(
            "git reads no commit history at this memory's home checkout, so the ",
            "commits since it was verified were not counted. Spot-check a claim ",
            "before relying on the memory."
        ),
    ),
    (
        NO_HOME,
        concat!(
            "This memory has no home yet, so no checkout's commits were counted ",
            "since it was verified. Spot-check a claim before relying on the ",
            "memory."
        ),
    ),
];

/// `UNCHECKED_RECOMMENDATIONS`: every recommendation a row not checked
/// carries (a frozenset there; here in [`RECOMMENDATIONS`]' order).
pub fn unchecked_recommendations() -> [&'static str; 4] {
    RECOMMENDATIONS.map(|(_, text)| text)
}

/// `CommitLegUnchecked`: a leg that applies and that nothing read.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CommitLegUnchecked {
    /// [`UNCONFIRMED`], [`NO_HISTORY`], [`NO_HOME`] or `UNMAPPED_ANCHOR`.
    pub why: String,
    /// The anchor's rule, empty where there is none.
    pub rule: String,
}

impl CommitLegUnchecked {
    /// `CommitLegUnchecked(why)`, its rule empty.
    pub fn new(why: &str) -> Self {
        CommitLegUnchecked {
            why: why.to_owned(),
            rule: String::new(),
        }
    }
}

/// `unchecked_recommendation`: None where the reference raises
/// `KeyError` (a why outside the four).
pub fn unchecked_recommendation(unchecked: &CommitLegUnchecked) -> Option<&'static str> {
    RECOMMENDATIONS
        .iter()
        .find(|(why, _)| *why == unchecked.why)
        .map(|(_, text)| *text)
}

/// `unchecked_verdict`: `fresh` reads `spot_check_recommended`; any other
/// verdict stands.
pub fn unchecked_verdict(verdict: &str) -> String {
    if verdict == "fresh" {
        "spot_check_recommended"
    } else {
        verdict
    }
    .to_owned()
}

fn truthy(text: Option<&[u32]>) -> bool {
    text.is_some_and(|t| !t.is_empty())
}

/// `names_a_repository`: whether any of the three is a non-empty text.
pub fn names_a_repository(
    origin_repo: Option<&[u32]>,
    worktree_root: Option<&[u32]>,
    verified_head: Option<&[u32]>,
) -> bool {
    truthy(origin_repo) || truthy(worktree_root) || truthy(verified_head)
}

/// `counted_at_caller`: the caller's cwd and repo and the record's repo
/// non-empty, then `admission.drift_counts(record_id)`.
pub fn counted_at_caller<D: DriftScope + ?Sized>(
    record_id: &str,
    origin_repo: Option<&[u32]>,
    caller_origin: Option<&Origin>,
    admission: &mut D,
) -> bool {
    let Some(caller) = caller_origin else {
        return false;
    };
    if !truthy(caller.cwd.as_deref()) || !truthy(caller.repo.as_deref()) || !truthy(origin_repo) {
        return false;
    }
    admission.drift_counts(record_id)
}

/// `_AtHome`: the scope of a pass at a record's home, where every record
/// counts and nothing is primed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AtHome;

impl DriftScope for AtHome {
    fn prime(&mut self, _ids: &[String]) {}
    fn drift_counts(&mut self, _id: &str) -> bool {
        true
    }
}

/// The admission a pass is opened under: the caller's, or `_AT_HOME`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admit {
    Caller,
    AtHome,
}

/// One row's leg: `_Drift | CommitLegUnchecked`.
pub type Leg = Resolved<CommitLegUnchecked>;

/// The drift passes the legs open and read (`_response._DriftPass`), with
/// the home, the user table and the process the anchors are read with.
pub trait Passes {
    type Pass;
    type Error;
    /// `_DriftPass(Path(cwd), caller_repo, admission, at_home=)`, `cwd`
    /// already spelled as `str(Path(cwd))`.
    fn open(
        &mut self,
        scope: &mut Scope,
        cwd: PyStr,
        caller_repo: &[u32],
        admit: Admit,
    ) -> Read<Self::Pass, Self::Error>;
    /// `str(pass.cwd)`.
    fn cwd(pass: &Self::Pass) -> &[u32];
    /// `pass.lookup(record, since, resolve=, anchor_paths=)`.
    fn lookup(
        &mut self,
        pass: &mut Self::Pass,
        scope: &mut Scope,
        memory: &VerdictMemory,
        since: &DateTime,
        resolve: bool,
        anchor_paths: &[PyStr],
    ) -> Read<(bool, Leg), Self::Error>;
    /// `pass.timestamps() is not None`.
    fn timestamps(&mut self, pass: &mut Self::Pass, scope: &mut Scope) -> Read<bool, Self::Error>;
    /// `pass.history_applies()`.
    fn history_applies(
        &mut self,
        pass: &mut Self::Pass,
        scope: &mut Scope,
    ) -> Read<bool, Self::Error>;
    /// `pass.store()`.
    fn store(&mut self, pass: &mut Self::Pass, scope: &mut Scope) -> Read<bool, Self::Error>;
    /// The home `~` expands to.
    fn home(&mut self) -> Option<PyStr>;
    /// `pwd.getpwnam(name)`'s home.
    fn user_home(&mut self, name: &[u32]) -> UserHome;
    /// `os.name` and `os.getcwd()`, as `project_commit_anchors` reads them.
    fn path_host(&mut self) -> PathHost;
}

/// `verify_anchoring.Anchoring` as the legs read it: `prime` and
/// `for_record`, and an anchor's `commit_root` over its store reads.
pub trait LegAnchoring: VerdictAnchoring<Anchor = ClaimAnchor> {
    /// `anchor.commit_root(commit)`. The legs pass None for a home
    /// checkout with a live root, which `ClaimAnchor::commit_root` answers
    /// before it reads the commit.
    fn commit_root(
        &mut self,
        anchor: &ClaimAnchor,
        commit: Option<&str>,
    ) -> (Option<String>, String);
}

impl LegAnchoring for Anchoring {
    /// An anchor with no `holds` of its own asks this anchoring's memo of
    /// `holds_commit`, which answers as `holds_commit` does.
    fn commit_root(
        &mut self,
        anchor: &ClaimAnchor,
        commit: Option<&str>,
    ) -> (Option<String>, String) {
        anchor.commit_root(commit, &|root, sha| self.holds(root, sha))
    }
}

/// What escapes the legs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LegError<E> {
    /// A pass's error.
    Pass(E),
    /// `ReadDeadline` where no `git_read_budget.hit` catches it: out of the
    /// constructor or `store`.
    Deadline,
    /// `commit_paths` raised.
    Paths(Raised),
    /// `commit_drift_anchor_paths` raised.
    Anchors(AnchorError),
    /// `load_claims` raised.
    Claims(LiteralError),
    /// `project_commit_anchors` raised.
    Project(Failure),
    /// `str(Path(...))` declined (the Windows flavour, over a text that
    /// holds both stand-in ranges).
    NotPorted,
}

fn inside<E>(r: Raise<E>) -> Raise<LegError<E>> {
    match r {
        Raise::Deadline(d) => Raise::Deadline(d),
        Raise::Other(e) => Raise::Other(LegError::Pass(e)),
    }
}

fn outside<E>(r: Raise<E>) -> LegError<E> {
    match r {
        Raise::Deadline(_) => LegError::Deadline,
        Raise::Other(e) => LegError::Pass(e),
    }
}

fn spelled<E>(flavour: Flavour, path: &[u32]) -> Result<PyStr, LegError<E>> {
    pure_text(flavour, path).map_err(|_| LegError::NotPorted)
}

enum RootFor {
    Global,
    Unchecked(CommitLegUnchecked),
    Root(String),
}

/// Whether `commit_root` reads the commit it is given: a home checkout
/// with a live root is answered before the commit is read, so the head is
/// spelled as text only for an anchor that asks a store for it.
fn reads_commit(anchor: &ClaimAnchor) -> bool {
    !(anchor.root.is_some() && anchor.rule == "home_checkout")
}

/// A stamp's head as the text `commit_root` asks a store for. A lone
/// surrogate, which no stored head (a full hex hash) holds, stands as
/// U+FFFD: no store holds either spelling.
fn commit_text(head: &[u32]) -> String {
    head.iter()
        .map(|&c| char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// `anchor.commit_root(verified_head)`'s root. It reads the head only as a
/// commit a store is asked for; where it reads none, None answers as the
/// head would.
pub fn commit_root_of<A: LegAnchoring>(
    anchoring: &mut A,
    anchor: &ClaimAnchor,
    verified_head: Option<&[u32]>,
) -> Option<String> {
    let head = verified_head
        .filter(|_| reads_commit(anchor))
        .map(commit_text);
    anchoring.commit_root(anchor, head.as_deref()).0
}

/// One other root's pass: the root's own text (the budget's root while
/// its history is read), the pass, and its `history_applies` once read.
struct AtRoot<P> {
    root: PyStr,
    pass: P,
    applies: Option<bool>,
}

const NONE: (bool, Leg) = (true, Resolved::None);

/// `CommitLegs`: one call's commit legs for one caller. Not shared between
/// threads, as the passes are not.
pub struct CommitLegs<X: Passes, A, D> {
    caller_origin: Option<Origin>,
    admission: Option<D>,
    anchoring: Option<A>,
    flavour: Flavour,
    caller: Option<X::Pass>,
    caller_applies: Option<bool>,
    /// The passes at the other roots in the order opened, indexed by the
    /// root as `commit_root` spells it.
    roots: Vec<AtRoot<X::Pass>>,
    root_at: HashMap<String, usize>,
    error: Option<LegError<X::Error>>,
}

impl<X: Passes, A: LegAnchoring, D: DriftScope> CommitLegs<X, A, D> {
    /// `CommitLegs(caller_origin, admission, anchoring, eager=)`: the
    /// caller's pass is opened at `str(Path(cwd))` under `flavour` where
    /// the admission and the caller's cwd and repo are not None, and with
    /// `eager` its history is read at once.
    ///
    /// The reference reads one admission object in `counted_at_caller`,
    /// in `prime` and in the caller's pass. Here the legs hold `admission`
    /// and the passes open the caller's pass under their own (as
    /// [`DriftPasses::admission`]), so the wiring (h_show-1, response-9)
    /// hands both the same handle, one whose clones share their state:
    /// `prime` reaches only the admission it is called on.
    pub fn new(
        passes: &mut X,
        scope: &mut Scope,
        flavour: Flavour,
        caller_origin: Option<Origin>,
        admission: Option<D>,
        anchoring: Option<A>,
        eager: bool,
    ) -> Result<Self, LegError<X::Error>> {
        let mut caller = None;
        let mut caller_applies = None;
        if let (Some(_), Some(o)) = (&admission, &caller_origin) {
            if let (Some(cwd), Some(repo)) = (&o.cwd, &o.repo) {
                let cwd = spelled(flavour, cwd)?;
                let mut pass = passes
                    .open(scope, cwd, repo, Admit::Caller)
                    .map_err(outside)?;
                if eager {
                    caller_applies = Some(passes.timestamps(&mut pass, scope).map_err(outside)?);
                }
                caller = Some(pass);
            }
        }
        Ok(CommitLegs {
            caller_origin,
            admission,
            anchoring,
            flavour,
            caller,
            caller_applies,
            roots: Vec::new(),
            root_at: HashMap::new(),
            error: None,
        })
    }

    /// `active`: an anchoring, or a caller's pass whose history is not
    /// known not to apply.
    pub fn active(&self) -> bool {
        self.anchoring.is_some() || (self.caller.is_some() && self.caller_applies != Some(false))
    }

    /// `prime(ids)`: the admission's, then the anchoring's.
    pub fn prime(&mut self, ids: &[String]) {
        if let Some(admission) = self.admission.as_mut() {
            admission.prime(ids);
        }
        if let Some(anchoring) = self.anchoring.as_mut() {
            anchoring.prime(ids);
        }
    }

    /// The first error a [`Bound`] lookup or store met, taken.
    pub fn take_error(&mut self) -> Option<LegError<X::Error>> {
        self.error.take()
    }

    /// `lookup(record, last_verified_at, resolve=)` under
    /// `git_read_budget.hit`, which sets no root (the legs have no `cwd`
    /// or `at_home`): a deadline answers `(true, CALL_BUDGET)`.
    pub fn lookup(
        &mut self,
        passes: &mut X,
        scope: &mut Scope,
        memory: &VerdictMemory,
        last_verified_at: Option<&DateTime>,
        resolve: bool,
    ) -> Result<(bool, Leg), LegError<X::Error>> {
        read(
            scope,
            None,
            |scope| self.lookup_body(passes, scope, memory, last_verified_at, resolve),
            || (true, Resolved::Unread(HistoryUnread::CallBudget)),
        )
    }

    fn lookup_body(
        &mut self,
        passes: &mut X,
        scope: &mut Scope,
        m: &VerdictMemory,
        since: Option<&DateTime>,
        resolve: bool,
    ) -> Read<(bool, Leg), LegError<X::Error>> {
        let Some(since) = since else {
            return Ok(NONE);
        };
        let fail = |e| Raise::Other(e);
        let home = passes.home();
        let paths = commit_paths(&m.record).map_err(|e| fail(LegError::Paths(e)))?;
        let mut users = |name: &[u32]| passes.user_home(name);
        let anchors = commit_drift_anchor_paths(&m.body, &paths, home.as_deref(), &mut users)
            .map_err(|e| fail(LegError::Anchors(e)))?;
        // `not anchors and not (record.claims and load_claims(...))`: the
        // claims are parsed only where no path anchors.
        if anchors.is_empty() {
            let raw: Vec<PyValue> = m.claims.iter().cloned().map(PyValue::Str).collect();
            let claimed = !raw.is_empty()
                && !load_claims(&raw)
                    .map_err(|e| fail(LegError::Claims(e)))?
                    .is_empty();
            if !claimed {
                return Ok(NONE);
            }
        }
        let (repo, root) = (m.origin_repo.as_deref(), m.worktree_root.as_deref());
        let head = m.verified_head.as_deref();
        if !names_a_repository(repo, root, head) {
            return Ok(NONE);
        }
        let anchor = match self.anchoring.as_mut() {
            Some(a) => a.for_record(&m.id, root),
            None => None,
        };
        let host = passes.path_host();
        let mut users = |name: &[u32]| passes.user_home(name);
        let projected = project_commit_anchors(
            &anchors,
            anchor.as_ref(),
            &host,
            home.as_deref(),
            &mut users,
        )
        .map_err(|e| fail(LegError::Project(e)))?;
        if projected.unmapped {
            let unchecked = CommitLegUnchecked::new(UNMAPPED_ANCHOR);
            return Ok((true, Resolved::Unchecked(unchecked)));
        }
        if self.counts_at_caller(m) {
            let caller = self.caller.as_mut().expect("a caller's pass");
            let (answered, leg) = passes
                .lookup(caller, scope, m, since, resolve, &projected.paths)
                .map_err(inside)?;
            if !answered || !matches!(leg, Resolved::None) || !resolve {
                return Ok((answered, leg));
            }
            if self.caller_history_applies(passes, scope)? {
                return Ok(NONE);
            }
        }
        if self.anchoring.is_none() || !names_a_repository(repo, root, head) {
            return Ok(NONE);
        }
        match self.root_for(m).map_err(fail)? {
            RootFor::Global => Ok(NONE),
            RootFor::Unchecked(unchecked) => Ok((true, Resolved::Unchecked(unchecked))),
            RootFor::Root(r) => self.at_root(passes, scope, r, m, since, resolve, &projected.paths),
        }
    }

    /// The caller branch's test: a caller's pass, an admission, a history
    /// not known not to apply, and `counted_at_caller`.
    fn counts_at_caller(&mut self, m: &VerdictMemory) -> bool {
        let Some(admission) = self.admission.as_mut() else {
            return false;
        };
        self.caller.is_some()
            && self.caller_applies != Some(false)
            && counted_at_caller(
                &m.id,
                m.origin_repo.as_deref(),
                self.caller_origin.as_ref(),
                admission,
            )
    }

    /// `read_root(record)`: the root a deferred record's next read is
    /// scheduled by, `str(self.caller.cwd)` where the caller counts it.
    pub fn read_root(&mut self, m: &VerdictMemory) -> Result<Option<PyStr>, LegError<X::Error>> {
        if self.counts_at_caller(m) {
            return Ok(self.caller.as_ref().map(|c| X::cwd(c).to_vec()));
        }
        if self.anchoring.is_none() {
            return Ok(None);
        }
        Ok(match self.root_for(m)? {
            RootFor::Root(root) => Some(cps(&root)),
            _ => None,
        })
    }

    /// `_caller_history_applies`: read once, under `reading(cwd,
    /// home=False)`. A deadline leaves it unread.
    fn caller_history_applies(
        &mut self,
        passes: &mut X,
        scope: &mut Scope,
    ) -> Read<bool, LegError<X::Error>> {
        if let Some(applies) = self.caller_applies {
            return Ok(applies);
        }
        let caller = self.caller.as_mut().expect("a caller's pass");
        let cwd = X::cwd(caller).to_vec();
        let applies = reading(scope, &cwd, false, |scope, _| {
            passes.history_applies(caller, scope)
        })
        .map_err(inside)?;
        self.caller_applies = Some(applies);
        Ok(applies)
    }

    /// `_root_for`: the anchor read again; no home row is `NO_HOME`, a
    /// global record has no leg, and a commit no root here holds is
    /// `UNCONFIRMED` with the anchor's rule.
    fn root_for(&mut self, m: &VerdictMemory) -> Result<RootFor, LegError<X::Error>> {
        let anchoring = self.anchoring.as_mut().expect("an anchoring");
        let Some(anchor) = anchoring.for_record(&m.id, m.worktree_root.as_deref()) else {
            return Ok(RootFor::Unchecked(CommitLegUnchecked::new(NO_HOME)));
        };
        if anchor.rule == GLOBAL_RECORD {
            return Ok(RootFor::Global);
        }
        Ok(
            match commit_root_of(anchoring, &anchor, m.verified_head.as_deref()) {
                Some(root) => RootFor::Root(root),
                None => RootFor::Unchecked(CommitLegUnchecked {
                    why: UNCONFIRMED.to_owned(),
                    rule: anchor.rule,
                }),
            },
        )
    }

    /// `_at_root`: the pass at `root`, opened once per call at
    /// `str(Path(root))`; its history read once per root, under
    /// `reading(root)`, and `NO_HISTORY` where none applies.
    #[allow(clippy::too_many_arguments)]
    fn at_root(
        &mut self,
        passes: &mut X,
        scope: &mut Scope,
        root: String,
        m: &VerdictMemory,
        since: &DateTime,
        resolve: bool,
        anchors: &[PyStr],
    ) -> Read<(bool, Leg), LegError<X::Error>> {
        // A pass that fails to open is not kept: the next row at its root
        // opens one again, as the reference's `_roots` gains no entry.
        let at = match self.root_at.entry(root) {
            Entry::Occupied(e) => *e.get(),
            Entry::Vacant(e) => {
                let root = cps(e.key());
                let cwd = spelled(self.flavour, &root).map_err(Raise::Other)?;
                let pass = passes
                    .open(scope, cwd, &[], Admit::AtHome)
                    .map_err(inside)?;
                self.roots.push(AtRoot {
                    root,
                    pass,
                    applies: None,
                });
                *e.insert(self.roots.len() - 1)
            }
        };
        let AtRoot {
            root,
            pass,
            applies,
        } = &mut self.roots[at];
        let (answered, leg) = passes
            .lookup(pass, scope, m, since, resolve, anchors)
            .map_err(inside)?;
        if !answered || !matches!(leg, Resolved::None) || !resolve {
            return Ok((answered, leg));
        }
        let applies = match *applies {
            Some(known) => known,
            None => {
                let read = reading(scope, root, true, |scope, _| {
                    passes.history_applies(pass, scope)
                })
                .map_err(inside)?;
                *applies = Some(read);
                read
            }
        };
        if applies {
            return Ok(NONE);
        }
        Ok((
            true,
            Resolved::Unchecked(CommitLegUnchecked::new(NO_HISTORY)),
        ))
    }

    /// `store()`: the caller's pass, then each root's in the order opened.
    pub fn store(&mut self, passes: &mut X, scope: &mut Scope) -> Result<(), LegError<X::Error>> {
        if let Some(caller) = self.caller.as_mut() {
            passes.store(caller, scope).map_err(outside)?;
        }
        for found in &mut self.roots {
            passes.store(&mut found.pass, scope).map_err(outside)?;
        }
        Ok(())
    }
}

/// The legs with the passes and the scope of their call, as the verdict
/// reads them. The first error a lookup or the store meets is kept on the
/// legs ([`CommitLegs::take_error`]); that row and every later one
/// answers `(false, None)`, and a store after it reads nothing.
///
/// Where the reference raises out of `resolve_verdicts` or
/// `memoised_verdicts`, the verdict here goes on: `resolve_verdicts`
/// answers `VerdictError::Unanswered` at that row, and `memoised_verdicts`
/// answers that row and every later one as an `UnresolvedVerdict` (each
/// row's anchor and path drift still read). So a caller of either over
/// `Bound` calls `take_error` before it reads any answer, and raises the
/// error it takes.
pub struct Bound<'b, X: Passes, A, D> {
    pub legs: &'b mut CommitLegs<X, A, D>,
    pub passes: &'b mut X,
    pub scope: &'b mut Scope,
}

impl<X: Passes, A: LegAnchoring, D: DriftScope> verdict::CommitLegs for Bound<'_, X, A, D> {
    type Unchecked = CommitLegUnchecked;
    fn active(&self) -> bool {
        self.legs.active()
    }
    fn prime(&mut self, ids: &[String]) {
        self.legs.prime(ids);
    }
    fn lookup(
        &mut self,
        memory: &VerdictMemory,
        last_verified_at: Option<&DateTime>,
        resolve: bool,
    ) -> (bool, Leg) {
        if self.legs.error.is_none() {
            let (passes, scope) = (&mut *self.passes, &mut *self.scope);
            match self
                .legs
                .lookup(passes, scope, memory, last_verified_at, resolve)
            {
                Ok(found) => return found,
                Err(e) => self.legs.error = Some(e),
            }
        }
        (false, Resolved::None)
    }
    fn store(&mut self) {
        if self.legs.error.is_none() {
            if let Err(e) = self.legs.store(self.passes, self.scope) {
                self.legs.error = Some(e);
            }
        }
    }
}

/// The scope a [`DriftPass`] of the legs reads under: the caller's
/// admission, or `_AT_HOME`.
#[derive(Clone, Debug)]
pub enum PassScope<S> {
    Caller(S),
    AtHome,
}

impl<S: DriftScope> DriftScope for PassScope<S> {
    fn prime(&mut self, ids: &[String]) {
        if let PassScope::Caller(s) = self {
            s.prime(ids);
        }
    }
    fn drift_counts(&mut self, id: &str) -> bool {
        match self {
            PassScope::Caller(s) => s.drift_counts(id),
            PassScope::AtHome => AtHome.drift_counts(id),
        }
    }
}

/// [`Passes`] over [`DriftPass`]: one call's reads and resolution, the
/// memo every pass keys through (the process's is
/// `response_drift::drift_memo`), the admission a caller's pass reads
/// under (a clone of a handle the legs' admission shares, as the
/// reference passes one object to both), and the process the anchors are
/// projected in.
pub struct DriftPasses<'a, 'm, R: DriftReads + ?Sized, S> {
    pub reads: &'a mut R,
    pub resolver: &'a mut dyn Resolve<R::Error>,
    pub memo: &'m Memo,
    /// Cloned into each caller's pass: the handle the legs' admission
    /// holds, one whose clones share their state, so the pass reads the
    /// object `CommitLegs::prime` primed ([`CommitLegs::new`]).
    pub admission: S,
    pub host: PathHost,
}

fn lift<E>(r: Raise<E>) -> Raise<LookupError<E>> {
    match r {
        Raise::Deadline(d) => Raise::Deadline(d),
        Raise::Other(e) => Raise::Other(LookupError::Read(e)),
    }
}

impl<'m, R: DriftReads + ?Sized, S: DriftScope + Clone> Passes for DriftPasses<'_, 'm, R, S> {
    type Pass = DriftPass<'m, PassScope<S>>;
    type Error = LookupError<R::Error>;
    /// `caller_repo` is kept by the reference and read by nothing.
    fn open(
        &mut self,
        scope: &mut Scope,
        cwd: PyStr,
        _caller_repo: &[u32],
        admit: Admit,
    ) -> Read<Self::Pass, Self::Error> {
        let (at_home, admission) = match admit {
            Admit::Caller => (false, PassScope::Caller(self.admission.clone())),
            Admit::AtHome => (true, PassScope::AtHome),
        };
        DriftPass::open(&mut *self.reads, scope, cwd, at_home, admission, self.memo).map_err(lift)
    }
    fn cwd(pass: &Self::Pass) -> &[u32] {
        pass.history.cwd()
    }
    /// The record as `Row` holds it (`origin_repo` whether it is not
    /// None), and the pass's `HitDrift` as the leg.
    fn lookup(
        &mut self,
        pass: &mut Self::Pass,
        scope: &mut Scope,
        m: &VerdictMemory,
        since: &DateTime,
        resolve: bool,
        anchor_paths: &[PyStr],
    ) -> Read<(bool, Leg), Self::Error> {
        let row = Row {
            id: &m.id,
            origin_repo: m.origin_repo.is_some(),
            body: &m.body,
            paths: &m.record,
            claims: &m.claims,
            verified_head: m.verified_head.as_deref(),
        };
        let reads = &mut *self.reads;
        let resolver = &mut *self.resolver;
        let (answered, drift) = pass
            .lookup(
                reads,
                scope,
                &row,
                Some(since),
                resolve,
                Some(anchor_paths),
                resolver,
            )
            .map_err(Raise::Other)?;
        let leg = match drift {
            None => Resolved::None,
            Some(Ok(d)) => Resolved::Drift(d),
            Some(Err(why)) => Resolved::Unread(why),
        };
        Ok((answered, leg))
    }
    fn timestamps(&mut self, pass: &mut Self::Pass, scope: &mut Scope) -> Read<bool, Self::Error> {
        let read = pass.history.timestamps(&mut *self.reads, scope);
        let found = read.map_err(|e| Raise::Other(LookupError::Read(e)))?;
        Ok(!matches!(found, Timestamps::Absent))
    }
    fn history_applies(
        &mut self,
        pass: &mut Self::Pass,
        scope: &mut Scope,
    ) -> Read<bool, Self::Error> {
        pass.history
            .history_applies(&mut *self.reads, scope)
            .map_err(lift)
    }
    fn store(&mut self, pass: &mut Self::Pass, scope: &mut Scope) -> Read<bool, Self::Error> {
        pass.store(&mut *self.reads, scope).map_err(lift)
    }
    fn home(&mut self) -> Option<PyStr> {
        self.reads.home()
    }
    fn user_home(&mut self, name: &[u32]) -> UserHome {
        self.reads.user_home(name)
    }
    fn path_host(&mut self) -> PathHost {
        self.host.clone()
    }
}
