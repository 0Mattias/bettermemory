"""Working-context capture for memory_write — what cwd / repo / branch the
write happened in.

Captured at write time, never at retrieval. The cwd of a long-lived MCP
server can drift; capturing at retrieval would mean a memory's origin
silently changes meaning. Capture-at-write makes origin a durable
property of the memory record.

Used by `memory_search(auto_scope=True)` to default-filter results by the
caller's current repo. The failure mode this addresses is
cross-project leakage: a memory written while working on Project A
surfacing in Project B's conversation. Origin metadata + the auto-scope
filter close that hole without forcing the model to manually tag every
write with `projects:foo`.

Existing memories on disk have no `origin` field. They're treated as
"global" — they pass the auto-scope filter regardless of the caller's
current repo, because we have no evidence of a project boundary. The
file format is additive only.

**Auto-scope is a UX filter, not access control.** It governs the
*defaults* of `memory_search` and `memory_scope_overview` so the
model's first-look surface stays focused on the current project. It
does NOT gate `memory_show(id)`, which serves any active id verbatim
regardless of the caller's repo. That asymmetry is intentional: if
the model already has an id (from a cross-project search with
`auto_scope=False`, from a previous conversation, or from the user
pasting one in), retrieval should work. The threat model here is
"don't surface irrelevant memories by accident", not "prevent
information flow across project boundaries". For real isolation,
use separate stores via the project-scoped resolution rule
(`./.claude-memory/`) or the `BETTERMEMORY_DIR` env var.
"""

from __future__ import annotations

import errno
import logging
import os
import re
import subprocess
from collections import OrderedDict
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from datetime import datetime, timezone
from functools import lru_cache
from pathlib import Path
from urllib.parse import urlparse

from pydantic import BaseModel, PrivateAttr, field_validator

from . import _programs, identity

log = logging.getLogger("bettermemory.origin")


# What stands before the host of an address: a user and a password, or a
# token in either place. It never holds a slash, and the last at sign ends
# it. A scheme's length is bounded, so a long dotted text is not read again
# at every dot.
_WEB_LOGIN_RE = re.compile(r"(\bhttps?://)[^/?#\s\"\\]*@", re.IGNORECASE)
_PASSWORD_RE = re.compile(
    r"(\b[a-z][a-z0-9+.-]{0,30}://[^/?#\s\"\\:@]*):[^/?#\s\"\\]*@", re.IGNORECASE
)


def without_login(text: str) -> str:
    """`text` with each address in it less its login: the user name too in
    an http(s) address, where a token often stands in its place, and the
    password alone elsewhere (``ssh://git@host/...`` keeps its ``git``).
    None of it says which project a remote is (`_parse_remote`)."""
    if "://" not in text or "@" not in text:
        return text
    return _PASSWORD_RE.sub(r"\1@", _WEB_LOGIN_RE.sub(r"\1", text))


class Origin(BaseModel):
    """Where a memory was written from. All fields optional.

    A memory with `origin = None` is global (e.g. written before this
    feature shipped). A memory with `origin.cwd` set but `origin.repo`
    null was written outside any git repo, or in a checkout with no
    remotes at all (`worktree_root` distinguishes the two: it is set in
    the latter case). A memory with `origin.repo` set but a different
    value from the caller's current repo is cross-project and gets
    filtered out by `auto_scope=True`.

    `worktree_root` is the path of the git worktree the write happened
    in — `git rev-parse --show-toplevel` from the cwd. Repo URL
    matching alone treats two worktrees of the same repository as the
    same workspace, which means notes written while debugging
    `feature-x` in `~/repo-feature-x/` would surface for the user when
    they switch to `~/repo-bug-fix/` and trigger an unrelated search.
    The audit named that "worktree leakage" — capturing the worktree
    root and using it as a secondary discriminator in the auto-scope
    filter closes the hole without forcing the user to re-tag every
    write. Null when the write didn't happen inside a git checkout
    (then there's no worktree distinction to draw) or for memories
    written before this field shipped (legacy memories pass through
    the worktree filter, mirroring how legacy `repo`-less memories
    are treated as global).
    """

    cwd: str | None = None
    repo: str | None = None  # remote URL without its login, or null
    branch: str | None = None  # current branch or null (detached HEAD → null)
    worktree_root: str | None = None  # `git rev-parse --show-toplevel` or null
    # Which channel named the directory this origin describes — one of
    # `identity.WORKSPACE_SOURCES` when `capture()` resolved it (`header`,
    # `env`, `roots`, or the labeled fallback `process-cwd`); None on a
    # record written before the field existed, or captured from an
    # explicit `cwd` whose caller said nothing. Persisted only when it is
    # NOT the process cwd, so a non-declaring client's frontmatter stays
    # byte-identical to the pre-field shape; the read surfaces label the
    # absent case `process-cwd` explicitly (`ResponseBuilder.origin_to_dict`),
    # because an unlabeled cwd is exactly the silent default 7.10.0 retired.
    source: str | None = None

    # Other official spellings of the remote `repo` was read from — every
    # raw `git config --get-all remote.<name>.url` value (less its login)
    # other than the captured URL itself. Populated by `capture()` on the CALLER-side
    # Origin only; a PRIVATE attribute, so it is never serialized into
    # memory frontmatter or event payloads (the on-disk format and event
    # schemas are unchanged). Exists because releases through v3.9.0
    # captured `repo` via `git config --get remote.origin.url` (last URL
    # of a multi-valued remote, raw insteadOf alias) while the current
    # idiom (`git remote get-url origin`) returns the first URL with
    # aliases expanded — stored origins from old captures need the
    # alternate spellings to keep matching. See `_CALLER_REPO_ALTERNATES`
    # for how `repos_match` consumes them.
    _repo_url_alternates: tuple[str, ...] = PrivateAttr(default=())

    # Whether `capture()` could run git AT ALL. `repo` and `worktree_root`
    # are null both when git looked and said "not a repository" and when
    # git could not be asked — no binary on PATH, a timeout, an OSError
    # from the spawn — and the two mean opposite things to every consumer
    # that keys a shield on them: the first is a caller standing nowhere,
    # the second is a caller standing somewhere this process cannot see.
    # PRIVATE like the alternates above: never serialized into frontmatter
    # or an event payload; a fact about this capture, not about a memory.
    _git_indeterminate: bool = PrivateAttr(default=False)

    @field_validator("repo")
    @classmethod
    def _repo_without_login(cls, repo: str | None) -> str | None:
        """A file written before 8.0.4 can still hold the login of its
        remote. It is left out here, whatever the origin is read from, so
        nothing that shows, exports or saves the record again has it."""
        return None if repo is None else without_login(repo)

    @property
    def git_indeterminate(self) -> bool:
        """True when this origin's null `repo` / `worktree_root` are the
        product of git not answering rather than of git answering "no".
        Consumers that would open a scope boundary on a null must treat
        this as "could not tell" and hold the boundary instead."""
        return self._git_indeterminate


# ---------------------------------------------------------------------------
# Capture
# ---------------------------------------------------------------------------


def capture(cwd: Path | None = None, *, source: str | None = None) -> Origin:
    """Snapshot the current working context.

    `cwd` is parameterized for testability — production usage passes None,
    and the directory is then WHICHEVER the request declared: a
    `BETTERMEMORY_WORKSPACE` environment variable, an
    `x-bettermemory-workspace` header, or a `file://` root the client
    offered (`identity.workspace_declaration`, in that precedence) — and
    only when none of those spoke, `Path.cwd()`. `source` records the
    answering channel on the returned origin; the process-cwd fallback is
    labeled as such rather than left implicit. A caller passing an
    explicit `cwd` may name its own `source`; when it does not, the field
    stays None, which the read surfaces render as the process cwd — the
    only channel any explicit-cwd caller in this tree stands in for.
    If git isn't on PATH or the directory isn't a repo, `repo` and
    `branch` come back null; `cwd` is always populated when the directory
    exists.

    `worktree_root` is captured whenever we're inside any git checkout —
    it is the FIRST probe (`rev-parse --show-toplevel` fails exactly when
    the directory isn't a repo, so outside repos we still pay a single
    `_git` subprocess and bail). `repo` and `branch` are gated on it: a
    checkout with no remotes, or one whose remote isn't named `origin`,
    must still record its worktree boundary instead of collapsing the
    whole origin to null (which would make its writes global AND open the
    caller's auto-scope filter to every project). Two worktrees of the
    same repository will have the same `repo` but different
    `worktree_root`, which is what the auto-scope filter uses to keep a
    memory written from one worktree from leaking into a search run from
    a sibling worktree.

    Returns an all-null Origin when the process's working directory has
    been deleted (`Path.cwd()` raises FileNotFoundError). Hits in the
    Stop hook, where the user can `rm -rf` the dir they were working in
    before the turn ends — we'd rather log a `null`-origin event than
    let the audit explode.
    """
    if cwd is None:
        declared = identity.workspace_declaration()
        if declared is not None:
            cwd, source = declared
        elif source is None:
            source = identity.SOURCE_PROCESS_CWD
    if cwd is None:
        try:
            resolved = Path.cwd().resolve()
        except (FileNotFoundError, OSError):
            return Origin(source=source)
    else:
        resolved = cwd.resolve()
    cwd_str = str(resolved)

    worktree_root, indeterminate = _probe_worktree_root(resolved)
    repo_url: str | None = None
    repo_url_alternates: tuple[str, ...] = ()
    if worktree_root:
        repo_url, repo_url_alternates = _git_remote_url_and_alternates(resolved)
    branch = _git_branch(resolved) if worktree_root else None

    origin = Origin(
        cwd=cwd_str,
        repo=repo_url,
        branch=branch,
        worktree_root=worktree_root,
        source=source,
    )
    # The first probe is the one that decides whether git ran; the two
    # gated on it cannot fail differently once it has answered.
    origin._git_indeterminate = indeterminate
    if repo_url is not None:
        # Register the remote's other official spellings (raw multi-URL
        # values, unexpanded insteadOf aliases) so `repos_match` can keep
        # recognizing stored origins captured under the pre-3.10
        # `git config --get` idiom — see `_CALLER_REPO_ALTERNATES`. Also
        # carried on the returned Origin (private, never persisted) for
        # callers that hold the object.
        _register_caller_alternates(repo_url, repo_url_alternates)
        origin._repo_url_alternates = repo_url_alternates
    return origin


# ---------------------------------------------------------------------------
# Repo equality — what "same project" means for the auto-scope filter
# ---------------------------------------------------------------------------

# Process-local registry of the alternate official spellings of remotes
# `capture()` has recorded, keyed by the URL it returned. Why this exists:
# releases v1.4.1–v3.9.0 captured `origin.repo` via `git config --get
# remote.origin.url`, which returns the LAST value of a multi-valued key
# and the RAW (unexpanded) spelling of an insteadOf alias; the current
# capture idiom (`git remote get-url origin`) returns the FIRST value
# with aliases expanded. Stores written under the old idiom therefore
# hold spellings the new capture never produces, and `(host, owner,
# name)` parsing can't reconcile them: a push-mirror URL is a genuinely
# different triple, and a raw alias like `gh:owner/repo` parses with the
# alias as the host. Without a bridge, every such stored memory silently
# fails `repos_match` against its own project forever (migrate only
# backfills origin-LESS memories). The registry carries every official
# spelling of the caller's OWN remote — verbatim from the caller's git
# config — so `repos_match` can recognize an old-idiom stored spelling
# without reverting the forward capture semantics. The never-widen
# invariant holds: only spellings git itself reports for the caller's
# remote are merged, never a guess. Keyed by the captured URL because
# that exact string is what the surface filters thread through as
# `current_repo` (`caller_origin.repo`); process-local and never
# persisted, so the on-disk format is untouched. Bounded FIFO so a
# long-lived server hopping across many repos can't grow it unboundedly.
_CALLER_REPO_ALTERNATES: dict[str, tuple[str, ...]] = {}
_CALLER_REPO_ALTERNATES_CAP = 32


def _register_caller_alternates(repo_url: str, alternates: tuple[str, ...]) -> None:
    """Record (or refresh) the alternate spellings captured for `repo_url`.

    Registering an empty tuple is meaningful — it clears a stale entry
    after the remote's extra URLs were removed from git config.
    """
    if (
        repo_url not in _CALLER_REPO_ALTERNATES
        and len(_CALLER_REPO_ALTERNATES) >= _CALLER_REPO_ALTERNATES_CAP
    ):
        # FIFO eviction — dicts preserve insertion order.
        _CALLER_REPO_ALTERNATES.pop(next(iter(_CALLER_REPO_ALTERNATES)))
    _CALLER_REPO_ALTERNATES[repo_url] = alternates


def repos_match(
    memory_repo: str | None,
    current_repo: str | None,
    *,
    caller_alternates: tuple[str, ...] | None = None,
) -> bool:
    """True if a memory whose origin.repo is `memory_repo` belongs to a
    caller whose current repo is `current_repo`.

    Equality is normalized: `git@github.com:owner/repo.git` and
    `https://github.com/owner/repo` and `https://github.com/owner/repo.git`
    all describe the same project. We compare on `(host, owner, name)`
    rather than raw URL strings.

    A null `memory_repo` is "global" — matches any current_repo. A null
    `current_repo` (caller is not in a repo) also matches any
    `memory_repo` since we have no project boundary to enforce.

    `caller_alternates` are additional official spellings of the
    CALLER's remote. When omitted, the spellings `capture()` registered
    for `current_repo` in this process are consulted (see
    `_CALLER_REPO_ALTERNATES`). A memory matching ANY spelling of the
    caller's own remote belongs to the caller's project — this keeps
    stores written under the pre-3.10 capture idiom (last URL of a
    multi-valued remote, raw insteadOf alias) from silently going dark
    under auto-scope after the switch to `git remote get-url`.
    Deliberately asymmetric: alternates apply to the caller side only,
    because the caller's git config is where the evidence comes from.
    """
    if memory_repo is None or current_repo is None:
        return True
    if _spellings_match(memory_repo, current_repo):
        return True
    if caller_alternates is None:
        caller_alternates = _CALLER_REPO_ALTERNATES.get(current_repo, ())
    return any(
        alternate != current_repo and _spellings_match(memory_repo, alternate)
        for alternate in caller_alternates
    )


def _spellings_match(memory_repo: str, current_repo: str) -> bool:
    """Single-spelling comparison — the pre-alternates `repos_match` core."""
    parsed_a = _parse_remote(memory_repo)
    parsed_b = _parse_remote(current_repo)
    if parsed_a is None or parsed_b is None:
        # Unparseable on either side — fall back to raw equality so we
        # don't let opaque URLs through under "global" by mistake. An index
        # row from before 8.0.4 can hold the login the capture leaves out.
        return without_login(memory_repo) == without_login(current_repo)
    # Compare host/owner/name case-insensitively. GitHub treats user/org
    # names as case-insensitive; in practice GitLab and Bitbucket too.
    a = tuple(s.lower() for s in parsed_a)
    b = tuple(s.lower() for s in parsed_b)
    return a == b


def is_network_path(path: str) -> bool:
    """Recognize network and device namespace prefixes without filesystem I/O."""
    return len(path) >= 2 and path[0] in "/\\" and path[1] in "/\\"


def worktrees_match(memory_worktree: str | None, caller_worktree: str | None) -> bool:
    """True if a memory whose origin.worktree_root is `memory_worktree`
    belongs to a caller currently in `caller_worktree`.

    Either side null → True. A legacy memory has no `worktree_root`
    field; a caller running outside any git checkout has no worktree
    to compare against; in either case we have no boundary to
    enforce, and the auto-scope filter falls back to repo-only
    matching.

    Both sides set and unequal → two relaxations before excluding,
    closing the "linked-worktree blackout" without reopening the
    worktree-leakage hole the strict check exists to plug:

    1. **Caller in a linked worktree of the memory's checkout.** Agent
       harnesses routinely spawn sessions in ephemeral `git worktree`
       checkouts (this project's own audit-loop fan-out does). Strict
       equality made EVERY memory written in the primary checkout —
       the repo's shared knowledge — invisible to those sessions. A
       linked worktree's root carries a `.git` FILE pointing at
       `<primary>/.git/worktrees/<name>`, so the caller's primary is
       derivable from the filesystem alone; when it equals the
       memory's recorded worktree, the memory surfaces. Asymmetric by
       design: notes written in a LIVE sibling worktree still stay
       isolated from the primary and from other siblings (their
       recorded root is the sibling path, which is neither the
       caller's root nor anyone's primary).

    2. **Dead-worktree degrade.** A memory written from a
       since-deleted worktree (ephemeral agent checkout, removed
       clone) would otherwise be invisible from EVERY worktree
       forever. When the recorded root is POSITIVELY GONE, degrade
       to repo-level matching — there is no live workspace left to
       isolate from.

       "Gone" is strictly narrower than "this process could not
       stat it". An indeterminate answer — permission denied on a
       parent, an unmounted volume, a detached network share, a
       path under another user account — is NOT evidence of death,
       and degrading on it would silently widen what the caller
       sees for as long as the condition lasts. Those hold the
       isolation instead. `_worktree_root_is_gone` owns the
       classification; read it rather than a restatement here.
    """
    if memory_worktree is None or caller_worktree is None:
        return True
    if memory_worktree == caller_worktree:
        return True
    if _primary_root_of(caller_worktree) == memory_worktree:
        return True
    return _worktree_root_is_gone(memory_worktree)


# Errnos where the OS ANSWERED the liveness question — "is there
# anything at this path?" — with "no". Each is a property of the path
# itself failing to resolve to an object, independent of who is asking
# and of whether any device is reachable:
#
#   ENOENT        a component of the path does not exist
#   ENOTDIR       a component that would have to be a directory is not
#                 one, so nothing can live below it
#   ELOOP         the path cycles through symlinks and resolves to
#                 nothing
#   ENAMETOOLONG  this system cannot name an object at that path at
#                 all — the shape a store synced from a longer-path OS
#                 arrives in
#
# The complement is deliberately NOT enumerated: EACCES/EPERM on a
# parent, the unreachable-device family (ENOTCONN, EHOSTDOWN,
# ETIMEDOUT, ESTALE, EIO, ENODEV, …), and any errno a future platform
# invents all fall through to "cannot tell". Listing the gone side and
# treating every unclassified errno as indeterminate is what makes the
# never-widen direction the default: a new error class holds the
# isolation boundary rather than opening it.
_WORKTREE_GONE_ERRNOS = frozenset(
    {errno.ENOENT, errno.ENOTDIR, errno.ELOOP, errno.ENAMETOOLONG}
)

# Windows-only companion, for the codes CPython does not fold into one
# of the errnos above. Both are path-intrinsic in the same sense:
# ERROR_INVALID_NAME (123) is "that syntax cannot name anything",
# ERROR_CANT_RESOLVE_FILENAME (1921) is the reparse-point cycle.
# `pathlib` treats both as not-exists too, and we match it there.
#
# Where we deliberately DIVERGE from `pathlib`: ERROR_NOT_READY (21) —
# "the drive exists but is not accessible", i.e. a removable or
# disconnected volume — is absent. `Path.exists()` reports it as
# not-exists; for an isolation boundary that is the unmounted-volume
# fail-open this classification exists to close, so it lands in
# "cannot tell".
_WORKTREE_GONE_WINERRORS = frozenset({123, 1921})


def _worktree_root_is_gone(worktree: str) -> bool:
    """True only when the OS positively reported that nothing exists at
    `worktree` — the narrow condition the dead-worktree degrade needs.

    Deliberately not `Path.exists()`. That helper answers a different
    question: it collapses "nothing is there" together with a fixed
    subset of "I could not find out" into one `False`, and RAISES for
    the rest of that subset (`pathlib._ignore_error` — EACCES,
    ENOTCONN, ENAMETOOLONG and friends propagate). Under a
    degrade-on-falsey caller both halves of the collapse fail OPEN, and
    so does wrapping the raise in a bare `except OSError` — every
    unstattable path reads as a dead one and relaxes the isolation
    boundary for as long as it stays unstattable.

    `verify._path_exists` makes the opposite call from the same raw
    material, and the contrast is the point: an indeterminate stat
    there folds into the `missing` path-drift bucket, i.e. toward MORE
    signal, and over-reporting drift is that surface's safe direction.
    Here the safe direction is the other one, so the two cannot share
    an implementation.

    Follows symlinks (`os.stat`, not `os.lstat`) — a recorded root that
    is now a dangling symlink names no live checkout, and it keeps the
    resolution semantics `_git_worktree_root` captured under.
    Uncached on purpose: liveness genuinely changes under a
    long-running server (a worktree is removed, a volume is remounted),
    and a cache would freeze the first answer — including a transient
    failure — for the rest of the process.
    """
    # A synced record can name a remote share. Its existence is unknown here.
    if is_network_path(worktree):
        return False
    try:
        os.stat(worktree)
    except ValueError:
        # `os.stat` rejected the string before the OS ever saw it (an
        # embedded NUL, an un-encodable surrogate). Nothing can live at
        # a path this process cannot even ask about, so this is an
        # answer, not a refusal to answer.
        return True
    except OSError as exc:
        winerror: object = getattr(exc, "winerror", None)
        if exc.errno in _WORKTREE_GONE_ERRNOS or winerror in _WORKTREE_GONE_WINERRORS:
            return True
        # Indeterminate. Log it: "my project's memories went dark" and
        # "a stale mount is quietly widening auto-scope" are both
        # invisible from the outside, and this is the only place that
        # sees the errno.
        log.debug(
            "cannot determine whether worktree root %s still exists (%s); "
            "keeping worktree isolation in force",
            worktree,
            exc,
        )
        return False
    return False


@lru_cache(maxsize=64)
def _primary_root_of(worktree: str) -> str | None:
    """Primary checkout root for a LINKED worktree; None for a primary
    checkout, a bare path, or anything unreadable.

    A linked worktree's root contains a `.git` FILE (the primary's has a
    `.git` DIRECTORY) whose single line reads
    ``gitdir: <primary>/.git/worktrees/<name>`` — pure filesystem
    introspection, no subprocess. Cached per path for the process
    lifetime: worktree topology doesn't change under a running server,
    and the cache keeps the per-candidate filter cost at dict-lookup
    level during a search sweep.
    """
    gitfile = Path(worktree) / ".git"
    try:
        if not gitfile.is_file():
            return None
        content = gitfile.read_text(encoding="utf-8", errors="replace")
    except OSError:
        return None
    m = re.search(r"^gitdir:\s*(.+)$", content, re.MULTILINE)
    if m is None:
        return None
    gitdir = m.group(1).strip()
    for marker in ("/.git/worktrees/", "\\.git\\worktrees\\"):
        idx = gitdir.find(marker)
        if idx != -1:
            try:
                return str(Path(gitdir[:idx]).resolve())
            except OSError:
                return gitdir[:idx]
    return None


def should_include_for_caller(
    memory_origin: Origin | None,
    caller_repo: str | None,
    *,
    caller_worktree_root: str | None = None,
    caller_repo_alternates: tuple[str, ...] | None = None,
) -> bool:
    """True if a memory with this origin should surface for a caller in `caller_repo`.

    Thin wrapper over `repos_match` that handles the
    `memory.origin.repo if memory.origin else None` extraction once. Every
    *surface* filter — `memory_search`'s auto-scope and the matching
    branch in `memory_scope_overview` — was repeating this pattern,
    with the scope-overview callsite explicitly noting that it was
    reimplementing the search filter to stay in sync. Folding the
    extraction-plus-match into one named helper means there is exactly
    one place that defines "this memory belongs to this caller's
    project", so the surface filter is provably consistent.

    Auto-scope semantics flow through `repos_match`: a null
    `memory_origin` (legacy file with no origin block, or a write from
    outside any repo) is treated as global and matches every caller;
    likewise a null `caller_repo` (running outside any repo) matches
    every memory.

    `caller_repo_alternates` passes through to `repos_match`'s
    `caller_alternates` — extra official spellings of the caller's own
    remote that also count as a repo match. When omitted, `repos_match`
    falls back to the spellings `capture()` registered for
    `caller_repo` in this process, so string-threading call sites get
    the old-capture-idiom bridge without any plumbing changes.

    `caller_worktree_root` opts into the secondary worktree filter: when
    both the memory and the caller carry a populated `worktree_root` and
    the two differ, the memory is excluded even if `repos_match` says
    yes. This is what keeps notes written in one worktree of a
    repository (`~/repo-feature-x/`) from leaking into searches run
    from a sibling worktree of the same repository
    (`~/repo-bug-fix/`); a single-tree checkout never has two
    worktree roots in play, so the secondary filter is a no-op there.
    Legacy memories (no `worktree_root`) always pass — adding the
    filter must not silently hide writes that predate it.

    **Not the right helper for commit-drift**: the commit-drift path in
    `verify`, `_response.attach_commit_drift_counts`, and the
    `health._compute_commit_drift_debt` rollup need a stricter check that
    rejects global memories (no repo anchor means nothing to count
    commits against). Those sites call `repos_match` directly after a
    `null → return None` check. Mixing the two would silently start
    reporting drift counts of "all commits since verify" for global
    memories, which would be both wrong and very noisy.
    """
    memory_repo = memory_origin.repo if memory_origin else None
    if not repos_match(
        memory_repo, caller_repo, caller_alternates=caller_repo_alternates
    ):
        return False
    memory_worktree = memory_origin.worktree_root if memory_origin else None
    return worktrees_match(memory_worktree, caller_worktree_root)


# ---------------------------------------------------------------------------
# Git helpers — shell out, swallow failures
# ---------------------------------------------------------------------------


def _log_subcommand(args: tuple[str, ...]) -> str:
    """The subcommand in a git argv, for failure log lines.

    Skips leading ``-c <key>=<val>`` pairs so a config-pinned call
    (`commit_patch_stream`) logs as ``git log``, not ``git -c``.
    """
    i = 0
    while i + 1 < len(args) and args[i] == "-c":
        i += 2
    return args[i] if i < len(args) else ""


#: Set on every git call so that none fetches. A repository's own config
#: can make it a partial clone whose promisor remote is an ``ext::``
#: transport (``protocol.ext.allow=always`` runs the remote as a command),
#: and git then runs that command to fetch an object a read needs and the
#: clone lacks; a ``-c`` pin does not outrank the repository's setting.
#: ``GIT_NO_LAZY_FETCH`` (git 2.44 and later) stops the fetch, and an empty
#: ``GIT_ALLOW_PROTOCOL`` allows no transport on every git since 2.6.1.
_NO_FETCH_ENV = {"GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": ""}
#: A repository's replace refs and grafts file are its own and untrusted:
#: they rewrite which commits a window holds and what each changed, so a
#: changed claim could read fresh. Claim drift reads the history as its
#: objects hold it.
_AS_STORED_ENV = {"GIT_NO_REPLACE_OBJECTS": "1", "GIT_GRAFT_FILE": os.devnull}
#: Configuration pinned before every call's arguments (a command-line
#: setting is read after the repository's config):
#: ``log.showSignature`` off, so no ``gpg.program`` runs on a read;
#: ``core.useReplaceRefs`` off, which a git before 2.42 lets the
#: repository's config turn back on over ``GIT_NO_REPLACE_OBJECTS``;
#: ``diff.submodule=short`` (git's default), so ``git log -p`` never starts
#: a git in a submodule, which would run that submodule's own
#: ``diff.external``; ``core.fsmonitor`` off, so no daemon starts.
_PINNED_CONFIG = (
    "-c",
    "log.showSignature=false",
    "-c",
    "core.useReplaceRefs=false",
    "-c",
    "diff.submodule=short",
    "-c",
    "core.fsmonitor=false",
)


#: The one file ``subprocess`` starts for a bare ``git``: on Windows a
#: ``git.cmd`` found first would run its arguments through a shell.
_WINDOWS = os.name == "nt"
_GIT = "git.exe" if _WINDOWS else "git"


def _git_program(path: str | None) -> str | None:
    """The file `subprocess` starts for the command's ``git``, or None to
    leave the search to it. On POSIX it searches the PATH it is given,
    which holds only absolute folders by now. Windows looks in the working
    directory before PATH, so there it is handed git's full path. Raises
    what the spawn raises where there is no git to start."""
    if _WINDOWS:
        found = _programs.find(_GIT, path)
        if found is not None:
            return found
    elif path != "":
        return None
    raise FileNotFoundError(errno.ENOENT, os.strerror(errno.ENOENT), "git")


def _git_result(
    cwd: Path, *args: str, timeout: float = 1.0
) -> subprocess.CompletedProcess[str] | None:
    """Run a git command from `cwd` and return the completed process, or
    None ONLY when git could not run at all — no binary on PATH, the
    timeout, an OSError from the spawn. A non-zero exit is an ANSWER
    ("not a repository", "not an ancestor", "no such commit") and comes
    back as the process, exit code and stderr intact, for the caller to
    read. `_git` below folds both into one None for the callers that
    only want stdout; the probes that must tell "git said no" from "git
    could not be asked" (`_probe_worktree_root`, `commit_reachable`)
    read this directly.

    Failure logging is tiered so the operationally interesting failures
    (missing binary, timeouts) reach the log at WARNING while the
    per-call non-zero exits, which `_git` logs at DEBUG, stay out of it.
    """
    env = _programs.environment()
    # These would conflict with literal claim paths or change the patch
    # shape, or point git at objects or a history cut the repository the
    # call names does not hold.
    for key in (
        "GIT_GLOB_PATHSPECS",
        "GIT_NOGLOB_PATHSPECS",
        "GIT_ICASE_PATHSPECS",
        "GIT_DIFF_OPTS",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_SHALLOW_FILE",
    ):
        env.pop(key, None)
    env["GIT_LITERAL_PATHSPECS"] = "1"
    env.update(_NO_FETCH_ENV)
    env.update(_AS_STORED_ENV)
    try:
        return subprocess.run(
            ["git", *_PINNED_CONFIG, *args],
            executable=_git_program(env.get("PATH")),
            cwd=str(cwd),
            env=env,
            capture_output=True,
            # Git emits UTF-8 (paths especially, and unconditionally so
            # under the core.quotePath=false pin in commit_patch_stream).
            # Bare text=True decodes with locale.getpreferredencoding —
            # cp1252 on Windows — which mojibakes every non-ASCII path
            # and mis-binds the drift legs there. Decode UTF-8
            # explicitly; errors="replace" keeps failure soft, matching
            # this runner's origin-is-nice-to-have posture.
            encoding="utf-8",
            errors="replace",
            timeout=timeout,
            check=False,
        )
    except FileNotFoundError as exc:
        log.warning("git binary not found on PATH: %s", exc)
        return None
    except subprocess.TimeoutExpired:
        log.warning(
            "git %s timed out after %ss in %s",
            _log_subcommand(args),
            timeout,
            cwd,
        )
        return None
    except (OSError, ValueError) as exc:
        log.warning("git invocation failed in %s: %s", cwd, exc)
        return None


def _log_nonzero_exit(
    args: tuple[str, ...], result: subprocess.CompletedProcess[str], cwd: Path
) -> None:
    """DEBUG-level note of a non-zero git exit. Trimmed to stderr's first
    line — git's "fatal: ..." messages are one-liners; deeper output is
    rare and not worth flooding the log with. Empty stderr is still
    logged so the returncode itself is at least visible."""
    stderr = (result.stderr or "").strip().splitlines()
    first = stderr[0] if stderr else ""
    log.debug(
        "git %s exited %s in %s: %s",
        _log_subcommand(args),
        result.returncode,
        cwd,
        first,
    )


def _git(
    cwd: Path, *args: str, timeout: float = 1.0, empty_ok: bool = False
) -> str | None:
    """Run a git command from `cwd`. Returns trimmed stdout on success,
    None on any failure. Short timeout so a hanging git never stalls a
    memory_write — the write is the user-facing operation; origin is
    nice-to-have. Built on `_git_result`, which keeps the two kinds of
    failure apart for the callers that need them apart.

    `empty_ok` splits "git ran fine, no output" from "git could not run":
    with it True a zero-exit call with EMPTY stdout returns ``""`` instead
    of None, so a caller can tell a clean-but-empty result (`git log --
    <specs>` listing no commit) apart from an actual failure (non-zero
    exit, missing binary, timeout — still None). Default False keeps the
    historical ``out or None`` collapse every other caller relies on.

    Failure logging is tiered so the common "not a repo" case stays
    silent while operationally interesting failures (missing binary,
    timeouts, safe.directory rejection, corrupted .git) reach the log:

    * `FileNotFoundError` / `OSError` → WARNING. The git binary isn't
      reachable; every origin capture for this process will fail the
      same way. `doctor` and verbose-mode users want to see this.
    * `subprocess.TimeoutExpired` → WARNING. A hanging git is rare
      enough that surfacing it is worth more than the noise.
    * Non-zero exit → DEBUG with stderr. The vast majority of these are
      "fatal: not a git repository" from a non-repo cwd, which is fully
      expected (memories written outside any repo get `repo=None`).
      DEBUG keeps the signal available to anyone who flips the log
      level (or to `doctor`) without spamming WARNING for every memory
      written from a home directory or a freshly-cloned scratch dir.
    """
    result = _git_result(cwd, *args, timeout=timeout)
    if result is None:
        return None
    if result.returncode != 0:
        _log_nonzero_exit(args, result, cwd)
        return None
    out = result.stdout.strip()
    if empty_ok:
        return out
    return out or None


def _git_remote_url_and_alternates(cwd: Path) -> tuple[str | None, tuple[str, ...]]:
    # `git remote get-url origin`, NOT `git config --get remote.origin.url`:
    # `config --get` on a multi-valued key returns the LAST value, so the
    # canonical push-mirror recipe (`git remote set-url --add origin
    # <mirror>`) would flip every subsequent capture to the mirror URL and
    # hide all previously written memories for the repo. `get-url` returns
    # the FIRST configured URL — the canonical fetch URL — and also expands
    # `url.<base>.insteadOf` aliases to the URL git actually fetches from
    # (same idiom sync.py uses). It exits non-zero when the remote doesn't
    # exist, so `_git` maps that to None.
    #
    # The alternates are every RAW configured URL for the SAME remote
    # (`git config --get-all remote.<name>.url`) other than the captured
    # one. That covers exactly the two spellings the pre-3.10 capture
    # idiom (`config --get`) produced and `get-url` doesn't: the last URL
    # of a multi-valued remote, and the unexpanded insteadOf alias.
    # They're official spellings of this remote per the caller's own git
    # config — never persisted, only registered process-locally so
    # `repos_match` keeps old-idiom stored origins visible. Failure to
    # read them degrades to no alternates (the forward capture is
    # unaffected).
    #
    # Each URL comes back without its login (`without_login`): the origin is
    # stored with every memory, shown to the model and exported, and a clone
    # made with ``https://user:token@host/...`` keeps the token in its remote.
    name = "origin"
    url = _git(cwd, "remote", "get-url", "origin")
    if url is None:
        # No remote named 'origin' (`git clone -o <name>`, the
        # clone.defaultRemoteName config, `git remote rename`, upstream-only
        # fork workflows). Fall back to the first remote `git remote` lists so
        # the checkout keeps a repo identity instead of writing global
        # memories. A repo with no remotes at all yields empty output, which
        # `_git` already maps to None.
        remotes = _git(cwd, "remote")
        if remotes is None:
            return None, ()
        first = remotes.splitlines()[0].strip()
        if not first:
            return None, ()
        name = first
        url = _git(cwd, "remote", "get-url", name)
        if url is None:
            return None, ()
    url = without_login(url)
    raw = _git(cwd, "config", "--get-all", f"remote.{name}.url")
    if raw is None:
        return url, ()
    seen: set[str] = {url}
    alternates: list[str] = []
    for line in raw.splitlines():
        candidate = without_login(line.strip())
        if candidate and candidate not in seen:
            seen.add(candidate)
            alternates.append(candidate)
    return url, tuple(alternates)


def _git_branch(cwd: Path) -> str | None:
    # `symbolic-ref --short HEAD` returns the branch name (e.g. "main") on
    # any branch, including a freshly-initialised repo before its first
    # commit. It exits non-zero on a detached HEAD — `_git` returns None
    # in that case, which is what we want. `rev-parse --abbrev-ref HEAD`
    # is the more common idiom but it returns the literal "HEAD" before
    # the first commit, which we'd incorrectly interpret as detached.
    return _git(cwd, "symbolic-ref", "--short", "HEAD")


def _probe_worktree_root(cwd: Path) -> tuple[str | None, bool]:
    """``(worktree_root, indeterminate)`` for `cwd`.

    `rev-parse --show-toplevel` returns the absolute path of the working
    tree root — for a primary checkout, the repo root; for a worktree
    (`git worktree add`), the worktree's own root, which *differs*
    between sibling worktrees of the same repository. That difference
    is exactly what the auto-scope filter needs to tell two worktrees of
    one repo apart. Resolved through `Path` to normalise symlink hops on
    macOS' `/var` → `/private/var` idiom, so a memory captured under one
    symlink form still compares equal to a caller that resolves the
    other.

    `indeterminate` is True only when git could not RUN — the answer is
    then unknown, not "no". Git exiting non-zero ("not a git repository")
    is the measured no this probe has always reported as None.
    """
    result = _git_result(cwd, "rev-parse", "--show-toplevel")
    if result is None:
        return None, True
    if result.returncode != 0:
        _log_nonzero_exit(("rev-parse", "--show-toplevel"), result, cwd)
        return None, False
    raw = result.stdout.strip()
    if not raw:
        return None, False
    try:
        return str(Path(raw).resolve()), False
    except OSError:
        return raw, False


def _git_worktree_root(cwd: Path) -> str | None:
    """The worktree root alone, for callers that treat "could not ask"
    and "not a repository" the same way (doctor's attestation-anchor
    scoping declines on either)."""
    return _probe_worktree_root(cwd)[0]


def is_full_commit_sha(value: object) -> bool:
    """Whether `value` is a complete lowercase commit hash — 40 hex
    characters for SHA-1 repositories, 64 for SHA-256 ones. The one
    shape the read side hands to git as a revision: an abbreviation, a
    ref name or an option-shaped string never reaches an argv."""
    return (
        isinstance(value, str)
        and len(value) in (40, 64)
        and all(c in "0123456789abcdef" for c in value)
    )


def repo_toplevel(cwd: Path | None) -> Path | None:
    """Resolve the repo root for `cwd` via ``git rev-parse --show-toplevel``.

    Returns the resolved absolute root, or None when git can't answer
    (cwd is None, git not on PATH, not a repo, unresolvable output).
    Split out so batch callers (the health rollups walk many memories
    against ONE repo) can resolve the root once and thread it through
    `resolve_repo_pathspecs(..., toplevel=...)` instead of paying a
    ``rev-parse`` fork+exec per memory.
    """
    if cwd is None:
        return None
    toplevel_raw = _git(cwd, "rev-parse", "--show-toplevel")
    if toplevel_raw is None:
        return None
    try:
        return Path(toplevel_raw).resolve()
    except OSError:
        return None


def repo_toplevel_and_head(cwd: Path | None) -> tuple[Path, str] | None:
    """`repo_toplevel` and the commit HEAD names, from ONE git process.

    ``git rev-parse --show-toplevel HEAD`` prints the root and then the
    full hash, one per line. The commit-drift surfaces that count in
    reachability space need both — the root to resolve pathspecs
    against and the head to key the reachable walk on (`commits_since_
    anchor`) — and paying a second ``rev-parse`` for the head would
    move the pinned per-search git-process count. None when git cannot
    answer, including a repository with no commit yet (``HEAD`` does
    not resolve there; the author-date readers fail on it the same way).
    """
    if cwd is None:
        return None
    raw = _git(cwd, "rev-parse", "--show-toplevel", "HEAD")
    if raw is None:
        return None
    lines = [line.strip() for line in raw.splitlines() if line.strip()]
    if len(lines) != 2 or not is_full_commit_sha(lines[1]):
        return None
    try:
        return Path(lines[0]).resolve(), lines[1]
    except OSError:
        return None


def head_sha(cwd: Path | None) -> str | None:
    """The full hash of the commit HEAD names in `cwd`'s repository, or
    None when git cannot answer or the repository has no commit yet.
    What `memory_verify` records as the stamp's anchor."""
    if cwd is None:
        return None
    raw = _git(cwd, "rev-parse", "--verify", "--quiet", "HEAD^{commit}")
    if raw is None:
        return None
    sha = raw.strip().lower()
    return sha if is_full_commit_sha(sha) else None


def commit_reachable(cwd: Path | None, sha: str) -> bool | None:
    """Whether `sha` is an ancestor of HEAD (or HEAD itself) in `cwd`'s
    repository: True, False when it is not — a rewritten history, or a
    commit the repository never had — or None when git could not answer
    (not a repository, no commit yet, no binary). What the restore
    re-check asks of a tombstone's `verified_head`: an anchor HEAD does
    not descend from cannot be counted from, whether or not the object
    still sits in the store. `sha` must already be a full hash — the
    loaders guarantee that — so the only argv it can form is a revision."""
    if cwd is None or not is_full_commit_sha(sha):
        return None
    result = _git_result(cwd, "merge-base", "--is-ancestor", sha, "HEAD")
    if result is None:
        # Git could not be asked — no binary, a timeout, a failed spawn.
        # That is no answer, and the restore re-check reads False as
        # "strip the anchor for good", so it must not be manufactured
        # from a question that never reached git. (Before this split a
        # timeout here landed on the `head_sha` probe below, which can
        # succeed on its own faster call and turn the timeout into a
        # False.)
        return None
    if result.returncode == 0:
        return True
    _log_nonzero_exit(("merge-base", "--is-ancestor"), result, cwd)
    # A non-zero exit is "not an ancestor", "no such commit" and "not a
    # repository" alike. Tell the last apart with the cheapest question
    # that answers differently for it: can git see a HEAD here at all?
    return False if head_sha(cwd) is not None else None


@dataclass(frozen=True)
class ReachableWalk:
    """The commits reachable from `head` but not from `anchor` — the
    range ``anchor..HEAD`` — with the paths each one changed.

    Built only when `anchor` is an ancestor of `head` (or is `head`
    itself, an empty walk), so `commits` is exactly what has landed on
    top of the verified tree state: a branch authored before the stamp
    and merged after it is in here, which is what the author-date count
    cannot say. `touched` maps a repo-relative path to the commits in
    the range whose diff carried it; a merge commit contributes nothing
    there, as `git log --name-only` shows no diff for one, so its
    branch's own commits carry the paths.
    """

    anchor: str
    head: str
    commits: tuple[str, ...]
    touched: Mapping[str, frozenset[str]]

    def shas_touching(self, pathspecs: Sequence[str]) -> set[str]:
        """The commits in the range that changed a file matching any of
        `pathspecs` — repo-root-relative forward-slash specs, the output
        of `resolve_repo_pathspecs`, each a file or a directory prefix.
        A path is a file or a directory in git, never both, so an exact
        hit skips the prefix scan."""
        out: set[str] = set()
        for spec in pathspecs:
            exact = self.touched.get(spec)
            if exact is not None:
                out |= exact
                continue
            prefix = spec.rstrip("/") + "/"
            for path, shas in self.touched.items():
                if path.startswith(prefix):
                    out |= shas
        return out


# The reachable walk is memoised per process, keyed on (root, anchor,
# head): the range between two named commits never changes, so an entry
# is never stale, and the key's `head` is what lets a long-lived server
# stop reusing a walk the moment a commit lands. Bounded so a store with
# many distinct anchors cannot grow it without limit. A None entry (the
# anchor is not an ancestor of that head) is memoised too, so a search
# over many hits at one dead anchor forks once.
_WALK_MEMO_CAP = 32
_WALK_MEMO: OrderedDict[tuple[str, str, str], ReachableWalk | None] = OrderedDict()

# Record separator for the walk's format line, the same control
# character the patch stream carries: a path cannot contain it.
_WALK_MARK = "\x01"


def commits_since_anchor(
    cwd: Path | None,
    anchor: str,
    *,
    toplevel: Path | None = None,
    head: str | None = None,
) -> ReachableWalk | None:
    """The reachable walk from `anchor` to HEAD, or None when the count
    must fall back to author-date space.

    One git process per distinct (root, anchor, head), memoised — see
    `_WALK_MEMO`. ``git log --boundary --name-only anchor..HEAD`` lists
    every commit in the range with the paths it changed, and marks the
    range's boundary commits with ``-`` in ``%m``: the anchor is an
    ancestor of HEAD exactly when it appears among them (a boundary
    commit is a parent of a commit reachable from HEAD, and an ancestor
    that is not HEAD itself is the parent of the range's oldest commit
    on some path). An EMPTY listing means HEAD is reachable from the
    anchor — the same commit, or a checkout that moved backwards — and
    only the first of those is a measurement.

    None, and the author-date fallback, when: `anchor` is not a full
    hash (never handed to git as a revision), git cannot answer, the
    anchor does not resolve here, it is not an ancestor of HEAD (a
    rewritten history), or HEAD sits behind it. `toplevel` and `head`
    skip the ``rev-parse`` when the caller already has them, the way
    the batch surfaces thread a once-resolved root.
    """
    if cwd is None or not is_full_commit_sha(anchor):
        return None
    if toplevel is None or head is None:
        located = repo_toplevel_and_head(cwd)
        if located is None:
            return None
        toplevel, head = located
    key = (str(toplevel), anchor, head)
    if key in _WALK_MEMO:
        _WALK_MEMO.move_to_end(key)
        return _WALK_MEMO[key]
    walk = _walk_reachable(toplevel, anchor, head)
    _WALK_MEMO[key] = walk
    while len(_WALK_MEMO) > _WALK_MEMO_CAP:
        _WALK_MEMO.popitem(last=False)
    return walk


def _walk_reachable(toplevel: Path, anchor: str, head: str) -> ReachableWalk | None:
    if anchor == head:
        return ReachableWalk(anchor=anchor, head=head, commits=(), touched={})
    raw = _git(
        toplevel,
        # Non-ASCII paths arrive as their UTF-8 spelling rather than
        # octal-escaped, so they compare equal to a resolved pathspec;
        # the residual quoting git still applies (embedded quotes,
        # control bytes) is decoded below.
        "-c",
        "core.quotePath=false",
        "log",
        "--boundary",
        # A rename is a change to BOTH paths: the cited old path stops
        # existing, which is exactly what a memory about it should see.
        "--no-renames",
        f"--format={_WALK_MARK}%m%H",
        "--name-only",
        f"{anchor}..HEAD",
        timeout=5.0,
        empty_ok=True,
    )
    if raw is None:
        return None
    if not raw:
        # HEAD is reachable from the anchor but is not it: the checkout
        # moved backwards. Not a count of anything.
        return None
    commits: list[str] = []
    touched: dict[str, set[str]] = {}
    boundary: set[str] = set()
    current: str | None = None
    for line in raw.split("\n"):
        if line.startswith(_WALK_MARK):
            mark, sha = line[1:2], line[2:].strip().lower()
            if mark == "-":
                boundary.add(sha)
                current = None
            elif is_full_commit_sha(sha):
                commits.append(sha)
                current = sha
            else:
                current = None
            continue
        path = line.strip()
        if not path or current is None:
            continue
        if path.startswith('"') and path.endswith('"'):
            decoded = _unquote_c_path(path)
            if decoded is not None:
                path = decoded
        touched.setdefault(path, set()).add(current)
    if anchor not in boundary:
        # Commits were listed, but none of them descends from the
        # anchor: a rewritten history. The range measures the distance
        # from the merge base, not from the verified tree state.
        return None
    return ReachableWalk(
        anchor=anchor,
        head=head,
        commits=tuple(commits),
        touched={path: frozenset(shas) for path, shas in touched.items()},
    )


def resolve_repo_pathspecs(
    cwd: Path | None,
    paths: list[str],
    *,
    toplevel: Path | None = None,
) -> list[str] | None:
    """Resolve `paths` into repo-root-relative, forward-slash pathspecs.

    `paths` may contain absolute paths, ``~/``-prefixed paths, or paths
    relative to the repo root. We expand ``~`` and resolve absolute
    paths against the repo root so git sees a relative pathspec — git
    won't filter on absolute paths that escape the repo. Paths outside
    the repo (or that don't resolve) are dropped silently, and so is the
    repo root itself: a root citation ("the project lives at X") is a
    location claim, not a content claim, and as a pathspec it would be
    ``.`` — matching every commit, i.e. the unfiltered count in
    disguise.

    The return-shape distinction is load-bearing for claim-anchored
    commit drift and must not be collapsed:

    - ``None`` — git itself couldn't answer (cwd is None, git not on
      PATH, not a repo). The caller can't judge anchoring at all and
      should fall back to its conservative default (the unfiltered
      commit count) rather than under-report drift.
    - ``[]`` (empty list) — git answered fine, but EVERY input path is
      unresolvable or escapes this repo. The claims exist, they just
      don't anchor into the repo the caller is sitting in — commit
      drift is *not applicable*, not merely unfilterable.

    `toplevel`, when provided, skips the per-call ``rev-parse`` — see
    `repo_toplevel`.
    """
    if cwd is None:
        return None
    if toplevel is None:
        toplevel = repo_toplevel(cwd)
        if toplevel is None:
            return None

    # Build repo-root-relative, FORWARD-SLASH pathspecs; rev-list later runs
    # FROM the repo root (`toplevel`), not the caller's `cwd`. The caller's cwd
    # may be a SUBDIRECTORY of the repo (an MCP server / agent launched from or
    # chdir'd into `src/`, `packages/foo/`, …); git resolves a plain pathspec
    # relative to the invocation cwd, so a root-relative `src/foo.py` would
    # match nothing from a subdir and rev-list would return 0 — silently
    # reporting a genuinely-drifted verified path as clean. Anchoring rev-list
    # at `toplevel` makes the repo-root-relative pathspecs correct regardless
    # of cwd, with none of git's pathspec-magic. `as_posix()` keeps the
    # pathspecs forward-slashed (str(Path) yields backslashes on Windows, which
    # git pathspecs reject). A relative input is resolved against the repo root
    # (its documented meaning); anything that escapes the repo — including a
    # Windows drive-relative path like `\foo` that joins onto a different root
    # — is dropped, and the caller decides what an all-dropped (empty) result
    # means: not-applicable for the claim-anchored policy, unfiltered fallback
    # for the legacy composition below.
    pathspecs: list[str] = []
    for raw in paths:
        if not isinstance(raw, str) or not raw or is_network_path(raw):
            continue
        try:
            candidate = Path(raw).expanduser()
            if not candidate.is_absolute():
                candidate = toplevel / candidate
            candidate = candidate.resolve()
            rel = candidate.relative_to(toplevel)
        except (OSError, ValueError):
            # Unresolvable, or escapes the repo — git can't filter on
            # something outside its working tree.
            continue
        if not rel.parts:
            # The input resolved to the repo root itself. Its existence
            # is path drift's axis; as a commit anchor the pathspec
            # would be "." — every commit touches it — silently
            # reproducing the unfiltered noise claim-anchoring exists
            # to remove. Drop it like any other non-discriminating
            # input and let an all-dropped result mean what it always
            # means: nothing here anchors this repo's history.
            continue
        pathspecs.append(rel.as_posix())

    return pathspecs


def _instant(stamp: datetime) -> float:
    """Absolute-instant sort key for timezone-aware author timestamps.

    One `utcoffset()` per element instead of one per comparison. See
    `commit_author_timestamps` for why that matters here.
    """
    return stamp.timestamp()


def commit_author_timestamps(cwd: Path | None) -> list[datetime] | None:
    """All author timestamps from the HEAD history of `cwd`'s repo.

    Returns a list of timezone-aware datetimes, or None on any failure
    (cwd is None, git not on PATH, not a repo, no commits, parse error
    on every line). An empty list is theoretically possible but almost
    never happens — `git log` on a repo with no commits exits non-zero
    and we surface that as None. Lines that fail to parse are skipped
    individually rather than poisoning the whole result.

    Returned ASCENDING, ready to `bisect_right`. Every caller wants that
    order and none wants git's; leaving the sort to them meant the
    per-memory `compute_commit_drift` re-sorted the repo's whole history
    on every row, which the rot benchmark measured at 38ms x 2,163 calls
    = 82s of a 90s scipy run. Sorting here happens once per git
    invocation, beside the fork+exec that already dominates the call.

    Sorting on the instant, not the datetime: `%aI` preserves each
    author's own UTC offset, so the list carries thousands of DISTINCT
    tzinfo objects and CPython's same-tzinfo comparison fast path never
    fires — without the key every comparison makes a Python-level
    `utcoffset()` call. Same ordering either way; both are the absolute
    instant.

    Used by the health rollup to count commits-since for many memories
    from one git invocation; a per-memory ``git rev-list --count`` would
    otherwise pay a fork+exec for every row.
    """
    if cwd is None:
        return None
    # timeout=5.0, not the 1.0 default: the default is calibrated for
    # write-path origin capture, where origin is nice-to-have and a
    # hanging git must never stall a memory_write. This log and its two
    # path-filtered siblings below are READ legs — the drift verdicts
    # search/show/health surface ride on them, and at 1.0s a cold git
    # on a slow host (observed: the windows-latest CI runner) times out,
    # collapsing a real count into the omitted/conservative branch. Same
    # ceiling `commit_patch_stream` already runs at.
    raw = _git(cwd, "log", "--format=%aI", "HEAD", timeout=5.0)
    if raw is None:
        return None
    out: list[datetime] = []
    for line in raw.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            ts = datetime.fromisoformat(line)
        except ValueError:
            continue
        if ts.tzinfo is None:
            ts = ts.replace(tzinfo=timezone.utc)
        out.append(ts)
    if not out:
        return None
    out.sort(key=_instant)
    return out


def commit_author_timestamps_touching_pathspecs(
    cwd: Path | None,
    pathspecs: list[str],
    *,
    toplevel: Path | None = None,
) -> list[datetime] | None:
    """Author timestamps of the commits touching any of `pathspecs`.

    `pathspecs` must already be repo-root-relative forward-slash specs (the
    output of `resolve_repo_pathspecs`). The path-filtered analogue of
    `commit_author_timestamps`: same ``--format=%aI`` author-date source, so
    a caller can `bisect_right` the result against a `since` instant and get
    a count that lives in the SAME date space as the unfiltered bisect — no
    committer-vs-author mismatch. That is the whole point: `commits_touching_
    pathspecs` counts on COMMITTER date (git's ``--since``), which a rebase
    can inflate past the author-date truth, forcing a downstream clamp;
    reading author dates here removes the mismatch at the source.

    Three-valued return — the distinction the claim-anchored drift policy
    (`verify.resolve_commit_drift_count`) needs:

    - ``None`` — git could not answer (cwd is None, empty pathspecs, not a
      repo, non-zero git exit). The caller keeps its conservative default
      (never under-count on infrastructure failure).
    - ``[]`` — git answered cleanly and NO commit reachable from HEAD ever
      touched any spec. Every pathspec is a PHANTOM: a citation
      `resolve_repo_pathspecs` mapped LEXICALLY (no existence check) onto a
      repo-relative path no commit touched. No separate existence probe is
      needed: an empty author-date log IS the "no spec ever appeared in
      history" answer, so one git call answers both questions.
    - ``[ts, ...]`` — author timestamps (timezone-aware) of the touching
      commits, sorted ASCENDING and ready to `bisect_right` — same
      contract as `commit_author_timestamps`, for the same reason. A
      since-DELETED cited file still lands here: its removal is itself a
      commit that touched it, so it stays in the log — the real-not-phantom
      signal a drift anchor needs.

    The clean-empty (``[]``) vs failure (``None``) split rides on
    `_git(empty_ok=True)`: ``git log -- <specs>`` exits 0 with empty stdout
    for a phantom and non-zero when git itself can't run; the default
    ``out or None`` collapse would merge those two, so ``empty_ok`` keeps
    them apart. Non-empty stdout that parses to nothing (a git oddity, not a
    clean phantom) also degrades to ``None`` — stay conservative rather than
    mint a not-applicable exemption from garbage output.
    """
    if cwd is None or not pathspecs:
        return None
    if toplevel is None:
        toplevel = repo_toplevel(cwd)
        if toplevel is None:
            return None
    raw = _git(
        toplevel,
        "log",
        "--format=%aI",
        "HEAD",
        "--",
        *pathspecs,
        timeout=5.0,
        empty_ok=True,
    )
    if raw is None:
        # Git could not answer (non-zero exit, missing binary, timeout).
        return None
    if not raw:
        # Clean exit, empty log — no commit touches any spec (phantom).
        return []
    out: list[datetime] = []
    for line in raw.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            ts = datetime.fromisoformat(line)
        except ValueError:
            continue
        if ts.tzinfo is None:
            ts = ts.replace(tzinfo=timezone.utc)
        out.append(ts)
    if not out:
        # Non-empty stdout that parsed to nothing is a git oddity, not an
        # answer. `None` (not `[]`) keeps it from minting the phantom
        # not-applicable exemption — the clean-empty case already returned
        # `[]` above, off `empty_ok`. Same split as the old `out or None`.
        return None
    out.sort(key=_instant)
    return out


def commit_author_sha_pairs_touching_pathspecs(
    cwd: Path | None,
    pathspecs: list[str],
    *,
    toplevel: Path | None = None,
) -> list[tuple[datetime, str]] | None:
    """`(author_instant, sha)` pairs for the commits touching `pathspecs`.

    The sibling of `commit_author_timestamps_touching_pathspecs` that
    keeps the commit identity beside each timestamp — the claim-level
    drift narrowing needs the POST-`since` SHAs by name (to fetch their
    patches and to union implicated commits into an exact distinct
    count), not just how many there are. Same three-valued contract and
    the same author-date space as the timestamps sibling: ``None`` when
    git could not answer, ``[]`` for the clean phantom (no commit ever
    touched any spec), pairs sorted ASCENDING on the instant otherwise —
    so a `bisect` against a `since` instant lands on the same boundary
    the count surfaces use.

    A separate function rather than a flag on the sibling because the
    return types differ and every existing caller of the sibling wants
    bare timestamps; threading a mode flag through the three-valued
    contract is how the None/[]-collapse bug gets reintroduced.
    """
    if cwd is None or not pathspecs:
        return None
    if toplevel is None:
        toplevel = repo_toplevel(cwd)
        if toplevel is None:
            return None
    raw = _git(
        toplevel,
        "log",
        "--format=%aI %H",
        "HEAD",
        "--",
        *pathspecs,
        timeout=5.0,
        empty_ok=True,
    )
    if raw is None:
        return None
    if not raw:
        return []
    out: list[tuple[datetime, str]] = []
    for line in raw.splitlines():
        line = line.strip()
        if not line:
            continue
        stamp, _, sha = line.partition(" ")
        sha = sha.strip()
        if not sha:
            continue
        try:
            ts = datetime.fromisoformat(stamp)
        except ValueError:
            continue
        if ts.tzinfo is None:
            ts = ts.replace(tzinfo=timezone.utc)
        out.append((ts, sha))
    if not out:
        # Mirrors the timestamps sibling: non-empty stdout that parsed to
        # nothing is a git oddity, not a clean phantom.
        return None
    out.sort(key=lambda pair: _instant(pair[0]))
    return out


# Ceiling on how many named commits `commit_patch_stream` will fetch
# patches for. Past this, the claim-level narrowing falls back to the
# incumbent per-file count rather than pulling megabytes of patch text
# onto a read path — a memory whose claimed files saw hundreds of
# commits since its last verify is loudly drifted under EITHER signal,
# so the expensive precision buys nothing there.
MAX_PATCH_STREAM_COMMITS = 256


# The single-character escapes git's `quote_c_style` emits inside a
# quoted path header, mapped to their byte values. Everything else it
# deems unprintable comes out as 3-digit octal. Both decode to BYTES —
# an octal escape is one raw byte of the path's on-disk encoding, so a
# multi-byte UTF-8 character arrives as several escapes and the path
# must be reassembled as bytes and decoded once at the end.
_C_QUOTE_ESCAPES = {
    "a": 0x07,
    "b": 0x08,
    "t": 0x09,
    "n": 0x0A,
    "v": 0x0B,
    "f": 0x0C,
    "r": 0x0D,
    '"': 0x22,
    "\\": 0x5C,
}


def _unquote_c_path(quoted: str) -> str | None:
    """Decode ONE complete git C-quoted string, or None if `quoted` is
    not exactly that.

    "Exactly that" is the safety property: the input must be a leading
    quote, a well-formed escaped body with no unescaped interior quote,
    and a trailing quote with nothing after it. Anything else — an
    unterminated quote, an unknown escape, an interior close-quote with
    trailing text, bytes that don't decode as UTF-8 — returns None and
    the caller leaves the line untouched. Better to keep a quoted
    spelling (a false mismatch, the conservative direction downstream)
    than to guess at a path git didn't actually name.
    """
    if len(quoted) < 2 or not quoted.startswith('"') or not quoted.endswith('"'):
        return None
    body = quoted[1:-1]
    out = bytearray()
    i = 0
    n = len(body)
    while i < n:
        ch = body[i]
        if ch == '"':
            # An unescaped interior quote means `quoted` was not ONE
            # complete quoted string (e.g. `"x" -> "y"` content).
            return None
        if ch != "\\":
            out.extend(ch.encode("utf-8"))
            i += 1
            continue
        i += 1
        if i >= n:
            return None
        esc = body[i]
        code = _C_QUOTE_ESCAPES.get(esc)
        if code is not None:
            out.append(code)
            i += 1
            continue
        if esc in "01234567":
            j = i + 1
            while j < n and j - i < 3 and body[j] in "01234567":
                j += 1
            out.append(int(body[i:j], 8) & 0xFF)
            i = j
            continue
        return None
    try:
        return out.decode("utf-8")
    except UnicodeDecodeError:
        return None


def _dequote_patch_headers(stream: str) -> str:
    """Rewrite residually-quoted ``---``/``+++`` headers to the unquoted
    shape `claims.build_binding_index` hard-requires.

    Even with ``core.quotePath=false`` pinned, git still C-quotes a
    header whose path carries a double quote, a backslash, or control
    bytes — ``--- "a/we\\"ird.py"`` — and the parser's exact
    ``--- a/`` / ``+++ b/`` prefix match then misses it (a deletion of
    such a path would go unrecorded; an edit would be indexed under the
    quoted spelling and never equal a claim's rel_path). Decoding
    happens HERE, on the producer side, so the parser keeps its
    one-argument no-lookup guarantee and its exact prefix match.

    A header line is rewritten only when the whole remainder decodes as
    one complete quoted string AND the decoded path starts with the
    pinned ``a/`` (old side) or ``b/`` (new side) prefix. That guard
    keeps hunk-body content lines out: a removed source line
    ``-- "x"`` renders as ``--- "x"`` in the stream, but its decoded
    body doesn't start with a prefix, so it passes through byte-exact.
    (A content line spelling a quoted a/-path remains theoretically
    rewritable — the cost is one slightly-off change anchor, never a
    missed deletion.) The fast path keeps the zero-quoted-header case,
    i.e. essentially every real stream, allocation-free.
    """
    if '--- "' not in stream and '+++ "' not in stream:
        return stream
    lines = stream.split("\n")
    for idx, line in enumerate(lines):
        if not line.startswith(('--- "', '+++ "')):
            continue
        decoded = _unquote_c_path(line[4:])
        if decoded is None:
            continue
        prefix = "a/" if line.startswith("--- ") else "b/"
        if decoded.startswith(prefix):
            lines[idx] = line[:4] + decoded
    return "\n".join(lines)


def commit_patch_stream(
    cwd: Path | None,
    shas: list[str],
    pathspecs: list[str],
    *,
    toplevel: Path | None = None,
) -> str | None:
    """The `-U0` patch stream for exactly `shas`, filtered to `pathspecs`.

    The input `claims.build_binding_index` parses. ``--no-walk=unsorted``
    diffs each NAMED commit against its parent without walking history —
    the caller has already decided which commits are in the window (the
    post-`since` slice of `commit_author_sha_pairs_touching_pathspecs`,
    author-date space), so a rev-range walk here would re-answer that
    question in commit-graph space and disagree under rebases.

    THE DIFF SHAPE IS PINNED AT THE INVOCATION. The parser hard-requires
    unquoted ``--- a/<path>`` / ``+++ b/<path>`` headers (``/dev/null``
    on the created/deleted side), and this call otherwise inherits the
    user's git config, which can silently reshape them:

    * ``diff.noprefix=true`` drops both prefixes. A DELETION then
      parses to nothing — ``--- mod.py`` no longer matches ``--- a/``,
      so no path is in hand when ``+++ /dev/null`` arrives, the hunk is
      skipped, and `parse_mismatches` stays 0. A deleted claimed file
      measures zero drift and reads FRESH: the exact false-fresh the
      trust machinery exists to prevent, with no loud-failure tripwire.
    * ``diff.srcPrefix`` / ``diff.dstPrefix`` (git >= 2.45) and
      ``diff.mnemonicPrefix`` substitute arbitrary prefixes — every
      file's path is then indexed under the wrong spelling.
    * ``core.quotePath=true`` (git's DEFAULT) octal-escapes non-ASCII
      bytes, so a claimed ``modül.py`` is indexed as its quoted
      spelling and never equals the claim's rel_path.

    Each is pinned back to the parser's shape with ``-c``, which
    outranks every config file (older gits ignore the >= 2.45 keys).
    Paths git quotes even with quotePath off — embedded quotes,
    backslashes, control bytes — are rewritten to the unquoted spelling
    by `_dequote_patch_headers` before the stream is returned, so the
    normalization lives with the producer and the parser keeps its
    one-argument guarantee.

    ``--format=<COMMIT_MARK>%H`` writes the same control-character
    record separator the bench streams carry; source content cannot
    collide with it. Returns the raw stream ("" is a real value: the
    named commits touched the specs only in merge diffs, which `-p`
    skips), or None on any git failure — the caller falls back to the
    incumbent count, never under-counting on infrastructure failure.

    The timeout is 5s rather than `_git`'s 1s default: a patch log over
    a bounded SHA list is more work than a `%aI` format log, and this
    call sits behind two gates (drift already measured positive, SHA
    count under `MAX_PATCH_STREAM_COMMITS`) so it is rare by
    construction.
    """
    if cwd is None or not shas or not pathspecs:
        return None
    if len(shas) > MAX_PATCH_STREAM_COMMITS:
        return None
    if toplevel is None:
        toplevel = repo_toplevel(cwd)
        if toplevel is None:
            return None
    from .claims import COMMIT_MARK

    raw = _git(
        toplevel,
        # Global `-c` options must precede the subcommand. See the
        # docstring for why each key is pinned.
        "-c",
        "diff.noprefix=false",
        "-c",
        "diff.srcPrefix=a/",
        "-c",
        "diff.dstPrefix=b/",
        "-c",
        "diff.mnemonicPrefix=false",
        "-c",
        "core.quotePath=false",
        "-c",
        "diff.interHunkContext=0",
        "log",
        "--no-walk=unsorted",
        # Raw statuses also name creations/deletions without text hunks.
        "--raw",
        "--no-renames",
        "--no-textconv",
        "--no-ext-diff",
        "--no-color",
        "-p",
        "-U0",
        f"--format={COMMIT_MARK}%H",
        *shas,
        "--",
        *pathspecs,
        timeout=5.0,
        empty_ok=True,
    )
    if raw is None:
        return None
    return _dequote_patch_headers(raw)


# ---------------------------------------------------------------------------
# Remote URL parsing
# ---------------------------------------------------------------------------
#
# We accept the forms `git remote get-url origin` typically emits:
#   [git@]github.com:owner/name.git         (scp-like SSH; user optional)
#   https://github.com/owner/name.git       (HTTPS)
#   ssh:// git:// git+ssh:// ssh+git://     (URL-form transports)
# plus single-segment (ownerless) paths — gitolite, Gerrit SSH, cgit-style
# HTTPS at the domain root. A small set of FIXED vendor shapes is then
# canonicalized: Azure DevOps's protocol-asymmetric clone URLs, Bitbucket
# Server's '/scm/' and Gerrit's authenticated '/a/' routing prefixes (each
# stripped only on hosts whose name carries the vendor's), and
# the first-party SSH-over-443 alias hosts. Arbitrary mount prefixes
# (GitLab installed under a relative URL root, smart-HTTP behind Apache's
# '/git/') are DELIBERATELY not stripped: an arbitrary prefix is
# syntactically indistinguishable from an owner or subgroup, and stripping
# it would merge distinct projects — the cross-project leakage this module
# fails closed against. Those remotes mismatch their SSH form (a false
# negative, the tolerated direction) rather than risk a false positive.

# Host charset excludes '/' (so slash-before-colon local paths like
# './local/path:odd' never parse as remotes) and requires >=2 chars (so
# Windows drive paths like 'C:/Users/...' fall through to the raw-equality
# fallback). The `(?!//)` lookahead keeps every scheme-prefixed URL —
# including unknown schemes — out of the scp branch.
_SSH_REMOTE_RE = re.compile(
    r"^(?:[a-zA-Z0-9_.+-]+@)?([^/:@]{2,}):(?!//)/?(?:([^/]+)/)?(.+?)(?:\.git)?/?$"
)

# Fixed, first-party alternate hostnames serving the same repositories as
# the canonical host — GitHub's and GitLab's documented SSH-over-443
# fallbacks for port-22-blocked networks. Deliberately NOT user-defined
# ssh-config aliases (github.com-work etc.), which would require reading
# the user's SSH config.
_HOST_ALIASES = {
    "ssh.github.com": "github.com",
    "altssh.gitlab.com": "gitlab.com",
}

# Fixed vendor HTTP(S) routing prefixes that precede the real owner/name:
# 'scm' (Bitbucket Server/Data Center clone URLs) and 'a' (Gerrit's
# authenticated-HTTP prefix), each paired with a host substring that must
# appear in the URL's hostname for the strip to fire. Stripping on EVERY
# host violated the never-widen invariant on nested-namespace hosts:
# GitLab subgroups make 'https://gitlab.com/scm/team/proj' a real
# top-level group named 'scm', and the unconditional strip merged it
# with the unrelated 'https://gitlab.com/team/proj' (while the same
# repo's unstripped SSH form failed to match its own HTTPS form).
# Bitbucket Server / Gerrit instances whose hostname doesn't carry the
# vendor name fall back to the tolerated false-negative direction —
# their http(s) form mismatches their ssh form — exactly like arbitrary
# mount prefixes. The strip is also gated on the remainder still
# containing '/', so a real single-char owner (github.com/a/repo) keeps
# parsing as owner='a'. Frozen by design — see the comment block above
# for why arbitrary mount prefixes stay unhandled.
_VENDOR_ROUTE_PREFIXES: dict[str, str] = {"scm": "bitbucket", "a": "gerrit"}


def _parse_remote(url: str) -> tuple[str, str, str] | None:
    """Parse a remote URL into (host, owner, name). Returns None when the
    URL can't be parsed — caller falls back to raw string comparison.

    `owner` is "" for single-segment (ownerless) paths. The empty-owner
    sentinel keeps that relaxation collision-free: a single-segment remote
    can only ever match another single-segment remote on the same host,
    because a two-segment URL always parses with a non-empty owner.
    """
    url = url.strip()
    if not url:
        return None

    m = _SSH_REMOTE_RE.match(url)
    if m:
        host, owner, name = m.group(1), m.group(2) or "", m.group(3)
        # `name` may still carry a trailing `.git` if the regex's
        # non-greedy capture matched up to a slash before it.
        name = name.removesuffix(".git").rstrip("/")
        if not name:
            return None
        return _canonicalize(host, owner, name)

    if url.startswith(
        ("http://", "https://", "git://", "ssh://", "git+ssh://", "ssh+git://")
    ):
        try:
            parsed = urlparse(url)
        except ValueError:
            return None
        host = parsed.hostname or ""
        path = parsed.path.strip("/")
        if not host or not path:
            return None
        path = path.removesuffix(".git").rstrip("/")
        if not path:
            return None
        owner, _, name = path.partition("/")
        if not name:
            # Single path segment — an ownerless root-mounted repo.
            owner, name = "", owner
        elif (
            parsed.scheme in ("http", "https")
            and "/" in name
            and (hint := _VENDOR_ROUTE_PREFIXES.get(owner.lower())) is not None
            and hint in host.lower()
        ):
            # Fixed vendor routing prefix, not an owner — re-split the
            # remainder. The contains-'/' guard keeps github.com/a/repo
            # parsing as owner='a'; the host gate keeps a real top-level
            # group named 'scm'/'a' on a nested-namespace host (GitLab
            # subgroups) from merging with the repo at the stripped path.
            owner, name = name.split("/", 1)
        return _canonicalize(host, owner, name)

    return None


def _canonicalize(host: str, owner: str, name: str) -> tuple[str, str, str]:
    """Vendor normalization applied to every parsed triple.

    Maps fixed first-party alias hosts onto the canonical host and
    collapses Azure DevOps's protocol-asymmetric clone shapes onto one
    triple. Anything that doesn't exactly fit a known vendor shape passes
    through unchanged — normalization here may only ever MERGE official
    spellings of the same repository, never widen beyond them.
    """
    host = _HOST_ALIASES.get(host.lower(), host)
    azure = _canonicalize_azure(host, owner, name)
    if azure is not None:
        return azure
    return host, owner, name


def _canonicalize_azure(
    host: str, owner: str, name: str
) -> tuple[str, str, str] | None:
    """Collapse the official Azure DevOps clone forms onto
    ('dev.azure.com', org, '{project}/{repo}'). Returns None for anything
    that doesn't exactly fit an official shape — the caller keeps the
    generic parse, so non-conforming URLs degrade to today's behavior
    instead of widening matching.

    Official forms (protocol-asymmetric, hence never matching under the
    generic owner/name split):
      SSH     git@ssh.dev.azure.com:v3/{org}/{project}/{repo}
      HTTPS   https://{org}@dev.azure.com/{org}/{project}/_git/{repo}
      legacy  https://{org}.visualstudio.com/[DefaultCollection/]{project}/_git/{repo}
      legacy  git@vs-ssh.visualstudio.com:v3/{org}/{project}/{repo}
    """
    h = host.lower()
    if h in ("ssh.dev.azure.com", "vs-ssh.visualstudio.com"):
        # Generic parse yields owner='v3', name='{org}/{project}/{repo}'.
        if owner.lower() == "v3":
            segs = name.split("/")
            if len(segs) == 3 and all(segs):
                org, project, repo = segs
                return "dev.azure.com", org, f"{project}/{repo}"
        return None
    if h == "dev.azure.com":
        # Generic parse yields owner='{org}', name='{project}/_git/{repo}'.
        segs = name.split("/")
        if len(segs) == 3 and segs[1] == "_git" and owner and segs[0] and segs[2]:
            return "dev.azure.com", owner, f"{segs[0]}/{segs[2]}"
        return None
    if h.endswith(".visualstudio.com"):
        # The org is the subdomain; the path may carry a leading
        # 'DefaultCollection' segment on older clones.
        org = h.removesuffix(".visualstudio.com")
        if not org or "." in org:
            return None
        segs = [owner, *name.split("/")] if owner else name.split("/")
        if segs and segs[0] == "DefaultCollection":
            segs = segs[1:]
        if len(segs) == 3 and segs[1] == "_git" and segs[0] and segs[2]:
            return "dev.azure.com", org, f"{segs[0]}/{segs[2]}"
        return None
    return None


__all__ = [
    "MAX_PATCH_STREAM_COMMITS",
    "Origin",
    "capture",
    "commit_author_sha_pairs_touching_pathspecs",
    "commit_author_timestamps",
    "commit_author_timestamps_touching_pathspecs",
    "commit_patch_stream",
    "commit_reachable",
    "commits_since_anchor",
    "head_sha",
    "is_full_commit_sha",
    "ReachableWalk",
    "repo_toplevel_and_head",
    "repo_toplevel",
    "repos_match",
    "resolve_repo_pathspecs",
    "should_include_for_caller",
    "worktrees_match",
]
