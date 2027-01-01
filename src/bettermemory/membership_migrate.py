"""The migration of design 8.6: the membership tables built from the
store's own records, with no manual step (RS-F6, decisions D4 and D5).

Every memory (active or removed) and every episode without a home row gets
exactly one, written through ``Store.put_membership("home", ...)``: no
memory, tombstone or episode row is rewritten and the origin columns stay
as they are (design 1, 8.5). What decides a home is read from the records
themselves: their origin columns, the commits their verifications
recorded (``verified_head``, the root's own HEAD; ``verified_commits``,
what a record cites; full ids or abbreviated ones, which a repository
resolves to the one object they name, decision B19), and the log's history
of their roots.

Each distinct recorded root (``origin.worktree_root``) is probed once and
read-only: `location.capture` with the token write off and no cache.

- live: the path is a repository's top level, or a folder with a project
  file. The ladder resolves it (`Membership.resolve`, design 3.2), which
  registers the checkout on this machine with its object, its token if it
  has one, HEAD, remotes and view; the commits its records recorded that
  it holds become witnesses of its project. A repository can stand where
  another one was: its records are the ones it can have written, by their
  remote and their commits (`_told_apart`), and the rest are placed as the
  records of a root that was replaced, never in it.
- otherwise (gone, replaced by something else, or unreachable), the first
  rule that answers: a prior view of a live checkout when the log shows
  its records re-homed there (``rehome``); a checkout of the one live
  project holding its records' verified heads, remotes compatible
  (``lineage``); of the one holding their cited commits under the same
  folder name (``lineage_cited+same_name``); of the one at its address, the
  main remote's alone, when no other compatible project holds a commit it
  recorded (``remote``); else a project of its own with
  no live checkout (``none``, or ``ambiguous`` when several live projects
  hold its verified heads), or the one another folder of that address left
  (``remote_no_live_checkout``), whose verified heads that no live
  project holds and remotes become its evidence. Such a project whose
  recorded commits a live checkout partly holds, or whose address one names
  as another remote, becomes a durable ``legacy`` question
  (line L6) in the live checkout holding the most of them (D5), and one in
  each project that names the address, so it is asked where it can be
  answered.

A record with no root follows its remote: the one live project at that
address, else the one project carrying it with no live checkout (decided
in this run or an earlier one), else the first minted of several carriers
(``remote_ambiguous``), and only when no project carries the key a project
minted for it, named after the repository, so no key is carried by two
projects the migration minted; a remote-less one whose cwd lies inside a recorded root is homed to that root's checkout
(D4, ``cwd_in_root``), unless the ladder places that cwd in a part or a
sub-project of the root's project, as a session there resolves: the most
specific project wins (``cwd``, ENG-212); one whose cwd is in a live
repository or folder project takes that checkout's resolution (``cwd``);
the rest were written outside any repository and any project file and
are ``global``.

Nothing is written into any repository: the capture writes no token, and
a checkout gets its token at its next sighting, in its caller's own
namespace (design 1.1). The run is one store transaction ending in one
``membership_migrated`` row with its counts and its per-root decisions;
a dry run is the same transaction rolled back. A later run homes only the
records without a home (those an earlier build wrote meanwhile, design
8.12) by the same rules: a root an earlier run decided that is not live
now keeps that decision, a live root is resolved again.
"""

from __future__ import annotations

import contextlib
import dataclasses
import hashlib
import json
import os
from collections import Counter, defaultdict
from collections.abc import (
    Callable,
    Collection,
    Iterable,
    Iterator,
    Mapping,
    Sequence,
)
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import TYPE_CHECKING, Any

from . import location
from . import membership as mb
from ._location_probe import path_gone
from ._printable import quoted
from .membership_lines import _named
from .membership_migrate_leaves import (
    GONE,
    LIVE,
    REPLACED,
    UNREACHABLE,
    _basename,
    _commit_sets,
    _Decision,
    _held_anywhere,
    _held_counts,
    _id_order,
    _inside,
    _json_list,
    _Live,
    _live_at,
    _move_targets,
    _norm,
    _origin,
    _Probe,
    _Record,
    _remote_keys,
    _repository_name,
    _shas,
    _text,
    _by_repository,
    _made_at,
    _same_name,
    _told_apart,
)
from .membership_records import _FULL_SHA, DIFFERENT
from .models import utcnow
from .store import Store
from .time_utils import isoformat_utc

if TYPE_CHECKING:
    from .config import Config
    from .machine import MachineIdentity

#: Every home rule the migration writes starts with this.
RULE_PREFIX = "migration:"
#: The reason of the migration's ``legacy`` questions (design 8.6, D5).
LEGACY_REASON = mb.LEGACY_NO_LIVE_CHECKOUT
#: The rules of the roots whose records no live project took.
_APART = ("none", "ambiguous", "remote_no_live_checkout")
#: The membership row the run ends with (design 8.10).
MIGRATED = "membership_migrated"

_RECORD_TABLES = (
    ("memories", "memory"),
    ("tombstones", "memory"),
    ("episodes", "episode"),
)
_RECORD_KINDS = (
    "memory_put",
    "memory_delete",
    "tombstone_put",
    "tombstone_delete",
    "episode_put",
    "episode_delete",
)
#: How long `_Run._probe` waits for a recorded path: a liveness read's
#: bound (`location_git.PROBE_BUDGET`) and the fetch of an evicted HEAD or
#: config the capture may make within it (`location_git.FETCH_BUDGET`).
_PROBE_BUDGET = location.PROBE_BUDGET + location.FETCH_BUDGET
#: Probes `_Run.prefetch` runs at once, as `Membership.prefetch_liveness`.
_PROBE_WORKERS = 8


# ---------------------------------------------------------------------------
# The report
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class RootDecision:
    """One recorded root: what the probe found there, the project and
    checkout its records were homed to, the rule, and the records homed.
    ``recorded`` is the number of commits its records recorded and
    ``held`` what each live checkout holds of them (gone roots)."""

    path: str
    state: str
    project: str
    project_name: str
    checkout: str | None
    rule: str
    memories: int
    episodes: int
    tombstones: int
    recorded: int = 0
    held: Mapping[str, int] = field(default_factory=dict)


@dataclass(frozen=True)
class RootlessHome:
    """A record with no recorded root homed by its cwd: inside a recorded
    root (``cwd_in_root``, D4) or in a live checkout found there now
    (``cwd``), a part's or a sub-project's inside a recorded root among
    them (ENG-212). ``root`` is that root or checkout path. A record
    homed by a remote key several projects carry (``remote_ambiguous``)
    is listed too: ``root`` names the key and ``carriers`` the projects
    carrying it, the one it was homed in first."""

    record: str
    kind: str
    cwd: str
    root: str
    project: str
    checkout: str | None
    rule: str
    carriers: tuple[str, ...] = ()


@dataclass(frozen=True)
class LegacyQuestion:
    """A ``legacy`` question the run opened (line L6)."""

    proposal: str
    checkout: str
    at: str
    legacy_project: str
    root: str
    line: str


@dataclass(frozen=True)
class MigrationTotals:
    """The rows the run wrote (table rows added, log rows appended) and
    the record rows it rewrote, which is 0 (M1)."""

    projects: int = 0
    checkouts: int = 0
    views: int = 0
    memory_homes: int = 0
    tombstone_homes: int = 0
    episode_homes: int = 0
    witnesses: int = 0
    proposals: int = 0
    log_rows: int = 0
    memories_rewritten: int = 0
    tombstones_rewritten: int = 0
    episodes_rewritten: int = 0

    def to_dict(self) -> dict[str, int]:
        return dataclasses.asdict(self)


@dataclass(frozen=True)
class MigrationReport:
    """What a run did, or with ``dry_run`` what it would do: ``kept`` says
    whether the transaction was committed or rolled back. ``remint`` names
    the checkouts whose token the ladder found superseded by history at the
    probe (design 3.3, ``token_superseded``): the run writes no token, so
    each is listed, here and in the ``membership_migrated`` row, as due a
    token of its own at its next sighting."""

    dry_run: bool
    kept: str
    machine: str
    roots: tuple[RootDecision, ...] = ()
    rootless: tuple[RootlessHome, ...] = ()
    proposals: tuple[LegacyQuestion, ...] = ()
    totals: MigrationTotals = field(default_factory=MigrationTotals)
    homes_by_rule: Mapping[str, int] = field(default_factory=dict)
    remint: tuple[str, ...] = ()

    @property
    def homed(self) -> int:
        t = self.totals
        return t.memory_homes + t.tombstone_homes + t.episode_homes

    def to_dict(self) -> dict[str, Any]:
        return {
            "dry_run": self.dry_run,
            "kept": self.kept,
            "machine": self.machine,
            "roots": [dataclasses.asdict(r) for r in self.roots],
            "rootless": [dataclasses.asdict(r) for r in self.rootless],
            "proposals": [dataclasses.asdict(p) for p in self.proposals],
            "totals": self.totals.to_dict(),
            "homes_by_rule": dict(self.homes_by_rule),
            "remint": list(self.remint),
        }

    def lines(self) -> list[str]:
        """The report as `bettermemory membership migrate` prints it: a
        path and a project's name, which a folder chose, quoted as the
        membership lines quote them (`history.quoted`, ENG-193)."""
        head = "bettermemory membership migrate"
        out = [
            f"{head} (dry run: {self.kept})" if self.dry_run else f"{head}: {self.kept}"
        ]
        out.append(f"roots ({len(self.roots)}):")
        for r in self.roots:
            where = f"checkout {r.checkout}" if r.checkout else "no checkout"
            held = (
                "; held of its "
                + str(r.recorded)
                + " recorded commits: "
                + ", ".join(f"{k} {n}" for k, n in sorted(r.held.items()))
                if r.held
                else ""
            )
            out.append(
                f"  {quoted(r.path)}: {r.state}, project "
                f"{_named(r.project_name, r.project)}, "
                f"{where}, rule {r.rule}; {r.memories} memories, {r.episodes} "
                f"episodes, {r.tombstones} removed memories homed{held}"
            )
        out.append(f"legacy questions opened ({len(self.proposals)}):")
        for p in self.proposals:
            out.append(
                f"  {p.proposal} in checkout {p.checkout} at {quoted(p.at)}: {p.line}"
            )
        out.append(
            "records with no root homed by their cwd, or by a remote several "
            f"projects carry ({len(self.rootless)}):"
        )
        for x in self.rootless:
            where = f"checkout {x.checkout}" if x.checkout else "no checkout"
            carried = f"; carried by {', '.join(x.carriers)}" if x.carriers else ""
            out.append(
                f"  {x.record} ({x.kind}) at {quoted(x.cwd)}: in {quoted(x.root)}, "
                "project "
                f"{x.project}, {where}, rule {x.rule}{carried}"
            )
        t = self.totals
        out.append(
            f"totals: {t.projects} projects, {t.checkouts} checkouts, {t.views} views, "
            f"{t.memory_homes} memory homes, {t.tombstone_homes} removed-memory homes, "
            f"{t.episode_homes} episode homes, {t.witnesses} witnesses, "
            f"{t.proposals} questions, {t.log_rows} log rows"
        )
        out.append(
            f"rows rewritten: {t.memories_rewritten} memories, "
            f"{t.tombstones_rewritten} removed memories, {t.episodes_rewritten} episodes"
        )
        out.append("homes by rule:")
        for rule, n in sorted(self.homes_by_rule.items()):
            out.append(f"  {rule}: {n}")
        if self.remint:
            out.append(f"tokens due at the next sighting ({len(self.remint)}):")
        for k in self.remint:
            out.append(
                f"  checkout {k}: carries the token of another line (history "
                "disagrees); the migration writes no token"
            )
        return out


# ---------------------------------------------------------------------------
# Entry points
# ---------------------------------------------------------------------------


class _RolledBack(Exception):
    """Raised inside a dry run's transaction to roll it back."""


def unhomed(store: Store) -> bool:
    """Whether any memory, removed memory or episode has no home row: each
    record table read against the homes index, stopping at the first
    record without one."""
    conn = store.conn
    for table, _kind in _RECORD_TABLES:
        found = conn.execute(
            f"SELECT 1 FROM {table} t WHERE NOT EXISTS "
            "(SELECT 1 FROM homes h WHERE h.record_id = t.id) LIMIT 1"
        ).fetchone()
        if found is not None:
            return True
    return False


def migrate(
    store: Store,
    identity: MachineIdentity,
    *,
    dry_run: bool = False,
    now: Callable[[], datetime] = utcnow,
    write_token: bool = True,
    strict: bool = False,
) -> MigrationReport:
    """Home every record without a home (design 8.6), in one transaction,
    ending in one ``membership_migrated`` row. With `dry_run` the
    transaction is rolled back after the report is made, so the store is
    as it was and the report shows what a run writes. `write_token` and
    `strict` are the ``[membership]`` switches: whether the next sighting
    writes a checkout token (a probe never does), and the A3 switch the
    ladder resolves live roots under. Idempotent: a store with every
    record homed is not written and the report counts 0."""
    if dry_run and store.in_batch:
        raise RuntimeError("a dry run needs a transaction of its own")
    if not unhomed(store):
        return MigrationReport(
            dry_run=dry_run, kept="nothing to home", machine=identity.id
        )
    run = _Run(store, identity, now=now, write_token=write_token, strict=strict)
    with run.model.liveness_held():
        if store.in_batch:
            # The caller's own transaction (no entry point's): its write
            # lock is held already, so nothing is read first, and the run
            # compares a declared folder as stored (`Membership.resolve`).
            return run.run(dry_run=False)
        # What the run reads of the disk is read first, bounded, outside the
        # transaction, and enters it as values (ENG-156).
        run.prefetch()
        if not dry_run:
            with store.batch():
                return run.run(dry_run=False)
        made: list[MigrationReport] = []
        try:
            with store.batch():
                made.append(run.run(dry_run=True))
                raise _RolledBack
        except _RolledBack:
            pass
        return made[0]


def run_command(*, dry_run: bool) -> None:
    """`bettermemory membership migrate [--dry-run]`: the run over this
    process's store and machine, its report printed. The store is opened
    directly, not through the CLI's context, so a dry run is never
    preceded by the run at open. Exits 2 when there is no store, when
    the store file is inside a backup bundle (`backup.bundle_refusal`):
    the run writes, and would change the bundle's snapshot, and when the
    store's key file is there and cannot be read: the owner's open
    refuses to rekey over it, and the command says so in one line
    (`cli._common.exit_if_key_unreadable`)."""
    import sys

    from .backup import bundle_refusal
    from .cli._common import exit_if_key_unreadable
    from .config import STORE_FILENAME, load_config
    from .history import printable
    from .store_keys import StoreKeylessError

    config = load_config(create=not dry_run)
    path = config.resolved_directory() / STORE_FILENAME
    if not path.is_file():
        sys.stderr.write(f"bettermemory: no bettermemory 9 store at {path}\n")
        raise SystemExit(2)
    refusal = bundle_refusal(path)
    if refusal is not None:
        sys.stderr.write(f"bettermemory: {refusal}\n")
        raise SystemExit(2)
    # The migration writes, from the owner's process: a store whose key
    # moved is rekeyed here as `open_or_create` would. A dry run leaves the
    # key and the log as they are, and says so when it cannot do without.
    with exit_if_key_unreadable(exit_code=2):
        store = Store.open(path, allow_rekey=not dry_run)
    try:
        report = migrate(
            store,
            location.process_machine(),
            dry_run=dry_run,
            write_token=config.membership.write_token,
            strict=config.membership.strict,
        )
    except StoreKeylessError as exc:
        sys.stderr.write(f"bettermemory: {printable(str(exc))}\n")
        raise SystemExit(2) from None
    finally:
        store.close()
    for line in report.lines():
        print(line)


def settle_at_open(store: Store, identity: MachineIdentity) -> list[str]:
    """The settle pass at an open (design 8.6): every open legacy question
    whose evidence decides nothing is closed as separate
    (`Membership.settle_legacy_questions`), so a store a candidate before
    9.0.0rc6 opened such questions in asks no one. Returns the ids
    closed; nothing when no such question is open, which is one read."""
    if not store.membership_rows("proposals", where={"state": mb.OPEN}):
        return []
    model = mb.Membership.open(store, identity)
    return [pr.id for pr in model.settle_legacy_questions()]


def ensure_migrated(
    store: Store, identity: MachineIdentity, *, config: Config
) -> MigrationReport | None:
    """The run-at-open hook (design 8.6): migrate when any record has no
    home (a first open of an upgraded store, or a re-upgrade after a
    rollback, design 8.12), else nothing. Returns the report of a run
    that homed records, None otherwise."""
    if not unhomed(store):
        return None
    report = migrate(
        store,
        identity,
        write_token=config.membership.write_token,
        strict=config.membership.strict,
    )
    return report if report.homed else None


# ---------------------------------------------------------------------------
# The run
# ---------------------------------------------------------------------------


class _Run:
    """One migration over one store, inside the caller's transaction."""

    def __init__(
        self,
        store: Store,
        identity: MachineIdentity,
        *,
        now: Callable[[], datetime],
        write_token: bool,
        strict: bool,
    ) -> None:
        self.store = store
        self.identity = identity
        self.machine = identity.id
        self.now = now
        self.write_token = write_token
        self.strict = strict
        self.model = mb.Membership(store, identity.id, now=now)
        self.stamp = isoformat_utc(now().astimezone(timezone.utc))
        self.decided: dict[str, _Decision] = {}
        #: Where another repository's records were told apart from those of
        #: the one at their root now, or of one another: where each one's
        #: went and how many, the newest first; the one there now, or else the
        #: newest, is in `decided`.
        self.apart: dict[str, list[tuple[_Decision, Counter[str]]]] = {}
        self.live: dict[str, _Live] = {}
        #: The project with no live checkout at each address (`_left`).
        self.left: dict[str, str] | None = None
        self.away: dict[str, list[tuple[str, frozenset[str]]]] | None = None
        #: The projects of records that name an address and no folder, with it.
        self.folderless: dict[str, str] = {}
        self.removed: set[str] | None = None
        self.live_complete = False
        self.remint: list[str] = []
        self.rootless: list[RootlessHome] = []
        self.questions: list[LegacyQuestion] = []
        self.homes_by_rule: Counter[str] = Counter()
        self.homed: Counter[str] = Counter()
        self.per_root: dict[str, Counter[str]] = defaultdict(Counter)
        self.resolved_cwd: dict[str, mb.Resolution | None] = {}
        #: `_finer_at`'s answer by cwd and the home D4 found for it.
        self.finer: dict[tuple[str, str, str | None], mb.Resolution | None] = {}
        #: A view a resolution D4 passed over registered, by its path and
        #: checkout: the D4 home it replaced, and the root of the location
        #: passed over (`_d4_home`).
        self.passed_over: dict[
            tuple[str, str | None], tuple[tuple[str, str, str | None], str | None]
        ] = {}
        #: Each path's probe, by path and whether it is to be a top level:
        #: read once per run (`_probe`), most of them before its transaction
        #: (`prefetch`).
        self.probed: dict[tuple[str, bool], _Probe] = {}

    # -- rows --------------------------------------------------------------

    def _put(self, kind: str, row: Mapping[str, Any]) -> None:
        self.store.put_membership(kind, row)
        if kind == "project":
            # The model reads the projects once; this write is not its own.
            self.model._projects = None

    def _event(self, kind: str, /, **payload: Any) -> None:
        self.store.record_membership(kind, payload)

    def _count(self, table: str) -> int:
        if table == "project_witnesses":
            # The witnesses as the model reads them: a row an import before
            # 9.0.0rc14 wrote abbreviated reads as absent (ENG-193).
            return len(self.model.witness_commits())
        row = self.store.conn.execute(f"SELECT COUNT(*) FROM {table}").fetchone()
        return int(row[0])

    def _last_seq(self) -> int:
        row = self.store.conn.execute("SELECT MAX(seq) FROM log").fetchone()
        return int(row[0] or 0)

    def _digest(self, table: str) -> str:
        h = hashlib.sha256()
        for row in self.store.conn.execute(f"SELECT * FROM {table} ORDER BY rowid"):
            h.update(repr(tuple(row)).encode("utf-8"))
            h.update(b"\n")
        return h.hexdigest()

    def _name(self, project: str) -> str:
        if project == mb.GLOBAL:
            return mb.GLOBAL
        try:
            return self.model.project(self.model.canonical(project) or project).name
        except KeyError:
            return project

    def _canon(self, project: str) -> str:
        return self.model.canonical(project) or project

    # -- reading the records -----------------------------------------------

    def _unhomed(self) -> list[_Record]:
        out: list[_Record] = []
        conn = self.store.conn
        for table, kind in _RECORD_TABLES:
            if kind == "memory":
                columns = "id, origin_json, created, updated, verified_head, verified_commits_json"
            else:
                columns = "id, origin_json, created, created, NULL, NULL"
            for row in conn.execute(
                f"SELECT {columns} FROM {table} t WHERE NOT EXISTS "
                "(SELECT 1 FROM homes h WHERE h.record_id = t.id) ORDER BY rowid"
            ):
                rec = _Record(
                    id=str(row[0]),
                    kind=kind,
                    table=table,
                    origin=_origin(row[1]),
                    first=str(row[2]),
                    last=str(row[3]),
                )
                rec.strong |= _shas([row[4]])
                rec.weak |= _shas(_json_list(row[5]))
                out.append(rec)
        return out

    def _evidence(self, records: Sequence[_Record]) -> None:
        """The commits each memory's verifications recorded beyond its own
        row: the verifications table and the log's ``verify`` rows."""
        mine = {r.id: r for r in records if r.kind == "memory"}
        if not mine:
            return
        conn = self.store.conn
        for memory_id, head, commits in conn.execute(
            "SELECT memory_id, verified_head, verified_commits_json FROM verifications"
        ):
            rec = mine.get(str(memory_id))
            if rec is not None:
                rec.strong |= _shas([head])
                rec.weak |= _shas(_json_list(commits))
        for memory_id, head, commits in conn.execute(
            "SELECT json_extract(payload, '$.id'), json_extract(payload, "
            "'$.verified_head'), json_extract(payload, '$.verified_commits') "
            "FROM log WHERE kind = 'verify'"
        ):
            rec = mine.get(str(memory_id))
            if rec is not None:
                rec.strong |= _shas([head])
                rec.weak |= _shas(_json_list(commits))

    def _moves(self) -> Counter[tuple[str, str]]:
        """Recorded re-homes: each memory's root as its ``memory_put`` rows
        carried it, one count per change from one root to another."""
        roots: dict[str, list[str | None]] = defaultdict(list)
        for memory_id, root in self.store.conn.execute(
            "SELECT json_extract(payload, '$.memory.id'), json_extract(payload, "
            "'$.memory.origin.worktree_root') FROM log WHERE kind = 'memory_put' "
            "ORDER BY seq"
        ):
            if isinstance(memory_id, str):
                roots[memory_id].append(
                    _norm(root) if isinstance(root, str) and root else None
                )
        moves: Counter[tuple[str, str]] = Counter()
        for seq in roots.values():
            for a, b in zip(seq, seq[1:]):
                if a and b and a != b:
                    moves[(a, b)] += 1
        return moves

    def _prior(self) -> dict[str, dict[str, Any]]:
        """The decisions earlier runs on this machine recorded per root, the
        newest of each."""
        return dict(self._decisions())

    def _decisions(self) -> list[tuple[str, dict[str, Any]]]:
        """Every decision earlier runs on this machine recorded, by root, the
        oldest first."""
        out: list[tuple[str, dict[str, Any]]] = []
        for row in self.store.membership_log([MIGRATED]):
            try:
                payload = json.loads(row.payload)
            except ValueError:
                continue
            if not isinstance(payload, dict) or payload.get("machine") != self.machine:
                continue
            for d in payload.get("roots") or ():
                if isinstance(d, dict) and isinstance(d.get("path"), str):
                    out.append((_norm(d["path"]), d))
        return out

    def _known_view(self, path: str) -> mb.Checkout | None:
        """The newest checkout seen at `path` on this machine."""
        return next(self._seen_at(path), None)

    def _seen_at(self, path: str) -> Iterator[mb.Checkout]:
        """The checkouts seen at `path` on this machine, the newest first, an
        unresolved one passed over."""
        orders = sorted(
            (
                (int(v["seen_order"]), str(v["checkout"]))
                for v in self.store.membership_rows(
                    "checkout_views",
                    where={"machine": self.machine, "path": _norm(path)},
                )
            ),
            reverse=True,
        )
        for _order, kid in orders:
            seen = self.model.checkout(kid)
            if seen.kind != mb.UNRESOLVED:
                yield seen

    # -- probing -----------------------------------------------------------

    def prefetch(self) -> None:
        """Read the paths the run reads before its transaction (ENG-156),
        each read bounded (`_probe`, `location.path_liveness`,
        `location_git.bounded_reads`), and the transaction reads the values:
        the probe of every recorded root and of every rootless record's cwd,
        in parallel; then the liveness of the views the ladder reads for
        those found live and of this machine's checkouts
        (`Membership.prefetch_liveness`) and, side by side with it, the
        folders of the declarations that bound the live ones' project files,
        in the spelling a view records (`Membership.prefetch_declared`,
        ENG-204), which a store written before 9.0.0rc14 may hold as a
        symbolic link or a junction spelled them; then the probe of each of
        those checkouts found live (`_live_set`). So a hung mount costs one
        probe's budget (`_PROBE_BUDGET`) here for each `_PROBE_WORKERS` of
        the recorded roots and cwds on it, and one `PROBE_BUDGET` more for
        each `location_reads.READ_SLOTS` of its other views and declared
        folders, read side by side, all without the store's write lock: a
        path whose read hung answers every later read at once. A path the
        run reads that is not read here is read in the transaction, bounded
        the same way, but a declared folder: the ladder reads none there,
        and compares one not read here as stored. The repositories' objects
        (`_live_root`, `_gone_root`) are read in the transaction."""
        try:
            records = self._unhomed()
            roots = {
                _norm(root)
                for rec in records
                if (root := _text(rec.origin, "worktree_root")) is not None
            }
            cwds = {
                _norm(cwd)
                for rec in records
                if _text(rec.origin, "worktree_root") is None
                and (cwd := _text(rec.origin, "cwd")) is not None
            }
            jobs = [(r, True) for r in sorted(roots)] + [
                (c, False) for c in sorted(cwds)
            ]
            self._probe_all(jobs)
            plan: list[tuple[mb.Checkout, mb.View]] = []
            found: list[mb.Location] = []
            for path, at_root in jobs:
                probe = self.probed.get((path, at_root))
                if probe is not None and probe.state == LIVE and probe.capture:
                    found.append(self._location(probe.capture))
                    plan.extend(self.model._liveness_plan(found[-1]))
            mine = [
                k
                for k in self.model.checkouts()
                if k.machine == self.machine
                and k.kind in (mb.PRIMARY, mb.LINKED)
                and not k.legacy
            ]
            plan.extend((k, v) for k in mine for v in k.views_on(self.machine))
            self.model.prefetch_declared(
                found, beside=lambda: self.model.prefetch_liveness(plan)
            )
            live = [self.model.live_view(k) for k in mine]
            self._probe_all([(p, True) for p in live if p is not None])
        except Exception:  # noqa: BLE001 - the transaction reads what is missing
            return

    def _probe_all(self, jobs: Sequence[tuple[str, bool]]) -> None:
        """`_probe` of each (path, at_root) not probed yet, in parallel."""
        todo = list(
            dict.fromkeys(
                (_norm(p), at_root)
                for p, at_root in jobs
                if (_norm(p), at_root) not in self.probed
            )
        )
        if not todo:
            return
        with ThreadPoolExecutor(
            max_workers=min(_PROBE_WORKERS, len(todo)),
            thread_name_prefix="bettermemory-migration-probe",
        ) as pool:
            for _ in pool.map(lambda job: self._probe(job[0], at_root=job[1]), todo):
                pass

    def _probe(self, path: str, *, at_root: bool) -> _Probe:
        """What `path` holds now (`_read_probe`), read once per run and
        bounded by `_PROBE_BUDGET` (`location_git.bounded_read`, ENG-156): a
        path that does not answer in time (a hung network mount) is
        UNREACHABLE, unknown and never gone, and a path whose read is still
        in flight past the bound answers so at once."""
        key = (_norm(path), at_root)
        hit = self.probed.get(key)
        if hit is None:
            got = location.bounded_read(
                key[0],
                ("migration_probe", at_root),
                lambda: self._read_probe(path, at_root=at_root),
                _PROBE_BUDGET,
            )
            hit = _Probe(UNREACHABLE) if got is location.UNANSWERED else got
            self.probed[key] = hit
        return hit

    def _read_probe(self, path: str, *, at_root: bool) -> _Probe:
        """What `path` holds now, read without writing: LIVE when it is a
        repository (with `at_root`, one whose top level it is) or a folder
        project; GONE when the OS answered that nothing is there
        (`path_gone`, as the location probe reads it: a symbolic link cycle
        and a name too long for this system too); UNREACHABLE when the OS
        could not say, a share that does not answer among them, or HEAD is
        not on this disk; REPLACED otherwise."""
        try:
            os.stat(path)
        except (OSError, ValueError) as exc:
            return _Probe(GONE if path_gone(exc) else UNREACHABLE)
        cap = location.capture(
            path,
            write_token=False,
            use_cache=False,
            budget=location.FETCH_BUDGET,
            record_tree=False,
        )
        if cap.state == location.INDETERMINATE or cap.evicted:
            return _Probe(UNREACHABLE, cap)
        if cap.state == location.REPO or cap.kind == location.FOLDER:
            if cap.root is None:
                return _Probe(REPLACED, cap)
            if not at_root or os.path.realpath(path) == cap.root:
                return _Probe(LIVE, cap)
        return _Probe(REPLACED, cap)

    def _location(self, cap: location.Capture) -> mb.Location:
        history: mb.HistoryReader | None = None
        if cap.state == location.REPO and cap.common_dir:
            history = location.RepositoryHistory(cap.common_dir)
        loc = location.to_location(cap, machine=self.machine, history=history)
        if loc.token_status == "skipped:policy" and self.write_token:
            # The probe wrote nothing; the next sighting writes the token.
            loc = dataclasses.replace(loc, token_status="n/a")
        return loc

    def _resolve(self, cap: location.Capture) -> mb.Resolution | None:
        res = self.model.resolve(self._location(cap), strict=self.strict)
        if res.checkout is None or res.project is None:
            return None
        if res.remint_token:
            self.remint.append(res.checkout)
        return res

    def _live_set(self) -> dict[str, _Live]:
        """The live checkouts of this machine whose history can be asked:
        the live roots resolved here, and the other checkouts with a live
        view now (a later run)."""
        if self.live_complete:
            return self.live
        self.live_complete = True
        for k in self.model.checkouts():
            if (
                k.id in self.live
                or k.machine != self.machine
                or k.kind not in (mb.PRIMARY, mb.LINKED)
                or k.legacy
            ):
                continue
            path = self.model.live_view(k)
            if path is None:
                continue
            probe = self._probe(path, at_root=True)
            if probe.state != LIVE or probe.capture is None:
                continue
            common = probe.capture.common_dir
            history = location.RepositoryHistory(common) if common else None
            self.live[k.id] = _live_at(k.id, path, history, probe.capture)
        return self.live

    def _live_project(self, live: _Live) -> str:
        return self._canon(self.model.checkout(live.checkout).project)

    def _remotes(self) -> dict[str, set[str]]:
        out: dict[str, set[str]] = defaultdict(set)
        for row in self.store.membership_rows("project_remotes"):
            out[self._canon(str(row["project"]))].add(str(row["remote_key"]))
        return out

    def _mains(self) -> dict[str, set[str]]:
        """The main addresses of each live project's repositories."""
        out: dict[str, set[str]] = defaultdict(set)
        for x in self._live_set().values():
            out[self._live_project(x)] |= x.main
        return out

    def _away(self) -> dict[str, list[tuple[str, frozenset[str]]]]:
        """The checkouts no probe finds of each project that has none live:
        their folder is away now, on another machine or gone since 9 last saw
        it. Each with the remotes it had."""
        if self.away is None:
            live = {self._live_project(x) for x in self._live_set().values()}
            self.away = defaultdict(list)
            for k in self.model.checkouts():
                project = self._canon(k.project)
                if not k.legacy and k.kind != mb.UNRESOLVED and project not in live:
                    self.away[project].append((k.id, frozenset(k.remotes)))
        return self.away

    def _away_at(self, keys: Collection[str]) -> list[str]:
        """The projects of `_away` at one of the addresses `keys`: one of
        their checkouts names it and no other remote."""
        return sorted(
            p
            for p, ks in self._away().items()
            if any(remotes and remotes <= set(keys) for _k, remotes in ks)
        )

    def _left(self, keys: Collection[str]) -> str | None:
        """The project with no checkout but gone ones whose records name one of
        `keys` as their repository, the one minted first of several: an
        earlier run's, read once, or this run's (`_leave`)."""
        if self.left is None:
            self.left = {}
            for p, named in self.model.left_addresses().items():
                if self.model.project(p).provisional is None:
                    self._leave(p, named)
        at = {self.left[key] for key in keys if key in self.left}
        return min(at, key=_id_order) if at else None

    def _leave(self, project: str, keys: Iterable[str]) -> None:
        """`project` has no live checkout and is at the addresses `keys`."""
        if self.left is None:
            return
        for key in keys:
            self.left[key] = min(project, self.left.get(key, project), key=_id_order)

    # -- homes ---------------------------------------------------------------

    def _home(
        self, rec: _Record, project: str, checkout: str | None, rule: str
    ) -> None:
        full = RULE_PREFIX + rule
        self._put(
            "home",
            {
                "record_id": rec.id,
                "kind": rec.kind,
                "project": project,
                "checkout": checkout,
                "rule": full,
                "decided": self.stamp,
            },
        )
        self.homes_by_rule[full] += 1
        self.homed[rec.table] += 1

    # -- the steps -----------------------------------------------------------

    def run(self, *, dry_run: bool) -> MigrationReport:
        records = self._unhomed()
        if not records:
            return MigrationReport(
                dry_run=dry_run, kept="nothing to home", machine=self.machine
            )
        before = {table: self._digest(table) for table, _k in _RECORD_TABLES}
        tables = (
            "projects",
            "checkouts",
            "checkout_views",
            "project_witnesses",
            "proposals",
        )
        counts = {t: self._count(t) for t in tables}
        seq = self._last_seq()
        self.model.record_machine(self.identity)
        self._evidence(records)
        by_root: dict[str, list[_Record]] = defaultdict(list)
        rootless: list[_Record] = []
        for rec in records:
            root = _text(rec.origin, "worktree_root")
            if root is not None:
                by_root[_norm(root)].append(rec)
            else:
                rootless.append(rec)
        order = sorted(by_root, key=lambda r: (-len(by_root[r]), r))
        probes = {r: self._probe(r, at_root=True) for r in order}
        apart: dict[str, list[_Record]] = {}
        besides: dict[str, str | None] = {}
        for r in order:
            if probes[r].state != LIVE:
                continue
            here, others = self._split_live(r, by_root[r], probes[r])
            if here:
                self._live_root(r, here, probes[r])
                if r not in self.decided:
                    continue
                besides[r] = self.decided[r].project
            elif self._known_view(r) is not None:
                # A repository seen here before may be the one here now; one
                # never seen is left to the session that first opens it, whose
                # line names what was here (L2).
                besides[r] = self._project_now(probes[r])
            if others:
                apart[r] = others
        decisions = self._decisions()
        prior = dict(decisions)
        moves = self._moves()
        moved: dict[str, tuple[_Decision, Counter[str]]] = {}
        for r in order:
            for group in self._groups(r, apart.get(r, ())):
                d = self._apart_root(r, group, besides.get(r), decisions)
                if r not in self.decided:
                    self.decided[r] = d
                    continue
                end = d, Counter[str]()
                self.apart.setdefault(r, []).append(end)
                moved.update((rec.id, end) for rec in group)
            if r not in self.decided:
                self._gone_root(r, by_root[r], probes[r].state, prior, moves)
        for r in order:
            for rec in by_root[r]:
                d, n = moved.get(rec.id) or (self.decided[r], self.per_root[r])
                self._home(rec, d.project, d.checkout, d.rule)
                n[rec.table] += 1
        # First the ones whose folder and remote name one repository: a
        # project minted for its remote alone would be a stranger to it.
        for rec in sorted(rootless, key=lambda rec: not self._at_its_remote(rec)):
            self._rootless(rec, prior)
        self._legacy_questions(by_root)
        totals = self._totals(before, counts, seq)
        # The records told apart first, the oldest at the head: a later run
        # reads the last decision of a root as what is there.
        ends = [
            end
            for r in order
            for end in (
                *reversed(self.apart.get(r, ())),
                (self.decided[r], self.per_root[r]),
            )
        ]
        roots = tuple(self._report_of(d, n) for d, n in ends)
        self._event(
            MIGRATED,
            machine=self.machine,
            dry_run=dry_run,
            counts={**totals.to_dict(), "log_rows": totals.log_rows + 1},
            roots=[
                {
                    "path": d.path,
                    "state": d.state,
                    "project": d.project,
                    "checkout": d.checkout,
                    "rule": d.rule,
                }
                for d, _n in ends
            ],
            rootless=len(self.rootless),
            proposals=[q.proposal for q in self.questions],
            remint=list(dict.fromkeys(self.remint)),
        )
        totals = dataclasses.replace(totals, log_rows=self._last_seq() - seq)
        return MigrationReport(
            dry_run=dry_run,
            kept=(
                "one transaction, rolled back; nothing was kept"
                if dry_run
                else "committed in one transaction"
            ),
            machine=self.machine,
            roots=roots,
            rootless=tuple(self.rootless),
            proposals=tuple(self.questions),
            totals=totals,
            homes_by_rule=dict(sorted(self.homes_by_rule.items())),
            remint=tuple(dict.fromkeys(self.remint)),
        )

    def _split_live(
        self, root: str, recs: Sequence[_Record], probe: _Probe
    ) -> tuple[list[_Record], list[_Record]]:
        """A live root's records, and those another repository wrote at its
        path (`_told_apart`). All of them are its own where nothing they
        recorded can say otherwise: a folder project, or a repository whose
        history does not answer for its own HEAD."""
        cap = probe.capture
        if cap is None or cap.state != location.REPO or not cap.common_dir:
            return list(recs), []
        keys = self._keys_of(root, recs)
        if all(
            key in cap.remote_keys or (key is None and not rec.strong)
            for rec, key in zip(recs, keys, strict=True)
        ):
            return list(recs), []
        asked = {sha for rec in recs for sha in rec.strong | rec.weak}
        if cap.head:
            asked.add(cap.head)
        history = location.RepositoryHistory(cap.common_dir)
        held = history.holds(sorted(asked)) if asked else set()
        if cap.head and cap.head not in held:
            return list(recs), []
        own = cap.object_key[2] if cap.object_key else None
        common = cap.common_object_key[2] if cap.common_object_key else None
        return _told_apart(
            recs,
            keys,
            cap.remote_keys,
            held,
            whole=not cap.shallow,
            made=_made_at((own, common), cap.stamps),
            placed=_made_at((own,), cap.stamps),
        )

    @staticmethod
    def _keys_of(root: str, recs: Sequence[_Record]) -> list[str | None]:
        """Each record's remote key, a relative remote read from `root`."""
        by_repo: dict[str | None, str | None] = {
            repo: location.remote_key(repo, root) or None
            for repo in {_text(rec.origin, "repo") for rec in recs}
        }
        return [by_repo[_text(rec.origin, "repo")] for rec in recs]

    def _groups(self, root: str, recs: Sequence[_Record]) -> list[list[_Record]]:
        """The records told apart at `root`, by the repository each names."""
        return _by_repository(recs, self._keys_of(root, recs)) if recs else []

    def _project_now(self, probe: _Probe) -> str | None:
        """The project of the repository a live probe found."""
        res = self._resolve(probe.capture) if probe.capture is not None else None
        return None if res is None or res.project is None else self._canon(res.project)

    def _live_root(self, root: str, recs: Sequence[_Record], probe: _Probe) -> None:
        """A live root: the ladder decides its checkout; the commits its
        records recorded that it holds become witnesses of its project."""
        cap = probe.capture
        res = self._resolve(cap) if cap is not None else None
        if cap is None or res is None or res.checkout is None or res.project is None:
            probe.state = UNREACHABLE
            return
        history = (
            location.RepositoryHistory(cap.common_dir)
            if cap.state == location.REPO and cap.common_dir
            else None
        )
        self.decided[root] = _Decision(
            root, LIVE, res.project, res.checkout, "live:" + res.rule
        )
        if cap.state == location.REPO:
            self.live[res.checkout] = _live_at(
                res.checkout, cap.root or root, history, cap
            )
        recorded: set[str] = set()
        for rec in recs:
            recorded |= rec.strong | rec.weak
        self.decided[root].recorded = len(recorded)
        if history is None or not recorded:
            return
        # An abbreviated id is held as the one object it names, and the
        # witness carries that object's full id (B19).
        held = sorted(set(history.expand(sorted(recorded)).values()))
        project = self._canon(res.project)
        for sha in held:
            self.model.add_witness(
                project, sha, source="migration:recorded_commit", history=history
            )

    def _gone_root(
        self,
        root: str,
        recs: Sequence[_Record],
        state: str,
        prior: Mapping[str, Mapping[str, Any]],
        moves: Counter[tuple[str, str]],
    ) -> None:
        first = min((r.first for r in recs), default=self.stamp)
        last = max((r.last for r in recs), default=self.stamp)
        earlier = prior.get(root)
        if earlier is not None and isinstance(earlier.get("project"), str):
            # Decided by an earlier run: the same checkout and rule; a root
            # that was live then is a recorded view of its checkout now.
            rule = "view" if earlier.get("state") == LIVE else str(earlier.get("rule"))
            checkout = earlier.get("checkout")
            self.decided[root] = _Decision(
                root,
                state,
                self._canon(str(earlier["project"])),
                checkout if isinstance(checkout, str) else None,
                rule,
            )
            return
        seen = self._known_view(root)
        if seen is not None:
            self.decided[root] = _Decision(
                root, state, self._canon(seen.project), seen.id, "view"
            )
            return
        live = self._live_set()
        live_paths = {_norm(x.path): x.checkout for x in live.values()}
        targets = _move_targets(root, moves, self.decided, live_paths)
        if len(targets) == 1:
            ((kid, moved),) = targets.items()
            self._prior_view(kid, root, first, last, moved)
            self.decided[root] = _Decision(
                root,
                state,
                self._canon(self.model.checkout(kid).project),
                kid,
                "rehome",
            )
            return
        self.decided[root] = self._placed(root, recs, state)

    def _apart_root(
        self,
        root: str,
        recs: Sequence[_Record],
        besides: str | None,
        decisions: Sequence[tuple[str, Mapping[str, Any]]],
    ) -> _Decision:
        """Where the records of another repository go whose path a live one has
        now: to the project an earlier run or a session found at the path that
        is not the live one's (`besides`) and carries the remote they name, if
        they name one, else where `_placed` puts them."""
        keys = _remote_keys(recs, root)
        remotes = self._remotes()

        def theirs(project: str, checkout: Any) -> bool:
            if project == besides:
                return False
            if not keys:
                return True
            # A checkout's own remotes too: the one a migration registers has
            # those of its records, which another project may carry.
            carried = set(remotes.get(project, ()))
            if isinstance(checkout, str):
                with contextlib.suppress(KeyError):
                    carried.update(self.model.checkout(checkout).remotes)
            return any(_same_name(a, b) for a in keys for b in carried)

        for path, earlier in reversed(decisions):
            if path != root or not isinstance(earlier.get("project"), str):
                continue
            project = self._canon(str(earlier["project"]))
            if theirs(project, earlier.get("checkout")):
                rule = (
                    "view" if earlier.get("state") == LIVE else str(earlier.get("rule"))
                )
                checkout = earlier.get("checkout")
                kid = checkout if isinstance(checkout, str) else None
                return _Decision(root, REPLACED, project, kid, rule)
        for seen in self._seen_at(root):
            project = self._canon(seen.project)
            if theirs(project, seen.id):
                return _Decision(root, REPLACED, project, seen.id, "view")
        return self._placed(root, recs, REPLACED, beneath=True)

    def _placed(
        self, root: str, recs: Sequence[_Record], state: str, *, beneath: bool = False
    ) -> _Decision:
        """Where the records of a root go that no earlier decision, view or
        move places: to the one live project their commits, their name or
        their address name, else to one with no live checkout (design 8.6).
        `beneath` is `_legacy_checkout`'s.

        Their address is the repository's main remote alone, as 8.x read it
        (`Location.main_keys`): a fork that names it as its ``upstream``, or
        an app that names the starter it was begun from, is another project,
        whatever commits it holds of it. Memories of another project that turn
        up unasked are worse than some of one's own to ask for, so nothing
        joins by such a remote; the repository that has it is told of them
        instead (`_legacy_questions`)."""
        first = min((r.first for r in recs), default=self.stamp)
        last = max((r.last for r in recs), default=self.stamp)
        live = self._live_set()
        strong, weak = _commit_sets(recs)
        keys = _remote_keys(recs, root)
        remotes, mains = self._remotes(), self._mains()

        def holders(commits: set[str]) -> dict[str, dict[str, set[str]]]:
            """{project: {live checkout: the commits it holds}}."""
            out: dict[str, dict[str, set[str]]] = defaultdict(dict)
            if not commits:
                return out
            for x in live.values():
                if x.history is None:
                    continue
                got = x.history.holds(sorted(commits))
                if got:
                    out[self._live_project(x)][x.checkout] = set(got)
            return out

        def compatible(found: Mapping[str, Any]) -> list[str]:
            return sorted(
                p
                for p in found
                if not keys or not remotes.get(p) or keys & mains.get(p, set())
            )

        by_strong, by_weak = holders(strong), holders(weak)
        comp_s, comp_w = compatible(by_strong), compatible(by_weak)
        same_name = {
            self._live_project(x)
            for x in live.values()
            if _basename(x.path) == _basename(root)
        }
        held = _held_counts(by_strong, by_weak)
        chosen: str | None = None
        rule = "none"
        if len(comp_s) == 1:
            chosen, rule = comp_s[0], "lineage"
        elif not comp_s and len(comp_w) == 1 and comp_w[0] in same_name:
            chosen, rule = comp_w[0], "lineage_cited+same_name"
        elif not comp_s and keys:
            # The recorded commits no live repository holds say nothing
            # against its address: a branch squashed on merge and deleted
            # takes its own with it, and the worktree's records name them.
            # Nor do those a fork holds.
            carriers = sorted(
                p for p, ks in mains.items() if ks & keys
            ) or self._away_at(keys)
            if len(carriers) == 1 and set(comp_w) <= set(carriers):
                chosen, rule = carriers[0], "remote"
        asks = False
        near: dict[str, list[str]] = {}
        apart = False
        if chosen is None:
            rule = "ambiguous" if len(comp_s) > 1 else "none"
            # Whether the overlap decides anything
            # (`membership_records.legacy_asks`): more than one compatible
            # holder of the records' own commits, or compatible holders by
            # citation under the same name. Cited only under another name, or
            # held through a remote the holder does not carry, is no question:
            # the project stands apart.
            near = self._near(keys, remotes)
            # A repository of another address that holds a HEAD they were
            # checked at, or names their address beside its own, is told.
            apart = rule == "none" and bool(near or by_strong)
            asks = mb.legacy_asks(
                rule=rule,
                same_name=bool(same_name & set(comp_w)),
                compatible=bool(comp_s or comp_w),
                apart=apart,
            )
            left = self._left(keys) if rule == "none" else None
            if left is not None:
                # 8.x read the folders of one repository as one project.
                chosen, rule = left, "remote_no_live_checkout"
            else:
                chosen = self._mint(
                    _basename(root),
                    reason="migration_no_live_checkout",
                    provisional="ambiguous_lineage" if rule == "ambiguous" else None,
                )
            held_anywhere = _held_anywhere(by_strong, by_weak)
            # A witness row carries a full id only (B19): an abbreviation
            # no live repository resolves names no object to record.
            for sha in sorted(strong - held_anywhere):
                if _FULL_SHA.fullmatch(sha):
                    self.model.add_witness(
                        chosen, sha, source="migration:verified_head"
                    )
            for key in sorted(keys - remotes.get(chosen, set())):
                self._put("project_remote", {"project": chosen, "remote_key": key})
            if rule != "ambiguous":
                self._leave(chosen, keys)
        kid = self._legacy_checkout(
            chosen, root, rule, keys, first, last, beneath=beneath
        )
        return _Decision(
            root,
            state,
            chosen,
            kid,
            rule,
            recorded=len(strong | weak),
            held=dict(held) if rule in _APART else {},
            asks=asks,
            near=near,
            apart=apart,
        )

    def _mint(self, name: str, *, reason: str, provisional: str | None) -> str:
        pid = self.store.next_membership_id("projects", "P")
        self._put(
            "project",
            {
                "id": pid,
                "name": name,
                "merged_into": None,
                "provisional": provisional,
                "parent": None,
                "tenant": None,
                "folder": 0,
                "boundary": 0,
                "minted": self.stamp,
            },
        )
        self._event(
            "project_minted",
            project=pid,
            name=name,
            reason=reason,
            provisional=provisional,
            parent=None,
        )
        return pid

    def _legacy_checkout(
        self,
        project: str,
        path: str,
        rule: str,
        remotes: Iterable[str],
        first: str,
        last: str,
        *,
        beneath: bool = False,
    ) -> str:
        """A checkout no capture saw: the root's records were written in it,
        its object is unknown, its one view is the recorded root. `beneath`
        puts that view below the ones the path has, which were seen there
        since."""
        kid = self.store.next_membership_id("checkouts", "K")
        self._put(
            "checkout",
            {
                "id": kid,
                "project": project,
                "machine": self.machine,
                "kind": mb.PRIMARY,
                "object_device": None,
                "object_inode": None,
                "object_birth": None,
                "common_device": None,
                "common_inode": None,
                "common_birth": None,
                "git_dir": None,
                "token": None,
                "token_status": "n/a",
                "stamps_json": [],
                "last_head": None,
                "branch": None,
                "remotes_json": sorted(set(remotes)),
                "manifest_json": None,
                "legacy": 1,
                "retired": 0,
                "registered": self.stamp,
                "unresolved_json": None,
            },
        )
        seen = (
            [
                int(v["seen_order"])
                for v in self.store.membership_rows(
                    "checkout_views", where={"machine": self.machine, "path": path}
                )
            ]
            if beneath
            else []
        )
        self._put(
            "checkout_view",
            {
                "checkout": kid,
                "machine": self.machine,
                "path": path,
                "first_seen": first,
                "last_seen": last,
                "seen_order": min(seen) - 1
                if seen
                else self.store.next_membership_number("checkout_views", "seen_order"),
            },
        )
        self._event(
            "checkout_registered",
            checkout=kid,
            project=project,
            path=path,
            machine=self.machine,
            checkout_kind=mb.PRIMARY,
            rule=RULE_PREFIX + rule,
            token="n/a",
            legacy=True,
        )
        return kid

    def _prior_view(
        self, checkout: str, path: str, first: str, last: str, moved: int
    ) -> None:
        """`path` as a view of `checkout` older than every view it has."""
        k = self.model.checkout(checkout)
        if any(v.machine == self.machine and _norm(v.path) == path for v in k.views):
            return
        order = min((v.order for v in k.views), default=1) - 1
        self._put(
            "checkout_view",
            {
                "checkout": checkout,
                "machine": self.machine,
                "path": path,
                "first_seen": first,
                "last_seen": last,
                "seen_order": order,
            },
        )
        self._event(
            "checkout_view_added",
            checkout=checkout,
            path=path,
            machine=self.machine,
            evidence="recorded re-home in the log",
            moved_records=moved,
        )

    def _legacy_questions(self, by_root: Mapping[str, Sequence[_Record]]) -> None:
        """The ``legacy`` questions about the projects with no live checkout
        (D5, line L6): one in the live checkout that holds the most of a
        project's recorded commits, and one in each live project that names
        its address beside its own, each of which would miss its memories. A
        later run adding records to a project whose question is open restates
        its counts."""
        opened: dict[tuple[str, str], mb.Proposal] = {}
        for pr in self.model.pending():
            legacy = pr.evidence.get("unresolved_project")
            if (
                pr.kind == mb.LEGACY
                and pr.reason == LEGACY_REASON
                and isinstance(legacy, str)
                and pr.candidates
            ):
                opened[legacy, self._canon(pr.candidates[0])] = pr
        apart = [(r, d) for r, ends in self.apart.items() for d, _n in ends]
        found = [
            d
            for root, d in [*self.decided.items(), *apart]
            if d.rule in _APART and root in by_root
        ]
        asked = {d.project for d in found}
        remotes = self._remotes()
        for project, key in self.folderless.items():
            if project not in asked:
                near = self._near({key}, remotes)
                found.append(
                    _Decision(
                        "", GONE, project, None, "none", 0, {}, bool(near), near, True
                    )
                )
        for d in found:
            memories, episodes = self._record_counts(d.project)
            for (legacy, _live), known in opened.items():
                if legacy == d.project:
                    self._restate(known, memories, episodes)
            if not d.asks or not memories + episodes:
                continue
            for at in self._asked(d):
                live_project = self._canon(self.model.checkout(at).project)
                if (d.project, live_project) not in opened:
                    opened[d.project, live_project] = self._ask_legacy(
                        d, at, live_project, memories, episodes
                    )

    def _near(
        self, keys: set[str], remotes: Mapping[str, set[str]]
    ) -> dict[str, list[str]]:
        """The checkouts that name one of `keys`, with what they name: the
        live ones, one whose project named it before (its repository renamed
        since) and one whose folder is away."""
        if not keys:
            return {}
        out = {
            x.checkout: sorted(
                keys & x.remotes or keys & remotes.get(self._live_project(x), set())
            )
            for x in self._live_set().values()
        }
        for ks in self._away().values():
            out.update((k, sorted(keys & had)) for k, had in ks)
        return {k: named for k, named in out.items() if named}

    def _asked(self, d: _Decision) -> list[str]:
        """The checkouts asked about a decision's records: the one holding
        the most of their commits, and one of each project that names their
        address."""

        def order(k: str) -> tuple[Any, ...]:
            return -d.held.get(k, 0), _id_order(k)

        out: dict[str, str] = {}
        for at in [*sorted(d.held, key=order)[:1], *sorted(d.near, key=order)]:
            out.setdefault(self._canon(self.model.checkout(at).project), at)
        return list(out.values())

    def _ask_legacy(
        self, d: _Decision, at: str, live_project: str, memories: int, episodes: int
    ) -> mb.Proposal:
        n_held, near = d.held.get(at, 0), next(iter(d.near.get(at, ())), None)
        k = self.model.checkout(at)
        where = self.live[at].path if at in self.live else self._view_path(k)

        def line(q: str) -> str:
            return mb.line_legacy(
                _basename(d.path) or self._name(d.project),
                memories,
                episodes,
                d.path,
                n_held,
                self._name(live_project),
                live_project,
                recorded=d.recorded,
                near=near,
                question=q,
            )

        # `unresolved_project` and `unresolved_checkout` are the keys a
        # `legacy` question is answered by (`Membership._answer_join`,
        # `_answer_new`): join merges the records' project into this
        # checkout's, new keeps it a project of its own.
        evidence = {
            "unresolved_project": d.project,
            "unresolved_checkout": d.checkout,
            "path": d.path,
            "memories": memories,
            "episodes": episodes,
            "held": n_held,
            "recorded": d.recorded,
            "rule": "none" if d.rule != "ambiguous" else d.rule,
            "near": near,
            "apart": d.apart,
            # Read live, and at another address than theirs.
            "beside": at in self.live and near not in {None, *self.live[at].main},
        }
        pr = self.model.open_proposal(
            checkout=at,
            kind=mb.LEGACY,
            candidates=[live_project],
            evidence=evidence,
            reason=LEGACY_REASON,
            line=line,
            distinct="unresolved_project",
        )
        self.questions.append(
            LegacyQuestion(
                pr.id, at, where, d.project, d.path, self.model.restated(pr).line
            )
        )
        return pr

    def _view_path(self, k: mb.Checkout) -> str:
        newest = k.newest_view
        return newest.path if newest is not None else k.id

    def _record_counts(self, project: str) -> tuple[int, int]:
        """The memories and episodes of `project`, the removed ones aside."""
        if self.removed is None:
            self.removed = {
                str(row[0])
                for row in self.store.conn.execute("SELECT id FROM tombstones")
            }
        rows = [
            r
            for r in self.store.membership_rows("homes", where={"project": project})
            if r["record_id"] not in self.removed
        ]
        memories = sum(1 for r in rows if r["kind"] == "memory")
        return memories, len(rows) - memories

    def _restate(self, pr: mb.Proposal, memories: int, episodes: int) -> None:
        ev = dict(pr.evidence)
        if (ev.get("memories"), ev.get("episodes")) == (memories, episodes):
            return
        ev["memories"], ev["episodes"] = memories, episodes
        live_project = pr.candidates[0] if pr.candidates else ""
        line = mb.line_legacy(
            _basename(str(ev.get("path") or ""))
            or self._name(str(ev.get("unresolved_project"))),
            memories,
            episodes,
            str(ev.get("path") or ""),
            int(ev.get("held") or 0),
            self._name(live_project),
            live_project,
            recorded=int(ev.get("recorded") or 0),
            near=_text(ev, "near"),
            question=pr.id,
        )
        self.model.restate_proposal(pr.id, line=line, evidence=ev)

    def _rootless(self, rec: _Record, prior: Mapping[str, Mapping[str, Any]]) -> None:
        """A record with no recorded root: its remote, its cwd inside a
        recorded root (D4) unless the ladder finds a part or sub-project of
        that root's project there (`_d4_home`, ENG-212), a live checkout at
        its cwd, else global."""
        origin = rec.origin
        if origin is None:
            self._home(rec, mb.GLOBAL, None, "global:no_origin")
            return
        cwd = _text(origin, "cwd")
        repo = _text(origin, "repo")
        if repo is not None:
            key = location.remote_key(repo, cwd)
            if key is not None:
                self._by_remote(rec, key)
                return
        if cwd is not None:
            inside = self._d4_home(cwd, prior)
            if inside is not None:
                # D4: no part or sub-project of the root's project found there.
                root, project, checkout = inside
                self._home(rec, project, checkout, "cwd_in_root")
                self.rootless.append(
                    RootlessHome(
                        rec.id,
                        rec.kind,
                        cwd,
                        root,
                        project,
                        checkout,
                        RULE_PREFIX + "cwd_in_root",
                    )
                )
                return
            if self._home_at(rec, cwd):
                return
        self._home(rec, mb.GLOBAL, None, "global:outside_repository")

    def _home_at(self, rec: _Record, cwd: str) -> bool:
        """Home a record where the ladder places its cwd (``cwd:<rule>``);
        False where it places it nowhere."""
        res = self._resolved_at(cwd)
        if res is None or res.project is None:
            return False
        rule = "cwd:" + res.rule
        k = self.model.checkout(res.checkout) if res.checkout else None
        where = self._view_path(k) if k is not None else cwd
        self._home(rec, res.project, res.checkout, rule)
        self._now_live(cwd, res.checkout)
        self.rootless.append(
            RootlessHome(
                rec.id,
                rec.kind,
                cwd,
                where,
                res.project,
                res.checkout,
                RULE_PREFIX + rule,
            )
        )
        return True

    def _now_live(self, cwd: str, checkout: str | None) -> None:
        """Count the repository the ladder found at `cwd` among the live ones.
        This run may have minted its project a moment ago, and one with no
        live checkout known would take in what a gone folder left at any of
        its remotes (`_by_remote`)."""
        cap = self._probe(cwd, at_root=False).capture
        if checkout is None or checkout in self.live:
            return
        if cap is None or cap.state != location.REPO:
            return
        history = location.RepositoryHistory(cap.common_dir) if cap.common_dir else None
        self.live[checkout] = _live_at(checkout, cap.root or cwd, history, cap)
        self.away = None

    def _at_its_remote(self, rec: _Record) -> bool:
        """Whether a record's cwd lies in the repository at the address it
        names, its main remote's alone (`_placed`): the two together say which repository wrote it. 8.x kept no
        root before 1.5.0, and one of those records may be all a repository
        has."""
        cwd, repo = _text(rec.origin, "cwd"), _text(rec.origin, "repo")
        if cwd is None or repo is None:
            return False
        at = self._probe(cwd, at_root=False)
        if at.state != LIVE or at.capture is None:
            return False
        main = frozenset(at.capture.remote_keys) - frozenset(at.capture.other_keys)
        return location.remote_key(repo, cwd) in main

    def _by_remote(self, rec: _Record, key: str) -> None:
        """A record with no recorded root and a remote: homed in the one
        live project carrying the remote key (``remote_no_root``), else where
        the ladder places its cwd, if the repository there has that remote
        (`_at_its_remote`), else in one with no live checkout, decided in
        this run or an earlier one (``remote_no_live_checkout``). With
        several carriers nothing is minted: the record goes to the one
        minted first (``remote_ambiguous``), and the report names them all.
        Only when no project carries the key is a project minted for it,
        named after the repository and carrying the key, so no key is
        carried by two projects the migration minted. A project an earlier
        run minted under the name ``remote:<key>`` is found by that name as
        well as by its key."""
        mains, away = self._mains(), self._away()
        named = sorted(
            (p for p, keys in self._remotes().items() if key in keys), key=_id_order
        )
        live_carriers = [p for p in named if key in mains.get(p, ())]
        at = self._away_at({key})
        carriers = [
            p
            for p in named
            if p in live_carriers or p in at or not (p in mains or p in away)
        ]
        if len(live_carriers) == 1:
            self._home(rec, live_carriers[0], None, "remote_no_root")
            return
        cwd = _text(rec.origin, "cwd")
        if cwd is not None and self._at_its_remote(rec) and self._home_at(rec, cwd):
            return
        if not live_carriers and len(at) == 1:
            self._home(rec, at[0], None, "remote_no_live_checkout")
            return
        if len(carriers) == 1:
            if self._left({key}) == carriers[0]:
                self.folderless[carriers[0]] = key
            self._home(rec, carriers[0], None, "remote_no_live_checkout")
            return
        if carriers:
            self._home(rec, carriers[0], None, "remote_ambiguous")
            self.rootless.append(
                RootlessHome(
                    rec.id,
                    rec.kind,
                    _text(rec.origin, "cwd") or "",
                    f"remote {key}",
                    carriers[0],
                    None,
                    RULE_PREFIX + "remote_ambiguous",
                    tuple(carriers),
                )
            )
            return
        old = sorted(
            (p.id for p in self.model.projects() if p.name == f"remote:{key}"),
            key=_id_order,
        )
        if old:
            pid = self._canon(old[0])
        else:
            pid = self._mint(
                _repository_name(key),
                reason="migration_remote_no_checkout",
                provisional=None,
            )
        self._put("project_remote", {"project": pid, "remote_key": key})
        self.folderless[pid] = key
        self._leave(pid, {key})
        self._home(rec, pid, None, "remote_no_live_checkout")

    def _recorded_root_of(
        self,
        cwd: str,
        prior: Mapping[str, Mapping[str, Any]],
        *,
        skip: str | None = None,
    ) -> tuple[str, str, str | None] | None:
        """The recorded root `cwd` lies in, longest first: a root decided
        here or by an earlier run, or a view of a checkout of this machine;
        with its project and checkout. Only a root that still stands for its
        project counts (`_root_holds`). With `skip`, none of that checkout's
        views: the next root outside them. Views are read only where no
        decided or prior root holds `cwd`; where one does, the lookup with
        `skip` finds that same root, and the gate against it repeats a
        check already made, so `skip` leaves decided roots as they are."""
        found: list[tuple[str, str, str | None]] = []
        for root, d in self.decided.items():
            if _inside(cwd, root) and self._root_holds(root, d.state, d.project):
                found.append((root, d.project, d.checkout))
        for root, earlier in prior.items():
            project = earlier.get("project")
            checkout = earlier.get("checkout")
            if (
                _inside(cwd, root)
                and isinstance(project, str)
                and root not in self.decided
                and self._root_holds(root, earlier.get("state"), project)
            ):
                found.append(
                    (root, project, checkout if isinstance(checkout, str) else None)
                )
        if not found:
            for v in self.store.membership_rows(
                "checkout_views", where={"machine": self.machine}
            ):
                path = str(v["path"])
                if _inside(cwd, path) and str(v["checkout"]) != skip:
                    k = self.model.checkout(str(v["checkout"]))
                    if k.kind != mb.UNRESOLVED and self._root_holds(
                        path, LIVE, k.project, k
                    ):
                        found.append((path, k.project, k.id))
        if not found:
            return None
        root, project, checkout = max(found, key=lambda t: len(_norm(t[0])))
        return root, self._canon(project), checkout

    def _root_holds(
        self, root: str, state: object, project: str, seen: mb.Checkout | None = None
    ) -> bool:
        """Whether a root an earlier look found in `state` still says whose
        the folders below it are: it is live now or cannot be read, or it is
        gone and its project, or the checkout `seen` there, is live elsewhere
        (`_live_set` holds the repositories alone). A folder that
        stands and is no longer that project's says nothing: a ``git init``
        undone in the home folder would take every memory written outside a
        repository to a project no session opens. 8.x showed those
        everywhere, and so does no project."""
        if state in (LIVE, UNREACHABLE):
            state = self._probe(root, at_root=True).state
        if state == GONE:
            if seen is not None and self.model.live_view(seen) is not None:
                return True
            live = {self._live_project(x) for x in self._live_set().values()}
            return self._canon(project) in live
        return state in (LIVE, UNREACHABLE)

    def _d4_home(
        self, cwd: str, prior: Mapping[str, Mapping[str, Any]]
    ) -> tuple[str, str, str | None] | None:
        """D4's home for `cwd`: the recorded root it lies in
        (`_recorded_root_of`), with that root's project and checkout. None
        where it lies in none, or where the ladder places it in a part or a
        sub-project of that project (`_finer_at`).

        A resolution D4 passed over can register a checkout with a view at
        the location it resolved (a copy of a part's file, which it asks
        about), and the records after it there would find that view as
        their root, and the provisional project it names. They keep the
        home the view replaced (`passed_over`), as the first record did: at
        that location with no second resolution (a session there is asked
        that question, with birth time or without, ENG-219), and below
        it at a location of its own (a project file between, or another
        repository) through the gate against that home. Only a view the
        resolution added is kept so, the root the cwd is found in after it,
        not its checkout's other views (a moved copy's old path).

        The view stays, and a later run finds it as a root, as it finds one
        a session's question left there: a record at that location goes to
        that checkout's project (the provisional project, or the one an
        answer gave it), the one a session there joins where birth time is
        read. Below any root at a location of its own (`_own_below`),
        whether or not a question about its checkout is open (ENG-222), the
        gate also reads the cwd against the next root outside that
        checkout's views, so a part of that root's project declared there
        keeps its records, as within a run."""
        inside = self._recorded_root_of(cwd, prior)
        if inside is None:
            return None
        over = self.passed_over.get((_norm(inside[0]), inside[2]))
        if over is not None:
            if self._root_at(cwd) == over[1]:
                return over[0]
            inside = over[0]
        if self._finer_at(cwd, *inside[1:]) is not None:
            return None
        if self._own_below(cwd, inside[0], inside[2]):
            outer = self._recorded_root_of(cwd, prior, skip=inside[2])
            if outer is not None and self._finer_at(cwd, *outer[1:]) is not None:
                return None
        if self.resolved_cwd.get(_norm(cwd)) is not None:
            # The ladder ran here and D4 passed it over.
            after = self._recorded_root_of(cwd, prior)
            if after is not None and (after[0], after[2]) != (inside[0], inside[2]):
                self.passed_over.setdefault(
                    (_norm(after[0]), after[2]), (inside, self._root_at(cwd))
                )
        return inside

    def _own_below(self, cwd: str, root: str, checkout: str | None) -> bool:
        """Whether `cwd` lies at a location of its own below `root`, a root
        of `checkout`: its probe's root (a project file between, or another
        repository) is not `root`. Whatever that checkout's project and its
        questions, open or answered (ENG-222); the prefetched probe only."""
        at = self._root_at(cwd)
        return checkout is not None and at is not None and at != _norm(root)

    def _root_at(self, cwd: str) -> str | None:
        """The root of the location `cwd`'s probe found: a repository's
        working tree, or a folder's nearest project file's directory."""
        cap = self._probe(cwd, at_root=False).capture
        return None if cap is None or cap.root is None else _norm(cap.root)

    def _finer_at(
        self, cwd: str, project: str, checkout: str | None
    ) -> mb.Resolution | None:
        """The ladder's resolution at `cwd`, a cwd inside a recorded root that
        D4 homes to `project` and `checkout`, where it names a part or a
        sub-project of `project` (ENG-212): a part declared in that folder, a
        folder project first seen below the root, a sub-project whose file lies
        between the cwd and the repository's root. A session there resolves to
        it, the most specific project, so it wins over D4. The ladder runs only
        where the project files the probe found at `cwd` can place it there
        (`_finer_files`), so the root's own folders cost no resolution and
        register nothing; once for each cwd and D4 home. None where it does not
        run or places the cwd in no part of `project` (a copy of a part's file,
        which it asks about: what it wrote stays, as a session's first sight
        there writes it, and `_d4_home` keeps D4 for the records after it), and
        D4 holds. The probe of `cwd` is the one `prefetch` read; a run inside
        its caller's own transaction (no entry point's) reads it there,
        bounded."""
        key = (_norm(cwd), project, checkout)
        if key not in self.finer:
            self.finer[key] = None
            probe = self._probe(cwd, at_root=False)
            cap = probe.capture
            if (
                probe.state == LIVE
                and cap is not None
                and self._finer_files(self._location(cap), project, checkout)
            ):
                res = self._resolved_at(cwd)
                if res is not None and self._part_of(res.project, project):
                    self.finer[key] = res
        return self.finer[key]

    def _finer_files(
        self, loc: mb.Location, project: str, checkout: str | None
    ) -> bool:
        """Whether the ladder may place `loc` in a part or a sub-project of
        `project`, read from its project files and the tables, as the ladder
        reads them:

        - its own file (a folder's, or a repository's at its root) is bound
          to such a part;
        - a folder's own file is bound to none yet, and the nearest enclosing
          file bound to a project names `project` or a part of it: the ladder
          makes each unbound file between them a folder project inside the
          next one up (`_enclosing`), and this one inside the innermost;
        - the repository is D4's checkout's (`_same_repository`), and of the
          files nested in it, between the cwd and its root, none is bound
          outside `project`'s tree and one is bound to none yet or to a part:
          the ladder makes or finds the sub-project (`_subproject`). A nested
          file bound outside the tree opens a question on that checkout
          there, which every session in it is then asked, so it is left to
          D4.

        A file bound outside `project`, and a repository of its own below the
        root, are left to D4."""
        bound = self.model._file_binding
        own = loc.root_file
        mine = bound(own.id) if own is not None else None
        if self._part_of(mine, project):
            return True
        if loc.kind == mb.FOLDER:
            if own is None or mine is not None:
                return False
            near = next(
                (b for f in loc.enclosing_files if (b := bound(f.id)) is not None),
                None,
            )
            return self._part_of(near, project, itself=True)
        nested = [bound(f.id) for f in loc.nested_files]
        if all(b == project for b in nested) or any(
            b is not None and not self._part_of(b, project, itself=True) for b in nested
        ):
            return False
        return self._same_repository(loc, checkout)

    def _same_repository(self, loc: mb.Location, checkout: str | None) -> bool:
        """Whether the ladder may find `checkout`, this machine's, for
        `loc`, by the objects its rungs compare: `loc`'s git directory
        with the checkout's (``object``, `Membership._by_object`); its
        object store with the checkout's object store or git directory (a
        linked worktree joins there, ``common_object``, `_by_common`); its
        working tree's root with a folder checkout's folder (``git init`` in
        a folder project, ``rekeyed:F+O``, `_folder_became_repository`).
        Each pair is one where they are not told apart: without birth time
        they compare unproven, and the ladder decides."""
        if checkout is None:
            return False
        try:
            k = self.model.checkout(checkout)
        except KeyError:
            return False

        def near(a: mb.ObjectKey | None, b: mb.ObjectKey | None) -> bool:
            return a is not None and b is not None and a.compare(b) != DIFFERENT

        return k.machine == self.machine and (
            near(k.object_key, loc.object_key)
            or near(k.common_object_key, loc.common_object_key)
            or near(k.object_key, loc.common_object_key)
            or (k.kind == mb.FOLDER and near(k.object_key, loc.root_object_key))
        )

    def _part_of(
        self, found: str | None, project: str, *, itself: bool = False
    ) -> bool:
        """Whether `found` is a part or a sub-project of `project`, at any
        depth (`Membership.chain_of`), or with `itself` `project` too."""
        if found is None:
            return False
        found = self._canon(found)
        return (itself or found != project) and project in self.model.chain_of(found)

    def _resolved_at(self, cwd: str) -> mb.Resolution | None:
        key = _norm(cwd)
        if key not in self.resolved_cwd:
            probe = self._probe(cwd, at_root=False)
            res = None
            if probe.state == LIVE and probe.capture is not None:
                res = self._resolve(probe.capture)
            self.resolved_cwd[key] = res
        return self.resolved_cwd[key]

    # -- the report ----------------------------------------------------------

    def _totals(
        self, before: Mapping[str, str], counts: Mapping[str, int], seq: int
    ) -> MigrationTotals:
        rewritten: dict[str, int] = {}
        changed_ids: dict[str, set[str]] = defaultdict(set)
        for kind, record_id in self.store.conn.execute(
            "SELECT kind, COALESCE(json_extract(payload, '$.memory.id'), "
            "json_extract(payload, '$.tombstone.id'), json_extract(payload, "
            "'$.episode.id'), json_extract(payload, '$.id')) FROM log WHERE seq > ? "
            f"AND kind IN ({','.join('?' * len(_RECORD_KINDS))})",
            (seq, *_RECORD_KINDS),
        ):
            table = {"memory": "memories", "tombstone": "tombstones"}.get(
                str(kind).rsplit("_", 1)[0], "episodes"
            )
            changed_ids[table].add(str(record_id))
        for table, _k in _RECORD_TABLES:
            same = self._digest(table) == before[table]
            rewritten[table] = 0 if same else max(1, len(changed_ids[table]))
        return MigrationTotals(
            projects=self._count("projects") - counts["projects"],
            checkouts=self._count("checkouts") - counts["checkouts"],
            views=self._count("checkout_views") - counts["checkout_views"],
            memory_homes=self.homed["memories"],
            tombstone_homes=self.homed["tombstones"],
            episode_homes=self.homed["episodes"],
            witnesses=self._count("project_witnesses") - counts["project_witnesses"],
            proposals=self._count("proposals") - counts["proposals"],
            log_rows=self._last_seq() - seq,
            memories_rewritten=rewritten["memories"],
            tombstones_rewritten=rewritten["tombstones"],
            episodes_rewritten=rewritten["episodes"],
        )

    def _root_report(self, root: str) -> RootDecision:
        return self._report_of(self.decided[root], self.per_root[root])

    def _report_of(self, d: _Decision, n: Counter[str]) -> RootDecision:
        return RootDecision(
            path=d.path,
            state=d.state,
            project=self._canon(d.project),
            project_name=self._name(d.project),
            checkout=d.checkout,
            rule=RULE_PREFIX + d.rule,
            memories=n["memories"],
            episodes=n["episodes"],
            tombstones=n["tombstones"],
            recorded=d.recorded,
            held=dict(d.held),
        )


__all__ = [
    "GONE",
    "LEGACY_REASON",
    "settle_at_open",
    "LIVE",
    "MIGRATED",
    "REPLACED",
    "RULE_PREFIX",
    "UNREACHABLE",
    "LegacyQuestion",
    "MigrationReport",
    "MigrationTotals",
    "RootDecision",
    "RootlessHome",
    "ensure_migrated",
    "migrate",
    "run_command",
    "unhomed",
]
