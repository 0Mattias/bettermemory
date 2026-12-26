"""Scope-mismatch detection for memory_write.

Same design family as `durability.py`: a write-time gate that flags a
candidate body whose declared `scopes` look out of step with what the
body talks about. Two heuristics:

1. **Project-name match**: the body cites the ``<name>`` portion of an
   existing ``projects:<name>`` scope as a word-boundary token, but
   that scope isn't in the declared scope list. Strong signal: the
   model is writing about Project Foo while only tagging the memory
   with ``tools``. The fix is usually to add the project scope.

2. **Project-root match**: the body cites a filesystem path under a
   project root that the store has previously associated with a
   ``projects:<name>`` scope (via memories' ``origin.cwd``). Catches
   the "I wrote a memory under projects:foo's tree but tagged it
   ``tools``" mistake. Quieter signal — paths are a noisy substrate
   — but useful when origin metadata is reliable.

The output is a `ScopeMismatchReport` carrying ``matches`` (the
specific evidence) and ``suggested_scopes`` (the deduplicated set of
scopes the writer should consider adding). When the suggested scope is
already declared we skip it: a multi-scope write that does carry the
relevant project tag is fine, the body just happens to also reference
another project legitimately (ports, dependencies, cross-cutting
notes).

Mirrors the `transient_warning` / `duplicate` write-time gates: the
caller can override via ``acknowledge_scope_mismatch=True`` on
`memory_write`, the override is logged, and the stats can be reviewed
in a future curation pass to see whether the heuristic is producing
too many false positives.
"""

from __future__ import annotations

import os
import re
from collections import Counter
from dataclasses import dataclass
from typing import Any, Iterable

from ._paths import home_folder
from .models import Memory
from .verify import _fold_altsep, _home_ignores_case


# Cap the per-write evidence list — a body that mentions five different
# projects is pathological enough that we don't need to enumerate every
# match for the response. The first hits are the most actionable; the
# tail just inflates the JSON.
_MAX_MATCHES = 5

# Project names that double as everyday English/dev nouns. Once a
# `projects:docs` scope exists, every body that says "inline docs" would
# bounce, and a repository folder called `api` turned away every note about
# calling an API — far noisier than the 1-2 char names the length guard below
# already rejects. Same static-guard stance: skip the bare-token pass
# for these names and rely on the project-root pass, which stays
# precise for such repos (their filesystem root is still distinctive).
_NOISY_NAME_STOPLIST = frozenset(
    {
        "api",
        "app",
        "apps",
        "backend",
        "blog",
        "build",
        "client",
        "config",
        "configs",
        "data",
        "doc",
        "docs",
        "frontend",
        "mobile",
        "note",
        "notes",
        "platform",
        "script",
        "scripts",
        "server",
        "service",
        "site",
        "src",
        "test",
        "tests",
        "web",
        "website",
    }
)


def is_common_name(name: str) -> bool:
    """Whether a project's name is too short, or an everyday word, to say
    that a text holding it is about the project."""
    return len(name) < 3 or name.lower() in _NOISY_NAME_STOPLIST


@dataclass(frozen=True)
class ScopeMismatchEntry:
    """One piece of evidence for a scope-mismatch.

    `kind` is ``"project_name"`` (a token in the body matched a known
    ``projects:<name>`` scope) or ``"project_root"`` (a path in the
    body falls under a directory associated with a known project
    scope). `evidence` is the matched substring (capped to keep the
    response bounded). `suggested_scope` is the scope the writer
    should consider adding.
    """

    kind: str
    evidence: str
    suggested_scope: str

    def to_dict(self) -> dict[str, str]:
        return {
            "kind": self.kind,
            "evidence": self.evidence,
            "suggested_scope": self.suggested_scope,
        }


@dataclass(frozen=True)
class ScopeMismatchReport:
    """Aggregate verdict from `detect_scope_mismatch`.

    `has_mismatch` is the load-bearing field — `memory_write` branches
    on it to decide whether to gate the write or pass through.
    `matches` carries the evidence for the model so it can decide
    whether the suggestion is real or whether to override.
    `suggested_scopes` is the deduplicated, sorted set of scopes the
    matches imply.
    """

    matches: tuple[ScopeMismatchEntry, ...]
    suggested_scopes: tuple[str, ...]

    @property
    def has_mismatch(self) -> bool:
        return bool(self.matches)


# What goes on a word a project's name is part of: "fooé" and "straßenfoo" are
# words of their own. The letters of Latin, Greek and Cyrillic, with their
# combining marks. Of other scripts none: Japanese and Korean set a particle
# straight after a name, and there the name stands for itself.
_NAME_LETTERS = r"A-Za-z0-9_\u00c0-\u052f\u1e00-\u1fff"


def _project_name_matches(
    body: str,
    declared: set[str],
    project_scopes: set[str],
    project_roots: dict[str, str],
    found: tuple[list[ScopeMismatchEntry], set[str]],
) -> tuple[list[ScopeMismatchEntry], set[str]]:
    """Add undeclared project names in `body` to `found` in place; return its list and set."""
    matches, suggested = found
    # For each `projects:<name>` scope, look for `<name>` as a
    # whole-token match in the body. The boundary semantics mirror the
    # project-root pass's trailing guard: letters and digits plus `-`, `_`,
    # and a segment-continuing `.` extend a token (so `foo` must not
    # match inside `foo-bar` or `payments-api`'s `api` — those are
    # *different* projects that merely share characters), while `/`,
    # whitespace, and closing punctuation (including a sentence-final
    # `.`) are legitimate boundaries. Hyphens in the scope name match
    # any of `-`, `_`, `.` in the body: the scope grammar
    # (`models.py`'s `validate_scope`) only permits hyphens, so a repo
    # named `data_pipeline` can only ever be tagged
    # `projects:data-pipeline` and the body's natural spelling would
    # never match the literal tag. The loop is bounded by the number
    # of project scopes, which is small in practice (low tens).
    declared_root_spans = _declared_root_spans(body, declared, project_roots)
    for scope in sorted(project_scopes):
        if scope in declared:
            continue
        name = scope.split(":", 1)[1] if ":" in scope else ""
        if not name or len(name) < 3:
            # Two-character project names are too noisy to match safely.
            continue
        if name.lower() in _NOISY_NAME_STOPLIST:
            # Common-noun repo names fire on ordinary prose ("prefers
            # terse inline docs"); the project-root pass still covers
            # paths under such a repo's tree.
            continue
        token = "[-_.]".join(re.escape(seg) for seg in name.split("-"))
        pattern = re.compile(
            rf"(?<![{_NAME_LETTERS}.-]){token}(?![{_NAME_LETTERS}-]|\.(?=\S))",
            re.IGNORECASE,
        )
        m: re.Match[str] | None = None
        for candidate in pattern.finditer(body):
            if any(
                lo <= candidate.start() and candidate.end() <= hi
                for lo, hi in declared_root_spans
            ):
                # The token sits inside a cited path that a declared
                # scope's root covers (nested project trees: the parent
                # name is a segment of every child path). The declared
                # tag already explains the reference.
                continue
            m = candidate
            break
        if m is None:
            continue
        evidence = _trim_evidence(body, m.start(), m.end())
        matches.append(
            ScopeMismatchEntry(
                kind="project_name",
                evidence=evidence,
                suggested_scope=scope,
            )
        )
        suggested.add(scope)
        if len(matches) >= _MAX_MATCHES:
            break
    return matches, suggested


def _project_root_matches(
    body: str,
    declared: set[str],
    project_roots: dict[str, str],
    found: tuple[list[ScopeMismatchEntry], set[str]],
) -> tuple[list[ScopeMismatchEntry], set[str]]:
    """Add undeclared project roots in `body` to `found` in place; return its list and set."""
    matches, suggested = found
    declared_roots = {project_roots[s] for s in declared if project_roots.get(s)}
    # Folded twin of `declared_roots` for the identity check below
    # only. The raw set keeps each declared root's ORIGINAL spelling
    # because `_declared_root_covers` probes the body verbatim with
    # it (and via `_home_alias`, whose tail is spelling-preserving).
    folded_declared_roots = {
        _fold_altsep(dr, os.sep, os.altsep) for dr in declared_roots
    }
    # Lowercased twin of the folded twin, for the case-modulo leg of
    # the same identity check. Pure string prep — whether a
    # case-variant pair really names one directory is decided by a
    # filesystem probe at the comparison, never assumed.
    lowered_declared_roots = {fdr.lower() for fdr in folded_declared_roots}
    for scope, root in sorted(project_roots.items()):
        if scope in declared or scope in suggested:
            continue
        if not root:
            continue
        folded_root = _fold_altsep(root, os.sep, os.altsep)
        if folded_root in folded_declared_roots:
            # The candidate's inferred root names the same directory
            # as a declared scope's root — byte-identical, or (on
            # Windows) the same path in the other separator family,
            # which a hand-edited or cross-machine-synced store can
            # carry. Monorepo sub-projects sharing one checkout, or
            # a foreign scope whose memories were written from the
            # declared project's cwd. The declared tag already
            # explains any path under that root; the colliding
            # scope carries zero discriminating signal. Byte
            # equality here lost the suppression whenever the two
            # spellings diverged — the same raw-comparison class
            # `_home_alias` shed, failing toward noise instead of
            # silence.
            continue
        if folded_root.lower() in lowered_declared_roots and _home_ignores_case(root):
            # CASE leg of the same identity check, mirroring the
            # byte-then-probe pairing of `verify_candidates._is_under_home`:
            # the folded comparison above settles every store on its
            # own, and only a case-modulo collision asks the
            # filesystem (`_home_ignores_case` — generic over any
            # path despite its name) whether the candidate's own
            # spelling resolves case-insensitively. On a folding
            # volume (Windows NTFS, default macOS APFS) a re-cased
            # spelling — the lowercase drive letter some shells
            # record into a synced store — names the SAME directory,
            # and byte membership kept losing this suppression
            # exactly like the separator gap above. The probe fails
            # closed: a candidate directory absent from the local
            # filesystem (a store synced from another machine)
            # cannot be probed and keeps byte semantics — the
            # deliberate residue of probe-don't-assume, disclosed
            # here rather than papered over with a platform guess.
            continue
        # Substring match — if the body contains the project root as
        # a literal substring (absolute, or tilde-contracted when the
        # root lives under the home directory — the most common
        # prose spelling for home paths), that's the cue. Cheaper
        # than a path extractor that has to handle backticks vs.
        # bare paths (the durability module already does that for
        # path drift; duplicating it here would be over-engineering
        # for a quieter signal). False positives are tempered by the
        # boundary checks on either side (see
        # `_find_root_occurrence`): a root like `projects:foo`'s
        # `/.../foo` must not over-match a sibling tree
        # `/.../foobar/...` or `/.../foo-bar/...` whose last segment
        # merely shares the prefix.
        contracted = False
        hit = _find_root_occurrence(body, root)
        if hit is None and (alias := _home_alias(root)) is not None:
            hit = _find_root_occurrence(body, alias)
            contracted = True
        if hit is None:
            continue
        idx, end = hit
        if _declared_root_covers(
            body, idx, root, declared_roots, contracted=contracted
        ):
            # A declared scope's root extends the candidate root at
            # this very match (nested project trees): the cited path
            # is most specifically covered by a project the write
            # already carries, so demanding the parent/ancestor
            # scope adds nothing.
            continue
        evidence = _trim_evidence(body, idx, end)
        matches.append(
            ScopeMismatchEntry(
                kind="project_root",
                evidence=evidence,
                suggested_scope=scope,
            )
        )
        suggested.add(scope)
        if len(matches) >= _MAX_MATCHES:
            break
    return matches, suggested


def detect_scope_mismatch(
    *,
    body: str,
    declared_scopes: list[str],
    project_scopes: set[str],
    project_roots: dict[str, str],
) -> ScopeMismatchReport:
    """Scan `body` for evidence that `declared_scopes` is mis-tagged.

    `project_scopes` is the set of every ``projects:<name>`` scope the
    store has seen (active or tombstoned). `project_roots` maps each
    such scope to its inferred filesystem root prefix (the most
    common ``origin.cwd`` for memories under that scope). Either map
    being empty just disables the corresponding check; the function
    never raises.

    Returns a `ScopeMismatchReport`. An empty report (`has_mismatch`
    False) means no mismatch surfaced — the write should proceed.
    """
    declared = set(declared_scopes)
    matches: list[ScopeMismatchEntry] = []
    suggested: set[str] = set()

    if not body:
        return ScopeMismatchReport(matches=(), suggested_scopes=())

    # Pass 1: project-name token matches.
    matches, suggested = _project_name_matches(
        body, declared, project_scopes, project_roots, (matches, suggested)
    )

    # Pass 2: project-root path matches.
    #
    # Only run when we have headroom in the matches budget — a body
    # that already produced 5 project-name hits doesn't need more
    # evidence. We also short-circuit when no roots are available
    # (typical until enough memories have been written under
    # `projects:*` scopes for the inference to converge).
    if len(matches) < _MAX_MATCHES and project_roots:
        matches, suggested = _project_root_matches(
            body, declared, project_roots, (matches, suggested)
        )

    return ScopeMismatchReport(
        matches=tuple(matches),
        suggested_scopes=tuple(sorted(suggested)),
    )


def collect_project_scopes(memories: Iterable[Memory]) -> set[str]:
    """Distinct ``projects:<name>`` scopes across the store."""
    out: set[str] = set()
    for m in memories:
        for scope in m.scopes:
            if scope.startswith("projects:") and len(scope) > len("projects:"):
                out.add(scope)
    return out


def collect_project_roots(memories: Iterable[Memory]) -> dict[str, str]:
    """Map each ``projects:<name>`` scope to an inferred cwd prefix.

    For each scope, take the most common ``origin.cwd`` across
    memories tagged with it. We pick "most common" rather than
    "longest common prefix" for two reasons: most projects in
    practice live under one canonical cwd (LCS would just be that
    cwd anyway), and a stray write from inside a subdirectory
    shouldn't shrink the root. A scope with no origin info anywhere
    is omitted — we have no signal to populate the value.

    SEPARATORS: the degenerate-root guard folds both comparands
    through `verify_candidates._fold_altsep` (alternate separator → primary,
    identity on POSIX), so on Windows a home cwd spelled with the
    forward slashes the OS accepts (``C:/Users/me``, or a mixed
    spelling) is dropped exactly like the backslash-canonical form
    `Path.home()` renders. Byte equality let such a spelling — a
    hand-edited or cross-machine-synced store; `origin.capture`
    itself records ``str(Path.cwd().resolve())``, which is OS-native
    — through as a store-wide prefix-matching root: the exact
    fail-open cascade the guard exists to stop. Kept roots stay in
    the store's ORIGINAL spelling; only the guard comparison folds.

    CASE: the folded comparison against home is byte-first; a cwd that
    spells home only modulo case (the lowercase drive letter some
    shells record, a re-cased ``/users/me`` segment in a hand-edited
    store) is dropped only when the filesystem confirms home's volume
    folds case — `verify_candidates._home_ignores_case`, the same probe
    `verify_candidates._is_under_home` pairs with its fold, asked lazily and at
    most once per call. On a folding volume such a spelling IS the
    home directory, and byte equality let it through as a store-wide
    prefix-matching root; on a case-sensitive volume it is genuinely a
    different directory and stays a legitimate root. The ``os.sep``
    arm needs no case leg — separators carry no case.
    """
    by_scope: dict[str, Counter[str]] = {}
    for m in memories:
        if m.origin is None or not m.origin.cwd:
            continue
        cwd = m.origin.cwd
        for scope in m.scopes:
            if not scope.startswith("projects:"):
                continue
            by_scope.setdefault(scope, Counter())[cwd] += 1
    return _roots_of(by_scope)


def project_scopes_and_roots(store: Any) -> tuple[set[str], dict[str, str]]:
    """`collect_project_scopes` and `collect_project_roots` of every active
    record, read from the store's digest (`Store.digest_scope_groups`: one
    row per distinct scopes and working directory, with its count, in the
    order the records first carry them) and not from the records. The
    counts and the order each scope first meets a directory are the full
    scan's, so the most common directory, ties included, is too. A store
    whose digest is not available is scanned."""

    def compute() -> tuple[frozenset[str], dict[str, str]] | None:
        groups = store.digest_scope_groups()
        if groups is None:
            return None
        scopes: set[str] = set()
        by_scope: dict[str, Counter[str]] = {}
        for group_scopes, cwd, count in groups:
            for scope in group_scopes:
                if not scope.startswith("projects:"):
                    continue
                if len(scope) > len("projects:"):
                    scopes.add(scope)
                if cwd:
                    by_scope.setdefault(scope, Counter())[cwd] += count
        return frozenset(scopes), _roots_of(by_scope)

    found = store.digest_memo(("project scopes and roots",), compute)
    if found is None:
        memories = store.load_all()
        return collect_project_scopes(memories), collect_project_roots(memories)
    return set(found[0]), dict(found[1])


def _folded_home() -> str:
    """The home folder in this platform's separator, empty where none is
    known: no path is the home then, and none has a ``~`` spelling."""
    return _fold_altsep(home_folder() or "", os.sep, os.altsep)


def _roots_of(by_scope: dict[str, Counter[str]]) -> dict[str, str]:
    """Each scope's most common working directory, less the degenerate
    roots (`collect_project_roots`' docstring)."""
    out: dict[str, str] = {}
    home = _folded_home()
    # Probed lazily: only a case-modulo home spelling ever asks the
    # filesystem, and at most once per call.
    home_folds_case: bool | None = None
    for scope, counter in by_scope.items():
        # `most_common(1)` returns [(value, count)]; pick the value.
        root = counter.most_common(1)[0][0]
        folded = _fold_altsep(root, os.sep, os.altsep)
        if folded == home or folded == os.sep:
            # Degenerate root: a dotfiles-style project worked from
            # `$HOME` (or a stray session at the filesystem root) would
            # prefix-match essentially every path the user ever cites,
            # bouncing unrelated writes store-wide. Dropping it trades a
            # quiet false negative for that cascade — the same
            # "quieter signal" bias the root pass already documents.
            # (`folded == os.sep` is the old `root == "/"` with both
            # sides folded: byte-identical on POSIX, and on Windows it
            # also catches the ``\`` spelling of the root marker.)
            continue
        if folded.lower() == home.lower():
            # Case-variant spelling of home — the same directory on a
            # folding volume, a different one on a sensitive volume.
            # Ask the filesystem, don't guess (CASE paragraph above).
            if home_folds_case is None:
                home_folds_case = _home_ignores_case(home)
            if home_folds_case:
                continue
        out[scope] = root
    return _drop_ancestor_roots(out)


def _drop_ancestor_roots(roots: dict[str, str]) -> dict[str, str]:
    """Drop any root that strictly contains another scope's root.

    The `$HOME` and `/` guard above catches the degenerate root only at
    its two best-known spellings. The same pathology lives at every
    level in between: a session opened in `~/Documents` records that as
    `origin.cwd`, and a scope whose memories were all written from there
    inherits `~/Documents` as its "project root". It then prefix-matches
    every path the user cites under it — including the roots of all its
    SIBLING projects — and suggests itself on writes that have nothing
    to do with it.

    Measured on the dogfood store: `projects:cml` and `projects:homelab`
    both derived `/Users/mattias/Documents`, an ancestor of five other
    project roots in the same store, and 31 of the 86 recorded
    `scope_mismatch` events suggest those two scopes and nothing else.
    None of the 86 was ever accepted.

    Ancestry is decided against the OTHER roots this store actually
    carries rather than against a depth threshold or a list of known
    parent directories: a root that no sibling sits under is discriminating
    however shallow it is, and one that a sibling sits under is not,
    however deep. Both sides are folded (`_fold_altsep`) and compared with
    a separator appended, so `/a/foo` is not read as an ancestor of
    `/a/foobar` — the same boundary rule `_find_root_occurrence` applies
    in prose. Dropping the root drops only the `project_root` leg for
    that scope; its `project_name` leg is untouched.
    """
    if len(roots) < 2:
        return roots
    folded = {
        scope: _fold_altsep(root, os.sep, os.altsep).rstrip(os.sep)
        for scope, root in roots.items()
    }
    kept: dict[str, str] = {}
    for scope, root in roots.items():
        mine = folded[scope]
        if any(
            other != mine and other.startswith(mine + os.sep)
            for name, other in folded.items()
            if name != scope
        ):
            continue
        kept[scope] = root
    return kept


def _home_alias(path: str) -> str | None:
    """Tilde-contracted spelling of `path`, or None when it isn't
    under the home directory.

    Bodies overwhelmingly cite home paths in `~` form, while
    `origin.cwd` (the substrate for `collect_project_roots`) is always
    absolute — both spellings have to be searchable.

    SEPARATORS: home and `path` are folded through
    `verify_candidates._fold_altsep` (alternate separator → primary) before the
    prefix check, so on Windows the forward-slash and mixed spellings the OS
    accepts (``C:/Users/me/work``, ``C:\\Users\\me/work``) read as home-rooted
    exactly like the backslash-canonical form. The raw ``home + os.sep``
    comparison used to misread those spellings as not home-rooted and
    silently skip the alias search — the same false-negative class
    `verify_candidates._is_under_home` shed. On POSIX ``os.altsep`` is None,
    the fold is the identity, and a ``\\`` stays an ordinary filename
    character, never a separator.

    CASE: the folded prefix check is byte-first, and a prefix that
    spells home only modulo case contracts only when the filesystem
    confirms home's volume folds case (`verify_candidates._home_ignores_case`,
    the probe `verify_candidates._is_under_home` pairs with its own fold). On a
    default macOS APFS volume ``/users/me/work`` IS home-rooted, and
    the byte check silently skipped the alias search for it — the same
    false-negative class the separator fold above closed. The prefix
    slice is cut at raw length before lowering, so the tail offset
    below never depends on case-transformed text; a home that cannot
    be probed fails closed and keeps byte semantics.

    The returned alias keeps the tail in `path`'s ORIGINAL spelling
    (the fold is length-preserving, so the slice offset agrees with the
    folded comparison). The suggestion-direction body search
    (`_find_root_occurrence`) still probes exactly one alias spelling —
    a body citing the tilde path in another separator family or casing
    stays unmatched THERE, a narrower, pre-existing limitation
    deliberately kept (the same "quieter signal" bias the root pass
    already documents). The suppression-direction span search
    (`_declared_root_spans`) folds instead: its misses fail toward
    noise, not silence.
    """
    home = _folded_home()
    if not home:
        return None
    folded = _fold_altsep(path, os.sep, os.altsep)
    prefix = home + os.sep
    if folded.startswith(prefix):
        return "~" + path[len(home) :]
    if folded[: len(prefix)].lower() == prefix.lower() and _home_ignores_case(home):
        # Case-modulo home prefix, confirmed by the volume (CASE in the
        # docstring). Slice first, lower second: the offset arithmetic
        # never runs on case-transformed text.
        return "~" + path[len(home) :]
    return None


def _boundary_after(body: str, end: int) -> bool:
    """True when position `end` is a legitimate trailing boundary for a
    root match ending there.

    A matched root that continues with an alphanumeric, `-`, or `_` is
    the prefix of a longer path segment (`/.../foo` inside
    `/.../foobar`, `/.../foo-bar`, `/.../foo_bar`) — the body is
    talking about a *different* project that merely shares the leading
    characters. A `.` continues a segment only when followed by a
    non-whitespace character (`/.../foo.bak`); a `.` followed by
    whitespace or end-of-string is sentence punctuation, which — like a
    segment boundary (`/`), whitespace, or closing punctuation — marks
    a real hit.
    """
    if end >= len(body):
        return True
    ch = body[end]
    if ch.isalnum() or ch in "-_":
        return False
    if ch == "." and end + 1 < len(body) and not body[end + 1].isspace():
        return False
    return True


def _find_root_occurrence(body: str, needle: str) -> tuple[int, int] | None:
    """First occurrence of `needle` in `body` that passes both boundary
    guards, as a `(start, end)` span; None when every occurrence fails.

    Iterates occurrences rather than giving up after the first so a
    guard-rejected early occurrence (`/.../foo.bak`) cannot mask a
    clean later one (`/.../foo/x.py`).
    """
    search_from = 0
    while True:
        idx = body.find(needle, search_from)
        if idx < 0:
            return None
        end = idx + len(needle)
        if idx > 0 and body[idx - 1].isalnum():
            # Leading characters of a larger identifier — false positive.
            search_from = idx + 1
            continue
        if not _boundary_after(body, end):
            search_from = idx + 1
            continue
        return idx, end


def _declared_root_spans(
    body: str, declared: set[str], project_roots: dict[str, str]
) -> list[tuple[int, int]]:
    """Spans of every occurrence of a declared scope's root in `body`
    (absolute and tilde-contracted spellings), in ORIGINAL body
    coordinates.

    Used to suppress project-name token hits that sit inside a path the
    write's own tags already cover — with nested project trees the
    parent project's name is a segment of every child path, so without
    this a correctly-tagged child write would always be gated to add
    the parent scope.

    SEPARATORS: the search runs over the FOLDED body with FOLDED
    needles (`verify_candidates._fold_altsep`; identity on POSIX). A raw
    `body.find` probed only each root's verbatim spelling plus its
    single-spelling tilde alias, so a body citing a declared root in
    the other separator family yielded no span and the parent's name
    token was flagged on a correctly-tagged child write — the pass-1
    twin of the noise-direction gaps `_declared_root_covers` closed. A
    comparison-boundary fold cannot reach this one; the body search
    itself has to fold. The fold is length-preserving, so a span found
    in the folded body maps 1:1 onto the raw body the caller indexes.

    CASE: a byte-exact hit in folded space counts unconditionally — on
    Windows the two separator families spell one path by OS contract,
    not per volume. A case-variant hit counts only when the filesystem
    confirms the declared root's volume folds case
    (`_home_ignores_case(root)` — generic over any path despite its
    name; probed lazily, at most once per root, and only when a
    case-variant occurrence actually appears). A declared root absent
    from the local filesystem fails the probe closed and contributes
    byte-exact spans only — the same disclosed residue as the other
    root-anchored probes in this module. `re.IGNORECASE` matches
    without rewriting the subject, so the case leg never disturbs span
    coordinates either.
    """
    spans: list[tuple[int, int]] = []
    folded_body = _fold_altsep(body, os.sep, os.altsep)
    for scope in declared:
        root = project_roots.get(scope)
        if not root:
            continue
        needles = [root]
        alias = _home_alias(root)
        if alias is not None:
            needles.append(alias)
        root_folds_case: bool | None = None
        for needle in needles:
            folded_needle = _fold_altsep(needle, os.sep, os.altsep)
            pattern = re.compile(re.escape(folded_needle), re.IGNORECASE)
            start = 0
            while True:
                m = pattern.search(folded_body, start)
                if m is None:
                    break
                if folded_body[m.start() : m.end()] != folded_needle:
                    # Case-variant occurrence — real only where the
                    # volume folds case (CASE in the docstring).
                    if root_folds_case is None:
                        root_folds_case = _home_ignores_case(root)
                    if not root_folds_case:
                        start = m.start() + 1
                        continue
                spans.append((m.start(), m.end()))
                start = m.start() + 1
    return spans


def _declared_root_covers(
    body: str,
    idx: int,
    root: str,
    declared_roots: set[str],
    *,
    contracted: bool,
) -> bool:
    """True when a declared scope's root extends the candidate `root`
    at the same match index `idx` — i.e. the cited path is most
    specifically covered by a project the write already declares.

    `contracted` says the candidate matched via its tilde-contracted
    spelling, in which case the declared root is contracted the same
    way before comparing. The control case stays intact: a path under
    the parent but *outside* the declared child's root fails the
    prefix check (or the body probe) and still flags the parent.

    SEPARATORS: both comparisons fold through `verify_candidates._fold_altsep`
    (alternate separator → primary, identity on POSIX). The
    store-vs-store prefix check (`dr` extends `root`) folds both
    stored spellings, so on Windows a declared child root recorded in
    the other separator family from the candidate parent still reads
    as nested. The body probe folds the cited slice and `spelled`
    alike — on Windows the two families spell one path, so a body
    citing the child in either family is covered. Raw `startswith` on
    both lost the nested-root suppression whenever spellings mixed,
    flagging the parent on a correctly-tagged child write — the noise
    twin of the silent-miss class `_home_alias` shed. The fold is
    length-preserving, so `idx`/`len` arithmetic and the
    `_boundary_after` check keep running against the RAW body, and
    `spelled` keeps its original spelling throughout.

    CASE: both checks compare bytes first; only a case-modulo match
    consults the filesystem, and the retry is dropped unless
    `_home_ignores_case(dr)` — generic over any path despite its name,
    anchored on the declared root, the tree the write claims to work
    in — confirms the volume folds case. That covers a declared child
    root re-cased against the candidate parent (the lowercase drive
    letter some shells record into a synced store) and a body citation
    re-cased against the stored child spelling; byte-only comparison
    lost both suppressions, the same noise direction as the separator
    gap above. The probe fails closed: a declared root absent from the
    local filesystem cannot be probed and keeps byte semantics
    (verify_candidates.py's probe anchor — home — always exists locally;
    this module's root anchors may be foreign, the disclosed residue).
    Prefix slices are cut at raw lengths before lowering, so no offset
    arithmetic ever runs on case-transformed text.
    """
    folded_root = _fold_altsep(root, os.sep, os.altsep)
    for dr in sorted(declared_roots):
        folded_dr = _fold_altsep(dr, os.sep, os.altsep)
        if len(folded_dr) <= len(folded_root):
            continue
        if not folded_dr.startswith(folded_root):
            if folded_dr[: len(folded_root)].lower() != folded_root.lower():
                continue
            if not _home_ignores_case(dr):
                continue
        spelled = _home_alias(dr) if contracted else dr
        if spelled is None:
            continue
        cited = body[idx : idx + len(spelled)]
        folded_cited = _fold_altsep(cited, os.sep, os.altsep)
        folded_spelled = _fold_altsep(spelled, os.sep, os.altsep)
        if folded_cited != folded_spelled:
            if folded_cited.lower() != folded_spelled.lower():
                continue
            if not _home_ignores_case(dr):
                continue
        if _boundary_after(body, idx + len(spelled)):
            return True
    return False


def _trim_evidence(body: str, start: int, end: int, *, padding: int = 24) -> str:
    """Carve out the matched span plus a little surrounding context.

    Mirrors the snippet-around helper in `durability.py` but kept
    private here so the shape of "evidence" can evolve independently
    if scope-mismatch wants more or less context than transient_warning.
    """
    lo = max(0, start - padding)
    hi = min(len(body), end + padding)
    chunk = body[lo:hi].replace("\n", " ").strip()
    chunk = re.sub(r"\s+", " ", chunk)
    prefix = "..." if lo > 0 else ""
    suffix = "..." if hi < len(body) else ""
    return f"{prefix}{chunk}{suffix}"


__all__ = [
    "ScopeMismatchEntry",
    "ScopeMismatchReport",
    "collect_project_roots",
    "collect_project_scopes",
    "project_scopes_and_roots",
    "detect_scope_mismatch",
]
