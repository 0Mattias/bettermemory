//! `scope_match.py`'s second unit (scope_match-2): the two detectors
//! (`_project_name_matches`, `_project_root_matches`),
//! `detect_scope_mismatch`, the collectors `collect_project_scopes` and
//! `collect_project_roots`, and `project_scopes_and_roots`, the store read
//! behind the write gate's scope-mismatch check (native/README.md, "Scope
//! mismatch's leaves", unit 2).
//!
//! The effects are unit 1's: `home` is what `~` expands to and `probe`
//! answers `_home_ignores_case`; the store is a [`ScopeStore`]. Each
//! scope's name pattern is matched by a walk of its items ([`NameToken`])
//! between the pattern's two lookarounds, read once per body
//! ([`NameBounds`]), so a name of any length is answered; the engine's
//! build of the same pattern ([`name_pattern`]) is the tests' oracle.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

use super::{
    declared_root_covers, declared_root_spans, find_root_occurrence, fold, home_alias, posix,
    roots_of, trim_evidence, EntryKind, Probe, ScopeError, ScopeMismatchEntry, ScopeMismatchReport,
    EVIDENCE_PADDING, MAX_MATCHES, NOISY_NAME_STOPLIST,
};
use crate::pyre::atom::escape;
use crate::pyre::charset::{compile_class, Charset};
use crate::pyre::fold::Lit;
use crate::pyre::parse::parse;
use crate::pyre::regex::Regex;
use crate::pyre::tree::{Node, IGNORECASE, UNICODE};
use crate::pyvalue::PyStr;
use crate::records::Memory;
use crate::unicode::{cps, lower};

const COLON: u32 = ':' as u32;
const DASH: u32 = '-' as u32;
/// The pattern's text before the name's token.
const LOOKBEHIND: &str = r"(?<![A-Za-z0-9_\u00c0-\u052f\u1e00-\u1fff.-])";
/// What stands for each `-` of the name.
const DASH_CLASS: &str = "[-_.]";
/// The pattern's text after the name's token.
const LOOKAHEAD: &str = r"(?![A-Za-z0-9_\u00c0-\u052f\u1e00-\u1fff-]|\.(?=\S))";
/// The prefix of a project scope.
const PROJECTS: [u32; 9] = [
    'p' as u32, 'r' as u32, 'o' as u32, 'j' as u32, 'e' as u32, 'c' as u32, 't' as u32, 's' as u32,
    ':' as u32,
];

/// The `(matches, suggested)` pair the two passes add to in place.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub matches: Vec<ScopeMismatchEntry>,
    pub suggested: BTreeSet<PyStr>,
}

impl Found {
    /// One entry with its evidence trimmed, its scope suggested; whether
    /// the matches have reached [`MAX_MATCHES`] (checked after the push,
    /// as the reference checks it).
    fn add(
        &mut self,
        kind: EntryKind,
        body: &[u32],
        (start, end): (usize, usize),
        scope: &[u32],
    ) -> bool {
        self.matches.push(ScopeMismatchEntry {
            kind,
            evidence: trim_evidence(body, start, end, EVIDENCE_PADDING),
            suggested_scope: scope.to_vec(),
        });
        self.suggested.insert(scope.to_vec());
        self.matches.len() >= MAX_MATCHES
    }
}

/// `re.compile(rf"(?<![A-Za-z0-9_\u00c0-\u052f\u1e00-\u1fff.-]){token}(?![A-Za-z0-9_\u00c0-\u052f\u1e00-\u1fff-]|\.(?=\S))",
/// re.IGNORECASE)` with `token` each `-`-separated segment of `name`
/// through `re.escape`, joined by `[-_.]`, built by the engine. The name
/// pass does not build it ([`NameToken`] walks the same items); the tests
/// hold the walk to it, below the engine's arena (a name of about 4,084
/// code points, past which this answers [`ScopeError::Regex`]).
#[doc(hidden)]
pub fn name_pattern(name: &[u32]) -> Result<Regex, ScopeError> {
    let mut pattern = cps(LOOKBEHIND);
    for (i, segment) in name.split(|&c| c == DASH).enumerate() {
        if i > 0 {
            pattern.extend(cps(DASH_CLASS));
        }
        pattern.extend(escape(segment));
    }
    pattern.extend(cps(LOOKAHEAD));
    Regex::new(&pattern, IGNORECASE).map_err(ScopeError::Regex)
}

/// The spans `name_pattern(name).finditer(body)` yields, by the engine:
/// the oracle of [`name_spans`].
#[doc(hidden)]
pub fn name_spans_by_engine(name: &[u32], body: &[u32]) -> Result<Vec<(usize, usize)>, ScopeError> {
    let pattern = name_pattern(name)?;
    let found = pattern
        .finditer(body, 0, body.len() as isize)
        .expect("a str pattern searches a str");
    Ok(found
        .iter()
        .map(|m| {
            let (a, b) = m.span(0).expect("group 0 takes part");
            (a as usize, b as usize)
        })
        .collect())
}

/// The same spans by the walk: [`NameToken::candidates`] over
/// [`NameBounds`].
#[doc(hidden)]
pub fn name_spans(name: &[u32], body: &[u32]) -> Vec<(usize, usize)> {
    let bounds = NameBounds::new(body);
    NameToken::new(name).candidates(body, &bounds).collect()
}

/// The one-code-point classes the pattern reads besides the name's
/// literals, each as the pattern holds it: the lookbehind's class, the
/// lookahead's class, its `\.`, the `\S` after that, and the `[-_.]` that
/// stands for a `-`. Bit `i` of a code point's mask is whether class `i`
/// takes it.
const CLASSES: [&str; 5] = [
    r"[A-Za-z0-9_\u00c0-\u052f\u1e00-\u1fff.-]",
    r"[A-Za-z0-9_\u00c0-\u052f\u1e00-\u1fff-]",
    r"\.",
    r"\S",
    DASH_CLASS,
];
const BEFORE: u8 = 1;
const AFTER: u8 = 1 << 1;
const DOT: u8 = 1 << 2;
const NOT_SPACE: u8 = 1 << 3;
const SEPARATOR: u8 = 1 << 4;

/// One of [`CLASSES`] as the engine compiles it under IGNORECASE: a
/// literal (`\.`) or a class (`IN` or `IN_UNI_IGNORE`), tested by the
/// engine's own test of one code point.
enum OneCodePoint {
    Lit(Lit),
    Class(Charset),
}

impl OneCodePoint {
    fn new(text: &str) -> OneCodePoint {
        let (tree, state) =
            parse(&cps(text), true, IGNORECASE).expect("the engine parses a one-code-point class");
        match tree.0.as_slice() {
            [Node::Literal(c)] => OneCodePoint::Lit(
                Lit::new(*c, state.flags).expect("a str pattern folds by Unicode"),
            ),
            [Node::In(members)] => OneCodePoint::Class(
                compile_class(members, state.flags).expect("the engine compiles the class"),
            ),
            _ => unreachable!("each of CLASSES reads one code point"),
        }
    }

    fn takes(&self, c: u32) -> bool {
        match self {
            OneCodePoint::Lit(lit) => lit.matches(c),
            OneCodePoint::Class(class) => class.contains(c),
        }
    }
}

/// The classes compiled once per process.
fn compiled() -> &'static [OneCodePoint; 5] {
    static BUILT: OnceLock<[OneCodePoint; 5]> = OnceLock::new();
    BUILT.get_or_init(|| CLASSES.map(OneCodePoint::new))
}

/// The classes built as whole patterns by the engine: the oracle of
/// [`mask_of`].
fn classes() -> &'static [Regex; 5] {
    static BUILT: OnceLock<[Regex; 5]> = OnceLock::new();
    BUILT.get_or_init(|| {
        CLASSES.map(|class| {
            Regex::new_str(class, IGNORECASE).expect("the engine builds a one-code-point class")
        })
    })
}

/// The classes that take `c`, each a whole pattern the engine matches
/// against `c` alone: the tests' oracle of [`mask_of`].
#[doc(hidden)]
pub fn mask_by_engine(c: u32) -> u8 {
    classes().iter().enumerate().fold(0, |mask, (i, class)| {
        let one = std::slice::from_ref(&c);
        let hit = class
            .r#match(one, 0, 1)
            .expect("a str pattern matches a str")
            .is_some();
        mask | (u8::from(hit) << i)
    })
}

/// The classes that take `c`, each by the compiled class's own test: a
/// lowering and a few members, so a body's cost does not grow with the
/// number of distinct code points it holds.
#[doc(hidden)]
pub fn mask_of(c: u32) -> u8 {
    compiled()
        .iter()
        .enumerate()
        .fold(0, |mask, (i, class)| mask | (u8::from(class.takes(c)) << i))
}

/// Where the pattern's lookarounds hold in one body, read once for every
/// scope: `(?<![A-Za-z0-9_\u00c0-\u052f\u1e00-\u1fff.-])` at `i` (no code point before, or one the
/// class does not take), `(?![A-Za-z0-9_\u00c0-\u052f\u1e00-\u1fff-]|\.(?=\S))` at `i` (no code
/// point there, or one the class does not take that is not a `.` followed
/// by a code point `\S` takes), and each code point's `[-_.]`.
#[doc(hidden)]
pub struct NameBounds {
    masks: Vec<u8>,
    /// Bit 0: the lookbehind holds at the index; bit 1: the lookahead.
    at: Vec<u8>,
}

impl NameBounds {
    pub fn new(body: &[u32]) -> NameBounds {
        let masks: Vec<u8> = body.iter().map(|&c| mask_of(c)).collect();
        let at = (0..=masks.len())
            .map(|i| {
                let start = i == 0 || masks[i - 1] & BEFORE == 0;
                let end = masks.get(i).is_none_or(|&m| {
                    m & AFTER == 0
                        && !(m & DOT != 0 && masks.get(i + 1).is_some_and(|&n| n & NOT_SPACE != 0))
                });
                u8::from(start) | (u8::from(end) << 1)
            })
            .collect();
        NameBounds { masks, at }
    }

    fn starts(&self, i: usize) -> bool {
        self.at[i] & 1 != 0
    }

    fn ends(&self, i: usize) -> bool {
        self.at[i] & 2 != 0
    }
}

/// One item of a name's token, which reads one code point: a literal of
/// the name as `_compile` emits it under IGNORECASE (`re.escape` makes each
/// code point of a segment one literal), or the `[-_.]` that stands for a
/// `-`.
#[derive(Clone, Copy, Debug)]
enum Item {
    Lit(Lit),
    Separator,
}

/// A name's token as `_sre` matches it, one item per code point of the
/// name, so a match is as long as the name.
#[doc(hidden)]
pub struct NameToken(Vec<Item>);

impl NameToken {
    pub fn new(name: &[u32]) -> NameToken {
        NameToken(
            name.iter()
                .map(|&c| match c {
                    DASH => Item::Separator,
                    _ => Item::Lit(
                        Lit::new(c, IGNORECASE | UNICODE).expect("a str pattern folds by Unicode"),
                    ),
                })
                .collect(),
        )
    }

    /// Whether the items match the code points from `at`, which hold at
    /// least as many.
    fn matches_at(&self, body: &[u32], bounds: &NameBounds, at: usize) -> bool {
        self.0.iter().enumerate().all(|(k, item)| match item {
            Item::Lit(lit) => lit.matches(body[at + k]),
            Item::Separator => bounds.masks[at + k] & SEPARATOR != 0,
        })
    }

    /// The spans `finditer` yields, lazily: from each start on, the
    /// lookbehind, then the items, then the lookahead, as `_sre` tries them
    /// (the pattern has no literal prefix, so it tries every start); the
    /// next search from the match's end, or one further for an empty one.
    pub fn candidates<'a>(
        &'a self,
        body: &'a [u32],
        bounds: &'a NameBounds,
    ) -> impl Iterator<Item = (usize, usize)> + 'a {
        let len = self.0.len();
        let mut at = 0usize;
        std::iter::from_fn(move || {
            while at + len <= body.len() {
                let a = at;
                at += 1;
                if bounds.starts(a) && self.matches_at(body, bounds, a) && bounds.ends(a + len) {
                    at = at.max(a + len);
                    return Some((a, a + len));
                }
            }
            None
        })
    }
}

/// `scope.split(":", 1)[1] if ":" in scope else ""`.
fn name_of(scope: &[u32]) -> &[u32] {
    scope
        .iter()
        .position(|&c| c == COLON)
        .map_or(&[][..], |i| &scope[i + 1..])
}

/// `_project_name_matches(body, declared, project_scopes, project_roots,
/// found)`: the declared roots' spans first ([`declared_root_spans`],
/// which reads the home and the probe only for a declared scope with a
/// root); then over `project_scopes` sorted (a set: a member listed twice
/// is read once), each undeclared scope whose name (after the first `:`)
/// has three code points or more and whose `str.lower` is not in the
/// stoplist: the first match of its pattern ([`NameToken`]) that no span
/// holds (`lo <= start and end <= hi`) is a `project_name` entry, until
/// the matches reach five. The body's [`NameBounds`] are read once, at the
/// first scope searched.
pub fn project_name_matches(
    body: &[u32],
    declared: &[PyStr],
    project_scopes: &[PyStr],
    project_roots: &[(PyStr, PyStr)],
    found: &mut Found,
    home: Option<&[u32]>,
    probe: &mut Probe<'_>,
) -> Result<(), ScopeError> {
    let spans = declared_root_spans(body, declared, project_roots, home, probe)?;
    let declared: HashSet<&[u32]> = declared.iter().map(Vec::as_slice).collect();
    let scopes: BTreeSet<&[u32]> = project_scopes.iter().map(Vec::as_slice).collect();
    let mut bounds = None;
    for scope in scopes {
        if declared.contains(scope) {
            continue;
        }
        let name = name_of(scope);
        if name.len() < 3 {
            continue;
        }
        let lowered = lower(name);
        if NOISY_NAME_STOPLIST
            .iter()
            .any(|word| word.chars().map(u32::from).eq(lowered.iter().copied()))
        {
            continue;
        }
        let token = NameToken::new(name);
        let bounds = bounds.get_or_insert_with(|| NameBounds::new(body));
        let outside = |&(a, b): &(usize, usize)| !spans.iter().any(|&(lo, hi)| lo <= a && b <= hi);
        let Some(hit) = token.candidates(body, bounds).find(outside) else {
            continue;
        };
        if found.add(EntryKind::ProjectName, body, hit, scope) {
            break;
        }
    }
    Ok(())
}

/// `_project_root_matches(body, declared, project_roots, found)`: over
/// `project_roots` sorted by scope (the dict's items: a later key wins),
/// each scope neither declared nor suggested with a non-empty root whose
/// fold is no declared root's fold, and whose lowered fold is no lowered
/// declared fold unless `probe(root)` answers False (asked only then):
/// the root's first [`find_root_occurrence`], else its [`home_alias`]'s
/// (contracted), not covered by a declared root
/// ([`declared_root_covers`]), is a `project_root` entry, until the
/// matches reach five.
pub fn project_root_matches(
    body: &[u32],
    declared: &[PyStr],
    project_roots: &[(PyStr, PyStr)],
    found: &mut Found,
    home: Option<&[u32]>,
    probe: &mut Probe<'_>,
) -> Result<(), ScopeError> {
    posix()?;
    let roots: BTreeMap<&[u32], &[u32]> = project_roots
        .iter()
        .map(|(scope, root)| (scope.as_slice(), root.as_slice()))
        .collect();
    let declared: HashSet<&[u32]> = declared.iter().map(Vec::as_slice).collect();
    let declared_roots: Vec<PyStr> = declared
        .iter()
        .filter_map(|scope| roots.get(scope))
        .filter(|root| !root.is_empty())
        .map(|root| root.to_vec())
        .collect();
    let folded_declared: HashSet<PyStr> = declared_roots.iter().map(|r| fold(r)).collect();
    let lowered_declared: HashSet<PyStr> = folded_declared.iter().map(|f| lower(f)).collect();
    for (&scope, &root) in &roots {
        if declared.contains(scope) || found.suggested.contains(scope) || root.is_empty() {
            continue;
        }
        let folded_root = fold(root);
        if folded_declared.contains(&folded_root) {
            continue;
        }
        if lowered_declared.contains(&lower(&folded_root)) && probe(root)? {
            continue;
        }
        let mut contracted = false;
        let mut hit = find_root_occurrence(body, root);
        if hit.is_none() {
            if let Some(alias) = home_alias(root, home, probe)? {
                hit = find_root_occurrence(body, &alias);
                contracted = true;
            }
        }
        let Some((idx, end)) = hit else {
            continue;
        };
        if declared_root_covers(body, idx, root, &declared_roots, contracted, home, probe)? {
            continue;
        }
        if found.add(EntryKind::ProjectRoot, body, (idx, end), scope) {
            break;
        }
    }
    Ok(())
}

/// `detect_scope_mismatch(body=..., declared_scopes=..., project_scopes=...,
/// project_roots=...)`: an empty body is the empty report before anything
/// is read; else [`project_name_matches`], then [`project_root_matches`]
/// while the matches are under five and `project_roots` is not empty; the
/// suggested scopes sorted. The home is read only where a leaf needs it,
/// so an unknown home raises (`ScopeError::Home`) only for a body whose
/// declared scopes have a root, or whose pass over the roots tries an
/// alias: the docstring's "never raises" does not hold.
pub fn detect_scope_mismatch(
    body: &[u32],
    declared_scopes: &[PyStr],
    project_scopes: &[PyStr],
    project_roots: &[(PyStr, PyStr)],
    home: Option<&[u32]>,
    probe: &mut Probe<'_>,
) -> Result<ScopeMismatchReport, ScopeError> {
    if body.is_empty() {
        return Ok(ScopeMismatchReport::default());
    }
    let mut found = Found::default();
    project_name_matches(
        body,
        declared_scopes,
        project_scopes,
        project_roots,
        &mut found,
        home,
        probe,
    )?;
    if found.matches.len() < MAX_MATCHES && !project_roots.is_empty() {
        project_root_matches(
            body,
            declared_scopes,
            project_roots,
            &mut found,
            home,
            probe,
        )?;
    }
    Ok(ScopeMismatchReport {
        matches: found.matches,
        suggested_scopes: found.suggested.into_iter().collect(),
    })
}

fn is_project(scope: &[u32]) -> bool {
    scope.starts_with(&PROJECTS)
}

/// `dict[str, Counter[str]]` as `_roots_of` reads it: the scopes in
/// insertion order, each with its working directories in insertion order.
#[derive(Default)]
struct ByScope {
    items: Vec<(PyStr, Vec<(PyStr, u64)>)>,
    scope_at: HashMap<PyStr, usize>,
    cwd_at: HashMap<(usize, PyStr), usize>,
}

impl ByScope {
    /// `by_scope.setdefault(scope, Counter())[cwd] += n`.
    fn add(&mut self, scope: &[u32], cwd: &[u32], n: u64) {
        let items = &mut self.items;
        let s = *self.scope_at.entry(scope.to_vec()).or_insert_with(|| {
            items.push((scope.to_vec(), Vec::new()));
            items.len() - 1
        });
        let counts = &mut items[s].1;
        let c = *self.cwd_at.entry((s, cwd.to_vec())).or_insert_with(|| {
            counts.push((cwd.to_vec(), 0));
            counts.len() - 1
        });
        counts[c].1 = counts[c].1.saturating_add(n);
    }
}

/// `collect_project_scopes(memories)`: every scope that starts with
/// `projects:` and is longer than it.
pub fn collect_project_scopes<'a>(
    memories: impl IntoIterator<Item = &'a Memory>,
) -> BTreeSet<PyStr> {
    memories
        .into_iter()
        .flat_map(|m| &m.fields.scopes)
        .filter(|scope| is_project(scope) && scope.len() > PROJECTS.len())
        .cloned()
        .collect()
}

/// `collect_project_roots(memories)`: over the records whose
/// `origin.cwd` is set and not empty, each scope that starts with
/// `projects:` (a bare `projects:` too) counts that directory once per
/// listing; then [`roots_of`], which reads the home first.
pub fn collect_project_roots<'a>(
    memories: impl IntoIterator<Item = &'a Memory>,
    home: Option<&[u32]>,
    probe: &mut Probe<'_>,
) -> Result<Vec<(PyStr, PyStr)>, ScopeError> {
    let mut by = ByScope::default();
    for m in memories {
        let cwd = m.fields.origin.as_ref().and_then(|o| o.cwd.as_deref());
        let Some(cwd) = cwd.filter(|cwd| !cwd.is_empty()) else {
            continue;
        };
        for scope in m.fields.scopes.iter().filter(|scope| is_project(scope)) {
            by.add(scope, cwd, 1);
        }
    }
    roots_of(&by.items, home, probe)
}

/// The memo key `("project scopes and roots",)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScopeMemoKey {
    ProjectScopesAndRoots,
}

impl ScopeMemoKey {
    /// The tuple's one member.
    pub fn as_str(self) -> &'static str {
        match self {
            ScopeMemoKey::ProjectScopesAndRoots => "project scopes and roots",
        }
    }
}

/// One row of `Store.digest_scope_groups`: a distinct `(scopes, cwd)` of
/// the active records and how many carry it (`COUNT(*)`: at least one,
/// and the counts sum to the records' number, so no sum saturates).
pub type ScopeGroup = (Vec<PyStr>, PyStr, u64);

/// `project_scopes_and_roots`' answer: the scopes (a set) and the roots
/// (a dict's items in insertion order).
pub type ScopesAndRoots = (BTreeSet<PyStr>, Vec<(PyStr, PyStr)>);

/// What one memo computation answers: None where the digest is not
/// available.
pub type ComputedScopes = Result<Option<ScopesAndRoots>, ScopeError>;

/// The store methods `project_scopes_and_roots` calls, by their reference
/// names.
pub trait ScopeStore: Sized {
    /// `digest_scope_groups()`: the groups in the order `load_all` first
    /// meets each; None when the digest is not available.
    fn digest_scope_groups(&mut self) -> Option<Vec<ScopeGroup>>;
    /// `digest_memo(key, compute)`: `compute`'s answer, or the one kept
    /// for `key` while no record has changed. An answer of None, or an
    /// error, is never kept.
    fn digest_memo(
        &mut self,
        key: &ScopeMemoKey,
        compute: &mut dyn FnMut(&mut Self) -> ComputedScopes,
    ) -> ComputedScopes;
    /// `load_all()`: the active records.
    fn load_all(&mut self) -> Vec<Memory>;
}

/// `project_scopes_and_roots(store)`: through `digest_memo`, the scopes and
/// the roots of [`ScopeStore::digest_scope_groups`] (each group's count
/// added per scope that starts with `projects:`, for a non-empty cwd; the
/// scopes longer than the prefix kept), the computation None where the
/// groups are; a None from the memo scans `load_all` through the two
/// collectors. The kept answer is copied out.
pub fn project_scopes_and_roots<S: ScopeStore>(
    store: &mut S,
    home: Option<&[u32]>,
    probe: &mut Probe<'_>,
) -> Result<ScopesAndRoots, ScopeError> {
    let found = {
        let mut compute = |store: &mut S| -> ComputedScopes {
            let Some(groups) = store.digest_scope_groups() else {
                return Ok(None);
            };
            let mut scopes = BTreeSet::new();
            let mut by = ByScope::default();
            for (group_scopes, cwd, count) in &groups {
                for scope in group_scopes.iter().filter(|scope| is_project(scope)) {
                    if scope.len() > PROJECTS.len() {
                        scopes.insert(scope.clone());
                    }
                    if !cwd.is_empty() {
                        by.add(scope, cwd, *count);
                    }
                }
            }
            Ok(Some((scopes, roots_of(&by.items, home, &mut *probe)?)))
        };
        store.digest_memo(&ScopeMemoKey::ProjectScopesAndRoots, &mut compute)?
    };
    if let Some(found) = found {
        return Ok(found);
    }
    let memories = store.load_all();
    Ok((
        collect_project_scopes(&memories),
        collect_project_roots(&memories, home, probe)?,
    ))
}
