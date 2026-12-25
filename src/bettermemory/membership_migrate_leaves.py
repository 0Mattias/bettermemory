"""What the migration of design 8.6 reads its records with: the text helpers,
the types a run keeps its records and decisions in, and the functions over them
that ask nothing of the store or the disk, `_told_apart` among them. Split out of
`membership_migrate`, which imports them, to keep that module under the
package's 2,000-line bound (ENG-96); this module imports nothing from it. The
native build keeps the same split (`membership_migrate::leaves`).
"""

from __future__ import annotations

import json
from os.path import basename
import re
from collections import Counter, defaultdict
from collections.abc import Collection, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime, timezone
from typing import Any

from . import location
from . import membership as mb
from ._paths import inside, norm
from .membership_records import _FULL_SHA

# What a probe found at a recorded root.
LIVE = "live"
GONE = "gone"
REPLACED = "replaced"
UNREACHABLE = "unreachable"

# A recorded commit: a full id, or an abbreviated one as a memory's
# ``verified_commits`` often carry it (decision B19), of git's shortest
# abbreviation and up.
_SHA = re.compile(r"[0-9a-f]{4,64}")

# The shortest abbreviation git writes of itself, which `_evidence_of` asks.
_TELLING = 7
# Git's first commit, 2005-04-07 (`_made_at`), and the last second a year of
# four digits has.
_FIRST_GIT_NS = 1_112_832_000 * 1_000_000_000
_LAST_SECOND = 253_402_300_799


# A recorded root and what lies below it, by the family's one rule
# (`_paths`, ENG-166): either slash separates, on every host, since a cwd
# or a root recorded on another kind of machine reaches the migration
# through a synced store.
_norm = norm
_inside = inside


def _basename(path: str) -> str:
    return basename(_norm(path).replace("\\", "/")) or path


def _origin(raw: Any) -> dict[str, Any] | None:
    if not raw:
        return None
    try:
        value = json.loads(raw)
    except (TypeError, ValueError):
        return None
    return value if isinstance(value, dict) else None


def _text(origin: Mapping[str, Any] | None, key: str) -> str | None:
    value = origin.get(key) if origin is not None else None
    return value if isinstance(value, str) and value.strip() else None


def _id_order(membership_id: str) -> tuple[int, str]:
    """Membership ids in the order they were minted (P9 before P10)."""
    return len(membership_id), membership_id


def _repository_name(key: str) -> str:
    """The repository's name in a remote key: its last path segment,
    without a ``.git`` suffix (``github.com/acme/app`` gives ``app``)."""
    path = key[len("local:") :] if key.startswith("local:") else key
    last = path.replace("\\", "/").rstrip("/").rsplit("/", 1)[-1]
    if last.endswith(".git"):
        last = last[: -len(".git")]
    return last or key


def _shas(values: Iterable[Any]) -> set[str]:
    """The commit ids among `values`, in lowercase, full or abbreviated."""
    return {
        v.strip().lower()
        for v in values
        if isinstance(v, str) and _SHA.fullmatch(v.strip().lower())
    }


def _json_list(raw: Any) -> list[Any]:
    if isinstance(raw, list):
        return raw
    if not isinstance(raw, str) or not raw:
        return []
    try:
        value = json.loads(raw)
    except ValueError:
        return []
    return value if isinstance(value, list) else []


@dataclass
class _Record:
    id: str
    kind: str
    table: str
    origin: dict[str, Any] | None
    first: str
    last: str
    strong: set[str] = field(default_factory=set)
    weak: set[str] = field(default_factory=set)


@dataclass
class _Decision:
    path: str
    state: str
    project: str
    checkout: str | None
    rule: str
    recorded: int = 0
    held: dict[str, int] = field(default_factory=dict)
    #: Whether the overlap is worth a question
    #: (`membership_records.legacy_asks`).
    asks: bool = False
    #: The live checkouts of other projects that name the records' address
    #: too, each with the remotes it names.
    near: dict[str, list[str]] = field(default_factory=dict)
    #: Whether one of them, or a holder of a verified HEAD of theirs, is to
    #: be told that they are kept apart from it.
    apart: bool = False


@dataclass
class _Live:
    checkout: str
    path: str
    history: mb.HistoryReader | None
    #: The keys of its main remote and of every remote it has now.
    main: frozenset[str] = frozenset()
    remotes: frozenset[str] = frozenset()


def _live_at(
    checkout: str, path: str, history: mb.HistoryReader | None, cap: location.Capture
) -> _Live:
    """A live checkout with the remotes its capture read."""
    remotes = frozenset(cap.remote_keys)
    return _Live(checkout, path, history, remotes - frozenset(cap.other_keys), remotes)


@dataclass
class _Probe:
    state: str
    capture: location.Capture | None = None


def _move_targets(
    root: str,
    moves: Counter[tuple[str, str]],
    decided: Mapping[str, _Decision],
    live_paths: Mapping[str, str],
) -> dict[str, int]:
    """Count the records moved from `root` into each live checkout; takes the moves, the roots decided so far and the live paths, and returns the counts by checkout."""
    targets: dict[str, int] = defaultdict(int)
    for (a, b), n in moves.items():
        if a != root:
            continue
        d = decided.get(b)
        if d is not None and d.state == LIVE and d.checkout is not None:
            targets[d.checkout] += n
        elif b in live_paths:
            targets[live_paths[b]] += n
    return targets


def _commit_sets(recs: Sequence[_Record]) -> tuple[set[str], set[str]]:
    """Gather the commits the records hold; returns the strong ones and the weak ones that are not also strong."""
    strong: set[str] = set()
    weak: set[str] = set()
    for rec in recs:
        strong |= rec.strong
        weak |= rec.weak
    weak -= strong
    return strong, weak


def _remote_keys(recs: Sequence[_Record], root: str) -> set[str]:
    """Read the remote key each record's origin names for `root`; returns the keys found."""
    keys = {
        k
        for k in (location.remote_key(_text(rec.origin, "repo"), root) for rec in recs)
        if k
    }
    return keys


def _same_name(key: str, other: str) -> bool:
    """Whether two remote keys name one repository at two hosts, or at one
    under two names (``github.com`` and an alias of an ssh config): the same
    owner and name. A path on this machine names itself alone."""
    if key == other or key.startswith("local:") or other.startswith("local:"):
        return key == other
    tail, theirs = key.partition("/")[2], other.partition("/")[2]
    return "/" in tail and tail == theirs


def _made_at(
    births: Iterable[str | None], stamps: Iterable[Sequence[Any]]
) -> str | None:
    """When a git directory was made, as the start of the texts records carry
    their times in: the earliest of the creation times its file system gives
    (`births`, ns) and the write times of the files ``git init`` wrote, which
    a copy that keeps times keeps. None where none tells; a time from before
    git existed tells nothing."""
    times = [int(birth) for birth in births if birth is not None]
    times += [int(stamp[2]) for stamp in stamps]
    known = [ns // 1_000_000_000 for ns in times if ns >= _FIRST_GIT_NS]
    if not known or min(known) > _LAST_SECOND:
        return None
    made = datetime.fromtimestamp(min(known), tz=timezone.utc)
    return made.strftime("%Y-%m-%dT%H:%M:%S")


def _evidence_of(rec: _Record) -> set[str]:
    """The commits a record names that say which repository wrote it: a
    shorter abbreviation names some object of any large repository."""
    return {sha for sha in rec.strong | rec.weak if len(sha) >= _TELLING}


def _told_apart(
    recs: Sequence[_Record],
    keys: Sequence[str | None],
    remotes: Collection[str],
    held: Collection[str],
    *,
    whole: bool,
    made: str | None,
    placed: str | None,
) -> tuple[list[_Record], list[_Record]]:
    """The records of one root in two: those the repository there now can have
    written, and those another repository wrote before it stood there.

    `keys` is each record's remote key; `remotes` are the repository's, `held`
    the recorded commits it holds, `whole` whether its history is all there
    (not a shallow clone's), `made` when it was made (`_made_at`) and `placed`
    when its folder was, which is later for a linked worktree.

    A record is the repository's by a commit it holds or by its remote, one a
    record with a held commit names among them, or one of the same owner and
    name elsewhere. The records that name another remote stay together: they
    are the repository's where it is older than every one of them, for it was
    renamed since, and another's where one is older than it, or is older than
    the folder and names a verified HEAD the whole history lacks. A record
    that names no remote is another's only by such a HEAD, where it is older
    than the repository: a repository loses commits of its own too, amended
    or rebased away. A record with none of this is the repository's where it
    is no older than it, and else goes with the next one older than the
    repository that does tell, or with the last, as a folder holds one
    repository at a time. Where none is another's, all of them stay."""
    known = set(remotes)
    ours = [not _evidence_of(rec).isdisjoint(held) for rec in recs]
    known.update(
        key for key, own in zip(keys, ours, strict=True) if own and key is not None
    )

    def among(key: str, others: Collection[str]) -> bool:
        return any(_same_name(key, other) for other in others)

    older = [made is None or rec.first < made for rec in recs]
    lacks = [whole and any(map(_FULL_SHA.fullmatch, rec.strong)) for rec in recs]
    others = {
        key
        for rec, key, old, lost in zip(recs, keys, older, lacks, strict=True)
        if key is not None
        and (old or (lost and (placed is None or rec.first < placed)))
        and not among(key, known)
    }
    told: list[bool | None] = []
    for key, own, old, lost in zip(keys, ours, older, lacks, strict=True):
        if own:
            told.append(True)
        elif key is not None:
            told.append(not among(key, others))
        elif old:
            told.append(False if lost else None)
        else:
            told.append(True)
    if False not in told:
        return list(recs), []
    order = [i for i in _newest_first(recs) if older[i]]
    last = next((told[i] for i in order if told[i] is not None), True)
    for i in order:
        last = told[i] = last if told[i] is None else told[i]
    return (
        [rec for rec, own in zip(recs, told) if own],
        [rec for rec, own in zip(recs, told) if not own],
    )


def _newest_first(recs: Sequence[_Record]) -> list[int]:
    """The places of the records in `recs`, by when each was written."""
    return sorted(
        range(len(recs)), key=lambda i: (recs[i].first, recs[i].id), reverse=True
    )


def _by_repository(
    recs: Sequence[_Record], keys: Sequence[str | None]
) -> list[list[_Record]]:
    """The records told apart at one root by the repository each names, the
    one that wrote last first: by remote key, two keys of one name
    (`_same_name`) or sharing a commit being one. A record naming no remote
    goes with the next that names one, for a repository is often given its
    remote after its first records, or with the last."""
    order = _newest_first(recs)
    groups: list[tuple[set[str], set[str], list[int]]] = []
    for i in reversed(order):
        key = keys[i]
        if key is None:
            continue
        names, commits, members = {key}, _evidence_of(recs[i]), [i]
        apart: list[tuple[set[str], set[str], list[int]]] = []
        for group in groups:
            if commits.isdisjoint(group[1]) and not any(
                _same_name(a, b) for a in names for b in group[0]
            ):
                apart.append(group)
                continue
            names, commits = names | group[0], commits | group[1]
            members += group[2]
        groups = [*apart, (names, commits, members)]
    if not groups:
        return [list(recs)]
    of = {i: n for n, (_names, _commits, members) in enumerate(groups) for i in members}
    last = of[next(i for i in order if i in of)]
    for i in order:
        last = of.setdefault(i, last)
    out: list[list[_Record]] = [[] for _ in groups]
    for i, rec in enumerate(recs):
        out[of[i]].append(rec)
    out.sort(key=lambda group: max((r.first, r.id) for r in group), reverse=True)
    return out


def _held_counts(
    by_strong: dict[str, dict[str, set[str]]], by_weak: dict[str, dict[str, set[str]]]
) -> dict[str, int]:
    """Count the commits each live checkout holds in both holder maps; returns the counts by checkout."""
    held: dict[str, int] = defaultdict(int)
    for found in (by_strong, by_weak):
        for per in found.values():
            for kid, got in per.items():
                held[kid] += len(got)
    return held


def _held_anywhere(
    by_strong: dict[str, dict[str, set[str]]], by_weak: dict[str, dict[str, set[str]]]
) -> set[str]:
    """Collect every commit a live checkout holds in either holder map; returns them."""
    held_anywhere: set[str] = set()
    for found in (by_strong, by_weak):
        for per in found.values():
            for got in per.values():
                held_anywhere |= got
    return held_anywhere
