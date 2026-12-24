//! `verify_anchoring`'s module functions bound to the host, and
//! `detect_path_drift` over them as the search (`_build_hit`, search.py
//! 1074) and the verdict (verdict.py 312) call it on the live host.
//!
//! [`HostReads`] binds the passes' [`ClaimReads`] and the drift readers'
//! [`DriftReads`] to the file system and the repository rule:
//! `_claim_key`, `_path_exists`, `_absent_by_sparsity` (with one
//! [`SkipMemo`] the binder owns across requests, as the reference's
//! process-wide `_SKIP_MEMO`), `_resolves_under`, `os.path.isdir`,
//! `_is_multi_segment_routelike` and `_worktree_root_is_live`.
//! [`HostDrift`] is the binder: the search's [`Drift`] and the verdict's
//! path-drift closure ([`HostDrift::verdict_drift`]).
//!
//! The traits answer plain values where the functions bound to them
//! raise. A read keeps the first raise ([`Kept`]), answers a fixed value
//! from then on (a key the path as given, every bool False) and reads
//! nothing more; the binder raises the kept error right after
//! `detect_path_drift` returns. The reference raises at the read; the
//! drift read writes nothing, so the class and every value stored are the
//! same. Under the Windows flavour every read declines (ENG-124).

use std::cell::RefCell;

use crate::attestation_paths::{
    compile_targets, interpret_path, joined_path, FsHost, Host, Mode, PathRefs, Paths, Raised,
    Targets,
};
use crate::fsdata::{Flavour, Fs};
use crate::gitfile_rule::bounded::Answers;
use crate::gitfile_rule::discovery::Rule;
use crate::gitfile_rule::follow::{fsencode, Records};
use crate::gitfile_rule::gitdir::Failure;
use crate::githead::discovery::{locate, Env, Found};
use crate::gitsystem::record::surrogateescape;
use crate::pyvalue::PyStr;
use crate::search::hit::Drift;
use crate::unicode;
use crate::verify::anchors::{relative_citations, AnchorError};
use crate::verify_anchoring::anchor::{AnchorPaths, ClaimAnchor, UNANCHORED};
use crate::verify_anchoring::attest::{
    resolves_under, unverifiable_attestations, worktree_root_is_live, AnchorView, FlavouredFs,
    Reads, RealFs,
};
use crate::verify_anchoring::detect::{detect_path_drift, DriftError, DriftReads, Effects};
use crate::verify_anchoring::passes::{CitationMatches, ClaimReads, ReadAnchor};
use crate::verify_anchoring::report::PathDriftReport;
use crate::verify_anchoring::skip::{
    absent_by_sparsity, once_tracked, parts_below, sparse_enabled, SkipMemo,
};
use crate::verify_candidates::keys::{self, claim_key, is_multi_segment_routelike, path_exists};
use crate::verify_candidates::scan::{normalize_for_compare, ScanError, UserHome, UserLookup};

const SLASH: u32 = '/' as u32;
const TILDE: u32 = '~' as u32;

/// The first raise of one drift read, kept for the binder.
#[derive(Debug, Default)]
pub struct Kept(RefCell<Option<DriftError>>);

impl Kept {
    /// Keep `e` unless a raise is kept already.
    pub fn keep(&self, e: DriftError) {
        self.0.borrow_mut().get_or_insert(e);
    }

    /// Whether a raise is kept: the read reads nothing more.
    pub fn is_set(&self) -> bool {
        self.0.borrow().is_some()
    }

    /// The kept raise, taken.
    pub fn take(&self) -> Option<DriftError> {
        self.0.borrow_mut().take()
    }
}

/// A raise of `verify_candidates` as the drift read's error: its class.
pub fn key_error(e: keys::Raised) -> DriftError {
    match e {
        keys::Raised::Value => Raised::Value(Vec::new()).into(),
        keys::Raised::Recursion => Raised::Other("RecursionError".into()).into(),
        keys::Raised::Home(h) => ScanError::Home(h).into(),
        keys::Raised::NotPorted => Raised::NotPorted.into(),
    }
}

/// A raise of the sparse-checkout reading as the drift read's error.
pub fn sparsity_error(e: Failure) -> DriftError {
    let raised = match e {
        Failure::Value => Raised::Value(Vec::new()),
        Failure::Os(os) => Raised::Os(os.class),
        Failure::NotPorted => Raised::NotPorted,
        Failure::Unsettled => Raised::Other("_Unsettled".into()),
        Failure::Raised(name) => Raised::Other(name.into()),
    };
    raised.into()
}

/// `posixpath.expanduser` of a `str`, `HOME` answering `home` and
/// `pwd.getpwnam` answering `lookup`; a name it refuses raises ValueError.
pub fn expanduser(
    path: &[u32],
    home: Option<&[u32]>,
    lookup: &dyn Fn(&[u32]) -> UserHome,
) -> Result<PyStr, Raised> {
    if path.first() != Some(&TILDE) {
        return Ok(path.to_vec());
    }
    let i = path[1..]
        .iter()
        .position(|&c| c == SLASH)
        .map_or(path.len(), |j| j + 1);
    let userhome = if i == 1 {
        match home {
            Some(h) => h.to_vec(),
            None => return Ok(path.to_vec()),
        }
    } else {
        match lookup(&path[1..i]) {
            UserHome::Found(h) => h,
            UserHome::Unknown => return Ok(path.to_vec()),
            UserHome::Refused => return Err(Raised::Value(Vec::new())),
        }
    };
    let end = userhome
        .iter()
        .rposition(|&c| c != SLASH)
        .map_or(0, |k| k + 1);
    let mut out = userhome[..end].to_vec();
    out.extend_from_slice(&path[i..]);
    Ok(if out.is_empty() { vec![SLASH] } else { out })
}

/// `posixpath.expanduser` of `bytes`: the name `os.fsdecode`d for the
/// lookup and the home `os.fsencode`d. A home that does not encode, or a
/// name the lookup refuses, leaves the path as it is (the caller has
/// raised for the refusal over the `str` spelling first).
pub fn expanduser_bytes(
    path: &[u8],
    home: Option<&[u32]>,
    lookup: &dyn Fn(&[u32]) -> UserHome,
) -> Vec<u8> {
    if path.first() != Some(&b'~') {
        return path.to_vec();
    }
    let i = path[1..]
        .iter()
        .position(|&c| c == b'/')
        .map_or(path.len(), |j| j + 1);
    let userhome = if i == 1 {
        home.and_then(fsencode)
    } else {
        match lookup(&surrogateescape(&path[1..i])) {
            UserHome::Found(h) => fsencode(&h),
            UserHome::Unknown | UserHome::Refused => None,
        }
    };
    let Some(userhome) = userhome else {
        return path.to_vec();
    };
    let end = userhome
        .iter()
        .rposition(|&c| c != b'/')
        .map_or(0, |k| k + 1);
    let mut out = userhome[..end].to_vec();
    out.extend_from_slice(&path[i..]);
    if out.is_empty() {
        out.push(b'/');
    }
    out
}

/// The module functions of one drift read, bound to the host.
pub struct HostReads<'a, F: Fs, A: Answers + ?Sized, R: Records + ?Sized> {
    /// The file system, its flavour and the repository rule.
    pub rule: &'a Rule<'a, F, A, R>,
    /// Discovery's environment (`GIT_DIR` and the rest).
    pub env: &'a Env,
    /// What `~` expands to (`HOME`); None: unknown.
    pub home: Option<&'a [u32]>,
    /// `pwd.getpwnam`.
    pub lookup: &'a dyn Fn(&[u32]) -> UserHome,
    /// `os.getcwd()`, for `_resolves_under`.
    pub cwd: &'a [u8],
    /// `_SKIP_MEMO`, owned by the binder.
    pub memo: &'a mut SkipMemo,
    /// The first raise of the read.
    pub kept: &'a Kept,
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized> HostReads<'_, F, A, R> {
    /// Whether the read reads nothing more: a raise is kept, or the
    /// Windows flavour declines (kept as the raise).
    fn stopped(&self) -> bool {
        if self.rule.ctx.flavour == Flavour::Windows {
            self.kept.keep(Raised::NotPorted.into());
        }
        self.kept.is_set()
    }

    fn real(&self) -> FlavouredFs<'_, F> {
        FlavouredFs {
            fs: self.rule.ctx.fs,
            flavour: self.rule.ctx.flavour,
        }
    }

    fn keys_bool(&self, answer: Result<bool, keys::Raised>) -> bool {
        answer.unwrap_or_else(|e| {
            self.kept.keep(key_error(e));
            false
        })
    }

    /// `_absent_by_sparsity` of a path `os.fsencode` refuses: the walk to
    /// the nearest folder passes the refused name into the tail, and its
    /// `os.fsencode` raises UnicodeEncodeError only where the folder lies
    /// in a sparse checkout's working tree; elsewhere the answer is False.
    fn unencodable(&mut self, path: &[u32]) -> bool {
        let Ok(mut start) = expanduser(path, self.home, self.lookup) else {
            return false;
        };
        let ctx = self.rule.ctx;
        let bytes = loop {
            if let Some(b) = fsencode(&start).filter(|b| !b.contains(&0)) {
                if self.real().isdir(&b) {
                    break b;
                }
            }
            let cut = start.iter().rposition(|&c| c == SLASH).map_or(0, |k| k + 1);
            let head = &start[..cut];
            let end = match head.iter().rposition(|&c| c != SLASH) {
                Some(k) => k + 1,
                None => head.len(),
            };
            if cut == start.len() || head[..end] == start[..] {
                return false;
            }
            start.truncate(end);
        };
        let Some(Found { gd, worktree_root }) = locate(self.rule, self.env, &bytes, true, false)
        else {
            return false;
        };
        if !sparse_enabled(ctx, &gd) {
            return false;
        }
        match parts_below(ctx, &bytes, &worktree_root) {
            Ok(Some(_)) => self
                .kept
                .keep(Raised::Other("UnicodeEncodeError".into()).into()),
            Ok(None) => {}
            Err(e) => self.kept.keep(sparsity_error(e)),
        }
        false
    }
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized> ClaimReads for HostReads<'_, F, A, R> {
    fn key(&mut self, path: &[u32]) -> PyStr {
        if self.stopped() {
            return path.to_vec();
        }
        let lookup = self.lookup;
        match claim_key(self.rule.ctx.fs, path, self.home, &mut |n| lookup(n)) {
            Ok(k) => k,
            Err(e) => {
                self.kept.keep(key_error(e));
                path.to_vec()
            }
        }
    }

    fn path_exists(&mut self, path: &[u32]) -> bool {
        if self.stopped() {
            return false;
        }
        let lookup = self.lookup;
        let answer = path_exists(self.rule.ctx.fs, path, self.home, &mut |n| lookup(n));
        self.keys_bool(answer)
    }

    /// `_absent_by_sparsity(path)`: its `os.path.expanduser` raises first
    /// (a refused name), then `os.fsencode`'s UnicodeEncodeError.
    fn absent_by_sparsity(&mut self, path: &[u32]) -> bool {
        if self.stopped() {
            return false;
        }
        if let Err(e) = expanduser(path, self.home, self.lookup) {
            self.kept.keep(e.into());
            return false;
        }
        let Some(bytes) = fsencode(path) else {
            return self.unencodable(path);
        };
        let (home, lookup) = (self.home, self.lookup);
        let expand = |p: &[u8]| expanduser_bytes(p, home, lookup);
        match absent_by_sparsity(self.rule, self.env, &expand, self.memo, &bytes) {
            Ok(b) => b,
            Err(e) => {
                self.kept.keep(sparsity_error(e));
                false
            }
        }
    }

    /// `_once_tracked(path)`. Only a citation joined to a root reaches it,
    /// once `path_exists` has expanded and read the same path.
    fn once_tracked(&mut self, path: &[u32]) -> bool {
        if self.stopped() {
            return false;
        }
        let Some(bytes) = fsencode(path) else {
            return false;
        };
        let (home, lookup) = (self.home, self.lookup);
        let expand = |p: &[u8]| expanduser_bytes(p, home, lookup);
        match once_tracked(self.rule, self.env, &expand, self.memo, &bytes) {
            Ok(b) => b,
            Err(e) => {
                self.kept.keep(sparsity_error(e));
                false
            }
        }
    }

    fn resolves_under(&mut self, path: &[u32], root: &[u32]) -> Result<bool, Raised> {
        if self.stopped() {
            return Ok(false);
        }
        let (home, lookup) = (self.home, self.lookup);
        let expand = |p: &[u32]| expanduser(p, home, lookup);
        let host = host_of(self.rule.ctx.fs, self.rule.ctx.flavour, &expand);
        resolves_under(&host, &self.real(), self.cwd, path, root)
    }

    /// `os.path.isdir(path)`: False on every OSError and ValueError.
    fn isdir(&mut self, path: &[u32]) -> bool {
        if self.stopped() {
            return false;
        }
        fsencode(path)
            .filter(|b| !b.contains(&0))
            .is_some_and(|b| self.real().isdir(&b))
    }
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized> DriftReads for HostReads<'_, F, A, R> {
    fn routelike(&mut self, path: &[u32]) -> bool {
        if self.stopped() {
            return false;
        }
        let lookup = self.lookup;
        let answer =
            is_multi_segment_routelike(self.rule.ctx.fs, path, self.home, &mut |n| lookup(n));
        self.keys_bool(answer)
    }

    fn root_is_live(&mut self, root: &[u32]) -> Result<bool, Raised> {
        if self.stopped() {
            return Ok(false);
        }
        let (home, lookup) = (self.home, self.lookup);
        let expand = |p: &[u32]| expanduser(p, home, lookup);
        let host = host_of(self.rule.ctx.fs, self.rule.ctx.flavour, &expand);
        worktree_root_is_live(&host, &self.real(), root)
    }
}

type Expand<'e> = dyn Fn(&[u32]) -> Result<PyStr, Raised> + 'e;

fn host_of<'a, F: Fs + ?Sized>(
    fs: &'a F,
    flavour: Flavour,
    expand: &'a Expand<'a>,
) -> FsHost<'a, F> {
    FsHost {
        fs,
        nt: flavour == Flavour::Windows,
        expanduser: expand,
    }
}

/// `_RELATIVE_CITATION_RE.finditer` on the engine: the engine's
/// `MemoryError` kept and no spans answered; nothing read once a raise is
/// kept.
pub fn citations(kept: &Kept) -> impl Fn(&[u32]) -> Vec<(usize, usize)> + '_ {
    citations_with(kept, relative_citations)
}

/// [`citations`] over a given finder.
pub fn citations_with<'k>(
    kept: &'k Kept,
    find: impl Fn(&[u32]) -> Result<Vec<(usize, usize)>, AnchorError> + 'k,
) -> impl Fn(&[u32]) -> Vec<(usize, usize)> + 'k {
    move |text| {
        if kept.is_set() {
            return Vec::new();
        }
        find(text).unwrap_or_else(|_| {
            kept.keep(Raised::Other("MemoryError".into()).into());
            Vec::new()
        })
    }
}

/// The effects of one `detect_path_drift` call over the host.
pub fn effects<'a, 'b>(
    host: &'a dyn Host,
    reads: &'a mut dyn DriftReads,
    home: Option<&'a [u32]>,
    lookup: &'a mut UserLookup<'b>,
    matches: CitationMatches<'a>,
) -> Effects<'a, 'b> {
    Effects {
        host,
        reads,
        home,
        lookup,
        matches,
    }
}

/// A `ClaimAnchor` as the drift read reads it, its translation through
/// the path rules given. With no translation a path is its own target.
pub struct ClaimRead<'a> {
    pub anchor: &'a ClaimAnchor,
    pub paths: &'a dyn AnchorPaths,
}

impl ReadAnchor for ClaimRead<'_> {
    fn root(&self) -> Option<PyStr> {
        self.anchor
            .root
            .as_deref()
            .map(|r| r.chars().map(u32::from).collect())
    }
    fn rule(&self) -> String {
        self.anchor.rule.clone()
    }
    fn convicting(&self) -> bool {
        self.anchor.convicting()
    }
    fn absolute(&self, path: &[u32]) -> (Option<PyStr>, String) {
        if self.anchor.translate.is_none() {
            return (Some(path.to_vec()), "absolute".to_string());
        }
        let Some(text) = unicode::to_string(path) else {
            return (None, UNANCHORED.to_string());
        };
        let (target, rule) = self.anchor.absolute(&text, self.paths);
        (target.map(|t| t.chars().map(u32::from).collect()), rule)
    }
}

impl AnchorView for ClaimRead<'_> {
    fn root(&self) -> Option<PyStr> {
        ReadAnchor::root(self)
    }
    fn convicting(&self) -> bool {
        self.anchor.convicting()
    }
    fn declared_root(&self) -> Option<PyStr> {
        self.anchor
            .declared_root()
            .map(|r| r.chars().map(u32::from).collect())
    }
    fn absolute(&self, path: &[u32]) -> (Option<PyStr>, String) {
        ReadAnchor::absolute(self, path)
    }
}

/// The binder: `detect_path_drift` over [`HostReads`], the kept raise
/// raised after it returns.
pub struct HostDrift<'a, F: Fs, A: Answers + ?Sized, R: Records + ?Sized> {
    pub rule: &'a Rule<'a, F, A, R>,
    pub env: &'a Env,
    pub home: Option<&'a [u32]>,
    pub lookup: &'a dyn Fn(&[u32]) -> UserHome,
    pub cwd: &'a [u8],
    /// `_SKIP_MEMO`: lives across requests with its owner.
    pub memo: &'a mut SkipMemo,
    /// The path rules a `ClaimAnchor`'s translation reads.
    pub paths: &'a dyn AnchorPaths,
    /// The verdict closure's first error.
    error: Option<DriftError>,
}

impl<'a, F: Fs, A: Answers + ?Sized, R: Records + ?Sized> HostDrift<'a, F, A, R> {
    pub fn new(
        rule: &'a Rule<'a, F, A, R>,
        env: &'a Env,
        home: Option<&'a [u32]>,
        lookup: &'a dyn Fn(&[u32]) -> UserHome,
        cwd: &'a [u8],
        memo: &'a mut SkipMemo,
        paths: &'a dyn AnchorPaths,
    ) -> Self {
        HostDrift {
            rule,
            env,
            home,
            lookup,
            cwd,
            memo,
            paths,
            error: None,
        }
    }

    /// The verdict's `detect_path_drift` (`PathDriftFn`, `PathDrift`): the
    /// report, or the empty report with the first error kept for the
    /// caller to raise right after the verdict ([`HostDrift::take_error`]);
    /// nothing is read once an error is kept.
    pub fn verdict_drift(
        &mut self,
        body: &PyStr,
        verified_paths: &PathRefs<'_>,
        absent_paths: &PathRefs<'_>,
        worktree_root: Option<&[u32]>,
        anchor: Option<&ClaimAnchor>,
    ) -> PathDriftReport {
        if self.error.is_some() {
            return PathDriftReport::default();
        }
        let owned = |p: &PathRefs<'_>| Paths {
            kind: p.kind,
            items: p.items.iter().map(|s| s.to_vec()).collect(),
        };
        let paths = self.paths;
        let read = anchor.map(|anchor| ClaimRead { anchor, paths });
        let answer = self.detect(
            body,
            &owned(verified_paths),
            &owned(absent_paths),
            worktree_root,
            read.as_ref().map(|r| r as &dyn ReadAnchor),
        );
        answer.unwrap_or_else(|e| {
            self.error = Some(e);
            PathDriftReport::default()
        })
    }

    /// The verdict closure's first error, taken.
    pub fn take_error(&mut self) -> Option<DriftError> {
        self.error.take()
    }

    /// `unverifiable_attestations(verified_paths, worktree_root=, anchor=,
    /// stored=)` over the same host: `_normalize_for_compare`,
    /// `_path_exists` and `_absent_by_sparsity` bound as the drift read
    /// binds them, the first raise kept and raised after the call. The
    /// Windows flavour declines at the first read.
    pub fn unverifiable(
        &mut self,
        verified_paths: &Paths,
        worktree_root: Option<&[u32]>,
        anchor: Option<&ClaimAnchor>,
        stored: bool,
    ) -> Result<Vec<PyStr>, DriftError> {
        let kept = Kept::default();
        let (home, lookup) = (self.home, self.lookup);
        let expand = |p: &[u32]| expanduser(p, home, lookup);
        let ctx = self.rule.ctx;
        let host = host_of(ctx.fs, ctx.flavour, &expand);
        let reads = RefCell::new(HostReads {
            rule: self.rule,
            env: self.env,
            home,
            lookup,
            cwd: self.cwd,
            memo: &mut *self.memo,
            kept: &kept,
        });
        let normalize = |p: &[u32]| {
            if reads.borrow().stopped() {
                return p.to_vec();
            }
            normalize_for_compare(p, home, &mut |n| lookup(n)).unwrap_or_else(|e| {
                kept.keep(ScanError::from(e).into());
                p.to_vec()
            })
        };
        let exists = |p: &[u32]| reads.borrow_mut().path_exists(p);
        let mut sparse = |p: &[u32]| reads.borrow_mut().absent_by_sparsity(p);
        let paths = self.paths;
        let read = anchor.map(|anchor| ClaimRead { anchor, paths });
        let answer = unverifiable_attestations(
            &host,
            verified_paths,
            worktree_root,
            read.as_ref().map(|r| r as &dyn AnchorView),
            stored,
            &mut Reads {
                normalize_for_compare: &normalize,
                path_exists: &exists,
                absent_by_sparsity: &mut sparse,
            },
        );
        match kept.take() {
            Some(e) => Err(e),
            None => answer.map_err(DriftError::Raised),
        }
    }

    /// `compile_targets(values, root=root, mode=mode, absent=absent)`
    /// with the same host's `expanduser`.
    pub fn compile_targets(
        &self,
        values: &[PyStr],
        root: Option<&[u32]>,
        mode: Mode,
        absent: bool,
    ) -> Result<(Vec<PyStr>, Targets), Raised> {
        let (home, lookup) = (self.home, self.lookup);
        let expand = |p: &[u32]| expanduser(p, home, lookup);
        let ctx = self.rule.ctx;
        let host = host_of(ctx.fs, ctx.flavour, &expand);
        compile_targets(&host, values, root, mode, absent)
    }

    /// `interpret_path(raw, mode=mode)` over the same host.
    pub fn interpret(&self, raw: &[u32], mode: Mode) -> Result<Option<PyStr>, Raised> {
        let (home, lookup) = (self.home, self.lookup);
        let expand = |p: &[u32]| expanduser(p, home, lookup);
        let ctx = self.rule.ctx;
        interpret_path(&host_of(ctx.fs, ctx.flavour, &expand), raw, mode, None)
    }

    /// `joined_path(root, raw, mode=mode)` over the same host.
    pub fn joined(&self, root: &[u32], raw: &[u32], mode: Mode) -> Result<Option<PyStr>, Raised> {
        let (home, lookup) = (self.home, self.lookup);
        let expand = |p: &[u32]| expanduser(p, home, lookup);
        let ctx = self.rule.ctx;
        joined_path(&host_of(ctx.fs, ctx.flavour, &expand), root, raw, mode)
    }

    /// `_claim_key(path)` over the same host.
    pub fn key(&self, path: &[u32]) -> Result<PyStr, DriftError> {
        let lookup = self.lookup;
        claim_key(self.rule.ctx.fs, path, self.home, &mut |n| lookup(n)).map_err(key_error)
    }

    /// `_worktree_root_is_live(root)` over the same host. A relative
    /// root is asked of the file system as it is recorded, which reads it
    /// under the process's working directory, as every reader of the
    /// crate asks a relative path. The Windows flavour declines.
    pub fn root_is_live(&self, root: &[u32]) -> Result<bool, Raised> {
        let ctx = self.rule.ctx;
        if ctx.flavour == Flavour::Windows {
            return Err(Raised::NotPorted);
        }
        let (home, lookup) = (self.home, self.lookup);
        let expand = |p: &[u32]| expanduser(p, home, lookup);
        let host = host_of(ctx.fs, ctx.flavour, &expand);
        let real = FlavouredFs {
            fs: ctx.fs,
            flavour: ctx.flavour,
        };
        worktree_root_is_live(&host, &real, root)
    }
}

impl<F: Fs, A: Answers + ?Sized, R: Records + ?Sized> Drift for HostDrift<'_, F, A, R> {
    fn detect(
        &mut self,
        body: &[u32],
        verified_paths: &Paths,
        absent_paths: &Paths,
        worktree_root: Option<&[u32]>,
        anchor: Option<&dyn ReadAnchor>,
    ) -> Result<PathDriftReport, DriftError> {
        let kept = Kept::default();
        let (home, lookup) = (self.home, self.lookup);
        let expand = |p: &[u32]| expanduser(p, home, lookup);
        let ctx = self.rule.ctx;
        let host = host_of(ctx.fs, ctx.flavour, &expand);
        let mut reads = HostReads {
            rule: self.rule,
            env: self.env,
            home,
            lookup,
            cwd: self.cwd,
            memo: &mut *self.memo,
            kept: &kept,
        };
        let matches = citations(&kept);
        let mut scan_lookup = |n: &[u32]| lookup(n);
        let mut fx = effects(&host, &mut reads, home, &mut scan_lookup, &matches);
        let answer = detect_path_drift(
            &mut fx,
            body,
            verified_paths,
            absent_paths,
            worktree_root,
            anchor,
        );
        match kept.take() {
            Some(e) => Err(e),
            None => answer,
        }
    }
}
