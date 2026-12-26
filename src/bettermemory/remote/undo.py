"""Take back everything one connection did: `bettermemory remote undo NAME`.

What it saved goes the way `rollback --by-actor` takes it, a value it replaced
under a key put back. That leaves what it did to others' memories, which a
writer's name on the record does not show: a text it changed goes back to the
last one before, and what it removed comes back while its text is there.
"""

from __future__ import annotations

from dataclasses import dataclass, field

from ..history import versions
from ..models import PATH_TARGET_FIELDS, Memory
from ..rollback import apply_rollback, plan_rollback, store_slots
from ..standing import logged_answer
from ..store import Store
from .reach import came_through
from .tools import REMOVED

__all__ = ["Undone", "undo"]


@dataclass
class Undone:
    """The memories an undo takes out, puts back to an earlier text, and
    brings back; and what it could not, with why."""

    saved: list[str] = field(default_factory=list)
    changed: list[str] = field(default_factory=list)
    removed: list[str] = field(default_factory=list)
    failed: list[str] = field(default_factory=list)


def undo(store: Store, name: str, *, apply: bool) -> Undone:
    """Take back what the connection `name` did, or only say what that is."""
    memories = [m for m in store.load_all() if came_through(m)]
    plan = plan_rollback(memories, client=name, slots=store_slots(store))
    out = Undone(saved=[c.memory_id for c in plan.candidates])
    if apply:
        done = apply_rollback(store, plan)
        out.failed += [f"{f.memory_id}: {f.reason}" for f in done.failures]
    out.removed = [
        dead.id
        for dead in store.load_tombstones()
        if dead.removed_reason == f"{REMOVED}{name}"
        and not (dead.actor is not None and dead.actor.client == name)
    ]
    for memory_id in out.removed if apply else ():
        try:
            store.restore(memory_id)
        except Exception as exc:  # noqa: BLE001 - one that fails stops no other
            out.failed.append(f"{memory_id}: {exc}")
    taken = {*out.saved}
    for memory in store.load_all() if apply else memories:
        if memory.id in taken or not came_through(memory):
            continue
        before = _before(store, memory, name)
        if before is None:
            continue
        out.changed.append(memory.id)
        if apply:
            try:
                _put_back(store, memory, before)
            except Exception as exc:  # noqa: BLE001 - as above
                out.failed.append(f"{memory.id}: {exc}")
    return out


def _by(session: str | None, name: str) -> bool:
    """Whether `session` is one of the connection `name` (`remote/tools.py`
    makes its name)."""
    whose, _, rest = (session or "").rpartition("-")
    return whose == name and len(rest) == 8


def _before(store: Store, memory: Memory, name: str) -> Memory | None:
    """The last text of `memory` that the connection did not write, where the
    one it has now is the connection's."""
    held = versions(store, memory.id)
    if not held or not _by(held[-1][0], name):
        return None
    for session, version in reversed(held):
        if not _by(session, name):
            return version if version.body != memory.body else None
    return None


def _put_back(store: Store, now: Memory, before: Memory) -> None:
    store.update(
        now.model_copy(
            update={
                "body": before.body,
                "source": before.source,
                "category": before.category,
                "scopes": before.scopes,
                "last_verified_at": None,
                "verified_head": None,
                "verified_paths": [],
                "verified_commits": [],
                "verified_versions": [],
                "verified_absent_paths": [],
                **dict.fromkeys(PATH_TARGET_FIELDS),
            }
        ),
        standing=logged_answer(store, before),
    )
