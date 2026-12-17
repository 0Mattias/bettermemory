"""Filesystem operations for bettermemory.

Pure file I/O — no search logic, no MCP awareness. The store owns the layout
of the memory directory and the on-disk format; callers pass in `Memory`
objects and get them back.
"""

from __future__ import annotations

import hashlib
from collections import OrderedDict
from collections.abc import Callable, Iterable

import contextlib
import errno
import logging as _logging
import os
import stat
import sys
import threading
from dataclasses import dataclass, field
from datetime import date, datetime, timedelta, timezone
from pathlib import Path
from typing import Any, Iterator, Protocol

import yaml
from pydantic import ValidationError as PydanticValidationError

from . import _frontmatter as frontmatter
from ._decorators import best_effort
from ._fsutil import ensure_owner_only_dir, atomic_write_bytes, flock_excl, fsync_dir

# We use a vendored frontmatter parser (`_frontmatter.py`) which pins the
# pure-Python yaml.SafeLoader / yaml.SafeDumper. Two reasons:
#
# 1. CSafeDumper has a state-machine bug that surfaces under coverage
#    instrumentation: it raises `EmitterError: expected SCALAR, ...` when
#    coverage filters by a specific submodule (e.g. `--cov=bettermemory.store`).
#    Pure-Python yaml is unaffected.
# 2. `python-frontmatter` 1.1.0 (current release) calls `codecs.open()`,
#    which Python 3.14 emits a DeprecationWarning for. The library is
#    effectively unmaintained. Vendoring is shorter than living with the
#    warning or shimming around it.
#
# Memory frontmatter is dozens of bytes per write; the libyaml speedup is
# irrelevant here. Robustness wins.


from .models import (
    SCHEMA_VERSION,
    Category,
    Confidence,
    ExternalInput,
    Memory,
    MemoryLink,
    MemorySummary,
    Source,
    TombstonedMemory,
    TombstonedSummary,
    build_filename,
    first_summary_line,
    generate_ulid,
    is_valid_ulid,
    make_slug,
    utcnow,
)
from .identity import SOURCE_PROCESS_CWD, Actor
from .origin import Origin, is_full_commit_sha
from .quarantine import quarantined_names


# ---------------------------------------------------------------------------
# Errors
# ---------------------------------------------------------------------------


class MemoryNotFoundError(KeyError):
    """No active memory with that ID."""


class TombstonedError(KeyError):
    """ID exists but the memory is tombstoned."""


class NotTombstonedError(KeyError):
    """`restore` was called on an active memory, not a tombstone."""


class ConcurrentUpdateError(Exception):
    """`Store.update` saw a different `updated` on disk than the caller's
    snapshot. The caller's edit was built on top of a now-stale read; the
    write was refused rather than silently clobbering whoever bumped the
    record in the interim.

    `current_updated` is the on-disk `updated` timestamp at the moment the
    CAS check failed — the caller should re-load via `Store.load_one` (or
    `memory_show` at the handler boundary), rebase the edit on top, and
    retry. The store retains the prior writer's change; this exception
    means "your snapshot is older than the file, retry on top," not
    "your write was lost."

    Not a subclass of `KeyError` (unlike the sibling errors above) because
    the record IS still findable by id — the failure mode is "stale
    snapshot," not "id gone." Subclassing `Exception` keeps a
    `try: ... except KeyError:` block from accidentally swallowing this
    one as if it were a not-found case.
    """

    def __init__(self, memory_id: str, current_updated: datetime) -> None:
        self.memory_id = memory_id
        self.current_updated = current_updated
        super().__init__(
            f"memory {memory_id} was updated concurrently "
            f"(your snapshot is stale; on-disk updated={current_updated.isoformat()})"
        )


# ---------------------------------------------------------------------------
# File locking
# ---------------------------------------------------------------------------
#
# `_locked` is the local alias for the canonical fcntl-based exclusive
# flock in `_fsutil.flock_excl`. Re-exported as `_locked` here so the
# rest of `store.py` keeps reading naturally (`with _locked(path):`).
# Single source of truth: a future fix to the locking discipline lands
# in `_fsutil.flock_excl` and applies to events.py and sync.py too —
# see the 2.6.3 pattern-generalization audit note.
#
# Top-level assignment (not `import flock_excl as _locked`) so mypy strict's
# no_implicit_reexport rule accepts external imports of `_locked` here —
# `migrate.py` and the locking tests reach into this module by name.
_locked = flock_excl


# ---------------------------------------------------------------------------
# Parse-failure skip set
# ---------------------------------------------------------------------------
#
# The ONE skip-set every per-file catch around `_parse_memory_file` uses:
# the bulk readers (`load_all`, `iter_active`), the id walks (`load_one`,
# `rename_scope`'s active branch), the search prefilter's per-candidate
# load (`_handlers.load_search_candidates`), and the divergence counter
# (`count_unparseable_memory_files`). Deliberately `(Exception,)` rather
# than an enumerated tuple: the parser delegates to pydantic and enum
# internals whose raise surface can't be enumerated durably — the audited
# escapes already include TypeError on valid-YAML-but-wrong-shape values
# (`scopes: 5` → `list(meta["scopes"])`), which slipped past the historic
# (ValueError, KeyError, OSError) tuple and crashed `memory_search` on the
# same file that construction had already been taught to survive. The
# contract: any parse failure == unparseable file — counted by the counter,
# skipped by every reader, never a crash. One shared name keeps the
# surfaces aligned; a catch that drifts narrower re-opens a gap the
# parse-aware divergence arithmetic (the S4 warning, doctor's index_health)
# can never explain, because "counted here" must equal "skipped there".
# Targeted mutators (`update`, `mark_verified`, `restore`) deliberately do
# NOT catch: a parse failure on the specific id being mutated is a loud
# error, not a skippable neighbor.
PARSE_SKIP_EXCEPTIONS: tuple[type[Exception], ...] = (Exception,)


# ---------------------------------------------------------------------------
# Store
# ---------------------------------------------------------------------------


TOMBSTONE_DIR = ".tombstones"

# Batch ceiling for the ONE `index.filenames_for_ids` call behind
# `Store.load_many`. That helper binds one SQL host parameter per id in a
# single `IN (…)` and does not chunk, and SQLite's default parameter
# ceiling is 999 on older builds. Matches `index._PROVENANCE_BATCH`, which
# exists for the same reason on the same ceiling.
_FILENAMES_FOR_IDS_CHUNK = 500


def _tighten_dir_mode(path: Path) -> None:
    """Drop group/other bits from `path` when it carries any, leaving an
    already-restrictive directory alone.

    Exists because `Path.mkdir(mode=…)` only applies to a directory it
    actually creates — a store that predates the explicit-0o700 change is
    still whatever the caller's umask produced (0o755 under the usual 022),
    and nothing else in the lifecycle re-checks it.

    Best-effort by design. POSIX mode bits are meaningless on Windows, and
    a sandboxed or network filesystem can reject `chmod` on a directory the
    caller genuinely owns; in both cases the store is still fully usable and
    `doctor` reports the residual exposure. Mirrors the guard/suppress shape
    `_fsutil.atomic_write_bytes` uses for its fchmod.
    """
    if sys.platform == "win32":  # pragma: no cover - non-unix
        return
    try:
        current = stat.S_IMODE(path.stat().st_mode)
        if current & 0o077:
            path.chmod(current & 0o700)
    except OSError:
        pass


class MemoryStore(Protocol):
    """The store surface the rest of bettermemory depends on.

    Phase 1 of the Teams work: a NAME for the seam, so a consumer can
    say what it needs from a store without naming the local filesystem
    implementation. It carries exactly the public instance surface of
    `Store` — every method below is implemented there, and
    `test_store_satisfies_the_memory_store_protocol` fails if `Store`
    grows a public method this forgets.

    Three things about it are deliberate.

    **It lives in `store.py`, beside the implementation, not in a new
    module.** `migrate.py` and `doctor.py` import ten module-level
    privates from here; splitting the file breaks those at IMPORT, which
    makes `test_migrate.py` and `test_doctor.py` fail to COLLECT rather
    than fail to pass — 5.8% of the suite going dark instead of red —
    and the project turns its own DeprecationWarnings into errors, so
    there is no warn-then-migrate lane to soften it.

    **The concrete class keeps the name `Store`; the protocol takes the
    new name.** The reverse is the expensive mistake available here: ten
    `monkeypatch.setattr(Store, "load_all", ...)` failure-injection
    sites would then patch a Protocol, which raises nothing and patches
    nothing, and every one of them would go green while testing
    nothing — failing OPEN, on exactly the behaviour a shared store
    changes.

    **`root` is on the protocol, and that is temporary.** Some 59 sites
    hand a store's root to a sibling subsystem that never goes through
    a Store at all — the event log, the index, eleven sidecar queues —
    so a hosted backend still has to present a real local directory
    today. Removing `root` means giving each of those subsystems its
    own seam, which is the product rather than this phase. It stays
    until they have one."""

    root: Path

    def ensure(self) -> MemoryStore: ...
    @property
    def tombstone_dir(self) -> Path: ...
    def load_all(self) -> list[Memory]: ...
    def iter_active(self) -> Iterator[tuple[Path, Memory]]: ...
    def list_summaries(
        self, scopes: list[str] | None = None
    ) -> list[MemorySummary]: ...
    def load_one(self, memory_id: str) -> Memory: ...
    def load_many(self, memory_ids: list[str]) -> list[Memory]: ...
    def show(self, memory_id: str) -> Memory: ...
    def write(
        self,
        *,
        content: str,
        scopes: list[str],
        confidence: Confidence = Confidence.MEDIUM,
        source: Source = Source.EXPLICIT,
        origin: Origin | None = None,
        category: Category | None = None,
        claims: list[str] | None = None,
        links: list[Any] | None = None,
        actor: Actor | dict[str, Any] | None = None,
        external_input: ExternalInput | dict[str, Any] | None = None,
    ) -> Memory: ...
    def update(
        self,
        memory: Memory,
        *,
        force: bool = False,
        preserve_verification: bool = False,
    ) -> Memory: ...
    def mark_verified(
        self,
        memory_id: str,
        *,
        verified_paths: list[str] | None = None,
        verified_commits: list[str] | None = None,
        verified_versions: list[str] | None = None,
        verified_absent_paths: list[str] | None = None,
        claims: list[str] | None = None,
        verified_head: str | None = None,
        expected_last_verified_at: datetime | None = None,
        expected_updated: datetime | None = None,
        check_expected: bool = False,
    ) -> Memory: ...
    def record_corroboration(self, memory_id: str) -> Memory: ...
    def set_external_input(self, memory_id: str, label: ExternalInput) -> Memory: ...
    def tombstone(
        self, memory_id: str, reason: str, *, session_id: str | None = None
    ) -> Path: ...
    def load_tombstones(self) -> list[TombstonedMemory]: ...
    def list_tombstones(
        self, scopes: list[str] | None = None
    ) -> list[TombstonedSummary]: ...
    def load_tombstone(self, memory_id: str) -> TombstonedMemory: ...
    def restore(
        self,
        memory_id: str,
        *,
        drop_claims: Iterable[str] = (),
        drop_verified_paths: Iterable[str] = (),
        clear_verification: bool = False,
        drop_verified_head: bool = False,
    ) -> Memory: ...
    def rename_scope(
        self, old: str, new: str, *, include_tombstones: bool = True
    ) -> dict[str, list[Any]]: ...
    def prune_tombstones(
        self, older_than: timedelta, *, now: datetime | None = None
    ) -> list[str]: ...


@dataclass
class Store:
    """A memory store rooted at a single directory.

    Layout:
        <root>/2025-03-14-<slug>.md
        <root>/.tombstones/<original-filename>.tombstone.md
    """

    root: Path
    # Set once `ensure()` has provisioned this instance's root, so the
    # per-write call below costs an attribute read rather than four
    # syscalls. `compare=False` / `repr=False` keep `Store` equality and
    # `repr` exactly what they were before provisioning became explicit —
    # a cache flag is not part of a store's identity.
    _provisioned: bool = field(default=False, compare=False, repr=False)

    # ---- lifecycle --------------------------------------------------------

    def __post_init__(self) -> None:
        """Normalise the root. NOTHING ELSE — construction is pure.

        This used to mkdir the root and the tombstone dir, chmod both,
        rebuild a flagged index, and run the S4 divergence check, which
        made `Store(path)` a migration with a filesystem write, a
        possible `git` subprocess (`_rebuild_index_if_flagged` ->
        `index.rebuild` -> `provenance.gather_evidence`), and a
        user-facing stderr warning — all from a constructor.

        The tree had already paid for that twice, in writing.
        `count_active_memory_files` and its siblings below were written
        for callers that had no Store instance and MUST NOT construct
        one, precisely because constructing one mkdir'd and auto-rebuilt;
        and
        `_warn_on_index_divergence` declines a full reconcile partly to
        stay cheap "on every cheap `Store()`", which is what a
        constructor doing four syscalls and a subprocess was not.

        Provisioning is now `ensure()`, a precondition every mutator
        states; the startup checks are `Store.open()`, which the
        process entry points call and a diagnostic deliberately does
        not. A read against a root that does not exist reads EMPTY
        rather than creating it (see `iter_active_memory_paths`)."""
        self.root = Path(self.root).expanduser().resolve()

    def ensure(self) -> Store:
        """Provision this store's directories. Idempotent; returns self.

        The precondition of WRITING, not of existing, so every mutator
        calls it and no reader does. Splitting it out of `__post_init__`
        is what lets a diagnostic construct a Store without altering the
        thing it is diagnosing.

        Modes are explicit rather than umask-derived, and both
        directories take 0o700 for the reason SECURITY.md gives: the
        store root is the access-control boundary, and a memory's
        FILENAME embeds the first ~43 chars of its summary, so 0o600 on
        the `.md` bodies is worth nothing against a plain `ls` of a
        0o755 root — under the common 022 umask every local account
        could read a slug like
        `2026-07-20-acquisition-talks-with-northstar-closing-in-....md`.
        Tombstones carry the same trust boundary (paths cited in
        `removed_reason`, body hashes for dedup), so listing them
        requires the owner too.

        `_tighten_dir_mode` heals a store created before the explicit
        mode landed: `mkdir(mode=...)` is a no-op on a directory that
        already exists, so those roots are still 0o755 on disk. It only
        clears group/other bits, so an owner who went STRICTER than
        0o700 keeps their choice; best-effort and POSIX-only."""
        if self._provisioned:
            return self
        # `_fsutil.ensure_owner_only_dir` is the ONE definition of "a
        # directory this project owns", shared with `EpisodeStore`. The two
        # hand-rolled it separately once and drifted silently: the episode
        # side reached `parents=True` without tightening the ancestors it
        # created, which left the memory ROOT world-readable.
        ensure_owner_only_dir(self.root, parents=True)
        ensure_owner_only_dir(self.root / TOMBSTONE_DIR)
        self._provisioned = True
        return self

    @classmethod
    def open(cls, root: Path | str) -> Store:
        """Construct, provision, and run the once-per-process STARTUP
        checks. What a process ENTRY POINT wants; not what a diagnostic
        wants.

        The two checks moved here from `__post_init__` because neither
        is a property of having a Store object — both are things a
        program does when it starts up against a store:

        * `_rebuild_index_if_flagged` is the schema-upgrade auto-heal.
          It runs BEFORE the divergence check so that a `SCHEMA_VERSION`
          bump which emptied the index (`meta.needs_rebuild`) resolves
          as an INFO note instead of the S4 WARNING below.
        * `_warn_on_index_divergence` is the S4 one-shot check. The FTS5
          index is a derived cache kept consistent with disk only via
          Store hooks under the per-file flock, so any path that writes
          `.md` files directly — an external editor, `sync pull`, a
          sub-agent using a generic write tool on a memory file path —
          leaves it stale with no warning, and `memory_search` then
          ranks against stale ids. Surfacing it at startup is what keeps
          it from cascading into a wrong answer.

        `bettermemory doctor` must NOT use this: rebuilding the index it
        was asked to inspect destroys the evidence, and emitting the
        divergence warning from inside a diagnostic reports the
        constructor's opinion rather than the check's."""
        store = cls(Path(root)).ensure()
        _rebuild_index_if_flagged(store)
        _warn_on_index_divergence(store.root)
        return store

    @property
    def tombstone_dir(self) -> Path:
        return self.root / TOMBSTONE_DIR

    # ---- iteration --------------------------------------------------------

    def _iter_active_paths(self) -> Iterator[Path]:
        # The one definition of "active memory file on disk" lives in
        # the module-level `iter_active_memory_paths`, shared with the
        # Store-free counters (`active_memory_filenames`,
        # `scan_active_memory_ids`) so a file this walk skips is a file
        # they skip too.
        yield from iter_active_memory_paths(self.root)

    def _iter_tombstone_paths(self) -> Iterator[Path]:
        if not self.tombstone_dir.exists():
            return
        # Same symlink-rejection rule as `_iter_active_paths`.
        for entry in self.tombstone_dir.iterdir():
            if entry.is_file() and not entry.is_symlink() and entry.suffix == ".md":
                yield entry

    # ---- read -------------------------------------------------------------

    def load_all(self) -> list[Memory]:
        """All active (non-tombstoned) memories. Sort by `created` desc.

        Skips per-file failures on `PARSE_SKIP_EXCEPTIONS` (any parse
        failure; see the tuple's rationale). The motivating modes:
        - **Malformed file** (ValueError, KeyError, TypeError from
          valid-YAML-but-wrong-shape values): skip and continue.
          Better to operate on the rest of the store than refuse to
          start because of one bad memory.
        - **Concurrent tombstone race** (FileNotFoundError): skip and
          continue. `_iter_active_paths` lists the dir, then `_load_path`
          opens each file; another writer can move a file to
          `.tombstones/` in between. The right answer is to act as if
          we'd listed the dir one moment later, not to crash whatever
          callable triggered the load (memory_search, memory_list,
          memory_health all call this).
        - **Other I/O errors** (PermissionError, etc.): skip too. A
          single inaccessible file shouldn't blind the rest of the
          store; the OS-level cause is logged via the file's absence
          from the result, and a fresh load picks up changes.
        """
        memories: list[Memory] = []
        for path in self._iter_active_paths():
            try:
                memories.append(self._load_path(path))
            except PARSE_SKIP_EXCEPTIONS:
                continue
        memories.sort(key=lambda m: m.created, reverse=True)
        return memories

    def iter_active(self) -> Iterator[tuple[Path, Memory]]:
        """`(path, memory)` pairs for every active (non-tombstoned)
        memory. Skips malformed / racing files on the same
        `PARSE_SKIP_EXCEPTIONS` width as `load_all`, so the rebuild
        feed and the bulk read see the same set.

        Use this when the on-disk filename matters to the caller —
        notably `index.rebuild`, which needs the actual filename (not
        a re-derived one) so the `filename` column points at
        collision-suffixed files correctly."""
        for path in self._iter_active_paths():
            try:
                memory = self._load_path(path)
            except PARSE_SKIP_EXCEPTIONS:
                # Must skip exactly the files
                # `count_unparseable_memory_files` counts, or the
                # parse-aware divergence arithmetic (the S4 warning,
                # doctor's index_health) reports gaps a rebuild can
                # never clear.
                continue
            yield path, memory

    def list_summaries(self, scopes: list[str] | None = None) -> list[MemorySummary]:
        """Like `load_all` but body-stripped, filtered by scope match."""
        out: list[MemorySummary] = []
        for memory in self.load_all():
            if scopes and not _scope_intersect(memory.scopes, scopes):
                continue
            out.append(
                MemorySummary(
                    id=memory.id,
                    scopes=memory.scopes,
                    confidence=memory.confidence,
                    summary=first_summary_line(memory.body),
                    created=memory.created,
                    updated=memory.updated,
                    last_verified_at=memory.last_verified_at,
                    category=memory.category,
                    actor=memory.actor,
                )
            )
        return out

    def load_one(self, memory_id: str) -> Memory:
        """Load one memory by ID. Raises if missing or tombstoned."""
        if not is_valid_ulid(memory_id):
            raise MemoryNotFoundError(f"invalid id: {memory_id!r}")

        # Fast path: resolve id -> path through the index in O(1)
        # instead of walking + reparsing the whole active directory.
        # A concurrent move between resolve and load is still possible,
        # so a failed or mismatched load falls through to the
        # authoritative walk below rather than being trusted blindly.
        hit = _indexed_path_for_id(self.root, memory_id)
        if hit is not None:
            try:
                fast = self._load_path(hit)
            except PARSE_SKIP_EXCEPTIONS:
                fast = None
            if fast is not None and fast.id == memory_id:
                return fast

        for path in self._iter_active_paths():
            try:
                memory = self._load_path(path)
            except PARSE_SKIP_EXCEPTIONS:
                # A file the bulk readers skip must not block the walk
                # to a different id. If the requested id IS the
                # unparseable file, the walk ends in
                # MemoryNotFoundError — matching its invisibility to
                # `load_all` / memory_search.
                continue
            if memory.id == memory_id:
                return memory

        # If it's tombstoned, give a clearer error so the model can say so.
        # Match the discipline `load_tombstones` uses for the bulk read:
        # one corrupt/truncated tombstone or a race with
        # `prune_tombstones` (FileNotFoundError) must not crash the whole
        # callsite. Same skip-don't-crash discipline, narrower catch here:
        # that reader skips its full `_load_tombstone_path` parse on the
        # blanket `PARSE_SKIP_EXCEPTIONS`, while this raw
        # `frontmatter.load` probe enumerates its catch tuple.
        # `yaml.YAMLError` is redundant after the `_frontmatter`
        # boundary fix translates it to ValueError, but we list it
        # explicitly as defense-in-depth + signal to future readers.
        for path in self._iter_tombstone_paths():
            try:
                post = frontmatter.load(path)
            except (FileNotFoundError, ValueError, KeyError, OSError, yaml.YAMLError):
                continue
            if post.metadata.get("id") == memory_id:
                raise TombstonedError(
                    f"memory {memory_id} was removed: "
                    f"{post.metadata.get('removed_reason', '<no reason>')}"
                )

        raise MemoryNotFoundError(f"no memory with id {memory_id}")

    def load_many(self, memory_ids: list[str]) -> list[Memory]:
        """Load several memories by ID through ONE index lookup.

        This is the plural of ``load_one`` for callers that already hold
        a candidate set, and it exists because the search prefilter used
        to spell it out by hand: resolve every id through
        ``_index.filenames_for_ids``, then ``Store._load_path`` each one.
        That loop is the fast shape — one index connection for the whole
        batch — and it belongs on the store rather than in a handler, so
        a consumer that only knows the protocol can reach it.

        **Not the plural of ``load_one``, deliberately.** A
        ``[self.load_one(i) for i in ids]`` implementation resolves each
        id through its own ``_indexed_path_for_id`` call, which opens
        and closes the index once per id: benchmarked at 50 candidates on
        a 200-memory store, 46.39 ms across 50 connections against
        12.52 ms across 1 here — i.e. already indistinguishable from the
        full-corpus ``load_all`` this path exists to avoid. The
        connection count is the metric that matters; the milliseconds
        are noise. Do not reintroduce the plural shape.

        **Failures PROPAGATE.** No ``@best_effort`` here, unlike
        ``_indexed_path_for_id``, because the search prefilter wraps this
        call in a guard that warns and degrades to ``load_all``. A
        swallowing version would instead return whichever candidates
        happened to resolve, which the caller cannot distinguish from a
        complete pool — it would still set ``prefiltered=True`` and so
        silently narrow the BM25 corpus-IDF denominator while looking
        like a full result set. Degrade is the caller's decision to make
        loudly, not this method's to make quietly.

        **Index-only resolution, with the same asymmetry as the search
        prefilter it replaces.** An id with no index row is omitted
        rather than resolved through the O(corpus) directory walk, so a
        miss costs nothing and a batch that resolves nothing appears as
        an empty list — the caller's existing "every candidate missed"
        fallback covers it. ``load_one`` owns the authoritative walk
        instead; this method is the batched hint, not the fallback.
        ``_indexed_path_for_id``'s never-raise contract stays as it is.

        Two candidate-level skips, both inherited from the loop this
        replaces: a name the quarantine sidecar refuses (a pulled file
        the admission chain rejected keeps its index row until the next
        rebuild, and must not reach a search hit with its body), and a
        row whose file no longer carries that id (``sync pull`` rewrites
        files in place, so the filename column can briefly point at a
        body belonging to a different memory). Skipped parse failures
        use the shared ``PARSE_SKIP_EXCEPTIONS`` width, so a file
        ``load_all`` would skip cannot crash this path either.
        """
        if not memory_ids:
            return []
        # `filenames_for_ids` binds one host parameter per id in a single
        # `IN (…)` and does not chunk; 50 candidates is far under the
        # ceiling, but this is a public method and a bigger batch is a
        # caller's choice. Chunked here rather than documented as a
        # ceiling so no caller has to know the number — one connection
        # per chunk, not per id.
        from . import index as _index

        filenames: dict[str, str] = {}
        for start in range(0, len(memory_ids), _FILENAMES_FOR_IDS_CHUNK):
            chunk = memory_ids[start : start + _FILENAMES_FOR_IDS_CHUNK]
            filenames.update(_index.filenames_for_ids(self.root, chunk))

        excluded = quarantined_names(self.root)
        out: list[Memory] = []
        for memory_id in memory_ids:
            filename = filenames.get(memory_id)
            if not filename:
                continue
            if excluded and filename in excluded:
                continue
            try:
                memory = self._load_path(self.root / filename)
            except PARSE_SKIP_EXCEPTIONS:
                continue
            if memory.id != memory_id:
                continue
            out.append(memory)
        return out

    def show(self, memory_id: str) -> Memory:
        """Public alias matching the MCP `memory_show` tool name."""
        return self.load_one(memory_id)

    def _load_path(self, path: Path) -> Memory:
        # Instance hook over the module-level parser: kept as a method so
        # tests can monkeypatch per-Store read behavior (the CAS races in
        # test_concurrency), while Store-free callers
        # (`count_unparseable_memory_files`) share the exact same parse
        # semantics via `_parse_memory_file`.
        return _parse_memory_file(path)

    # ---- write ------------------------------------------------------------

    def write(
        self,
        *,
        content: str,
        scopes: list[str],
        confidence: Confidence = Confidence.MEDIUM,
        source: Source = Source.EXPLICIT,
        origin: Origin | None = None,
        category: Category | None = None,
        claims: list[str] | None = None,
        links: list[Any] | None = None,
        actor: Actor | dict[str, Any] | None = None,
        external_input: ExternalInput | dict[str, Any] | None = None,
    ) -> Memory:
        """Create a new memory. Generates ID, slug, filename.

        `external_input` is the label a capture run sets when the
        segment it captured from came after outside input
        (`external_input.label_at`); the live write path stamps it
        afterwards instead, through `set_external_input`.

        `actor` is who is writing — the `identity.Actor` the handler
        resolved for the request, or its dict (a staged pending-write
        payload carries the dict, being JSON). Persisted beside `origin`
        and, like it, only when it carries something.

        `links` are the record's outbound edges at birth — `MemoryLink`
        instances or their `{type, target_id, note}` dicts (the staged
        pending-write payload carries dicts, being JSON). The write path
        sets `supersedes` edges here rather than through a second
        `update` so the record and its index rows land in one locked
        write. Validated by the `Memory` constructor like every other
        field; a self-link is impossible because the id is minted below.

        `category` is persisted on the record. Legacy callers that don't
        pass it land with `category=None`, which the runtime treats as
        the fact-default — same behavior as memories written before the
        field existed.

        `claims` are persisted verbatim — parsing, the declare-time
        oracle check, and normalization are the memory_write HANDLER's
        job (they need the origin worktree, which this primitive only
        carries, never resolves). Mirrors the `mark_verified` split.
        """
        # Provisioning is a precondition of writing, not of existing:
        # `__post_init__` is pure, so every mutator states it here.
        self.ensure()
        now = utcnow()
        memory = Memory(
            id=generate_ulid(),
            created=now,
            updated=now,
            scopes=list(scopes),
            confidence=confidence,
            source=source,
            body=content.strip() + "\n",
            origin=origin,
            actor=Actor.model_validate(actor) if isinstance(actor, dict) else actor,
            category=category,
            claims=list(claims) if claims else [],
            links=[
                entry
                if isinstance(entry, MemoryLink)
                else MemoryLink.model_validate(entry)
                for entry in (links or [])
            ],
            external_input=(
                ExternalInput.model_validate(external_input)
                if isinstance(external_input, dict)
                else external_input
            ),
        )
        path = self._path_for(memory)
        with _locked(path):
            content_sha = self._write_path(path, memory)
            # perf: index upsert under lock is intentional — see audit
            # H1. Two concurrent updates on the same id used to release
            # the file lock in order A→B, but their SQLite upserts
            # could still interleave so the index ended up with A's
            # body while disk had B's. The SQLite serialization
            # overhead is worth it: stale FTS5 ranking quietly
            # misleads `memory_search`, and the file-lock cost is
            # bounded (we're already holding it through `_write_path`).
            #
            # `local`: this process created the record through its own
            # code path. Stamped here rather than derived from the event
            # the handler records afterwards, so a write made with
            # telemetry off (or through a caller that records nothing)
            # still reads local on every surface.
            _index_upsert_quietly(
                self.root,
                memory,
                filename=path.name,
                provenance="local",
                content_sha256=content_sha,
            )
        return memory

    def update(
        self,
        memory: Memory,
        *,
        force: bool = False,
        preserve_verification: bool = False,
    ) -> Memory:
        """Overwrite an existing memory in place; bump `updated`.

        Optimistic concurrency (W2): the caller's `memory.updated` is the
        snapshot timestamp they READ when they built this edit (via
        `load_one(id).updated`). Under the lock, after the C2 recheck,
        we re-load the current Memory from disk and compare its `updated`
        to the caller's. On mismatch we raise `ConcurrentUpdateError` so
        the caller can re-fetch and retry on top of the current snapshot
        rather than silently clobbering whoever bumped the record in the
        interim. The two-agent disjoint-edit race that previously dropped
        one write now surfaces as a structured retry signal.

        `force=True` is a low-level escape hatch for callers who legitimately
        want to overwrite without the CAS — e.g. migration tooling that has
        already reconciled concurrent edits out-of-band. Not exposed through
        the MCP handler boundary; reach for it from in-process code only. It
        skips the CAS comparison, not the under-lock re-load: the current
        record is read on every path (see the corroboration note below), so
        a file whose frontmatter parses but no longer validates as a
        `Memory` raises out of that load instead of being force-overwritten
        — the same outcome the default CAS path has always had.

        `preserve_verification=True` keeps the on-disk `last_verified_at` and
        `verified_*` lists instead of the caller's snapshot copy. The
        metadata-update handler passes it so a metadata-only edit cannot
        clobber a `mark_verified` that landed concurrently: verify bumps
        `last_verified_at` but NOT `updated`, so the `updated` CAS alone
        wouldn't catch it. Content edits leave it False — they reset
        verification on purpose (the attested body no longer exists).

        The corroboration rollup (`corroborations` / `last_corroborated`) is
        NOT caller-editable through this method: it is store-owned lifecycle
        state like `updated`, so the on-disk values are re-copied onto the
        write on EVERY path — with or without `preserve_verification`, with
        or without `force`. Same cross-axis race as verification, one axis
        over: `record_corroboration` deliberately never bumps `updated`
        (a recurrence is not a rewrite), so a bump landing between the
        caller's snapshot read and this lock sails through the `updated`
        CAS, and writing the snapshot's stale counter back would silently
        erase it. Unlike verification there is no opt-out — a content edit
        does not invalidate the recurrence evidence the way it invalidates
        an attestation, and the counter is monotonic, so re-copying is
        always the correct merge. Callers that want to move the rollup go
        through `record_corroboration`.

        Raises:
            MemoryNotFoundError: no active record with that id, or the file
              was tombstoned/renamed concurrently (by a parallel `tombstone`
              or any other path-moving mutator) between the find walk and
              the under-lock recheck.
            ConcurrentUpdateError: a parallel `update` landed between the
              caller's snapshot read and our CAS — the on-disk `updated`
              no longer matches `memory.updated`. The caller should re-fetch
              via `memory_show` and retry on top of the current snapshot.
              Not raised when `force=True`.
            OSError: a genuine disk-level failure in the atomic write path
              (`_write_path` → `_atomic_write_post`): EIO mid-write, ENOSPC
              on the tmp write or rename, EACCES on the directory. The MCP
              handler boundary translates this to a structured `ValueError`.
        """
        # Provisioning is a precondition of writing, not of existing:
        # `__post_init__` is pure, so every mutator states it here.
        self.ensure()
        existing_path = self._find_path_for_id(memory.id)
        if existing_path is None:
            raise MemoryNotFoundError(f"no memory with id {memory.id}")

        now = utcnow()
        new_memory = memory.model_copy(update={"updated": now})
        with _locked(existing_path):
            # Re-verify the path under the lock. `_find_path_for_id`
            # above walked the directory unlocked, so a concurrent
            # `tombstone()` could have moved the file into
            # `.tombstones/` between the find and this lock; without
            # the recheck, our write would resurrect the tombstoned
            # memory by re-creating an active file at the original
            # path — silently overriding the removal and leaving the
            # tombstone orphaned in `.tombstones/`.
            #
            # Cheapest correct check: the file still exists AND its id
            # frontmatter still matches. If either fails, the path no
            # longer represents the same logical memory and the caller
            # must retry through `_find_path_for_id` (or accept the
            # tombstone). We surface MemoryNotFoundError rather than a
            # custom race-flag — the calling tool layer (`memory_update`)
            # treats it the same way as the find-time miss above.
            if not _id_still_at_path(existing_path, memory.id):
                raise MemoryNotFoundError(
                    f"no memory with id {memory.id} (raced with "
                    f"concurrent tombstone or rename)"
                )
            # W2: optimistic-concurrency CAS. Re-load under the lock and
            # confirm the on-disk `updated` matches the caller's snapshot.
            # If a second agent landed an update between the caller's
            # read and our lock, the on-disk timestamp will have moved
            # forward and our write would silently drop that agent's
            # change. Refuse with `ConcurrentUpdateError` so the caller
            # rebases. `_load_path` performs the same `_as_dt` UTC
            # coercion the caller's `load_one`/`load_all` path does, so
            # the comparison is between two aware datetimes in the same
            # tz; equality compares to the microsecond, which is the
            # resolution `utcnow()` writes.
            # Load the current on-disk record UNCONDITIONALLY. The CAS
            # (not force) and the preserve_verification block below both
            # need it, and so does the store-owned corroboration re-copy,
            # which runs on every path including `force=True` — the force
            # hatch opts out of the CAS, not out of the store's own
            # lifecycle bookkeeping (it doesn't opt out of the `updated`
            # stamp either).
            current = self._load_path(existing_path)
            if not force and current.updated != memory.updated:
                raise ConcurrentUpdateError(memory.id, current.updated)
            # Fields the store owns rather than the caller, re-copied from
            # disk so this write can't revert them. `corroborations` /
            # `last_corroborated` move only through `record_corroboration`,
            # which — like `mark_verified` — deliberately leaves `updated`
            # alone, so a bump landing between the caller's snapshot read
            # and this lock passes the CAS above; writing the snapshot's
            # pre-bump counter back would silently erase the recurrence
            # signal. Monotonic counter, so taking the on-disk value is
            # always the correct merge.
            carried_over: dict[str, object] = {
                "corroborations": current.corroborations,
                "last_corroborated": current.last_corroborated,
                # Store-owned too: a `memory_update` must neither clear
                # the external-input label nor set its confirmation.
                "external_input": current.external_input,
            }
            if preserve_verification:
                # Cross-axis race: `mark_verified` bumps `last_verified_at`
                # (and the verified_* lists) but NOT `updated`, so a verify
                # that lands between the caller's snapshot read and this lock
                # passes the `updated` CAS above — yet the caller's
                # `new_memory` still carries the STALE pre-verify
                # verification and would silently clobber the attestation.
                # Metadata-only updates pass preserve_verification=True to
                # keep the freshest on-disk verification instead of the
                # caller's snapshot.
                carried_over.update(
                    {
                        "last_verified_at": current.last_verified_at,
                        "verified_paths": list(current.verified_paths),
                        "verified_commits": list(current.verified_commits),
                        "verified_versions": list(current.verified_versions),
                        "verified_absent_paths": list(current.verified_absent_paths),
                        "claims": list(current.claims),
                        "verified_head": current.verified_head,
                    }
                )
            new_memory = new_memory.model_copy(update=carried_over)
            content_sha = self._write_path(existing_path, new_memory)
            # perf: index upsert under lock is intentional — see audit H1.
            _index_upsert_quietly(
                self.root,
                new_memory,
                filename=existing_path.name,
                content_sha256=content_sha,
            )
        return new_memory

    def mark_verified(
        self,
        memory_id: str,
        *,
        verified_paths: list[str] | None = None,
        verified_commits: list[str] | None = None,
        verified_versions: list[str] | None = None,
        verified_absent_paths: list[str] | None = None,
        claims: list[str] | None = None,
        verified_head: str | None = None,
        expected_last_verified_at: datetime | None = None,
        expected_updated: datetime | None = None,
        check_expected: bool = False,
    ) -> Memory:
        """Bump `last_verified_at` to now without touching `updated`.

        Verification is the orthogonal axis to content edits: a typo fix
        bumps `updated` (the body changed) but not `last_verified_at`
        (no claim to have spot-checked reality). A `memory_verify` call
        bumps `last_verified_at` (a human/agent confirmed reality matched
        the body) without bumping `updated` (the body itself didn't move).
        Calling this on a memory that's already verified-now is a no-op
        from the caller's perspective — the timestamp just slides forward.

        `verified_paths` / `verified_commits` / `verified_versions` /
        `verified_absent_paths` carry the structured claims the caller
        attested (`verified_absent_paths` being the mirror axis: paths
        confirmed *intentionally* absent on this machine, excluded from
        path-drift's `missing`). Passing None preserves whatever was
        previously stored (so a no-arg `mark_verified` keeps the prior
        attestation list); passing an explicit `[]` clears it. Passing a
        populated list replaces the prior list — verification is
        per-event, not append-only, and the event log is the audit
        trail for the history.

        `verified_head` is the commit the origin checkout stood at when
        the caller checked, or None when no checkout answered. Unlike
        the lists it is written WHOLE on every stamp, never preserved
        from the prior one: a stamp that carries no anchor is not
        anchored at the previous stamp's commit either, and the
        commit-drift leg falls back to the author-date count for it.
        Must be a full commit hash — the read side hands it to git as
        a revision — so anything else is refused here as a structural
        limit, the way an over-long scope list is.

        Optimistic concurrency (W8): when `check_expected=True`, the
        caller's `expected_last_verified_at` is the snapshot value they
        READ when they decided to attest (via `load_one(id).last_verified_at`),
        and `expected_updated` (when supplied) is the same snapshot's
        `updated`. Under the lock, after the C2 recheck, we compare the
        on-disk values to the caller's snapshot. `last_verified_at`
        alone cannot fingerprint a never-verified memory: an edit
        CLEARS the field, so None == None passes vacuously and the
        stamp would land on prose the verifier never read — `updated`
        is the field that moves on the edit, and the pair detects both
        the concurrent-verify and the concurrent-update race. On
        mismatch we raise `ConcurrentUpdateError` so the caller can
        re-fetch, reassess their attestation against the now-current
        state, and retry — rather than silently clobbering whoever
        attested (or edited) in the interim.
        REPLACE semantics for `verified_*` lists makes this race especially
        nasty: agent A attesting path #1 and agent B attesting path #2
        simultaneously would otherwise lose one of the attestations, and
        the contract is "reread + reattest," not "silent merge."

        `check_expected=False` (the default) is the back-compat escape
        hatch for callers that don't have a snapshot — the legacy
        direct-store callers in tests and the no-arg
        slide-the-timestamp-forward use case. Not exposed through
        the MCP `memory_verify` handler boundary; that handler always
        loads its snapshot first and opts in.

        Raises:
            MemoryNotFoundError: no active or tombstoned record with that
              id, or the active file was tombstoned/renamed concurrently
              between the find walk and the under-lock recheck.
            TombstonedError: id resolves to an existing tombstone — the
              caller should restore before attesting, or attest something
              else.
            ConcurrentUpdateError: only raised when `check_expected=True`;
              fires when a parallel `mark_verified` landed between the
              caller's snapshot read and our CAS, so the on-disk
              `last_verified_at` no longer matches
              `expected_last_verified_at`. The caller should re-fetch via
              `memory_show`, reassess the attestation against the
              now-current `verified_*` lists, and retry.
            OSError: a genuine disk-level failure in the atomic write path
              (`_write_path` → `_atomic_write_post`): EIO mid-write, ENOSPC
              on the tmp write or rename, EACCES on the directory. The MCP
              handler boundary translates this to a structured `ValueError`.
            ValueError: `verified_head` is set but is not a full commit
              hash.
        """
        # Provisioning is a precondition of writing, not of existing:
        # `__post_init__` is pure, so every mutator states it here.
        self.ensure()
        if verified_head is not None:
            verified_head = verified_head.strip().lower()
            if not is_full_commit_sha(verified_head):
                raise ValueError(
                    "verified_head must be a full commit hash (40 or 64 hex "
                    f"characters), got {verified_head!r}"
                )
        existing_path = self._find_path_for_id(memory_id)
        if existing_path is None:
            # Tombstone scan must tolerate corrupt/racing entries — the
            # same skip-don't-crash discipline as the `load_tombstones`
            # bulk reader, with a narrower catch: that reader skips on
            # the blanket `PARSE_SKIP_EXCEPTIONS`, while this raw
            # `frontmatter.load` probe enumerates its catch tuple.
            # See `load_one` for the rationale on the explicit
            # `yaml.YAMLError` + `FileNotFoundError` in the catch tuple.
            for tpath in self._iter_tombstone_paths():
                try:
                    post = frontmatter.load(tpath)
                except (
                    FileNotFoundError,
                    ValueError,
                    KeyError,
                    OSError,
                    yaml.YAMLError,
                ):
                    continue
                if post.metadata.get("id") == memory_id:
                    raise TombstonedError(
                        f"memory {memory_id} was removed: "
                        f"{post.metadata.get('removed_reason', '<no reason>')}"
                    )
            raise MemoryNotFoundError(f"no memory with id {memory_id}")

        # Read-modify-write must happen under the same lock. Reading
        # outside the lock and writing inside it leaves a window where
        # a concurrent `update` / `tombstone` can land in between; our
        # write would then overwrite that change with the stale body
        # plus the new `last_verified_at`. Cheap to hold the lock during
        # the read — the file is the same one we're about to write.
        with _locked(existing_path):
            # Same C2 recheck as `update`: `_find_path_for_id` walked
            # unlocked, so a concurrent `tombstone()` may have moved
            # the file away between the find and this lock. Without
            # the recheck, our `_load_path` would raise
            # FileNotFoundError (passing through as OSError) or, worse,
            # the path could have been reused for a different memory
            # via a same-slug write — in which case we'd corrupt that
            # memory with a `last_verified_at` claim from a different
            # id. Recheck before the load.
            if not _id_still_at_path(existing_path, memory_id):
                raise MemoryNotFoundError(
                    f"no memory with id {memory_id} (raced with "
                    f"concurrent tombstone or rename)"
                )
            existing = self._load_path(existing_path)
            # W8: optimistic-concurrency CAS on the pair
            # (`last_verified_at`, `updated`). A concurrent attestation
            # moves `last_verified_at`; a concurrent EDIT clears it —
            # which on a never-verified memory is None == None, a
            # vacuous pass that would stamp the verify onto prose the
            # verifier never read. `updated` is the field the edit
            # moves, so the pair covers both races. Mirror of W2 in
            # shape: compare the on-disk snapshot fingerprint to the
            # caller's; on mismatch raise `ConcurrentUpdateError` with
            # the on-disk `updated` so the caller's rebase action is
            # identical to the W2 retry flow (re-fetch via
            # `memory_show`, retry on top). `expected_updated` is
            # optional for back-compat with direct callers that only
            # snapshotted the verify half; the MCP handler always
            # passes both.
            if check_expected and (
                existing.last_verified_at != expected_last_verified_at
                or (
                    expected_updated is not None
                    and existing.updated != expected_updated
                )
            ):
                raise ConcurrentUpdateError(memory_id, existing.updated)
            # NOTE on where the attestation-existence check lives: NOT here.
            # `mark_verified` is the low-level persistence primitive and
            # performs no judgement, matching `Store.write`'s split (the
            # store enforces structural limits; policy lives above it).
            # Refusing an unstattable `verified_paths` entry is the
            # `memory_verify` HANDLER's job — see `handlers/verify.py`.
            # No production caller besides that handler passes
            # attestations, so the chokepoint argument that justified
            # `apply_write_gates` does not apply: there is no second
            # attesting caller to bypass the handler.
            verified_now = utcnow()
            update: dict[str, object] = {"last_verified_at": verified_now}
            if verified_paths is not None:
                update["verified_paths"] = list(verified_paths)
            if verified_commits is not None:
                update["verified_commits"] = list(verified_commits)
            if verified_versions is not None:
                update["verified_versions"] = list(verified_versions)
            if verified_absent_paths is not None:
                update["verified_absent_paths"] = list(verified_absent_paths)
            if claims is not None:
                update["claims"] = list(claims)
            # Whole on every stamp — see the docstring. A caller with no
            # checkout to read clears whatever anchor the prior stamp had.
            update["verified_head"] = verified_head
            new_memory = existing.model_copy(update=update)
            # Lifecycle re-dump of an already-admitted, already-readable record.
            # `mark_verified` GROWS the record: the caller-controlled verified_*
            # lists (handler-capped at 4 lists x 64 entries x 1024 chars) REPLACE
            # the prior attestation. Re-dumping at the flat read cap would let a
            # verify push a record that was admitted just under `_MAX_WRITE_BYTES`
            # up into the reserved maintenance band `(_MAX_WRITE_BYTES,
            # _MAX_FILE_BYTES]` — after which `update` (write cap) rejects it,
            # `tombstone` with a normal reason can cross the read cap and leave it
            # un-removable, and `restore` re-admission (write cap) refuses it once
            # tombstoned, so `prune_tombstones` eventually hard-deletes it: silent
            # data loss the verify introduced.
            #
            # Thread F1 by keying the cap on which band the record is ALREADY
            # in — the shared `_lifecycle_redump_cap`: a sub-write-cap record
            # caps at `_MAX_WRITE_BYTES` (a verify whose additions would push
            # it up into the reserved band is rejected, preserving the
            # tombstone/rename/restore headroom); a record already in the band
            # (e.g. a pre-3.14.1 file) stays verifiable — including a FIRST
            # verify, which must add ~40 bytes of `last_verified_at` — up to
            # the band ceiling that reserves `_REMOVAL_META_BUDGET_BYTES`, so
            # a verify can never eat the room the record's own tombstone
            # needs. (The 3.15.0 flat-read-cap band arm let a legal
            # verified_paths attestation grow a band record to within a few
            # bytes of the read cap, after which `tombstone` failed: an
            # un-removable record.)
            try:
                current_size = existing_path.stat().st_size
            except OSError:
                current_size = 0
            verify_cap = _lifecycle_redump_cap(current_size)
            # Frontmatter-YAML-axis mirror of the file-axis cap above: measure the
            # record's CURRENT serialized frontmatter (via the same builder the
            # re-dump uses) and reserve the removal-metadata budget below the YAML
            # cap, so a dense `verified_*` attestation can't grow the frontmatter
            # into the band where the record's own tombstone no longer fits (the
            # un-removable-record class on the YAML axis).
            current_yaml = _serialized_frontmatter_bytes(_memory_metadata(existing))
            verify_yaml_cap = _lifecycle_redump_yaml_cap(current_yaml)
            try:
                content_sha = self._write_path(
                    existing_path,
                    new_memory,
                    max_file_bytes=verify_cap,
                    max_yaml_bytes=verify_yaml_cap,
                )
            except ValueError as exc:
                raise ValueError(
                    f"cannot verify memory {memory_id}: the attested "
                    f"verified_paths / verified_commits / verified_versions / "
                    f"verified_absent_paths would grow the record past its size "
                    f"cap ({verify_cap}-byte file / {verify_yaml_cap}-byte "
                    f"frontmatter). Shrink the attestation lists before verifying "
                    f"so the record stays removable and restorable ({exc})."
                ) from exc
            # perf: index upsert under lock is intentional — see audit H1.
            # The local-verification stamp (schema v8) rides this upsert:
            # a stamp written by this host's own verify path is the one
            # fact about `last_verified_at` the file cannot forge.
            _index_upsert_quietly(
                self.root,
                new_memory,
                filename=existing_path.name,
                verified_locally_at=verified_now.isoformat(),
                content_sha256=content_sha,
            )
        return new_memory

    def record_corroboration(self, memory_id: str) -> Memory:
        """Bump the corroboration rollup without touching `updated`.

        A dedup-rejected `memory_write` against this memory is the stored
        claim RECURRING — independent evidence it still holds and still
        matters — not a content edit. So, like `mark_verified`, this
        write moves its own fields only: `corroborations += 1`,
        `last_corroborated = now`. `updated` stays put (recency ranking
        and the outcome-demotion resolution rule both read `updated`; a
        recurrence must not fake a rewrite) and verification state is
        untouched (nothing was checked against reality).

        No optimistic-concurrency CAS: the counter is monotonic, so two
        racing bumps compose (n+2 is the correct total) rather than
        clobber. The per-session dedup that keeps one conversation from
        farming the counter lives at the handler layer
        (`SessionState.corroborated_ids`).

        Size caps: the redump adds a bounded ~60 bytes once (then only
        count digits), but the record may already sit in the reserved
        maintenance band, so the same `_lifecycle_redump_cap` /
        `_lifecycle_redump_yaml_cap` discipline as `mark_verified`
        applies — a corroboration must never grow a record past the
        point where its own tombstone no longer fits.

        Raises:
            MemoryNotFoundError / TombstonedError: same find semantics as
              `mark_verified` — callers treating this as best-effort
              telemetry should catch and log rather than fail the
              surrounding operation.
        """
        # Provisioning is a precondition of writing, not of existing:
        # `__post_init__` is pure, so every mutator states it here.
        self.ensure()
        existing_path = self._find_path_for_id(memory_id)
        if existing_path is None:
            for tpath in self._iter_tombstone_paths():
                try:
                    post = frontmatter.load(tpath)
                except (
                    FileNotFoundError,
                    ValueError,
                    KeyError,
                    OSError,
                    yaml.YAMLError,
                ):
                    continue
                if post.metadata.get("id") == memory_id:
                    raise TombstonedError(
                        f"memory {memory_id} was removed: "
                        f"{post.metadata.get('removed_reason', '<no reason>')}"
                    )
            raise MemoryNotFoundError(f"no memory with id {memory_id}")

        with _locked(existing_path):
            # Same C2 recheck as `update` / `mark_verified`: the find walk
            # above ran unlocked, so a concurrent tombstone/rename may
            # have moved the file; without the recheck we could stamp a
            # corroboration onto a DIFFERENT memory that reused the path.
            if not _id_still_at_path(existing_path, memory_id):
                raise MemoryNotFoundError(
                    f"no memory with id {memory_id} (raced with "
                    f"concurrent tombstone or rename)"
                )
            existing = self._load_path(existing_path)
            new_memory = existing.model_copy(
                update={
                    "corroborations": existing.corroborations + 1,
                    "last_corroborated": utcnow(),
                }
            )
            try:
                current_size = existing_path.stat().st_size
            except OSError:
                current_size = 0
            current_yaml = _serialized_frontmatter_bytes(_memory_metadata(existing))
            content_sha = self._write_path(
                existing_path,
                new_memory,
                max_file_bytes=_lifecycle_redump_cap(current_size),
                max_yaml_bytes=_lifecycle_redump_yaml_cap(current_yaml),
            )
            # perf: index upsert under lock is intentional — see audit H1.
            _index_upsert_quietly(
                self.root,
                new_memory,
                filename=existing_path.name,
                content_sha256=content_sha,
            )
        return new_memory

    def set_external_input(self, memory_id: str, label: ExternalInput) -> Memory:
        """Write the external-input label onto a stored memory without
        touching `updated` or its verification state.

        The two callers are the `external-check` hook, stamping a label
        on the memory a `memory_write` just created, and `bettermemory
        external confirm`, setting `confirmed_at`. Neither is a content
        edit, so like `record_corroboration` this re-dumps the record
        with one field changed, under the same lock, recheck and size
        caps. Raises `MemoryNotFoundError` when the id is not active.
        """
        self.ensure()
        existing_path = self._find_path_for_id(memory_id)
        if existing_path is None:
            raise MemoryNotFoundError(f"no memory with id {memory_id}")
        with _locked(existing_path):
            if not _id_still_at_path(existing_path, memory_id):
                raise MemoryNotFoundError(
                    f"no memory with id {memory_id} (raced with "
                    f"concurrent tombstone or rename)"
                )
            existing = self._load_path(existing_path)
            new_memory = existing.model_copy(update={"external_input": label})
            try:
                current_size = existing_path.stat().st_size
            except OSError:
                current_size = 0
            current_yaml = _serialized_frontmatter_bytes(_memory_metadata(existing))
            content_sha = self._write_path(
                existing_path,
                new_memory,
                max_file_bytes=_lifecycle_redump_cap(current_size),
                max_yaml_bytes=_lifecycle_redump_yaml_cap(current_yaml),
            )
            _index_upsert_quietly(
                self.root,
                new_memory,
                filename=existing_path.name,
                content_sha256=content_sha,
            )
        return new_memory

    def tombstone(
        self,
        memory_id: str,
        reason: str,
        *,
        session_id: str | None = None,
    ) -> Path:
        """Move a memory to `.tombstones/`, adding removal frontmatter.

        `session_id` is captured into the tombstone frontmatter so the
        removal can be joined to the session that produced it without
        consulting the event log. The event log is still the canonical
        audit trail, but log archives can be pruned independently of
        the tombstone files; recording the session id on the file
        itself keeps the link durable across log rotation.

        Tombstones written before this field shipped have no
        `removed_session` and load with `None` in that slot — the
        join is unavailable for legacy entries but the rest of the
        record is intact.

        Raises:
            MemoryNotFoundError: no record (active or tombstoned) with
              that id.
            TombstonedError: id is already tombstoned — either the
              pre-lock active find missed and the tombstone scan found
              it, or a parallel `tombstone()` won the race and moved the
              file to `.tombstones/` between the find walk and the
              under-lock recheck.
            OSError: a genuine disk-level failure in the tombstone write
              (`_atomic_write_post`) or the source unlink — EIO mid-write,
              ENOSPC on the rename, EACCES on the unlink. The benign
              ENOENT-on-unlink race is swallowed; everything else
              propagates. `memory_remove` catches this and translates it
              to a structured `ValueError`.
            ValueError: even the adaptively-trimmed removal metadata (empty
              reason, no session) does not fit under one of the two caps
              `_frontmatter.dumps` enforces. On the file-size axis this is only
              reachable for a legacy file written within
              `_REMOVED_TIMESTAMP_HEADROOM_BYTES` of the read cap — the
              `_lifecycle_redump_cap` band discipline stops an active record
              from being GROWN into that zone. The frontmatter-YAML axis now
              mirrors that discipline on BOTH arms: `_lifecycle_redump_yaml_cap`
              reserves `_REMOVAL_META_BUDGET_BYTES` below `_MAX_YAML_BYTES` on
              every metadata-only re-dump (`mark_verified`,
              `record_corroboration`, `rename_scope`), so a legal attestation
              can no longer grow an active record's frontmatter into the fatal
              zone, and `_yaml_admission_cap` reserves the same budget on
              `write` / `update`, so a content-admitting write can no longer
              land a record in it either. It stays reachable only for a record
              whose frontmatter was ALREADY within
              `_REMOVED_TIMESTAMP_HEADROOM_BYTES` of the YAML cap before the
              discipline applied — a legacy or hand-written file, one arriving
              over `sync pull`, or such a file re-admitted by `restore`, which
              re-dumps at the flat caps rather than the admission ceiling so
              that no loadable tombstone becomes a one-way door. The other route
              this clause used to name — a pathological FIRST write — is exactly
              what `_yaml_admission_cap` closed.
              `memory_remove` translates it with a shrink-first remediation hint.
        """
        # Provisioning is a precondition of writing, not of existing:
        # `__post_init__` is pure, so every mutator states it here.
        self.ensure()
        path = self._find_path_for_id(memory_id)
        if path is None:
            # Maybe it's already tombstoned — bubble up a clearer error.
            # Tombstone scan must tolerate corrupt/racing entries — the
            # same skip-don't-crash discipline as the `load_tombstones`
            # bulk reader, with a narrower catch: that reader skips on
            # the blanket `PARSE_SKIP_EXCEPTIONS`, while this raw
            # `frontmatter.load` probe enumerates its catch tuple.
            # See `load_one` for the rationale on the explicit
            # `yaml.YAMLError` + `FileNotFoundError` in the catch tuple.
            for tpath in self._iter_tombstone_paths():
                try:
                    post = frontmatter.load(tpath)
                except (
                    FileNotFoundError,
                    ValueError,
                    KeyError,
                    OSError,
                    yaml.YAMLError,
                ):
                    continue
                if post.metadata.get("id") == memory_id:
                    raise TombstonedError(
                        f"memory {memory_id} is already tombstoned "
                        f"(raced with concurrent tombstone)"
                    )
            raise MemoryNotFoundError(f"no memory with id {memory_id}")

        # Unconditionally include the ULID in the tombstone filename so
        # the name is unique by construction. Pre-2.6.4 the code picked
        # the unsuffixed `{path.stem}.tombstone.md` when the file
        # didn't yet exist and added the ULID only on collision — a
        # TOCTOU: two concurrent `tombstone()` calls on different
        # memories with the same `path.stem` (rare but possible when
        # slugs collide) both saw `target.exists() == False` and both
        # picked the unsuffixed name, with the second clobbering the
        # first's tombstone via `tmp.replace`. Always-suffixed kills
        # the race. Existing unsuffixed tombstones on disk continue to
        # load — the reader keys off the `id` field, not the filename.
        target = self.tombstone_dir / f"{path.stem}.{memory_id}.tombstone.md"

        # Read + write under the same lock. Reading the body outside the
        # lock and writing the tombstone inside it leaves a window where
        # a concurrent `update` can land in between; we'd then write a
        # tombstone containing the pre-update body, losing the in-flight
        # edit silently.
        with _locked(path):
            # Same C2 recheck as `update` / `mark_verified`:
            # `_find_path_for_id` above walked the directory unlocked, so
            # a concurrent `tombstone()` may have moved the file into
            # `.tombstones/` between the find and this lock. Without the
            # recheck, `frontmatter.load(path)` raises a bare
            # `FileNotFoundError` that escapes the handler layer as a
            # 500-shaped MCP error for what is semantically just "another
            # agent already tombstoned this id" — a clean, expected
            # outcome under sub-agent concurrency. Surface
            # `TombstonedError` with a message that mirrors the
            # find-time pre-lock fallback above so the user-facing
            # error is consistent regardless of which path detected
            # the race.
            if not _id_still_at_path(path, memory_id):
                raise TombstonedError(
                    f"memory {memory_id} is already tombstoned "
                    f"(raced with concurrent tombstone)"
                )
            post = frontmatter.load(path)
            # Measure the pristine frontmatter YAML size (before any removal
            # keys) so the removal-metadata budget below can bound the re-dump
            # on the YAML axis too — the mirror of `current_size` on the file
            # axis. Block-style YAML is additive across keys, so this is exactly
            # the pre-existing-key contribution to the final re-dump.
            current_yaml_bytes = _serialized_frontmatter_bytes(post.metadata)
            post.metadata["removed"] = utcnow()
            # Bound the removal metadata so appending it can't push the
            # tombstone re-dump past EITHER cap and make the record
            # un-removable. The fixed per-field budgets (`_cap_removed_reason`
            # / `_cap_removed_session`, both SERIALIZED-size bounds — item 7)
            # cover every record the `_lifecycle_redump_cap` discipline
            # admits; for a record sitting even closer to a cap the budgets
            # ADAPT to the room the record actually has left: the session id is
            # dropped first (it is an optional join key — the event log remains
            # the canonical session join), then the reason is trimmed toward
            # empty. Losing annotation bytes beats refusing the removal and
            # stranding the record active forever.
            try:
                current_size = path.stat().st_size
            except OSError:
                current_size = 0
            # Budget on BOTH axes and take the tighter, so the adaptive trim
            # fires on whichever binds. `_frontmatter.dumps` enforces
            # `_MAX_YAML_BYTES` on the serialized frontmatter region
            # UNCONDITIONALLY, independent of total file size: a record whose
            # YAML sits just under that cap (e.g. a legal `mark_verified` with
            # dense `verified_paths`) has a huge file-axis budget yet almost no
            # YAML-axis room. Budgeting on the file axis alone let the trim
            # no-op and the re-dump then raised the YAML cap, leaving the record
            # ACTIVE with no tombstone — the un-removable-record class, reopened
            # with legal inputs on the YAML axis (item 5).
            # `_REMOVED_TIMESTAMP_HEADROOM_BYTES` reserves room for the
            # `removed:` timestamp line on each axis.
            file_budget = (
                frontmatter._MAX_FILE_BYTES
                - current_size
                - _REMOVED_TIMESTAMP_HEADROOM_BYTES
            )
            yaml_budget = (
                frontmatter._MAX_YAML_BYTES
                - current_yaml_bytes
                - _REMOVED_TIMESTAMP_HEADROOM_BYTES
            )
            removal_budget = min(file_budget, yaml_budget)
            reason_capped = _cap_removed_reason(reason)
            session_capped = (
                _cap_removed_session(session_id) if session_id is not None else None
            )
            if (
                session_capped is not None
                and _serialized_reason_bytes(reason_capped)
                + _serialized_session_bytes(session_capped)
                > removal_budget
            ):
                session_capped = None
            if _serialized_reason_bytes(reason_capped) > removal_budget:
                reason_capped = _cap_serialized_meta(
                    reason_capped,
                    key="removed_reason",
                    max_bytes=max(0, removal_budget),
                )
            post.metadata["removed_reason"] = reason_capped
            # Only emit `removed_session` when a session_id was passed AND it
            # fits — keeps legacy tests and ad-hoc callers from getting an
            # opaque `None` lying in frontmatter. The reader treats missing
            # or None identically.
            if session_capped is not None:
                post.metadata["removed_session"] = session_capped

            # Lifecycle re-dump: appends removal metadata to an already-valid
            # record. Allow the full read cap (not the headroom-reserved write
            # cap) so a record written right up to the write cap can always be
            # tombstoned and stay readable as a tombstone.
            _atomic_write_post(target, post, max_file_bytes=frontmatter._MAX_FILE_BYTES)
            try:
                path.unlink()
            except OSError as exc:
                if exc.errno != errno.ENOENT:
                    raise
            # fsync the source directory too: the unlink is a metadata
            # change that needs to survive a crash, otherwise we could
            # come back to BOTH the tombstone and the original active
            # file existing (a soft form of double-bookkeeping).
            fsync_dir(path.parent)
            # perf: index remove under lock is intentional — see audit H1.
            _index_remove_quietly(self.root, memory_id)
        return target

    # ---- tombstone read paths --------------------------------------------

    def load_tombstones(self) -> list[TombstonedMemory]:
        """All tombstoned memories, sorted by `removed` descending.

        Skips malformed files defensively, the same way `load_all` does
        for active memories — one corrupt removal record shouldn't blind
        the curation tooling to all the others. Tombstones without a
        `removed` timestamp (extremely unusual, but possible from a
        hand-edited file) are skipped: every legitimate tombstone
        produced by `Store.tombstone` carries the field.
        """
        out: list[TombstonedMemory] = []
        for path in self._iter_tombstone_paths():
            try:
                tombstone = self._load_tombstone_path(path)
            except PARSE_SKIP_EXCEPTIONS:
                # Same race rationale as load_all: a concurrent
                # `prune_tombstones` could delete a file between
                # listdir and read.
                continue
            out.append(tombstone)
        out.sort(key=lambda t: t.removed, reverse=True)
        return out

    def list_tombstones(
        self, scopes: list[str] | None = None
    ) -> list[TombstonedSummary]:
        """Body-stripped tombstones for triage. Scope filter is
        intersection like `list_summaries`."""
        out: list[TombstonedSummary] = []
        for tombstone in self.load_tombstones():
            if scopes and not _scope_intersect(tombstone.scopes, scopes):
                continue
            out.append(
                TombstonedSummary(
                    id=tombstone.id,
                    scopes=tombstone.scopes,
                    confidence=tombstone.confidence,
                    summary=first_summary_line(tombstone.body),
                    created=tombstone.created,
                    updated=tombstone.updated,
                    last_verified_at=tombstone.last_verified_at,
                    category=tombstone.category,
                    removed=tombstone.removed,
                    removed_reason=tombstone.removed_reason,
                    removed_session=tombstone.removed_session,
                )
            )
        return out

    def load_tombstone(self, memory_id: str) -> TombstonedMemory:
        """Load one tombstone by ID. Raises if missing."""
        if not is_valid_ulid(memory_id):
            raise MemoryNotFoundError(f"invalid id: {memory_id!r}")

        for path in self._iter_tombstone_paths():
            try:
                tombstone = self._load_tombstone_path(path)
            except PARSE_SKIP_EXCEPTIONS:
                continue
            if tombstone.id == memory_id:
                return tombstone

        raise MemoryNotFoundError(f"no tombstone with id {memory_id}")

    def _find_tombstone_path_for_id(self, memory_id: str) -> Path | None:
        if not is_valid_ulid(memory_id):
            return None
        for path in self._iter_tombstone_paths():
            try:
                post = frontmatter.load(path)
            except PARSE_SKIP_EXCEPTIONS:
                continue
            if post.metadata.get("id") == memory_id:
                return path
        return None

    def _load_tombstone_path(self, path: Path) -> TombstonedMemory:
        post = frontmatter.load(path)
        meta = post.metadata
        # Schema-version gate, mirroring `_load_path` for active
        # memories. Tombstones share the on-disk format with active
        # memories (they're the same files moved into .tombstones/
        # with `removed` + `removed_reason` appended), so the same
        # rule applies — refuse forward-version files rather than
        # risk misinterpreting changed semantics.
        on_disk_version = meta.get("schema_version", 1)
        try:
            on_disk_int = int(on_disk_version)
        except (TypeError, ValueError) as exc:
            raise ValueError(
                f"{path}: schema_version is not an integer: {on_disk_version!r}"
            ) from exc
        if on_disk_int > SCHEMA_VERSION:
            raise ValueError(
                f"{path}: schema_version {on_disk_int} is newer than this "
                f"reader supports (max {SCHEMA_VERSION}); upgrade bettermemory."
            )
        try:
            origin_raw = meta.get("origin")
            origin = (
                Origin.model_validate(origin_raw)
                if isinstance(origin_raw, dict)
                else None
            )
            actor_raw = meta.get("actor")
            actor = (
                Actor.model_validate(actor_raw) if isinstance(actor_raw, dict) else None
            )
            verified_raw = meta.get("last_verified_at")
            last_verified_at: datetime | None
            if verified_raw is None:
                last_verified_at = None
            else:
                try:
                    last_verified_at = _as_dt(verified_raw)
                except ValueError:
                    last_verified_at = None
            removed_session = meta.get("removed_session")
            category_raw = meta.get("category")
            category: Category | None
            if category_raw is None:
                category = None
            else:
                try:
                    category = Category(str(category_raw))
                except ValueError:
                    category = None
            return TombstonedMemory(
                id=str(meta["id"]),
                created=_as_dt(meta["created"]),
                updated=_as_dt(meta["updated"]),
                scopes=_coerce_scopes(meta["scopes"]),
                confidence=Confidence(meta["confidence"]),
                source=Source(meta["source"]),
                body=post.content.strip() + "\n",
                origin=origin,
                actor=actor,
                last_verified_at=last_verified_at,
                category=category,
                verified_paths=_load_str_list(meta.get("verified_paths")),
                verified_commits=_load_str_list(meta.get("verified_commits")),
                verified_versions=_load_str_list(meta.get("verified_versions")),
                verified_absent_paths=_load_str_list(meta.get("verified_absent_paths")),
                claims=_load_str_list(meta.get("claims")),
                verified_head=_load_commit_sha(meta.get("verified_head")),
                removed=_as_dt(meta["removed"]),
                removed_reason=str(meta["removed_reason"]),
                removed_session=(
                    str(removed_session) if removed_session is not None else None
                ),
            )
        except KeyError as exc:
            raise ValueError(f"{path}: missing field {exc.args[0]}") from exc

    # ---- restore ---------------------------------------------------------

    def restore(
        self,
        memory_id: str,
        *,
        drop_claims: Iterable[str] = (),
        drop_verified_paths: Iterable[str] = (),
        clear_verification: bool = False,
        drop_verified_head: bool = False,
    ) -> Memory:
        """Move a tombstone back to the active set, stripping removal
        frontmatter — and, when the caller says so, the trust the record
        could not re-prove: `drop_claims` and `drop_verified_paths` name
        stored entries to leave behind, `clear_verification` drops
        `last_verified_at`, and `drop_verified_head` drops the stamp's
        commit anchor (a commit the origin tree no longer resolves; the
        stamp itself survives and the commit-drift leg counts in
        author-date space for it). Judging them is the handler's job
        (`handlers.restore.trust_strip_for`); this primitive applies the
        drops under the same lock as the write, so the record never
        exists active with a field its restorer judged false.

        The body and timestamps are preserved as-is — the
        body didn't change while it was tombstoned, and bumping
        `updated` on restore would let a freshly-restored ten-year-old
        memory rank like a new write in the recency boost.

        The event log is the audit trail for restore actions; we do
        not stamp a `restored_at` field on the file itself, which
        would accumulate over repeat tombstone/restore cycles.

        Raises:
            MemoryNotFoundError: no record (active or tombstoned) with
              that id, or the tombstone was removed concurrently (by a
              parallel restore, a prune, or any other tombstone-deleting
              path) between the find walk and the under-lock recheck.
            NotTombstonedError: id is active. The caller probably meant
              `memory_update`; restore is only for tombstones. Also raised
              if a parallel restore won the race and the id is now active
              under the lock.
            OSError: a genuine disk-level failure in the active-record write
              (`_atomic_write_post`) or the tombstone unlink — EIO mid-write,
              ENOSPC on the rename, EACCES on the unlink. The benign
              ENOENT-on-unlink race is swallowed; everything else
              propagates. `memory_restore` catches this and translates it
              to a structured `ValueError`.
            ValueError: the tombstone's `created` frontmatter is missing or
              unparseable, so the restored active filename's date prefix
              cannot be rebuilt. `memory_restore` re-raises this verbatim so
              the caller learns which field is malformed.
        """
        # Provisioning is a precondition of writing, not of existing:
        # `__post_init__` is pure, so every mutator states it here.
        self.ensure()
        if not is_valid_ulid(memory_id):
            raise MemoryNotFoundError(f"invalid id: {memory_id!r}")

        # If the id resolves to an active memory, surface a distinct
        # error rather than silently returning it. "Restoring" something
        # that isn't gone is the kind of mistake worth flagging.
        if self._find_path_for_id(memory_id) is not None:
            raise NotTombstonedError(
                f"memory {memory_id} is active; nothing to restore"
            )

        tombstone_path = self._find_tombstone_path_for_id(memory_id)
        if tombstone_path is None:
            raise MemoryNotFoundError(f"no tombstone with id {memory_id}")

        # Lock on the tombstone path for the whole read-write-unlink
        # sequence. Two concurrent restores of the same id would both
        # see the tombstone outside the lock, both read it, and both
        # try to write — the second's `active_path.exists()` check
        # would land on the first's just-written active file and pick
        # a collision-suffixed name, resurrecting the memory twice. The
        # tombstone lock serializes the sequence; the second restore
        # then sees the tombstone is gone and raises clearly.
        with _locked(tombstone_path):
            # W7: under-lock recheck mirroring W1's `tombstone()` fix.
            # `_find_tombstone_path_for_id` above walked the tombstone
            # directory unlocked, so a concurrent `restore()` /
            # `prune_tombstones()` (or any tombstone-deleting path)
            # may have moved or unlinked the file between the find and
            # this lock acquisition. Without the recheck, the
            # `frontmatter.load(tombstone_path)` below raises a bare
            # `FileNotFoundError` that the handler layer historically
            # catches via the `except FileNotFoundError` arm below — but
            # the recheck also covers the tombstone-stem-reuse edge
            # (extremely unlikely with ULID-suffixed filenames, but
            # symmetric with the W1 discipline) and gives a uniform
            # "raced with concurrent restore/prune" message regardless
            # of which mutator detected the race.
            if not _id_still_at_path(tombstone_path, memory_id):
                raise MemoryNotFoundError(
                    f"no tombstone with id {memory_id} (raced with "
                    f"concurrent restore or prune)"
                )
            # W7: also re-check active-record absence under the lock.
            # The unlocked pre-lock check above can miss a concurrent
            # restore that completed in the window between our active
            # check and our tombstone-lock acquisition: a parallel
            # restorer would create the active record AND unlink the
            # tombstone before we got here. The tombstone-gone branch
            # above usually catches this first — but if for any reason
            # the tombstone is still present (e.g. a prune raced AGAINST
            # the parallel restore's unlink and the tombstone got
            # re-written elsewhere — extremely contrived), the active
            # recheck keeps `_atomic_write_post(active_path, …)` below
            # from silently clobbering the parallel restore's active
            # file. Symmetric with W1's `_id_still_at_path`: cheap
            # recheck under the lock that the pre-lock invariant still
            # holds.
            if self._find_path_for_id(memory_id) is not None:
                raise NotTombstonedError(
                    f"memory {memory_id} is active; nothing to restore "
                    f"(raced with concurrent restore)"
                )
            try:
                post = frontmatter.load(tombstone_path)
            except FileNotFoundError:
                # Defense in depth: the W7 recheck above is the primary
                # guard, but keep this arm for the narrow case where the
                # frontmatter.load fails mid-read on a file that vanished
                # AFTER the recheck and BEFORE the parse completed.
                raise MemoryNotFoundError(
                    f"no tombstone with id {memory_id} (raced with "
                    f"concurrent restore or prune)"
                ) from None
            post.metadata.pop("removed", None)
            post.metadata.pop("removed_reason", None)
            post.metadata.pop("removed_session", None)
            if drop_claims:
                gone = set(drop_claims)
                post.metadata["claims"] = [
                    c
                    for c in _load_str_list(post.metadata.get("claims"))
                    if c not in gone
                ]
            if drop_verified_paths:
                gone = set(drop_verified_paths)
                post.metadata["verified_paths"] = [
                    v
                    for v in _load_str_list(post.metadata.get("verified_paths"))
                    if v not in gone
                ]
            if clear_verification:
                post.metadata.pop("last_verified_at", None)
            if drop_verified_head:
                post.metadata.pop("verified_head", None)

            # Mirror `_path_for`'s always-suffix discipline so the restore
            # lands at the same shape a fresh `write()` would produce —
            # date-prefixed slug + full-ULID suffix, no `.tombstone.md`.
            # Pre-fix this used the legacy `bare.exists()` gate that
            # `bc47593` killed in `_path_for`: two concurrent restores of
            # differently-tombstoned memories whose bodies slugify
            # identically each locked their own (distinct) tombstone
            # path, both saw `active_path.exists() == False`, both wrote
            # — second silently clobbered the first. The lock is on the
            # tombstone, not on the destination, so it can't help here.
            # Always-suffixing the active filename closes the window the
            # same way it did for `write()`.
            try:
                created = _as_dt(post.metadata["created"])
            except (KeyError, ValueError) as exc:
                raise ValueError(
                    f"{tombstone_path}: cannot restore — missing/invalid created"
                ) from exc
            slug = make_slug(post.content)
            # Mirror `_path_for`: the suffix carries the FULL ULID, not
            # `id[-6:]`. The 6-char tail was only 30 bits, so two
            # differently-tombstoned memories whose bodies slugify to
            # the same value (e.g. two non-ASCII bodies, both landing
            # on the `memory` fallback) could restore to the same
            # active path on the same day and silently clobber one.
            active_path = self.root / build_filename(
                created, f"{slug}-{memory_id.lower()}"
            )

            # F6: hold the ACTIVE-path lock across the active write, the
            # tombstone unlink, the dir-fsync, the re-load AND the index
            # upsert — not just the re-load+upsert as before. The active
            # write below makes `memory_id` resolvable as an ACTIVE record;
            # a concurrent `tombstone()` / `memory_remove` of the same id
            # then acquires `_locked(active_path)` to move it away. Pre-fix
            # that lock was uncontended in the write→upsert window, so the
            # concurrent tombstone could read the just-written active file,
            # write its tombstone at the SAME `<stem>.<id>.tombstone.md`
            # path this restore is about to unlink, and unlink the active
            # file — after which this restore unlinked that fresh tombstone,
            # leaving BOTH files gone (the record vanished). Holding the
            # active-path lock across the whole sequence serialises the
            # concurrent tombstone entirely before or entirely after the
            # restore, so it can never interleave into the write→unlink gap.
            #
            # Lock order (deadlock proof): restore is the ONLY multi-lock
            # region in store.py, and it always takes tombstone-path THEN
            # active-path. Every other mutator (write / update /
            # mark_verified / tombstone / rename_scope / prune_tombstones)
            # holds at most one per-file lock at a time and never nests, so
            # nothing acquires active-then-tombstone. A concurrent
            # `tombstone(id)` takes only `_locked(active_path)` (it never
            # locks the tombstone target it writes), so it can wait on a
            # lock this restore holds without itself holding anything restore
            # needs — no cycle is possible. `flock_excl` is NOT re-entrant,
            # but no callee under either lock re-acquires the same path lock
            # (`_atomic_write_post`, `Path.unlink`, `fsync_dir`, `_load_path`,
            # `_index_upsert_quietly` take no per-file flock).
            with _locked(active_path):
                # Item 1 / F1 (v2): restore RE-ADMITS the tombstone as an
                # active record at the READ cap, not the write cap. The
                # 3.15.0 write-cap refusal protected the store from minting
                # band actives, but it turned every band tombstone into a
                # one-way door: there is no tombstone-edit surface, so
                # nothing could shrink a refused tombstone, and
                # `prune_tombstones` eventually HARD-DELETED it — strictly
                # worse than the un-maintainable-active class the refusal
                # guarded against. Band actives are maintainable now:
                # `_lifecycle_redump_cap` keeps them verifiable/renameable
                # while reserving the removal-metadata budget, and
                # `tombstone`'s adaptive trimming keeps them removable — so
                # re-admitting at the read cap loses nothing, and every
                # tombstone the store can load can round-trip back to
                # active. (`dumps` at the read cap still rejects the only
                # genuinely unreadable shapes — alias bombs, > read cap —
                # with their own error, and the tombstone is still on disk
                # if it does.)
                content_sha = _atomic_write_post(
                    active_path, post, max_file_bytes=frontmatter._MAX_FILE_BYTES
                )
                # Prove the record is re-admittable BEFORE destroying the
                # tombstone. `_find_tombstone_path_for_id` accepts anything
                # whose frontmatter parses and whose `id` matches, which is a
                # strictly wider set than what `_parse_memory_file` will
                # re-admit — a tombstone written by a NEWER bettermemory
                # (`schema_version` above this reader's, the state a `sync
                # pull` from a newer host or a downgrade produces) parses as
                # frontmatter and then fails re-admission. With the unlink
                # first, that record ended up in neither listing: invisible to
                # `list_tombstones` (file gone) and to `load_all` (active file
                # unparseable), with a retry raising `NotTombstonedError`.
                #
                # A failure here rolls the whole restore back rather than
                # just declining to finish it: the unparseable active file
                # has to go too, because `_find_path_for_id` finds it and
                # every later `restore` would refuse with "is active;
                # nothing to restore" — the same dead end by another route.
                # Costs one parse of a file already in page cache.
                try:
                    restored = self._load_path(active_path)
                except Exception:
                    with contextlib.suppress(OSError):
                        active_path.unlink()
                    raise
                try:
                    tombstone_path.unlink()
                except OSError as exc:
                    if exc.errno != errno.ENOENT:
                        # Active file already written; orphaning the tombstone
                        # is recoverable but we still want to surface the IO
                        # error so the caller doesn't think the move was clean.
                        raise
                # Symmetric to tombstone(): fsync the tombstone dir so the
                # unlink is durable. Without this, a crash could resurrect
                # the tombstone alongside the restored active file.
                fsync_dir(tombstone_path.parent)

                # Restored memories rejoin the searchable set — keep the FTS5
                # index in step with the file system. The remove-on-tombstone
                # call dropped this id; the restore is the symmetric upsert.
                #
                # H1 invariant: the index upsert runs UNDER THE ACTIVE-PATH
                # LOCK, so a concurrent `update()` / `verify()` on the
                # restored id (which holds `_locked(active_path)`) can't
                # interleave its SQLite upsert with ours and leave the index
                # pointing at the deleted body. `restored` was loaded above,
                # before the unlink, as the re-admission proof.
                #
                # `local`: a restore is this host re-admitting a record it
                # held, on a caller's explicit instruction. The label the
                # tombstone's active life carried (whatever it was) does
                # not survive the round trip; the re-admission does.
                _index_upsert_quietly(
                    self.root,
                    restored,
                    filename=active_path.name,
                    provenance="local",
                    content_sha256=content_sha,
                )
        return restored

    # ---- scope rename ----------------------------------------------------

    def rename_scope(
        self,
        old: str,
        new: str,
        *,
        include_tombstones: bool = True,
    ) -> dict[str, list[Any]]:
        """Replace `old` with `new` across active memories' scope lists.

        Renaming is the cheap fix for typo'd or deprecated scopes —
        e.g. `projct:foo` → `projects:foo` after a misspell, or
        `infra` → `infrastructure` after deciding the long form is the
        canonical one. The body is unchanged, so `updated` is bumped
        (the metadata moved) but `last_verified_at` is preserved
        (the body's claims weren't touched).

        Tombstones are renamed too by default so the curation view
        (memory_list_tombstones, memory_health) stays consistent —
        otherwise a renamed scope would re-appear in `rare_scopes`
        every time a removed memory is the last carrier of the old
        spelling. Pass `include_tombstones=False` to leave the
        removal audit log unchanged.

        Returns `{"active": [ids], "tombstoned": [ids]}`, plus a `"failed"`
        key when — and only when — some record could not be renamed.
        `active` / `tombstoned` are the lists of memory ids whose scope sets
        actually changed. A memory that already had `new` and didn't have
        `old` is not touched (and not listed). A memory whose only effect
        would be de-duplication of the new scope IS counted, since the on-disk
        list shrank.

        `failed` (item 6) is the list of `{"id", "reason"}` records whose
        per-record re-dump raised and were SKIPPED rather than aborting the
        whole rename. Without the per-record guard, one record that overflows
        the read cap on re-dump (e.g. the rename grows the scope list past
        `_MAX_FILE_BYTES`) or hits a disk error would raise mid-loop, leaving
        PARTIAL renames on disk with the FTS index diverged for the already-
        renamed files. The failures are collected so the caller can report
        exactly which records did not rename instead of silently claiming a
        clean run. The key is omitted on a clean run so the common two-key
        contract is preserved; callers normalise with `.get("failed", [])`.
        """
        # Provisioning is a precondition of writing, not of existing:
        # `__post_init__` is pure, so every mutator states it here.
        self.ensure()
        if old == new:
            return {"active": [], "tombstoned": []}

        active_changed: list[str] = []
        # Item 6: ids (with reasons) whose per-record re-dump raised and were
        # skipped, shared across both the active and tombstone branches.
        failed: list[dict[str, str]] = []
        for path in self._iter_active_paths():
            # Read-modify-write under the same lock per file. The prior
            # shape loaded outside the lock, opening a window where a
            # concurrent `update` or `tombstone` could land between our
            # read and write — our write would then clobber that change
            # with a stale body plus the renamed scope. The index update
            # stays inside the lock too: the FTS5 `scopes_text` column
            # is rebuilt from the new scope list, and without keeping
            # it in step with disk, BM25 ranking on the renamed scope
            # reads against stale indexed text until the next manual
            # `bettermemory reindex`.
            with _locked(path):
                # C2 recheck symmetric to `update`/`mark_verified`:
                # `_iter_active_paths` listed the directory unlocked,
                # so a concurrent `tombstone()` may have moved the
                # file between the iteration and this lock. Without
                # the recheck we'd either crash on a missing file or
                # (worst case on a legacy bare-name layout, where a
                # different memory could land at the same path after
                # the tombstone) silently rewrite the scopes of an
                # unrelated memory. Skip on miss; the next
                # `rename_scope` invocation will pick up any
                # newly-written files. Unparseable files
                # (`PARSE_SKIP_EXCEPTIONS`) are skipped on the same
                # width — a memory no read surface can load can't have
                # its scopes rewritten, and one bad neighbor must not
                # kill the walk for the rest of the store.
                try:
                    memory = self._load_path(path)
                except PARSE_SKIP_EXCEPTIONS:
                    continue
                new_scopes = self._scopes_after_rename(memory.scopes, old, new)
                if new_scopes is None:
                    continue
                # Bump `updated` because the metadata moved.
                # `last_verified_at` is preserved — the body's claims
                # are untouched, so the verification (if any) still
                # applies.
                refreshed = memory.model_copy(
                    update={"scopes": new_scopes, "updated": utcnow()}
                )
                # Lifecycle re-dump: relabels a scope on an already-admitted,
                # already-readable record. Same shared cap discipline as
                # `mark_verified` (`_lifecycle_redump_cap`): a sub-write-cap
                # record caps at `_MAX_WRITE_BYTES` — a rename that would GROW
                # it past the write cap by swapping in a longer `new` scope is
                # rejected rather than minting a band record — and a record
                # already in the band stays renameable up to the band ceiling
                # that reserves the removal-metadata budget, so a rename can
                # never leave a record its own tombstone no longer fits
                # (the same silent-data-loss seam `mark_verified` closes).
                #
                # Item 6: per-record guard around the re-dump. A single record can
                # still overflow its cap here — the swap to a longer `new` scope
                # grows the serialized file past the cap (dumps raises ValueError),
                # or the atomic write hits a disk error (OSError). Without this
                # guard that raise aborts the loop mid-rename, stranding the
                # records already renamed above with a diverged FTS index. Collect
                # the failure, skip this record, and continue; the index upsert
                # runs ONLY on a successful write.
                try:
                    current_size = path.stat().st_size
                except OSError:
                    current_size = 0
                rename_cap = _lifecycle_redump_cap(current_size)
                # YAML-axis mirror (see `mark_verified`): reserve the
                # removal-metadata budget below the YAML cap so swapping in a
                # longer `new` scope can't grow the frontmatter into the
                # un-removable band.
                current_yaml = _serialized_frontmatter_bytes(_memory_metadata(memory))
                rename_yaml_cap = _lifecycle_redump_yaml_cap(current_yaml)
                try:
                    content_sha = self._write_path(
                        path,
                        refreshed,
                        max_file_bytes=rename_cap,
                        max_yaml_bytes=rename_yaml_cap,
                    )
                except ValueError as exc:
                    failed.append(
                        {
                            "id": memory.id,
                            "reason": (
                                f"rename would grow the record past its size cap "
                                f"({rename_cap}-byte file / {rename_yaml_cap}-byte "
                                f"frontmatter); shrink its scopes / verified_paths "
                                f"before renaming ({exc})"
                            ),
                        }
                    )
                    continue
                except OSError as exc:
                    failed.append({"id": memory.id, "reason": str(exc)})
                    continue
                # perf: index upsert under lock is intentional — see audit H1.
                _index_upsert_quietly(
                    self.root, refreshed, filename=path.name, content_sha256=content_sha
                )
                active_changed.append(refreshed.id)

        tombstoned_changed: list[str] = []
        if include_tombstones:
            for tpath in self._iter_tombstone_paths():
                # Read-modify-write under the same lock — the active-side
                # branch above already does this; the tombstone branch
                # needs the same discipline. A concurrent `restore` can
                # land between an unlocked read and a locked write and
                # have its in-flight rewrite clobbered.
                with _locked(tpath):
                    # C2 recheck: tombstones can vanish under our feet
                    # via `restore()` or `prune_tombstones()`. The load
                    # below already handles the missing-file case, but
                    # we also need to make sure the file we lock still
                    # has the same id we'd have computed pre-lock
                    # (otherwise a `restore` + new tombstone of a
                    # different memory could swap which id sits at this
                    # path on legacy layouts). The frontmatter.load
                    # under the lock IS that check — we trust whatever
                    # id is in the file at lock time and act on it.
                    try:
                        post = frontmatter.load(tpath)
                    except PARSE_SKIP_EXCEPTIONS:
                        continue
                    # F4 twin: resolve the scope shape with the same shared
                    # `_coerce_scopes` the tombstone READERS use
                    # (`_load_tombstone_path`), so a dict/set/scalar-shaped
                    # `scopes:` that the curation views list under the old
                    # name is actually renamed here instead of being
                    # silently skipped (reader-vs-mutator divergence).
                    raw_scopes = _coerce_scopes(post.metadata.get("scopes"))
                    if not raw_scopes:
                        continue
                    new_scopes_or_none = self._scopes_after_rename(
                        [str(s) for s in raw_scopes], old, new
                    )
                    if new_scopes_or_none is None:
                        continue
                    post.metadata["scopes"] = new_scopes_or_none
                    tomb_id = str(post.metadata.get("id"))
                    # Atomic in-place rewrite via tmp+rename. The previous
                    # implementation used `write_bytes`, which truncates
                    # and rewrites in place — a crash mid-write would leave
                    # the tombstone partially written. The active-side
                    # rename_scope path goes through `_write_path` which
                    # already does this; mirror it here.
                    # Lifecycle re-dump of an existing tombstone (relabel a
                    # scope). Full read cap — the tombstone may already sit
                    # near it, and a scope swap must not fail.
                    #
                    # Item 6: same per-record guard as the active branch. A
                    # tombstone whose scope swap overflows `_MAX_FILE_BYTES`
                    # (ValueError) or that hits a disk error (OSError) must not
                    # abort the rename and strand the active-side renames plus a
                    # diverged FTS index — collect the failure and skip it.
                    try:
                        _atomic_write_post(
                            tpath, post, max_file_bytes=frontmatter._MAX_FILE_BYTES
                        )
                    except (OSError, ValueError) as exc:
                        failed.append({"id": tomb_id, "reason": str(exc)})
                        continue
                    tombstoned_changed.append(tomb_id)

        result: dict[str, list[Any]] = {
            "active": active_changed,
            "tombstoned": tombstoned_changed,
        }
        # Surface `failed` only when non-empty: the clean run keeps the
        # established two-key contract, and a caller only ever sees the failure
        # list when there is something to report.
        if failed:
            result["failed"] = failed
        return result

    @staticmethod
    def _scopes_after_rename(scopes: list[str], old: str, new: str) -> list[str] | None:
        """Return the new scope list if `old` appears, else None.

        Order of remaining scopes is preserved. If `new` is already
        present, `old` is removed and `new` is not duplicated. If the
        memory carried `old` only, the result is `[new]`.
        """
        if old not in scopes:
            return None
        out: list[str] = []
        seen: set[str] = set()
        for s in scopes:
            if s == old:
                if new not in seen:
                    out.append(new)
                    seen.add(new)
                continue
            if s in seen:
                continue
            out.append(s)
            seen.add(s)
        return out

    # ---- prune -----------------------------------------------------------

    def prune_tombstones(
        self,
        older_than: timedelta,
        *,
        now: datetime | None = None,
    ) -> list[str]:
        """Delete tombstones whose `removed` timestamp is older than the
        cutoff. Returns the list of pruned memory ids in chronological
        (oldest-first) removal order so the caller can log them.

        This is a hard delete — pruned tombstones are gone from disk
        with no further audit trail beyond whatever the event log
        already captured. The retention knob is per-user policy, not
        per-memory; if you want to keep a specific tombstone forever,
        either bump the retention window or restore it before pruning.
        """
        # Provisioning is a precondition of writing, not of existing:
        # `__post_init__` is pure, so every mutator states it here.
        self.ensure()
        cutoff = (now or utcnow()) - older_than
        pruned: list[tuple[datetime, str]] = []
        # Sidecar `.lock` files to sweep AFTER their `_locked(path)` block
        # has exited. `flock_excl` deliberately never unlinks the lockfile
        # on release (per-inode identity; see `_fsutil.flock_excl`), so
        # without a sweep the 0-byte `<name>.lock` accumulates one orphan
        # per pruned tombstone, unbounded.
        sidecars: list[Path] = []
        for path in self._iter_tombstone_paths():
            # Acquire the per-tombstone lock for read + delete. Without
            # it, a concurrent `restore(id)` (which holds the same
            # `_locked(path)`) can rewrite the active file out of the
            # tombstone, and our subsequent `unlink` here removes a
            # tombstone the restore intended to keep audited. Matching
            # the 2.6.4 migrate.py fix — every mutator now goes through
            # the per-file lock.
            with _locked(path):
                try:
                    tombstone = self._load_tombstone_path(path)
                except PARSE_SKIP_EXCEPTIONS:
                    # Malformed tombstones are left alone — pruning them
                    # would silently drop possibly-recoverable history.
                    continue
                if tombstone.removed >= cutoff:
                    continue
                try:
                    path.unlink()
                except OSError:
                    # Best-effort: a tombstone we can't delete (perms,
                    # mid-rotation race) will be retried on the next prune
                    # call. Don't kill the loop.
                    continue
                sidecars.append(path.with_suffix(path.suffix + ".lock"))
                pruned.append((tombstone.removed, tombstone.id))

        # Unlink the sidecar lockfiles AFTER their `_locked` block closed
        # the handle. POSIX could unlink while still inside the block (the
        # held fd keeps the inode alive), but Windows refuses to delete a
        # file with an open handle (`msvcrt.locking` keeps it open for the
        # duration of the `with`), so an in-lock unlink raised and the
        # sidecar leaked — caught by the Windows CI leg, invisible on macOS.
        # Sweeping here, post-release, deletes the name on both platforms.
        # Mirrors `episodes._cleanup_orphan_lockfiles`, which runs the same
        # sweep after its prune loop for the same reason.
        for sidecar in sidecars:
            try:
                sidecar.unlink(missing_ok=True)
            except OSError:
                # Best-effort: a sidecar we still can't unlink (perms, a
                # racing holder) is swept on a later prune. The tombstone
                # itself is already gone, so don't fail the prune over it.
                pass

        pruned.sort(key=lambda item: item[0])
        return [memory_id for _, memory_id in pruned]

    # ---- internals --------------------------------------------------------

    def _path_for(self, memory: Memory) -> Path:
        slug = make_slug(memory.body)

        # Unconditionally embed the FULL ULID in the filename so the
        # name is unique by construction. Before `bc47593` (first
        # shipped in 3.0.0) the code picked the bare `<date>-<slug>.md`
        # when the file didn't yet exist and added a short id tail
        # only on collision — a TOCTOU silent-data-loss
        # bug: two concurrent `write()`s whose bodies slugify to the
        # same value both observed `bare.exists() == False`, both
        # picked the bare candidate, serialized on `_locked(<same
        # path>)` — and the second writer's `_atomic_write_post`
        # clobbered the first memory entirely. The on-disk file still
        # parsed, but it carried writer B's id; writer A's memory was
        # gone with no trace.
        #
        # The suffix must carry the ULID's FULL entropy, not a short
        # tail. Pre-fix this used `id[-6:]` — only 30 bits. When two
        # bodies slugify identically the suffix is the *sole* entropy
        # in the name (same date prefix, same slug), and every
        # non-ASCII body slugifies to the bare `memory` fallback
        # (`make_slug` splits on `[^a-z0-9]+`, so CJK/etc. contribute
        # none), so a 30-bit birthday collision among a single day's
        # writes would silently clobber one memory — SEQUENTIALLY, not
        # just under concurrency. Embedding all 26 Crockford chars (80
        # bits of randomness) makes a same-path collision astronomically
        # unlikely: two writers can never realistically pick the same
        # path even if their bodies slugify identically. Matches the
        # always-suffix discipline `tombstone()` adopted in 2.6.4 for
        # its `.tombstone.md` target names, for the same reason.
        #
        # Existing short-suffixed / unsuffixed memories on disk
        # continue to load — the reader keys off the `id` field, not
        # the filename. The cost is a slightly longer filename (26
        # chars + a hyphen) on every new write; the benefit is no
        # silent overwrites.
        suffix = memory.id.lower()
        return self.root / build_filename(memory.created, f"{slug}-{suffix}")

    def _find_path_for_id(self, memory_id: str) -> Path | None:
        if not is_valid_ulid(memory_id):
            return None
        # Fast path: the index resolves id -> path in O(1). Returns a
        # path only when it still carries the id, so a stale hint can't
        # make us return the wrong file — it just yields None and we
        # walk. Callers re-verify under the file lock regardless.
        hit = _indexed_path_for_id(self.root, memory_id)
        if hit is not None:
            return hit
        for path in self._iter_active_paths():
            try:
                post = frontmatter.load(path)
            except PARSE_SKIP_EXCEPTIONS:
                continue
            if post.metadata.get("id") == memory_id:
                return path
        return None

    def _write_path(
        self,
        path: Path,
        memory: Memory,
        *,
        max_file_bytes: int = frontmatter._MAX_WRITE_BYTES,
        max_yaml_bytes: int | None = None,
    ) -> str:
        # `max_file_bytes` defaults to the headroom-reserved write cap, which is
        # correct for new-content admission (`write`, `update`): a freshly
        # admitted active record must reserve headroom for its own worst-case
        # lifecycle growth so it always stays tombstoneable/renameable. The
        # metadata-only re-dump callers (`mark_verified`, `rename_scope`'s
        # active branch) pass the full read cap instead — they re-serialise an
        # already-admitted, already-readable record, so refusing a record whose
        # serialized size merely sits in the reserved band (e.g. a pre-3.14.1
        # record written before the total-file cap existed) would freeze it
        # from ever being verified/renamed (F1). `max_yaml_bytes` is the
        # frontmatter-YAML-axis mirror, and it reserves the same budget at
        # admission (`_yaml_admission_cap`); those same re-dump callers pass a
        # band ceiling (`_lifecycle_redump_yaml_cap`) so a legal attestation
        # can't grow the frontmatter into the removal-metadata budget either.
        #
        # `None` rather than the constant as the default only because
        # `_REMOVAL_META_BUDGET_BYTES` is defined below this class and a
        # default argument is evaluated when the `def` executes.
        if max_yaml_bytes is None:
            max_yaml_bytes = _yaml_admission_cap()
        _revalidate_before_persist(memory)
        post = frontmatter.Post(memory.body.strip() + "\n")
        post.metadata = _memory_metadata(memory)
        return _atomic_write_post(
            path, post, max_file_bytes=max_file_bytes, max_yaml_bytes=max_yaml_bytes
        )


# ---------------------------------------------------------------------------
# Helpers
# ---------------------------------------------------------------------------


def _revalidate_before_persist(memory: Memory) -> None:
    """Re-run every `Memory` field validator before the record hits disk.

    `model_copy(update=...)` does not run field validators. Almost every
    mutation in this codebase is a `model_copy` — `Store.update`'s
    verification carry-over, `mark_verified`, `record_corroboration`,
    `rename_scope`, `handlers/update.py`, `handlers/conflicts.py`,
    `consolidate`'s dedup merge and its LLM-proposal appliers — so the
    validators that bound `scopes`, `links` and the `verified_*` lists are
    live on the *admission* path and dead on every *mutation* path.

    The consequence is the project's worst failure mode, and it was
    reachable from three separate surfaces: the over-cap record serialises
    happily (64 entries is nowhere near the 64 KB YAML cap, so
    `_frontmatter.dumps` sees nothing wrong), the write reports committed,
    and then `_load_path` re-constructs through `Memory(...)`, the
    validator raises, and `load_all` / `load_one` catch-and-skip it. The
    record is gone from search, list, show and health while its file sits
    on disk looking fine. Measured before this guard existed:
    `memory_curate` merging two 33-scope duplicates destroyed BOTH records
    and reported `failures: []`; `memory_conflicts` appending a 65th link
    destroyed the source and reported `link_written: true`;
    `memory_update` did the same whenever `max_scopes_per_write` was raised
    above 64 or set to the documented "disable" value of 0.

    Fixing those three call sites individually would have left the fourth.
    This is the byte-axis lesson applied to the semantic axis:
    `_frontmatter.dumps` is the one chokepoint every persist routes through
    for size, and `_write_path` is the one chokepoint every persist routes
    through for the model. Validate here and the class is closed for all
    fields, present and future.

    Cost is one pydantic round-trip per persisted record — tens of
    microseconds against an fsync'd write, i.e. unmeasurable next to the
    I/O it precedes.

    Raises `ValueError` (pydantic's `ValidationError` is a subclass) so the
    existing handler-boundary translations, which already catch `ValueError`
    from the size caps on this same path, surface it as a clean structured
    error instead of a committed-then-vanished record.
    """
    try:
        Memory.model_validate(memory.model_dump())
    except PydanticValidationError as exc:
        raise ValueError(
            f"refusing to persist memory {memory.id}: the record fails its own "
            f"model validation and would be silently dropped on the next read "
            f"({exc.error_count()} error(s)): {exc}"
        ) from exc


_INDEX_LOG = _logging.getLogger("bettermemory.store")
_INDEX_REPAIR_HINT = "Run `bettermemory reindex` to repair."

# S4: one-shot startup divergence check. Tracks which `(root,)` paths
# have already emitted the FTS5-out-of-sync WARNING in this process so
# multiple Store constructions on the same root (e.g. tests, the
# `Store(memory_dir).write(...)` one-liner pattern) don't spam the log.
# Set lives for the process lifetime; two distinct roots each get
# their own warning. Module-level state (not weakref) because the keys
# are `Path` instances, which are value-types rather than ownership
# anchors — we want the warning suppressed across short-lived Store
# objects on the same root, not just within one Store's lifetime.
_DIVERGENCE_WARNED_ROOTS: set[Path] = set()


# Backoff for the construction-time auto-rebuild: a deterministically
# failing rebuild (read-only index dir, disk full, corruption even the
# data-phase retry can't clear) must not re-run a full-store
# re-tokenization on EVERY Store construction — one attempt per window
# is plenty; search stays correct on the full-scan path meanwhile. Two
# layers, because each covers the other's blind spot: the best-effort
# `meta.last_rebuild_failure` marker survives across processes (every
# CLI invocation constructs a fresh Store) but can't be written when
# the index dir itself is unwritable; the in-process memo needs no
# writable anything but dies with the process. `bettermemory reindex`
# calls `index.rebuild` directly and always bypasses both.
_REBUILD_FAILURE_BACKOFF_S = 3600.0
_REBUILD_FAILURE_MEMO: dict[str, float] = {}
_REBUILD_SKIP_WARNED: set[str] = set()


@best_effort(
    "index auto-rebuild after schema upgrade",
    logger=_INDEX_LOG,
    repair_hint=_INDEX_REPAIR_HINT,
)
def _rebuild_index_if_flagged(store: Store) -> None:
    """Rebuild the FTS5 index from disk when a schema-version migration
    flagged it rebuild-pending (`meta.needs_rebuild`, set by
    `index._ensure_schema`'s older-version path).

    The migration drops the data tables empty; the incremental Store
    hooks repopulate only whatever gets touched afterwards. On a store
    above the prefilter threshold that means `memory_search` would —
    without the flag — re-engage the FTS prefilter once enough
    post-upgrade upserts accumulate and silently lose every untouched
    legacy memory. Rebuilding here, at the first Store construction
    after the upgrade, closes that window at its earliest opportunity;
    `index.rebuild` is transactional and clears the flag only when the
    repopulation lands, and `_handlers.load_search_candidates` routes to
    `load_all` while the flag is set, so search stays correct (just
    linear-scan slow) before/without this rebuild.

    Best-effort via the decorator: a rebuild failure warns (with the
    reindex hint) and must not block construction — the flag stays set,
    so search keeps bypassing the index and a LATER construction
    retries. On success the log is INFO: this shape used to surface as
    the S4 divergence WARNING below, but a self-healed index is a
    resolution notice, not an operator action item.

    Failure backoff: "the next construction retries" must not mean
    "every construction re-runs a full-store re-tokenization against
    the same broken disk". A failed attempt is recorded twice — in the
    in-process `_REBUILD_FAILURE_MEMO` and via the best-effort
    cross-process `meta.last_rebuild_failure` marker — and further
    attempts are skipped (log-once per process) until
    `_REBUILD_FAILURE_BACKOFF_S` elapses. A successful rebuild clears
    both; manual `bettermemory reindex` bypasses the backoff entirely.
    """
    import time

    from . import index as _index

    st = _index.status(store.root)
    if not st.get("needs_rebuild"):
        return
    key = str(store.root)
    now = time.time()
    recent_failures = [
        ts
        for ts in (_REBUILD_FAILURE_MEMO.get(key), st.get("last_rebuild_failure"))
        if ts is not None and 0 <= now - ts < _REBUILD_FAILURE_BACKOFF_S
    ]
    if recent_failures:
        if key not in _REBUILD_SKIP_WARNED:
            _REBUILD_SKIP_WARNED.add(key)
            _INDEX_LOG.warning(
                "bettermemory: index rebuild is pending but the last "
                "automatic attempt failed recently; skipping the retry "
                "for now (search stays on the safe full-scan path). Run "
                "`bettermemory reindex` to retry immediately."
            )
        return
    try:
        count = _index.rebuild(store.root, store.iter_active())
    except Exception:
        _REBUILD_FAILURE_MEMO[key] = now
        _REBUILD_SKIP_WARNED.discard(key)
        _index.record_rebuild_failure(store.root)
        raise
    _REBUILD_FAILURE_MEMO.pop(key, None)
    _REBUILD_SKIP_WARNED.discard(key)
    _INDEX_LOG.info(
        "bettermemory: index schema upgraded; rebuilt %d memories from "
        "canonical disk state.",
        count,
    )


def _parse_memory_file(path: Path) -> Memory:
    """Parse one on-disk memory file into a `Memory`. The canonical
    reader — `Store._load_path` delegates here, and
    `count_unparseable_memory_files` reuses it so "unparseable" means
    exactly "what `iter_active()` would skip"."""
    post = frontmatter.load(path)
    meta = post.metadata
    # Schema-version gate. Memories without `schema_version` are
    # implicitly version 1 (the format predates the field). Anything
    # *higher* than what this reader supports is refused — the caller
    # (`load_all`, etc.) catches ValueError and skips the file silently
    # (the skip path emits no log; `bettermemory doctor` surfaces the
    # count gap), so a user who downgrades bettermemory after writing
    # memories under a newer minor sees them drop out of the retrieval
    # surface rather than risk the reader misinterpreting fields whose
    # semantics changed.
    on_disk_version = meta.get("schema_version", 1)
    try:
        on_disk_int = int(on_disk_version)
    except (TypeError, ValueError) as exc:
        raise ValueError(
            f"{path}: schema_version is not an integer: {on_disk_version!r}"
        ) from exc
    if on_disk_int > SCHEMA_VERSION:
        raise ValueError(
            f"{path}: schema_version {on_disk_int} is newer than this "
            f"reader supports (max {SCHEMA_VERSION}); upgrade bettermemory "
            f"or remove the file from the active set."
        )
    try:
        # `origin` is additive — memories written before this field
        # existed have no entry, and that's intentionally fine: they're
        # treated as "global" by the auto-scope filter.
        origin_raw = meta.get("origin")
        origin = (
            Origin.model_validate(origin_raw) if isinstance(origin_raw, dict) else None
        )
        # `actor` is additive the same way: absent on every record written
        # before 7.10.0 and on one whose writer declared nothing.
        actor_raw = meta.get("actor")
        actor = Actor.model_validate(actor_raw) if isinstance(actor_raw, dict) else None
        # `last_verified_at` is also additive — older memories have no
        # entry and read as "never verified". A malformed timestamp is
        # treated the same as missing (rather than raising) so a typo
        # in the file doesn't render the whole memory unloadable.
        verified_raw = meta.get("last_verified_at")
        last_verified_at: datetime | None
        if verified_raw is None:
            last_verified_at = None
        else:
            try:
                last_verified_at = _as_dt(verified_raw)
            except ValueError:
                last_verified_at = None
        # `category`, `verified_paths`, `verified_commits`,
        # `verified_versions` are additive — legacy memories load
        # with None / empty lists. Unknown category values fall back
        # to None rather than raising; the runtime treats None as
        # the legacy "fact" default, so a memory written by a newer
        # bettermemory that introduces a new category still loads
        # cleanly under an older reader (semantics revert to fact).
        category_raw = meta.get("category")
        category: Category | None
        if category_raw is None:
            category = None
        else:
            try:
                category = Category(str(category_raw))
            except ValueError:
                category = None
        # `links` is additive (T2.2). Legacy memories load with [].
        # Each entry must be a dict with `type` and `target_id`;
        # entries with unknown type or invalid target_id are
        # silently dropped rather than raising, so a forward-compat
        # downgrade (memory written under a newer reader that
        # introduced a new link type) doesn't break the older
        # reader for the whole file.
        links_raw = meta.get("links")
        links: list[MemoryLink] = []
        if isinstance(links_raw, list):
            for entry in links_raw:
                if not isinstance(entry, dict):
                    continue
                try:
                    links.append(MemoryLink.model_validate(entry))
                except (ValueError, KeyError):
                    continue
        # Corroboration rollup is additive — legacy memories load as
        # 0 / None. Malformed values degrade to the defaults rather than
        # raising, same tolerance as `last_verified_at`: a hand-edited
        # counter must not render the whole memory unloadable.
        corroborations_raw = meta.get("corroborations")
        try:
            corroborations = (
                max(0, int(corroborations_raw)) if corroborations_raw is not None else 0
            )
        except (TypeError, ValueError):
            corroborations = 0
        corroborated_raw = meta.get("last_corroborated")
        last_corroborated: datetime | None
        if corroborated_raw is None:
            last_corroborated = None
        else:
            try:
                last_corroborated = _as_dt(corroborated_raw)
            except ValueError:
                last_corroborated = None
        return Memory(
            id=str(meta["id"]),
            created=_as_dt(meta["created"]),
            updated=_as_dt(meta["updated"]),
            scopes=_coerce_scopes(meta["scopes"]),
            confidence=Confidence(meta["confidence"]),
            source=Source(meta["source"]),
            body=post.content.strip() + "\n",
            origin=origin,
            actor=actor,
            last_verified_at=last_verified_at,
            category=category,
            verified_paths=_load_str_list(meta.get("verified_paths")),
            verified_commits=_load_str_list(meta.get("verified_commits")),
            verified_versions=_load_str_list(meta.get("verified_versions")),
            verified_absent_paths=_load_str_list(meta.get("verified_absent_paths")),
            claims=_load_str_list(meta.get("claims")),
            verified_head=_load_commit_sha(meta.get("verified_head")),
            links=links,
            corroborations=corroborations,
            last_corroborated=last_corroborated,
            external_input=_load_external_input(meta.get("external_input")),
        )
    except KeyError as exc:
        raise ValueError(f"{path}: missing field {exc.args[0]}") from exc


def count_active_memory_files(root: Path) -> int:
    """Count the active-memory ``.md`` files under `root` without
    parsing them — the `_iter_active_paths()` filter (regular file, not
    a symlink, `.md` suffix) as a bare count, for callers that have no
    Store instance. Until 7.17.0 they MUST not have constructed one —
    `Store.__post_init__` mkdir'd and auto-rebuilt, write side effects from
    a read — and that is why this function exists. Construction is pure
    now, so the constraint is historical and a caller may hold a Store;
    these stay because they also skip the parse. Shared by the S4
    divergence warning below and doctor's index-health check so the two
    disk-vs-`indexed_count` comparisons cannot drift apart. Propagates
    OSError from an unlistable directory; callers pick their own
    degraded answer."""
    return len(active_memory_filenames(root))


def active_memory_filenames(root: Path) -> set[str]:
    """The bare filenames of the active-memory ``.md`` files under
    `root` — the same `_iter_active_paths()` filter as the count above,
    without the parse.

    The identity-level view a caller can afford on a hot path. A count
    answers "how many files"; this answers "which files", and the two
    are different claims: remove one memory and add another out of band
    and the count is unchanged while the store is not the store the
    index describes. `scan_active_memory_ids` answers the same question
    more precisely (by memory id) but pays a full parse for it; a caller
    that only needs to know whether the SET moved — the session-start
    hint, which must not parse — compares these against the index's
    `filename` column instead.

    Filenames rather than paths because that is what the index stores
    (`_upsert_memory` threads the caller's actual filename through), so
    the two sides compare without either one re-deriving the other's
    spelling. Propagates OSError from an unlistable directory."""
    return {entry.name for entry in iter_active_memory_paths(root)}


def iter_active_memory_paths(root: Path) -> Iterator[Path]:
    """The active memory files under `root`: regular, non-symlink,
    top-level `.md` files that are not quarantined. The single filter
    every disk walk shares, Store-bound (`Store._iter_active_paths`) and
    Store-free (`active_memory_filenames`, `scan_active_memory_ids`), so
    "yielded here" and "counted there" cannot drift apart.

    `is_file()` follows symlinks; symlinks are rejected explicitly. With
    `sync pull` the memory directory is a worktree a remote can push to,
    and a remote pushing `something.md` as a symlink to `/etc/passwd`
    (or any other readable file) would otherwise have its target loaded
    and parsed as frontmatter on the next `load_all`. The parse would
    fail and `load_all` would swallow it, so this is not an exfiltration
    primitive today, but the narrower contract, memories are regular
    files in this directory and nothing else, is the one to enforce.

    Quarantined names (`quarantine.quarantined_names`: the pulled files
    the admission chain refused) are skipped for the same reason the
    symlink is: the file is on disk, git tracks it, and it is not a
    memory this host serves.

    A root that DOES NOT EXIST yields nothing: a store that was never
    provisioned is an empty store, and that is a measurement, not a
    failure. Every OTHER `OSError` — `PermissionError` above all —
    PROPAGATES, and callers pick their own degraded answer. The split
    is the could-not-ask rule this project has now drained three times
    (7.13.0 verdicts, 7.14.0 censuses, 7.15.0 selection): "absent" is
    knowable and means zero, "cannot read" is the third value and must
    never be folded into it. Before provisioning became explicit this
    branch was unreachable, because constructing a `Store` created the
    directory as a side effect."""
    # Materialised rather than lazy because `Path.iterdir` is a
    # generator function: it raises on first advance, not at the call, so
    # a guard around the call alone would not catch the missing root. No
    # consumer depends on the laziness — all three (`load_all`,
    # `active_memory_filenames`, `scan_active_memory_ids`) build a full
    # collection anyway, and each is far larger than this list of paths.
    try:
        entries = list(root.iterdir())
    except FileNotFoundError:
        return
    excluded = quarantined_names(root)
    for entry in entries:
        # ORDER IS LOAD-BEARING, and so is `os.path.isfile`.
        #
        # `is_symlink()` reads the entry's own lstat, which succeeds
        # whenever the directory listing did; `is_file()` FOLLOWS the
        # link and stats the target, which may live anywhere. Asking
        # `is_file()` first therefore reached out of this directory and,
        # on Python 3.11-3.13, re-raised EACCES from wherever the link
        # pointed. `load_all` calls `next()` on this generator OUTSIDE
        # its own try, so `PARSE_SKIP_EXCEPTIONS` never saw it and one
        # unstattable symlink hard-killed memory_search, memory_list and
        # memory_health together. A `sync pull` landing
        # `note.md -> /root/x` is enough. (Reproduced on 3.11.15 and
        # 3.13.13; 3.14 swallows the errno instead and skips the entry,
        # which is the answer we want but only by accident of version.)
        #
        # Testing the link first means a symlink is excluded — which
        # this function already wanted — without ever following it. The
        # remaining `os.path.isfile` covers the regular-file case: a
        # plain `.md` this process cannot stat is not a memory we can
        # serve, and "cannot tell" must not become an exception the
        # callers do not catch.
        if entry.is_symlink() or not os.path.isfile(entry):
            continue
        if entry.suffix == ".md":
            if entry.name in excluded:
                continue
            yield entry


def count_unparseable_memory_files(root: Path) -> int:
    """Count the active-memory ``.md`` files under `root` that
    `iter_active()` would skip (malformed frontmatter, missing required
    fields, a schema_version newer than this reader). Those files can
    never enter the FTS5 index — `index.rebuild` consumes
    `iter_active()` — so a disk-vs-`indexed_count` comparison that
    ignores them reports a divergence `bettermemory reindex` cannot
    clear. Same Store-free contract as `count_active_memory_files`, and
    the same shared role: the S4 warning below and doctor's index-health
    check both subtract this count before calling the index stale.

    Parses every file (unlike the bare count above), so callers reach
    for it only after the cheap raw-count comparison has already
    diverged. Per-file failures match the readers' shared skip set
    (`PARSE_SKIP_EXCEPTIONS`) and count as unparseable; OSError from
    the `iterdir` itself propagates.

    Delegates to `scan_active_memory_ids` so there is exactly ONE
    definition of "what a rebuild can parse" — the divergence check
    needs the id set from that same walk, and two walks that could
    disagree about a file is precisely the drift this helper exists to
    prevent."""
    return scan_active_memory_ids(root)[1]


def scan_active_memory_ids(root: Path) -> tuple[dict[str, Path], int]:
    """One walk of the active `.md` files returning
    ``({parseable_id: path}, unparseable_count)``.

    The identity-level view of the store root: which memory ids a
    rebuild would actually feed the index (`index.rebuild` consumes
    `iter_active()`), plus how many files it would skip. Same Store-free
    contract, same filter, and the same `PARSE_SKIP_EXCEPTIONS` skip
    width as `iter_active()` — "in the mapping here" == "yielded
    there", "counted unparseable here" == "skipped there".

    The PATH is carried alongside each id, not re-derived, because the
    divergence check needs the file's actual name to take that memory's
    per-file lock (`_has_confirmed_index_gap`) — and collision-suffixed
    filenames make a re-derived name wrong exactly when it matters.

    Duplicate ids across two files collapse into one entry (last file in
    directory order wins), so `len(ids) + unparseable` can be less than
    the raw file count. That is faithful: the index keys on `id`, so two
    files carrying one id can only ever produce one row.

    OSError from the `iterdir` propagates; callers pick their own
    degraded answer."""
    ids: dict[str, Path] = {}
    unparseable = 0
    for entry in iter_active_memory_paths(root):
        try:
            ids[_parse_memory_file(entry).id] = entry
        except PARSE_SKIP_EXCEPTIONS:
            # Any parse failure counts as unparseable — never a
            # crash: this walk runs at every Store construction
            # (via `_warn_on_index_divergence`), so a missed type
            # would brick server boot on one weird file. The
            # readers skip on the same width, keeping "counted
            # here" == "skipped there".
            unparseable += 1
    return ids, unparseable


def _has_confirmed_index_gap(root: Path, disk_paths: dict[str, Path]) -> bool:
    """True when at least one memory is GENUINELY unindexed or at least
    one index row is GENUINELY dangling — i.e. when `bettermemory
    reindex` actually has something to repair.

    A raw count gap is not evidence of that on a concurrently-used
    store. Each Store mutator updates the two sides at two different
    instants: `write` / `update` / `mark_verified` / `restore` /
    `rename_scope` land the .md via `_write_path` (or
    `_atomic_write_post`) and only then commit the index row
    (`_index_upsert_quietly`); `tombstone` unlinks the active file and
    only then drops the row (`_index_remove_quietly`). A reader that
    samples disk and index in between sees `disk = index + k`
    (in-flight writes) or `index = disk + k` (in-flight tombstones) for
    a gap that closes on its own, and the fleet benchmark drives that
    window constantly.

    The load-bearing property this check leans on: at each of those six
    call sites the file step and the index step sit inside the SAME
    `_locked(<that memory's active .md path>)` block, and each of the
    six pins that pairing with a comment citing audit H1 — most share
    one stock phrasing, `tombstone` carries its `index remove` variant,
    and `restore` spells the invariant out longhand. So the memory's
    own file lock is a happens-after edge on the writer, and taking it
    is a synchronization with the actual writer rather than a guess
    about how long that writer will take:

    - A candidate whose row is merely in flight is owned by a mutator
      holding that lock; acquiring it BLOCKS until the mutator's second
      step has committed, and the recheck then sees a consistent pair.
    - A genuinely out-of-band file (external editor, `sync pull`, a
      process bypassing `memory_write`) has no writer, so the lock is
      free, the recheck is immediate, and the gap is confirmed on the
      spot with no added latency.

    That is deliberately NOT a bounded sleep. A timed re-poll only
    suppresses windows shorter than its budget: the superseded version
    of this check re-polled 4 times with a 50ms sleep between attempts
    (~150ms), and measured on this repo's `bench/swarm.py` it still
    emitted false warnings at 12 and 24 agents — on stores whose
    post-run reconciliation was exact (158/158 and 272/272 parseable
    disk ids vs index rows, zero unindexed, zero dangling). Correctness
    that depends on a race finishing inside a millisecond budget is the
    antipattern; a lock the writer already holds has no such envelope.

    Returns as soon as ONE gap is confirmed — the caller only needs the
    boolean, and stopping early bounds the lock acquisitions on a store
    with a genuinely stale index (e.g. a fresh `sync pull` of hundreds
    of files) to the transient candidates plus one.

    Errors propagate: an index this cannot read is one whose gap this
    cannot prove transient, and the caller's answer there is to warn,
    not to swallow."""
    from . import index as _index

    indexed = _index.indexed_ids(root)
    missing = set(disk_paths) - indexed
    orphaned = indexed - set(disk_paths)

    for mid in sorted(missing):
        path = disk_paths[mid]
        with _locked(path):
            if not _id_still_at_path(path, mid):
                # Tombstoned or renamed out from under our scan; the
                # index row went with it. Not a hole in the index.
                continue
            if not _index.indexed_ids(root, [mid]):
                return True

    if not orphaned:
        return False
    # The orphan's lock lives at the path its own row names — that is
    # the `_locked(path)` a concurrent `tombstone` holds while it
    # unlinks the file and drops the row.
    row_files = _index.filenames_for_ids(root, sorted(orphaned))
    for oid in sorted(orphaned):
        fname = row_files.get(oid)
        if fname is None:
            # Row already gone (the tombstone's removal landed between
            # our two reads), or a pre-v2 row with no filename to lock
            # on. `filenames_for_ids` drops the latter; a row whose
            # filename we cannot resolve is not one we can prove
            # transient, but it is also not one this check can name a
            # lock for — leave it to `bettermemory doctor`.
            continue
        path = root / fname
        if path.parent != root:
            # A filename that escapes the store root is itself a broken
            # row. Confirm it rather than creating a lock sidecar at a
            # path the index — not this walk — chose.
            return True
        with _locked(path):
            if not _index.indexed_ids(root, [oid]):
                continue  # in-flight tombstone; its row is gone now
            if _id_still_at_path(path, oid):
                # A write/restore that landed after our disk scan. The
                # row has a file; our snapshot just predated it.
                continue
            return True
    return False


# ---------------------------------------------------------------------------
# The per-request store seam
# ---------------------------------------------------------------------------
#
# Teams Phase 1 / D2. The tree already resolves IDENTITY per request
# (`session.SessionSource.for_request`). It resolves the STORE once, from
# process geometry, before any request exists — which is the difference
# between a single-user process and a hosted one. These names are the
# store half of that seam, and they are deliberately the whole of it: no
# mount policy, no tenant key on disk, no migration.
#
# `ToolHandlers.for_request` (`_handlers.py`) is what calls into them.
# Read `DefaultStoreSource`'s docstring for the exact limits of what this
# buys.


class StoreSource(Protocol):
    """Resolves the store a request should be served from.

    The store analogue of `session.SessionSource`, and for the same
    reason: a consumer should be able to ask "which store is this
    request for?" without knowing how the answer is produced. A
    single-store caller satisfies it trivially by returning the same
    store for every request, which is what `DefaultStoreSource` does.
    """

    def for_request(self, ctx: Any | None) -> MemoryStore: ...


@dataclass
class StoreRegistry:
    """The stores one process has open, keyed by ROOT and capped.

    Opens each root at most once and hands the same instance back for
    every later request that resolves to it. `Store.open` is the
    factory, not `Store`: it provisions and runs the startup pair
    (flagged-index auto-heal, the S4 divergence check), which is right
    for a root entering service and wrong per call — it can reach a
    `git` subprocess.

    `OrderedDict` + `threading.Lock` + LRU eviction, copying
    `session.SessionRegistry`'s discipline rather than inventing a
    second one: the touch-then-maybe-evict pass is non-atomic, and
    HTTP/SSE transports can dispatch concurrent requests. The cap is
    what keeps a map keyed by anything a request can vary from growing
    for the process lifetime.

    Keyed by root, not by principal: several principals can legitimately
    share one root (that is the single-store case, and the default), so
    the root is what identifies a store. Nothing here decides WHICH root
    a principal gets — that is the `StoreSource` policy's job, and this
    class serves whatever it is handed.
    """

    # Matches `SessionRegistry.DEFAULT_MAX_CLIENTS`; the reasoning is the
    # same, and one number is easier to hold in the head than two.
    DEFAULT_MAX_ROOTS = 256

    opener: Callable[[Path], MemoryStore] = Store.open
    max_roots: int = DEFAULT_MAX_ROOTS
    _stores: OrderedDict[Path, MemoryStore] = field(
        default_factory=OrderedDict, init=False, repr=False
    )
    _lock: threading.Lock = field(
        default_factory=threading.Lock, init=False, repr=False
    )

    def get(self, root: Path) -> MemoryStore:
        """The store for `root`, opening it on first use."""
        key = Path(root)
        with self._lock:
            found = self._stores.get(key)
            if found is not None:
                self._stores.move_to_end(key)
                return found
        # Opened OUTSIDE the lock: `Store.open` shells out to git on the
        # divergence check and rebuilds the index on a stale one, and
        # holding a process-wide lock across that would serialize every
        # other request behind one tenant's cold start. Two concurrent
        # first requests for the same root may therefore both open, and
        # the first insert wins — the same benign race
        # `SessionRegistry` avoids only because its factory is cheap.
        opened = self.opener(key)
        with self._lock:
            existing = self._stores.setdefault(key, opened)
            self._stores.move_to_end(key)
            while len(self._stores) > self.max_roots:
                self._stores.popitem(last=False)
            return existing

    def __len__(self) -> int:
        with self._lock:
            return len(self._stores)


class DefaultStoreSource:
    """Every request resolves to the process store.

    **This is the whole of D2's behaviour, and it changes nothing.** The
    rule being installed is the mechanism: a request can be asked for a
    store, the answer flows through `ToolHandlers.for_request`, and
    every read site downstream follows the bundle rather than reaching
    for a process-wide attribute. The POLICY — which principal gets
    which root, and whether two stores can be ranked into one result set
    (they cannot today: the BM25 IDF denominator is per-root) — is not
    decided here and is not decided by this unit. Until it is, a hosted
    multi-tenant deployment is still not supported, and nothing in this
    class pretends otherwise.

    Keying, when the policy does land: on `actor.principal` ALONE, never
    `identity.registry_key`. That key appends the transport session and
    any header-declared client/model, which as a STORE key would shard
    one person's memories across per-connection stores. A principal-less
    request (stdio, the CLI, the hook) shares one bucket, which is what
    makes the default path inert rather than special-cased.
    """

    def __init__(
        self,
        store: MemoryStore,
        *,
        registry: StoreRegistry | None = None,
    ) -> None:
        self._store = store
        self._registry = registry if registry is not None else StoreRegistry()

    def for_request(self, ctx: Any | None) -> MemoryStore:
        root = self._root_for_request(ctx)
        if root == self._store.root:
            # The common case, and the only case today: hand back the
            # constructed store rather than a registry copy, so the
            # stdio path keeps object identity (and so
            # `ToolHandlers.for_request` can return `self`).
            return self._store
        return self._registry.get(root)

    def _root_for_request(self, ctx: Any | None) -> Path:
        """The root a request should be served from.

        Returns the process store's root for every request. A subclass or
        a later unit replaces THIS method and nothing else. The
        principal is available through `principal_of`, which goes
        through `identity.bind` — the same binder the session registry
        uses — rather than a competing one, because `bind` also
        PUBLISHES the caller for the rest of the request, and two bind
        sites would make each other order-dependent for no gain.
        """
        return self._store.root

    def principal_of(self, ctx: Any | None) -> str | None:
        """The attested principal for a request, or None.

        Not on `StoreSource` itself: only the policy that consumes it
        needs it, and putting it on the protocol would force a backend
        that resolves stores some other way to implement a lookup it
        never calls.

        Resolved through `identity.bind`, the same call
        `SessionRegistry._key_for_ctx` makes, rather than a second
        binder: `bind` never raises (a context constructed outside a
        request contributes nothing) and publishing the caller is what
        makes the rest of the request see the same actor.
        """
        from . import identity

        return identity.bind(ctx).actor.principal


def _warn_on_index_divergence(root: Path) -> None:
    """Compare the on-disk active memories to the FTS5 index and emit a
    one-shot WARNING per root when they genuinely diverge. See
    ``Store.open`` for the motivating audit note (S4:
    out-of-band ``.md`` writes silently desync the FTS5 index).

    Three divergence shapes are surfaced:

    - Missing index file but on-disk memories present (typical when a
      `sync pull` populated the worktree before any hook ran).
    - Corrupt index file (a `status()["corrupt"]` flag); the indexed
      count is unknowable and the surface to fix it is the same:
      `bettermemory reindex`.
    - A genuine identity gap on an otherwise healthy index: a
      parseable on-disk memory with no index row, or an index row for
      an id no longer on disk.

    The raw count comparison is the cheap TRIGGER for the refine path,
    and it is ALSO the gate: equal counts return here without looking at
    identities at all. That asymmetry is deliberate and it has a cost.
    The two counts are not even counts of the same population — index
    ROWS against raw `.md` FILES, unparseable ones included, because
    `count_active_memory_files` never parses — so any state whose row
    count happens to equal its file count is certified in silence,
    whatever the ids on the two sides are. Two families of out-of-band
    edit reach that balance: an equal-sized swap that removes k
    memories and adds k others, and an in-place edit that moves a file
    from the parseable population to the unparseable one while its row
    survives (frontmatter broken by an external editor, or a
    `schema_version` this reader will not read). The second adds and
    removes nothing at all: the file merely stops parsing, so every
    reader skips it on the shared `PARSE_SKIP_EXCEPTIONS` width and the
    memory drops out of `memory_search` while the index still carries
    its row, both counts unmoved. Reconciling every construction would
    put a full parse walk plus a lock dance on the server's boot path
    and on every cheap `Store()`, which is the cost this gate exists to
    avoid; the shapes it misses are `bettermemory doctor`'s to catch —
    `_reconcile_index_against_disk` runs the identity leg with no count
    gate in front of it, and `_check_index_health` reconciles ids and
    content on every certification precisely because this one cannot
    afford to. See
    `docs/incidents/2026-07-31-index-health-certified-a-stale-index.md`.

    Past the gate the count is not the verdict. Counts alone cannot
    distinguish a desync from a concurrent write caught mid-flight (see
    `_has_confirmed_index_gap` for the two-step window every mutator
    has), and a store shared by a fleet of agents is mid-flight most of
    the time — so a diverging count is re-resolved against the writers'
    own file locks, and only a gap that survives that warns. A gap that
    resolves is not a gap; it also must not burn the one-shot per-root
    budget, or the first false positive would silence the real desync
    that follows it.

    Past the gate the check is also parse-aware: `index.rebuild`
    consumes `iter_active()`, which skips unparseable files, so a
    memory a rebuild could never parse is not a hole the index can
    fill. When no genuine id gap remains, that shortfall gets a
    fix-the-files warning instead — recommending reindex there would
    send the user to a repair that can never clear the warning.

    Degraded paths do not all get the same answer:

    - An OSError from either directory walk (`count_active_memory_files`
      up front, `scan_active_memory_ids` on the refine path) ends the
      check SILENTLY. With the disk side unread there is nothing to
      compare, and nothing to report but noise.
    - A sqlite problem inside `status` never reaches those handlers at
      all: `status` is contractually non-raising and returns the
      degraded `corrupt=True` shape instead, which this function's
      corrupt-index branch WARNS on. An index too broken to read is
      reported, not swallowed.
    - A failure to EVALUATE a gap whose inputs are already in hand
      (`_has_confirmed_index_gap` raising) also warns — a gap we cannot
      resolve is a gap we cannot call transient.

    None of those three propagates: this runs at every Store
    construction, so no branch may turn a diagnostic into a boot
    failure.

    Lazy import on `index` to keep the Store module loadable in the
    pure-file-store scenarios (`tests/test_store.py` runs without
    touching the SQLite extension; same rationale as
    `_index_upsert_quietly`).
    """
    if root in _DIVERGENCE_WARNED_ROOTS:
        return
    try:
        from . import index as _index

        status = _index.status(root)
        disk_count = count_active_memory_files(root)
    except OSError:
        # Best-effort. If we can't read the directory, the rest of
        # the Store will surface a clearer error on its first real
        # operation; don't compound it with a noisy startup warning.
        return

    if status.get("schema_skew"):
        # NOT a divergence and NOT corruption: the index is intact and
        # this process is running older code, which is every long-lived
        # server's state between a schema bump and a client restart.
        # Saying "corrupt" here was the loudest way this defect reached
        # a user, because it fires at every Store construction.
        _DIVERGENCE_WARNED_ROOTS.add(root)
        _INDEX_LOG.warning(
            "bettermemory: FTS5 index at %s is at schema %s; this process "
            "supports %s (disk=%d memories). %s Search falls back to a "
            "full scan until then.",
            status.get("path", root / ".index.sqlite"),
            status.get("schema_version"),
            status.get("reader_schema_version"),
            disk_count,
            _index.SCHEMA_SKEW_REMEDY,
        )
        return

    if status.get("corrupt"):
        # An unreadable index is a divergence we should always flag —
        # the indexed count is unknowable, so we report what we can:
        # the disk count and the corruption signal.
        _DIVERGENCE_WARNED_ROOTS.add(root)
        _INDEX_LOG.warning(
            "bettermemory: FTS5 index at %s is corrupt (disk=%d memories). "
            "%s Search results may be incomplete or "
            "include stale references until then.",
            status.get("path", root / ".index.sqlite"),
            disk_count,
            _index.INDEX_CORRUPT_REMEDY,
        )
        return

    # `exists=False` is the "no index file yet" path. Treat as
    # `indexed_count=0` so a pre-populated directory with no index
    # (typical after a fresh `sync pull` into a worktree that's
    # never had the server started against it) trips the warning.
    indexed_count = (
        int(status.get("indexed_count", 0) or 0) if status.get("exists") else 0
    )
    if indexed_count == disk_count:
        return

    # Raw counts diverged — refine with the parse walk (paid only on
    # this rare path; the aligned common case above stays a bare
    # iterdir). `disk - unparseable` is the highest count a rebuild
    # can reach.
    try:
        disk_paths, unparseable_count = scan_active_memory_ids(root)
    except OSError:
        return
    indexable_count = disk_count - unparseable_count

    # Counts diverging is not evidence. Resolve the gap down to whether
    # any id is genuinely unindexed / dangling, synchronizing with the
    # in-flight writers via their own file locks first.
    try:
        confirmed = _has_confirmed_index_gap(root, disk_paths)
    except Exception:  # noqa: BLE001 — unprovable gap warns, never crashes boot
        # An index we cannot read is a gap we cannot prove transient,
        # and `status()` just reported this index healthy — a failure
        # here is itself worth surfacing. Warn UNCONDITIONALLY rather
        # than routing through the confirmed-gap branch below: the
        # natural-looking `missing = set(disk_paths)` fallback is EMPTY
        # on a store with no parseable `.md` files, which lands in the
        # no-gap branch and returns without a word — the loudest
        # divergence (every row dangling, nothing on disk) producing
        # the least signal. Pinned by
        # `test_unreadable_index_warns_even_with_an_empty_disk`.
        _warn_index_out_of_sync(
            root,
            indexed_count=indexed_count,
            disk_count=disk_count,
            unparseable_count=unparseable_count,
            indexable_count=indexable_count,
        )
        return

    if not confirmed:
        # Every parseable memory on disk has a row and every row has a
        # file: the index is intact and `bettermemory reindex` has
        # nothing to repair. Either the count gap was a concurrent
        # write/tombstone sampled mid-flight — stay silent AND keep the
        # one-shot budget for a real desync — or it is unparseable
        # files, which is a fix-the-files problem, not an index one.
        if unparseable_count:
            _DIVERGENCE_WARNED_ROOTS.add(root)
            _INDEX_LOG.warning(
                "bettermemory: %d of %d memory file(s) at %s cannot be parsed "
                "and are invisible to memory_search (the FTS5 index already "
                "holds all %d parseable memories). `bettermemory reindex` will "
                "not change this — run `bettermemory doctor` to identify the "
                "files, then fix their frontmatter or remove them.",
                unparseable_count,
                disk_count,
                root,
                indexed_count,
            )
        return

    # A confirmed identity gap: at least one parseable memory has no
    # row, or at least one row has no file. Both are exactly what
    # `bettermemory reindex` repairs, INCLUDING the shape the old
    # count-only arithmetic misfiled as a fix-the-files problem (one
    # unindexed memory plus one dangling row balances the counts while
    # the identities stay wrong).
    _warn_index_out_of_sync(
        root,
        indexed_count=indexed_count,
        disk_count=disk_count,
        unparseable_count=unparseable_count,
        indexable_count=indexable_count,
    )


def _warn_index_out_of_sync(
    root: Path,
    *,
    indexed_count: int,
    disk_count: int,
    unparseable_count: int,
    indexable_count: int,
) -> None:
    """Emit the reindex-recommending divergence warning and consume the
    one-shot per-root budget.

    Extracted so the two callers that must warn — a confirmed identity
    gap, and an index whose gap could not be evaluated at all — emit the
    same text through the same budget accounting instead of one of them
    quietly falling through a branch shaped for the other."""
    _DIVERGENCE_WARNED_ROOTS.add(root)
    unparseable_note = (
        f" {unparseable_count} of the disk files cannot be parsed and will "
        f"never index; a rebuild reaches index={indexable_count}, "
        f"not {disk_count}."
        if unparseable_count
        else ""
    )
    _INDEX_LOG.warning(
        "bettermemory: FTS5 index appears out-of-sync with disk "
        "(index=%d memories, disk=%d). This usually means a memory "
        "file was added/edited outside the Store API (external editor, "
        "sync pull, or a process bypassing memory_write). "
        "Run `bettermemory reindex` to rebuild the index from "
        "canonical disk state. Search results may be incomplete or "
        "include stale references until then.%s",
        indexed_count,
        disk_count,
        unparseable_note,
    )


def _flag_index_stale(root: Path, *_args: object, **_kwargs: object) -> None:
    """Mark the index stale after an upsert this module could not land.

    Without this, a swallowed upsert is permanent: the on-disk `.md` is
    the canonical record and still correct, but the index silently
    disagrees with it and nothing re-drives the write. That is not
    hypothetical — a single missed upsert on 2026-09-11 left the store's
    index one row short of disk, which kept the record retrievable only
    because the corpus sat under the FTS prefilter threshold, and
    disabled the SessionStart hint for ~133 sessions on the way.

    `flag_needs_rebuild` is the conservative lever: search falls back to
    the full scan (slower, correct) and the next `Store.open()` rebuilds
    and clears the flag with no user action. It is itself best-effort and
    never raises.
    """
    from . import index as _index

    _index.flag_needs_rebuild(root)


@best_effort(
    "index upsert",
    logger=_INDEX_LOG,
    repair_hint=_INDEX_REPAIR_HINT,
    # `**_` is load-bearing: every call site passes `content_sha256`, and
    # two also pass `verified_locally_at`. A getter that cannot accept
    # them raises, the decorator contains that and degrades to an id-less
    # warning — which is the exact regression `id_getter` was added to
    # prevent, reintroduced by the keyword arguments that came later.
    id_getter=lambda root, memory, **_: memory.id,
    on_failure=_flag_index_stale,
)
def _index_upsert_quietly(
    root: Path,
    memory: Memory,
    *,
    filename: str,
    provenance: str | None = None,
    verified_locally_at: str | None = None,
    content_sha256: str | None = None,
) -> None:
    """Update the FTS5 index for one memory. Best-effort: a failure
    here (corrupt index, locked database, missing SQLite extension)
    logs a warning and continues so the on-disk write — the canonical
    record — still succeeds. The next ``bettermemory reindex`` will
    repair any drift.

    `filename` is the actual on-disk filename of the memory (the
    caller just wrote to it, so it has the path). Threading it
    through is what lets `filenames_for_ids` resolve
    collision-suffixed names; re-deriving from the Memory fields
    alone would silently point at the unsuffixed sibling.

    `provenance` is the label this store can vouch for. Only the two
    creation paths pass one (`write` and `restore` stamp `local`); the
    update and verify paths pass nothing, and the index keeps the label
    the row already carries, because editing or verifying a memory does
    not change how it entered the store. Stamping at the upsert, not at
    the event, is what keeps every in-process creation covered when
    telemetry is off; the event log re-derives the same label at rebuild.

    `verified_locally_at` (schema v8) is the same shape for the trust
    column: only `mark_verified` passes one, stamping the instant this
    host verified the memory at the upsert it already performs, so the
    stamp exists with telemetry off; `sync pull` clears it for the files
    it lands and the rebuild re-derives it from events.

    Lazy import so this module loads cleanly even when callers don't
    actually use the index (e.g. pure-Python tests against the file
    store directly). The ``@best_effort`` wrapper supplies the
    swallow-and-warn shape — the body below stays the bare
    happy-path call."""
    from . import index as _index

    _index.upsert(
        root,
        memory,
        filename=filename,
        provenance=provenance,
        verified_locally_at=verified_locally_at,
        content_sha256=content_sha256,
    )


@best_effort(
    "index content stamp",
    logger=_INDEX_LOG,
    repair_hint=_INDEX_REPAIR_HINT,
    id_getter=lambda root, memory_id, sha: memory_id,
    # A missed stamp is the shape behind doctor's `memory_content_evidence`
    # accusing a healthy file: the recorded hash stays at the pre-write
    # bytes and is CARRIED across rebuilds, so `reindex` cannot clear it.
    on_failure=_flag_index_stale,
)
def _index_stamp_sha_quietly(root: Path, memory_id: str, sha: str) -> None:
    """Record the bytes a writer that bypasses the upsert put on disk
    (`migrate`), so a legitimate rewrite is not read as a change no
    store path made. Same best-effort contract as the upsert."""
    from . import index as _index

    _index.stamp_content_sha256(root, memory_id, sha)


@best_effort(
    "index remove",
    logger=_INDEX_LOG,
    repair_hint=_INDEX_REPAIR_HINT,
    id_getter=lambda root, memory_id: memory_id,
    # A missed remove leaves a tombstoned memory indexed, which the read
    # filters then have to catch one at a time. Marking the index stale
    # routes to the authoritative walk until a rebuild.
    on_failure=_flag_index_stale,
)
def _index_remove_quietly(root: Path, memory_id: str) -> None:
    """Drop one memory from the FTS5 index. Same best-effort contract
    as the upsert: never block the on-disk tombstone on an index
    failure. The ``@best_effort`` wrapper supplies the swallow-and-warn
    shape — the body below stays the bare happy-path call."""
    from . import index as _index

    _index.remove(root, memory_id)


@best_effort(
    "index-backed id lookup",
    logger=_INDEX_LOG,
    repair_hint=_INDEX_REPAIR_HINT,
    id_getter=lambda root, memory_id: memory_id,
)
def _indexed_path_for_id(root: Path, memory_id: str) -> Path | None:
    """Resolve one ACTIVE memory id to its on-disk path via the FTS5
    index in O(1), instead of the O(corpus) directory walk that
    ``_find_path_for_id`` / ``load_one`` fall back to — those reparse
    every file's frontmatter to find one id. The Phase-0 fleet
    benchmark measured that walk taking a single ``update`` from ~9 ms
    at 50 memories to ~320 ms at 3200; on an accumulating multi-agent
    store it dominates everything.

    The index is a hint that can only make the lookup FASTER, never
    wrong. A path is returned only when the named file *still* carries
    the id (``_id_still_at_path``), so a stale row pointing at a
    moved / renamed / tombstoned file yields ``None`` and the caller
    falls back to the authoritative walk (which finds the true path).
    ``None`` is likewise the answer on an index miss (a recent write
    not yet indexed, or a tombstoned id whose row was removed) and —
    via ``@best_effort`` — on any index error (absent, corrupt,
    locked). Files stay canonical; ``bettermemory reindex`` repairs
    drift. Lazy import so the module loads without the index for
    pure-file-store callers.
    """
    from . import index as _index

    fname = _index.filenames_for_ids(root, [memory_id]).get(memory_id)
    if fname is None:
        return None
    # A quarantined file can still have a row until the next rebuild
    # (a pull with `--no-reindex`): the hint must not resolve to a file
    # the active walk refuses to yield.
    if fname in quarantined_names(root):
        return None
    candidate = root / fname
    return candidate if _id_still_at_path(candidate, memory_id) else None


# Cap on a tombstone's removal reason, measured on its SERIALIZED (YAML-
# escaped) size — NOT its raw byte length. `_frontmatter` reserves a fixed
# maintenance headroom below the read cap so a record admitted at the write cap
# can always be tombstoned and stay readable; the fixed removal keys (`removed`
# timestamp, `removed_session` id) plus this bounded reason must fit inside that
# headroom. A raw-length bound does NOT guarantee that: `yaml.dump` renders
# control / non-printable characters as `\xNN` / `\uNNNN` escapes, so a 1 KiB
# reason of control bytes serialises to ~4.3 KiB — on its own already past the
# 4 KiB headroom, which would push a near-write-cap record's tombstone re-dump
# over the read cap and make the record un-removable (the exact F1 class the
# headroom exists to prevent). Bounding the SERIALIZED size makes the reason's
# contribution provably fit regardless of content. A removal reason is an
# annotation, not memory content, so 1 KiB is generous.
_MAX_REMOVED_REASON_BYTES = 1024

# Cap on a tombstone's `removed_session`, measured on its SERIALIZED (YAML-
# escaped) size — same axis and rationale as `_MAX_REMOVED_REASON_BYTES`
# (item 7). `removed_session` is joined onto the same maintenance headroom
# reserved below the read cap, so it must be bounded too; a control-char /
# pathologically long session id would otherwise escape-inflate under
# `yaml.dump` and, on a near-write-cap record, push the tombstone re-dump past
# `_MAX_FILE_BYTES` and make the record un-removable. A session id is an opaque
# join key (a ULID/UUID-ish token in practice), so 512 serialized bytes is
# already far more than any real value needs.
_MAX_REMOVED_SESSION_BYTES = 512

# Combined worst case (item 7): the tombstone re-dump appends, at most, the
# fixed `removed:` timestamp line plus a bounded `removed_reason` and a bounded
# `removed_session`. Their combined SERIALIZED size must fit inside the
# maintenance headroom `_frontmatter` reserves below the read cap, so a record
# admitted right at the write cap always stays tombstoneable — the F1 guarantee
# the headroom exists to provide. `_REMOVED_TIMESTAMP_HEADROOM_BYTES` is a
# generous fixed allowance for the `removed:` datetime line (its real width is
# ~45 bytes) so the check stays honest against formatting drift. Enforced at
# import so a future cap bump that would blow the budget fails loudly here
# rather than silently reintroducing the un-removable-record class.
_REMOVED_TIMESTAMP_HEADROOM_BYTES = 128

# The removal metadata's combined worst-case SERIALIZED size. Every lifecycle
# re-dump of an ACTIVE record must leave at least this much room below the
# read cap, or the record can be grown (by a verify / scope rename / origin
# backfill) to a size whose own tombstone re-dump no longer fits — the
# un-removable-record class. `_lifecycle_redump_cap` reserves it.
_REMOVAL_META_BUDGET_BYTES = (
    _MAX_REMOVED_REASON_BYTES
    + _MAX_REMOVED_SESSION_BYTES
    + _REMOVED_TIMESTAMP_HEADROOM_BYTES
)
assert _REMOVAL_META_BUDGET_BYTES <= frontmatter._MAINTENANCE_HEADROOM_BYTES, (
    "tombstone removal metadata worst case exceeds the maintenance headroom"
)


def _yaml_admission_cap() -> int:
    """Frontmatter-YAML ceiling for a CONTENT-ADMITTING write.

    The file axis has had an admission reservation since 3.14.1
    (`_MAX_WRITE_BYTES` = read cap minus maintenance headroom): a record
    the store newly ACCEPTS must leave room for its own removal metadata,
    or it is minted un-removable. The YAML axis had only the lifecycle
    band ceiling, on the reading that a first write cannot realistically
    approach 64 KiB of frontmatter.

    That reading missed `memory_update`, which admits content on the same
    default and can grow the frontmatter without touching the body. A
    single legal call — 64 links, each with a ~950-character `note`, both
    within their caps — landed a 65,556-byte record whose frontmatter sat
    79 bytes under `_MAX_YAML_BYTES`. `memory_remove` then failed forever
    ("even trimmed removal metadata does not fit"), and so did both
    escape hatches `handlers/remove.py` names: `memory_verify` is refused
    by the freeze arm of `_lifecycle_redump_yaml_cap`, and shortening the
    BODY does not help because the bloat is in the frontmatter. Only an
    undocumented `memory_update(links=[])` unwedged it.

    Reserving the budget at admission, exactly as the file axis does,
    means the state cannot be minted. A record already above the ceiling
    (legacy, or minted before this existed) is refused a content edit
    rather than frozen — the same trade `_MAX_WRITE_BYTES` already makes,
    and the lifecycle paths that must never freeze pass their own ceiling.
    """
    return frontmatter._MAX_YAML_BYTES - _REMOVAL_META_BUDGET_BYTES


def _lifecycle_redump_cap(current_size: int) -> int:
    """Size cap for a lifecycle re-dump (verify / scope rename / origin
    backfill) of an already-admitted active record, keyed on which band the
    record is ALREADY in. One shared choke point: every mutator that re-dumps
    an active record routes its cap through here, so no caller can re-open
    the grow-into-the-band seam on its own.

    - A sub-write-cap record caps at `_MAX_WRITE_BYTES`: growth into the
      reserved maintenance band is rejected outright, preserving the
      tombstone / rename / restore headroom a fresh admission guarantees.
    - A record already inside the band (a pre-3.14.1 file, or a restored
      band tombstone) caps at the read cap MINUS `_REMOVAL_META_BUDGET_BYTES`
      so it stays maintainable — verifiable (including a FIRST verify),
      renameable — while always leaving room for its own tombstone's removal
      metadata. The flat read-cap arm this replaces let a legal verify eat
      that budget and mint an un-removable record.
    - A record already ABOVE that ceiling (a legacy file written within the
      removal budget of the read cap) freezes at its current size: a re-dump
      may shrink or hold it, never grow it — every byte of growth comes
      straight out of what remains of its removal headroom.
    """
    if current_size <= frontmatter._MAX_WRITE_BYTES:
        return frontmatter._MAX_WRITE_BYTES
    band_ceiling = max(
        frontmatter._MAX_FILE_BYTES - _REMOVAL_META_BUDGET_BYTES,
        frontmatter._MAX_WRITE_BYTES,
    )
    return min(max(band_ceiling, current_size), frontmatter._MAX_FILE_BYTES)


def _lifecycle_redump_yaml_cap(current_yaml_size: int) -> int:
    """Frontmatter-YAML-axis twin of `_lifecycle_redump_cap`, keyed on the
    record's CURRENT serialized frontmatter size. `_frontmatter.dumps` enforces
    `_MAX_YAML_BYTES` on the frontmatter region unconditionally, independent of
    total file size, but — unlike the file axis — nothing reserved tombstone room
    below it: a legal `mark_verified` / `rename_scope` could grow the frontmatter
    to within `_REMOVED_TIMESTAMP_HEADROOM_BYTES` of the YAML cap, a band in which
    even the dual-axis adaptive trim (`tombstone`) cannot fit the `removed:` line,
    leaving the record un-removable. This caps the lifecycle re-dump so that band
    is reserved, mirroring the file-axis band ceiling.

    - A record whose frontmatter sits at or below the reserved ceiling
      (`_MAX_YAML_BYTES - _REMOVAL_META_BUDGET_BYTES`) caps AT that ceiling:
      growth is allowed up to it (a first attestation's `last_verified_at`, more
      `verified_paths`) but never past it, so the removal-metadata budget always
      survives.
    - A record whose frontmatter is ALREADY above the reserved ceiling (a
      legacy/hand-written file, or a record the pre-discipline code minted)
      freezes at its current size: a re-dump may shrink or hold it, never grow
      it — every byte of growth would come straight out of what remains of its
      removal headroom.

    The result is always `<= _MAX_YAML_BYTES`, so passing it to `dumps` can only
    bind tighter than the flat cap, never relax it.

    The YAML axis DOES have an admission reservation of its own — the
    `_yaml_admission_cap` above, added once `memory_update` turned out to be
    able to mint an un-removable record — and it is numerically this function's
    `reserved_ceiling`. The two differ only in what they do with a record whose
    frontmatter is ALREADY past that ceiling: admission REFUSES the content
    edit, while this freezes the record at its current size so a legal verify /
    rename still lands. There is still no third, sub-write-cap arm here, and
    that is a property of the axis rather than an oversight: the file axis needs
    one because it has two distinct ceilings — `_MAX_WRITE_BYTES` for admission,
    `_MAX_FILE_BYTES` for reads — with a maintenance band between them, so a
    sub-write-cap record has to be held out of that band; the YAML axis has a
    single flat cap with one reserved ceiling below it, which the band arm above
    already enforces.
    """
    reserved_ceiling = frontmatter._MAX_YAML_BYTES - _REMOVAL_META_BUDGET_BYTES
    return min(max(reserved_ceiling, current_yaml_size), frontmatter._MAX_YAML_BYTES)


def _serialized_meta_bytes(key: str, value: str) -> int:
    """Serialized (YAML) byte size of the `<key>: <value>` line.

    Mirrors how `_frontmatter.dumps` renders the value (`allow_unicode=True`,
    block style), so the bounds in `_cap_removed_reason` / `_cap_removed_session`
    reflect the value's real contribution to the tombstone file — escapes
    included. `_NoAliasDumper` only overrides alias emission, which is
    irrelevant for a single scalar, so plain `safe_dump` produces byte-identical
    output here."""
    return len(
        yaml.safe_dump(
            {key: value}, allow_unicode=True, default_flow_style=False
        ).encode("utf-8")
    )


def _serialized_reason_bytes(reason: str) -> int:
    """Serialized (YAML) byte size of the `removed_reason:` line for `reason`."""
    return _serialized_meta_bytes("removed_reason", reason)


def _serialized_session_bytes(session_id: str) -> int:
    """Serialized (YAML) byte size of the `removed_session:` line."""
    return _serialized_meta_bytes("removed_session", session_id)


def _serialized_frontmatter_bytes(metadata: dict[str, Any]) -> int:
    """Serialized (YAML) byte size of the whole frontmatter region, measured
    exactly as `_frontmatter.dumps` renders it — the axis `dumps` checks against
    `_MAX_YAML_BYTES`.

    `tombstone` uses this to compute its removal-metadata budget on the YAML
    axis, not just the file-size axis: `dumps` enforces the YAML cap on the
    frontmatter region UNCONDITIONALLY, independent of total file size, so a
    record whose frontmatter sits just under that cap (e.g. one grown by a legal
    `mark_verified` with dense `verified_paths`) must have its removal metadata
    trimmed on THAT axis or the tombstone re-dump raises the YAML cap and strands
    the record active (item 5).

    Mirrors `dumps`'s `yaml.dump(...).strip()` byte-for-byte — same
    `_NoAliasDumper`, same flags — so the measured pre-existing-key contribution
    matches what the re-dump will be bounded against (block-style YAML is
    additive across keys, so appending the removal keys adds their lines without
    changing the others'). Guards expansion first, exactly as `dumps` does, so a
    hostile aliased active record (a hand-edit / `sync pull`) is rejected here
    rather than materializing a multi-MB blob in the measurement dump."""
    frontmatter._guard_dump_expansion(metadata)
    return len(
        yaml.dump(
            metadata,
            Dumper=frontmatter._NoAliasDumper,
            default_flow_style=False,
            allow_unicode=True,
        )
        .strip()
        .encode("utf-8")
    )


def _cap_serialized_meta(value: str, *, key: str, max_bytes: int) -> str:
    """Return the longest codepoint-prefix of `value` whose SERIALIZED
    `<key>: <value>` line stays within `max_bytes`. Silently shortening an
    over-long or escape-inflated value beats failing the removal."""
    if _serialized_meta_bytes(key, value) <= max_bytes:
        return value
    # Binary-search the longest prefix (on codepoint boundaries) whose
    # serialized form still fits. Serialized size is non-decreasing in prefix
    # length, so the search is well-defined; the empty value always fits.
    lo, hi = 0, len(value)
    while lo < hi:
        mid = (lo + hi + 1) // 2
        if _serialized_meta_bytes(key, value[:mid]) <= max_bytes:
            lo = mid
        else:
            hi = mid - 1
    return value[:lo]


def _cap_removed_reason(reason: str) -> str:
    """Bound a removal reason so its SERIALIZED YAML contribution stays within
    `_MAX_REMOVED_REASON_BYTES`, so a near-write-cap record is always
    tombstoneable even when the reason is escape-heavy."""
    return _cap_serialized_meta(
        reason, key="removed_reason", max_bytes=_MAX_REMOVED_REASON_BYTES
    )


def _cap_removed_session(session_id: str) -> str:
    """Bound a `removed_session` id so its SERIALIZED YAML contribution stays
    within `_MAX_REMOVED_SESSION_BYTES` (item 7). Mirror of `_cap_removed_reason`
    on the sibling headroom field — together they provably fit the maintenance
    headroom so a near-write-cap record stays removable regardless of how
    escape-heavy the session id is."""
    return _cap_serialized_meta(
        session_id, key="removed_session", max_bytes=_MAX_REMOVED_SESSION_BYTES
    )


def _memory_metadata(memory: Memory) -> dict[str, object]:
    """Build the frontmatter mapping the store persists for `memory`.

    Extracted from `Store._write_path` so the lifecycle re-dump callers
    (`mark_verified`, `rename_scope`) can measure a record's CURRENT serialized
    frontmatter size — via `_serialized_frontmatter_bytes(_memory_metadata(...))`
    — with the exact same key set and ordering the re-dump will produce, without
    a second read of the file. The block-style YAML `dumps` emits is additive
    across keys, so this measurement is the faithful baseline for
    `_lifecycle_redump_yaml_cap`'s freeze arm.
    """
    meta: dict[str, object] = {
        # `schema_version` is the first key so it's visible at the top
        # of the file and unambiguously associated with the format
        # rather than the memory's content. Readers that don't know
        # this field default it to 1; readers that don't *recognize*
        # the value refuse to load the file.
        "schema_version": SCHEMA_VERSION,
        "id": memory.id,
        "created": memory.created,
        "updated": memory.updated,
        "scopes": list(memory.scopes),
        "confidence": memory.confidence.value,
        "source": memory.source.value,
    }
    # Origin is optional and only written when populated. We emit a
    # nested mapping with `exclude_none` so we never write
    # `origin: {cwd: null, repo: null, branch: null}` — that's noise.
    if memory.origin is not None:
        origin_dict = memory.origin.model_dump(mode="json", exclude_none=True)
        # The process-cwd `source` stays implicit on disk: it is the only
        # channel that existed before the field, so leaving it off keeps
        # a non-declaring client's file byte-identical to the pre-field
        # shape. A declared channel (`header`, `env`, `roots`) is
        # written, because that is the fact the field exists to keep.
        if origin_dict.get("source") == SOURCE_PROCESS_CWD:
            del origin_dict["source"]
        if origin_dict:
            meta["origin"] = origin_dict
    # `actor` is emitted only when the writing request declared or
    # attested something — the discipline the episode writer uses for
    # `swarm_id` — so a memory from a client that said nothing serializes
    # byte-identically to the 7.9.0 format.
    if memory.actor is not None:
        actor_dict = memory.actor.to_record()
        if actor_dict:
            meta["actor"] = actor_dict
    # `last_verified_at` is omitted from frontmatter when None — keeps
    # newly-written memories from carrying a `last_verified_at: null`
    # placeholder, which would be visual noise on every file. Once the
    # field is populated by `mark_verified`, the key is written.
    if memory.last_verified_at is not None:
        meta["last_verified_at"] = memory.last_verified_at
    # `category` is omitted when None (the legacy default — runtime
    # treats it as fact). Writing the key only when the caller
    # explicitly chose a category keeps fact memories visually
    # identical to legacy ones on disk.
    if memory.category is not None:
        meta["category"] = memory.category.value
    # Corroboration rollup is omitted while zero/None — same noise-floor
    # rationale as `last_verified_at`: a never-corroborated memory stays
    # byte-identical to the pre-field on-disk shape.
    if memory.corroborations:
        meta["corroborations"] = memory.corroborations
    if memory.last_corroborated is not None:
        meta["last_corroborated"] = memory.last_corroborated
    # The external-input label is omitted when absent, the same
    # absence-as-signal rule as the rollup above: a record written with
    # no outside input in its session is byte-identical to before.
    if memory.external_input is not None:
        meta["external_input"] = memory.external_input.model_dump(
            mode="json", exclude_none=True
        )
    # Verified-claims lists are omitted when empty — same noise-floor
    # rationale as `last_verified_at`. They populate as a unit on
    # the `memory_verify` event that captured them.
    if memory.verified_paths:
        meta["verified_paths"] = list(memory.verified_paths)
    if memory.verified_commits:
        meta["verified_commits"] = list(memory.verified_commits)
    if memory.verified_versions:
        meta["verified_versions"] = list(memory.verified_versions)
    if memory.verified_absent_paths:
        meta["verified_absent_paths"] = list(memory.verified_absent_paths)
    # Same unit: `claims` are declared at write or re-declared at verify,
    # and an empty list stays off disk like the other four.
    if memory.claims:
        meta["claims"] = list(memory.claims)
    # The stamp's anchor rides with the stamp: written when
    # `mark_verified` had a checkout to read, absent otherwise, and
    # cleared with `last_verified_at` on a body edit.
    if memory.verified_head:
        meta["verified_head"] = memory.verified_head
    # `links` is omitted when empty — same noise-floor rationale as
    # `verified_paths`. Each link is serialized as a plain dict
    # (`type` is the enum value, not the Python name) so a hand-
    # editing user can read and edit the frontmatter directly.
    if memory.links:
        meta["links"] = [
            {
                "type": link.type.value,
                "target_id": link.target_id,
                **({"note": link.note} if link.note is not None else {}),
            }
            for link in memory.links
        ]
    return meta


def _atomic_write_post(
    path: Path,
    post: frontmatter.Post,
    *,
    max_file_bytes: int = frontmatter._MAX_WRITE_BYTES,
    max_yaml_bytes: int = frontmatter._MAX_YAML_BYTES,
) -> str:
    """Atomic, durable, 0o600 write of a frontmatter Post to `path`.
    Returns the SHA-256 of the bytes written, the content evidence the
    index records beside the row (schema v9) so a later change to the
    file that no store path made is detectable.

    Serialises the Post to UTF-8 bytes and delegates to
    `atomic_write_bytes(..., mode_before_rename=0o600)`, which owns the
    tmp + fchmod-before-rename + fsync + rename + dir-fsync discipline and
    the orphan-tmp cleanup. The fchmod-before-rename keeps the file 0o600
    from the instant it appears at `path` — memory bodies are
    privacy-critical, so they must never be world-readable at the visible
    name even briefly (see `_fsutil.atomic_write_bytes` for the
    closed-window rationale and the platform/filesystem caveats).

    One definition of "durable private write" for every persistent write
    in the store: new memories, tombstones, restores, and rename_scope
    in-place edits all route through here.

    `max_file_bytes` is forwarded to `dumps` (see it): content-admitting
    writes use the default write cap (headroom reserved), while the
    lifecycle re-dump paths (`tombstone` / `rename_scope`) pass the full
    read cap so appending removal metadata to a near-cap record can't fail.

    `max_yaml_bytes` is likewise forwarded to `dumps`, and the reduced ceiling
    on that axis has TWO sources, not one. `_write_path` always passes one of
    them: `_yaml_admission_cap()`, its own default, for the writes that ADMIT
    content (`write` / `update` — which is why a FIRST write is subject to a
    reduced ceiling too), or `_lifecycle_redump_yaml_cap(current_yaml)` when a
    metadata-only re-dump caller (`mark_verified`, `record_corroboration`,
    `rename_scope`'s active branch) supplies it; `migrate`'s origin
    backfill/repair calls this helper directly with that same lifecycle
    ceiling. Both hold the write at `_MAX_YAML_BYTES` minus
    `_REMOVAL_META_BUDGET_BYTES` — the frontmatter-YAML mirror of the file
    axis's admission reservation and band ceiling respectively — the lifecycle
    one relaxing to the record's current frontmatter size when it already sits
    above that ceiling, so a legal verify still lands. The flat default here is
    therefore reached only by the callers that bypass `_write_path` and pass
    nothing — `tombstone` (whose removal metadata is adaptively trimmed to fit
    instead), `restore`, and `rename_scope`'s tombstone branch.
    """
    data = frontmatter.dumps(
        post, max_file_bytes=max_file_bytes, max_yaml_bytes=max_yaml_bytes
    ).encode("utf-8")
    atomic_write_bytes(path, data, mode_before_rename=0o600)
    return hashlib.sha256(data).hexdigest()


def _as_dt(value: object) -> datetime:
    """Coerce a frontmatter value to an aware datetime.

    Three branches normalise to UTC-aware. The `datetime` branch covers
    PyYAML's native timestamp parsing (unquoted ISO strings round-trip
    as `datetime` objects, which may be naive when no offset was
    written); the bare-`date` branch covers a YAML *date-only* scalar
    (`created: 2025-01-01`), which PyYAML parses as a `datetime.date`
    (NOT a `datetime`, NOT a `str`); the `str` branch covers any value
    YAML preserved as a quoted string. Without coercion in the `str`
    branch a hand-edited file with `last_verified_at: "2025-01-01T10:00:00"`
    (quoted, no offset) loaded as a naive datetime, then crashed
    downstream on the first comparison against an aware `now` — surfaced
    by the audit on `health.compute_health`'s verification-debt partition.

    The bare-`date` branch closes a silent-data-loss path: before it
    existed, a date-only `created`/`updated` fell through to the
    `ValueError` below, which `_load_path`'s caller (`load_all`,
    `load_one`) catches and SKIPS — the whole memory vanished from
    every read surface with no warning. `datetime` IS a subclass of
    `date`, so the `datetime` check above must come first; this branch
    only fires for a *pure* date (midnight UTC is the natural lift).
    """
    if isinstance(value, datetime):
        if value.tzinfo is None:
            return value.replace(tzinfo=timezone.utc)
        return value
    # `datetime` is a subclass of `date`, so this must come AFTER the
    # `datetime` check — it catches only a bare YAML date scalar.
    if isinstance(value, date):
        return datetime(value.year, value.month, value.day, tzinfo=timezone.utc)
    if isinstance(value, str):
        # Allow trailing 'Z'.
        s = value.replace("Z", "+00:00")
        dt = datetime.fromisoformat(s)
        if dt.tzinfo is None:
            dt = dt.replace(tzinfo=timezone.utc)
        return dt
    raise ValueError(f"cannot parse datetime from {value!r}")


def _scope_intersect(memory_scopes: list[str], filter_scopes: list[str]) -> bool:
    """True if memory has at least one of the requested scopes."""
    return bool(set(memory_scopes) & set(filter_scopes))


def _id_still_at_path(path: Path, memory_id: str) -> bool:
    """Re-verify under-lock that `path` still carries a memory with
    `memory_id` in its frontmatter.

    Cheap recheck callers use after acquiring `_locked(path)` to
    detect a concurrent `tombstone()` (or `rename_scope`, or any
    other mutator that moves the file) that landed between
    `_find_path_for_id` and the lock acquisition. Returns False when
    the file vanished, when the frontmatter can't be parsed, or when
    the id no longer matches — any of which means the path no longer
    represents the same logical memory and the in-flight write must
    not proceed (it would resurrect a tombstoned memory by recreating
    an active file at the original path, orphaning the tombstone).

    Defensive against IO failures — a transient unreadable file is
    treated the same as a vanished one. Callers raise
    `MemoryNotFoundError` on False.
    """
    try:
        post = frontmatter.load(path)
    except (FileNotFoundError, ValueError, KeyError, OSError):
        return False
    return post.metadata.get("id") == memory_id


def _load_commit_sha(value: object) -> str | None:
    """A frontmatter `verified_head`, or None unless it is a full commit
    hash. The read side hands the value to git as a revision, so a
    branch name, an abbreviation or an option-shaped string is dropped
    on read rather than passed through; the record then reads as
    verified without an anchor, which the drift leg handles."""
    if not isinstance(value, str):
        return None
    candidate = value.strip().lower()
    return candidate if is_full_commit_sha(candidate) else None


def _load_external_input(value: object) -> ExternalInput | None:
    """The `external_input` frontmatter block, or None. A malformed block
    loads as a label with no tools rather than as no label: the label
    withholds, so a hand-edit that breaks it must not lift it."""
    if value is None:
        return None
    if isinstance(value, dict):
        try:
            return ExternalInput.model_validate(value)
        except ValueError:
            pass
    return ExternalInput()


def _load_str_list(value: object) -> list[str]:
    """Coerce a frontmatter value to a list[str].

    Accepts None (legacy entry, no field) and missing keys via the
    `meta.get(...)` callsite, returning the empty list. Any non-list
    or non-string element is silently dropped — defensive against a
    hand-edited file that put `~` or a YAML alias in there. The
    write path emits well-formed lists; this is the symmetric "be
    liberal in what we read" policy.
    """
    if not isinstance(value, list):
        return []
    return [str(item) for item in value if isinstance(item, (str, int, float))]


def _coerce_scopes(value: object) -> list[str]:
    """Coerce a frontmatter `scopes` value to a scope list the way the store
    readers resolve it, so the migrator and the store agree on which scopes a
    record carries.

    Shapes, matching the previous `list(meta["scopes"])` resolution:

    - **list** → passthrough (elements as-is; the model validator rejects any
      non-string element, exactly as `list(meta["scopes"])` did).
    - **dict / set** → its keys / elements. A hand-edited or torn `scopes:
      {a: 1}` or a YAML `!!set` resolves under `list(...)` to the real scope
      list, so we must too.
    - **scalar string** → single-element list `[value]` (NOT `list("abc")`,
      which the raw `list(...)` exploded into per-character scopes).
    - **anything else** (int, float, None, …) → `[]` (unroutable; the model
      rejects an empty `scopes`, so a memory-file parse still skips it).

    Deliberately NOT `_load_str_list`, which returns `[]` for a dict or set:
    that made the migrator see no scopes where the store (`list(meta["scopes"])`)
    saw the real list, so a dict/set-shaped `scopes` never matched a
    `scope_repo_map` entry and the file was silently stamped with the wrong repo
    (F4). One shared coercion keeps "which scopes the store sees" identical to
    "which scopes the migrator routes by"."""
    if isinstance(value, list):
        return list(value)
    if isinstance(value, (dict, set, frozenset)):
        return list(value)
    if isinstance(value, str):
        return [value]
    return []
