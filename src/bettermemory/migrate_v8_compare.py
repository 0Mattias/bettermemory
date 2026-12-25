"""What `migrate v8` makes of 8.x files that disagree: with each other, and
with the store an earlier run already filled.

With each other (`settle`). 8.x removes a memory in two steps, the tombstone
written first and the active file deleted after, and restores one the other
way round, so a process stopped between them leaves one record in both
places. A copied or merged directory can hold one id in two files. The store
holds an id once, so one file stands for the record and the report names the
other.

With the store (`difference`). A version 8 session left open through the
upgrade goes on writing to the 8.x files, where nothing reads them any more.
A later run finds those changes by asking whether the file still says
something this store has held for the record: what it was imported as, or any
state it has had since, all of them in the log. If it does, the record is
present, however it was edited here. If it does not, 8.x changed it after the
import. The run reports that and changes nothing: the two copies have both
been in use, and only the person who wrote them knows which one is right.
A new record of 8.x that replaced one this store has corrected since is
brought in beside it (`beside_corrections`), for its link would take the
correction out of force.
A record in no file any more was removed there and then pruned, and one
restored and removed again may have another reason. The order of a record's
scopes says nothing, here or in 8.x, and is no change; nor is a source 8.x
ingested again, whose memory says what changed.
"""

from __future__ import annotations

import json
from collections.abc import Callable, Collection, Iterable, Mapping, Sequence
from dataclasses import dataclass, field, replace
from datetime import datetime, timezone
from pathlib import Path
from typing import TYPE_CHECKING, Any, Protocol, TypeVar

from .erasure import without_links
from .models import (
    LinkType,
    Memory,
    MemoryLink,
    TombstonedMemory,
    record_payload,
)
from .origin_remote import without_login
from .store_schema import is_v8_memory_name
from .time_utils import parse_event_ts

if TYPE_CHECKING:
    from .store import Store

ACTIVE = "active"
REMOVED = "removed"
#: The status of a conflict nobody has answered, in 8.x and here.
_PENDING = "pending"

#: What a record says, and what was only checked or counted about it. A
#: change to the second is reported apart: nothing it says went missing.
_SAYS = (
    "body",
    "scopes",
    "confidence",
    "source",
    "category",
    "links",
    "claims",
    "origin",
    "removed_reason",
)
#: The fields of an origin that say where a record belongs. A build that adds
#: one to the model changes no record.
_ORIGIN = ("cwd", "repo", "worktree_root")
_CHECKED = (
    "last_verified_at",
    "verified_head",
    "verified_paths",
    "verified_commits",
    "verified_versions",
    "verified_absent_paths",
    "corroborations",
    "last_corroborated",
)
_TIMES = frozenset({"last_verified_at", "last_corroborated"})

#: The note of a link `beside_corrections` writes, which tells it from 8.x's.
_BESIDE_NOTE = (
    "written in version 8 to replace a memory that was corrected in version 9 since"
)

# How a record changed in 8.x after its import (`Changed.change`).
EDITED = "edited"
RESTORED = "restored"
CHECKED = "checked"
#: Restored, then removed for another reason.
REMOVED_AGAIN = "removed again"
#: In no file any more, active or removed: 8.x removed it and then pruned it.
GONE = "gone"
#: A conflict somebody answered.
ANSWERED = "answered"

# What changed (`Changed.kind`).
MEMORY = "memory"
CONFLICT = "conflict"


class DeadSource(Protocol):
    """A tombstone file as the migration reads it (`migrate_v8.TombstoneSource`)."""

    @property
    def path(self) -> Path: ...
    @property
    def dead(self) -> TombstonedMemory: ...
    @property
    def links(self) -> list[dict[str, Any]]: ...
    @property
    def corroborations(self) -> int: ...
    @property
    def last_corroborated(self) -> datetime | None: ...


_Dead = TypeVar("_Dead", bound=DeadSource)
_T = TypeVar("_T")


@dataclass(frozen=True)
class Settled:
    """An id 8.x holds in more than one file: ``file`` stands aside, and the
    record comes from ``kept``, as ``state``."""

    id: str
    file: str
    kept: str
    state: str
    why: str

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "file": self.file,
            "kept": self.kept,
            "state": self.state,
            "why": self.why,
        }


@dataclass(frozen=True)
class Changed:
    """A record 8.x changed after its import: how (``edited``, ``removed``,
    ``restored``, ``removed again``, ``gone`` or, for its checks and counts
    alone, ``checked``), in which fields, and whether this store changed it
    too. `kind` tells a memory from a conflict 8.x ``answered``."""

    id: str
    file: str
    change: str
    fields: tuple[str, ...]
    changed_here: bool
    kind: str = MEMORY

    def to_dict(self) -> dict[str, Any]:
        return {
            "kind": self.kind,
            "id": self.id,
            "file": self.file,
            "change": self.change,
            "fields": list(self.fields),
            "changed_here": self.changed_here,
        }

    def only_origin(self) -> bool:
        """Whether the record's words are as they were, and 8.x only said
        where it was written."""
        return (
            self.change == EDITED
            and "origin" in self.fields
            and not (set(self.fields) & (set(_SAYS) - {"origin"}))
        )


@dataclass(frozen=True)
class Beside:
    """A new record of 8.x, in ``file``, brought in as contradicting
    ``other``, a memory this store corrected after the import, where 8.x had
    it replace ``replaced``: the corrected memory itself, or the one that
    memory replaced here."""

    id: str
    file: str
    replaced: str
    other: str

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "file": self.file,
            "replaced": self.replaced,
            "other": self.other,
        }


# ---------------------------------------------------------------------------
# One id, one file
# ---------------------------------------------------------------------------


def _newest(
    items: Iterable[_T], key: Callable[[_T], str], when: Callable[[_T], Any]
) -> dict[str, _T]:
    """The newest item of each key, the first of equals."""
    best: dict[str, _T] = {}
    for item in items:
        held = best.get(key(item))
        if held is None or when(item) > when(held):
            best[key(item)] = item
    return best


def _written(path: Path) -> float:
    try:
        return path.stat().st_mtime_ns
    except OSError:
        return float("inf")


def _named_by_8x(path: Path) -> tuple[bool, int]:
    """Which of two files with one date is 8.x's own: the one under the name
    it gives, or the shorter name. What a sync adds for a conflict, or a file
    manager for a copy, makes a name longer."""
    return is_v8_memory_name(path.name), -len(path.name)


def _as_utc(at: datetime) -> datetime:
    return at if at.tzinfo is not None else at.replace(tzinfo=timezone.utc)


#: How far a file's write time may pass the time a record says: file systems
#: keep one to two seconds at worst.
_CLOCK_GRAIN_NS = 2_000_000_000


def _removal_came_last(path: Path, memory: Memory, dead: DeadSource) -> bool:
    """Whether a record in both places was being removed, not restored: no
    edit is newer than the removal, and the active file has not been written
    since it. A restore writes that file, and so does a copy that keeps no
    times; the record then stays active, as 8.x itself shows it."""
    removed = dead.dead.removed
    if memory.updated > removed:
        return False
    return _written(path) <= _as_utc(removed).timestamp() * 1e9 + _CLOCK_GRAIN_NS


def settle(
    memories: Sequence[tuple[Path, Memory]],
    tombstones: Sequence[_Dead],
    spelled: Callable[[Path], str],
) -> tuple[list[tuple[Path, Memory]], list[_Dead], list[Settled]]:
    """The files each record comes from, in the order given, and what stood
    aside for them. `spelled` spells a path for the report."""
    active = _newest(
        memories, lambda m: m[1].id, lambda m: (m[1].updated, _named_by_8x(m[0]))
    )
    dead = _newest(tombstones, lambda t: t.dead.id, lambda t: t.dead.removed)
    aside: list[Settled] = []

    def stand_aside(record: str, file: Path, kept: Path, state: str, why: str) -> None:
        aside.append(Settled(record, spelled(file), spelled(kept), state, why))

    for path, memory in memories:
        kept, chosen = active[memory.id]
        if path != kept:
            why = (
                "two files hold this memory; the one updated last is kept"
                if chosen.updated != memory.updated
                else "two files hold this memory with one date, and say the same"
                if chosen.body == memory.body
                else "two files hold this memory with one date and different words; "
                "the one with 8.x's own name is kept"
            )
            stand_aside(memory.id, path, kept, ACTIVE, why)
    for source in tombstones:
        kept = dead[source.dead.id].path
        if source.path != kept:
            why = "two files hold this removed memory; the last removal is kept"
            stand_aside(source.dead.id, source.path, kept, REMOVED, why)
    for record in [r for r in active if r in dead]:
        path, memory = active[record]
        if _removal_came_last(path, memory, dead[record]):
            why = "8.x was stopped while removing this memory; it is removed"
            stand_aside(record, path, dead[record].path, REMOVED, why)
            del active[record]
        else:
            why = "8.x held this memory as active and removed at once; it is active"
            stand_aside(record, dead[record].path, path, ACTIVE, why)
            del dead[record]
    return (
        [m for m in memories if active.get(m[1].id, (None,))[0] == m[0]],
        [t for t in tombstones if dead.get(t.dead.id) is t],
        aside,
    )


# ---------------------------------------------------------------------------
# The files against the store
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class _Version:
    """One state a record has had: active or removed, what it says, what was
    checked about it, and when it came to be so."""

    state: str
    says: Mapping[str, Any]
    checked: Mapping[str, Any]
    at: datetime | None

    def without(self, forgotten: Collection[str]) -> _Version:
        """The version less its links to records this store was told to
        forget, which a forget takes out of the store and 8.x keeps."""
        links = without_links(self.says["links"], forgotten) or None
        return replace(self, says={**self.says, "links": links})

    def agrees(self, other: _Version, ours: bool) -> bool:
        """Whether both say the same. In a store that made the change itself
        (`ours`) the reason for a removal is its own, and where a record was
        written nobody edits: neither keeps a report from being answered."""
        beside = ("removed_reason", "origin") if ours else ()
        return all(self.says[n] == other.says[n] for n in _SAYS if n not in beside)

    def as_8x_had_it(self, imported: _Version) -> _Version:
        """The version as if `beside_corrections` had left its links alone:
        without the ones it added, and, for the file they came from, without
        the ones it took. `imported` is what the import wrote."""
        added = [k for k in imported.says["links"] or () if _is_beside(k)]
        if not added:
            return self
        kept = [k for k in self.says["links"] or () if not _is_beside(k)]
        held = [k for k in imported.says["links"] or () if not _is_beside(k)]
        beside = {k["target_id"] for k in added}
        links = [
            k
            for k in kept
            if k in held
            or k.get("type") != LinkType.SUPERSEDES.value
            or k.get("target_id") not in beside
        ]
        return replace(self, says={**self.says, "links": links or None})

    def same(self, other: _Version) -> bool:
        return (
            self.state == other.state
            and self.says == other.says
            and self.checked == other.checked
        )


def _when(value: object) -> datetime | None:
    if not isinstance(value, str) or not value:
        return None
    try:
        at = datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        return None
    return _as_utc(at)


def _version(
    state: str, record: Mapping[str, Any], beside: Mapping[str, Any]
) -> _Version:
    """The version a signed record payload holds; `beside` is where a
    tombstone keeps its links and its corroboration rollup."""

    def value(name: str) -> Any:
        got = record.get(name)
        if got is None and name not in record:
            got = beside.get(name)
        if name in _TIMES:
            return _when(got)
        if name == "body" and isinstance(got, str):
            return got.strip()
        if name == "scopes" and isinstance(got, list):
            return sorted(got, key=str)
        if name == "origin":
            where = got if isinstance(got, dict) else {}
            said = {k: where[k] for k in _ORIGIN if where.get(k)}
            if isinstance(said.get("repo"), str):
                # An earlier build kept the login the reader now leaves out.
                said["repo"] = without_login(said["repo"])
            return said or None
        if name == "removed_reason" and state != REMOVED:
            return None
        # An empty list and a field an older build did not write say the same.
        return got or None

    return _Version(
        state,
        {name: value(name) for name in _SAYS},
        {name: value(name) for name in _CHECKED},
        _when(record.get("removed" if state == REMOVED else "updated")),
    )


def _as_json(value: Any) -> Any:
    return json.loads(json.dumps(value, default=str))


def active_version(memory: Memory) -> _Version:
    return _version(ACTIVE, _as_json(record_payload(memory)), {})


def removed_version(
    dead: TombstonedMemory,
    links: Sequence[Mapping[str, Any]],
    corroborations: int,
    last_corroborated: datetime | None,
) -> _Version:
    last = None if last_corroborated is None else last_corroborated.isoformat()
    beside = {
        "links": list(links),
        "corroborations": corroborations,
        "last_corroborated": last,
    }
    return _version(REMOVED, _as_json(record_payload(dead)), _as_json(beside))


@dataclass
class Held:
    """The states a store has held for some records, oldest first, and the
    records it was told to forget."""

    versions: dict[str, list[_Version]] = field(default_factory=dict)
    forgotten: Collection[str] = frozenset()

    @classmethod
    def read(cls, store: Store, ids: Iterable[str], forgotten: Collection[str]) -> Held:
        """One pass over the log's record rows, for the records in `ids`."""
        wanted = set(ids)
        held = cls(forgotten=forgotten)
        if not wanted:
            return held
        for kind, text in store.conn.execute(
            "SELECT kind, payload FROM log WHERE kind IN "
            "('memory_put', 'tombstone_put') ORDER BY seq"
        ):
            try:
                payload = json.loads(text)
            except (ValueError, RecursionError):
                continue
            state = ACTIVE if kind == "memory_put" else REMOVED
            record = (
                payload.get("memory" if state == ACTIVE else "tombstone")
                if isinstance(payload, dict)
                else None
            )
            # A row a forget erased holds no record any more.
            if not isinstance(record, dict) or record.get("id") not in wanted:
                continue
            version = _version(state, record, payload).without(forgotten)
            held.versions.setdefault(str(record["id"]), []).append(version)
        return held

    def difference(self, record: str, file: str, now: _Version) -> Changed | None:
        """How the 8.x file differs from every state this store has held for
        the record, or None when it differs from none. A state counts only if
        the file is not newer than it: 8.x can edit a memory back to words it
        had before."""
        versions = self.versions.get(record)
        if not versions:
            return None
        now = now.without(self.forgotten).as_8x_had_it(versions[0])
        versions = [v.as_8x_had_it(versions[0]) for v in versions]
        first, last = versions[0], versions[-1]
        if last.same(now) or any(
            v.same(now) and not (v.at and now.at and now.at > v.at) for v in versions
        ):
            return None
        says = tuple(
            n
            for n in _SAYS
            if now.says[n] != first.says[n]
            and (n != "removed_reason" or now.state == first.state)
        )
        checked = tuple(n for n in _CHECKED if now.checked[n] != first.checked[n])
        if now.state != first.state:
            change = REMOVED if now.state == REMOVED else RESTORED
        elif says == ("removed_reason",):
            change = REMOVED_AGAIN
        elif says:
            change = EDITED
        elif checked:
            change = CHECKED
        else:
            # Written again with the words it was imported with.
            return None
        # A check or a count made here answers nothing 8.x says.
        ours = last.state != first.state or last.says != first.says
        if change != CHECKED and now.state == last.state and now.agrees(last, ours):
            # This store came to say the same by its own way: an answered
            # report is not repeated.
            return None
        here = not last.same(first)
        return Changed(record, file, change, says + checked, changed_here=here)

    def corrected(self, record: str, theirs: str | None) -> bool:
        """Whether this store has the record active with another body than it
        was imported with, and than `theirs`, the 8.x file's now."""
        versions = self.versions.get(record) or []
        if not versions or versions[-1].state != ACTIVE:
            return False
        body = versions[-1].says["body"]
        return body not in (versions[0].says["body"], theirs)

    def gone(self, record: str, file: str) -> Changed:
        """A record this store has as active and 8.x in no file."""
        versions = self.versions.get(record) or []
        here = bool(versions) and not versions[-1].same(versions[0])
        return Changed(record, file, GONE, (), changed_here=here)


def _is_beside(link: Mapping[str, Any]) -> bool:
    return (
        link.get("type") == LinkType.CONTRADICTS.value
        and link.get("note") == _BESIDE_NOTE
    )


def beside_corrections(
    store: Store,
    memories: Sequence[tuple[Path, Memory]],
    found: Iterable[Memory],
    spelled: Callable[[Path], str],
) -> tuple[list[tuple[Path, Memory]], list[Beside]]:
    """`memories`, the new ones of a run, with no link that would settle by
    itself which of two corrections holds.

    A version 8 session left open knows nothing of what was corrected here,
    so a memory it wrote to replace an imported one would take the newer words
    out of force, or stand beside the memory that replaced it here with
    nothing to say that the two disagree. It comes in as contradicting the
    memory that holds the correction, which a search shows on both, and the
    run names the pair. `found` is every active memory of the files."""
    theirs = {memory.id: memory.body.strip() for memory in found}
    replaced = {
        link.target_id
        for _path, memory in memories
        for link in memory.links
        if link.type == LinkType.SUPERSEDES and store.has_memory(link.target_id)
    }
    if not replaced:
        return list(memories), []
    held = Held.read(store, replaced, ())
    corrected: dict[str, list[str]] = {
        record: [record] if held.corrected(record, theirs.get(record)) else []
        for record in replaced
    }
    for memory in store.records_linking_to(sorted(replaced)):
        if memory.id not in theirs:
            for link in memory.links:
                if link.type == LinkType.SUPERSEDES and link.target_id in replaced:
                    corrected[link.target_id].append(memory.id)
    out: list[tuple[Path, Memory]] = []
    beside: list[Beside] = []
    for path, memory in memories:
        links: list[MemoryLink] = []
        for link in memory.links:
            others = (
                corrected.get(link.target_id, [])
                if link.type == LinkType.SUPERSEDES
                else []
            )
            if link.target_id not in others:
                links.append(link)
            for other in others:
                beside.append(Beside(memory.id, spelled(path), link.target_id, other))
                links.append(
                    MemoryLink(
                        type=LinkType.CONTRADICTS, target_id=other, note=_BESIDE_NOTE
                    )
                )
        out.append((path, memory.model_copy(update={"links": links})))
    return out, beside


def answered(
    store: Store, theirs: Iterable[Mapping[str, Any]], file: str
) -> list[Changed]:
    """The conflicts 8.x answered after their import that wait for an answer
    here. One answered here too is settled, whichever way, and so is one a
    memory of which is gone here. One this store opened again, since a memory
    changed, waits here for its own reason: only an answer 8.x gave later than
    the last one here is news of 8.x."""
    answers = {str(c["id"]): c for c in theirs if c["status"] != _PENDING}
    if not answers:
        return []
    active = {str(r[0]) for r in store.conn.execute("SELECT id FROM memories")}
    waiting = {
        str(c["id"])
        for c in store.list_conflicts()
        if c["status"] == _PENDING and {c["a_id"], c["b_id"]} <= active
    }
    had: dict[str, list[Mapping[str, Any]]] = {}
    for (text,) in store.conn.execute(
        "SELECT payload FROM log WHERE kind = 'conflict_put'"
    ):
        try:
            row = json.loads(text)["conflict"]
            if row["status"] != _PENDING:
                had.setdefault(str(row["id"]), []).append(row)
        except (ValueError, KeyError, TypeError, RecursionError):
            # A row a forget erased holds no pair any more.
            continue
    return [
        Changed(record, file, ANSWERED, ("status",), False, CONFLICT)
        for record, answer in answers.items()
        if record in waiting
        and not any(_as_late(ours, answer) for ours in had.get(record, ()))
    ]


def _as_late(ours: Mapping[str, Any], theirs: Mapping[str, Any]) -> bool:
    """Whether the answer `ours` is `theirs`, or was given after it. An answer
    from a build that kept no time is the same when it says the same."""
    at, then = (
        parse_event_ts(ours.get("verdict_ts")),
        parse_event_ts(theirs.get("verdict_ts")),
    )
    if at is None or then is None:
        return bool(ours["status"] == theirs["status"])
    return at >= then


__all__ = [
    "ACTIVE",
    "ANSWERED",
    "CHECKED",
    "CONFLICT",
    "EDITED",
    "GONE",
    "MEMORY",
    "REMOVED",
    "REMOVED_AGAIN",
    "RESTORED",
    "Beside",
    "Changed",
    "Held",
    "Settled",
    "active_version",
    "answered",
    "beside_corrections",
    "removed_version",
    "settle",
]
