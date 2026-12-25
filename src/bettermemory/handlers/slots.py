"""One holder for each ``key:`` slot, whatever door a memory comes in by.

A memory in force that carries a ``key:`` scope holds that slot in its
project (`place`), and `memory_write` replaces it (`write_settle.slot_holder`). Four
other changes can put a second one beside it: a removed memory restored, a
``supersedes`` link dropped, a scope renamed and a memory moved to another
project. Each asks here first and is refused in words that name the holder,
before anything changes. Two projects joined into one keep both memories: the
newest is the value there, as `write_settle.slot_holder` and the session's
start read it.
"""

from __future__ import annotations

from collections.abc import Collection, Iterable, Sequence
from typing import TYPE_CHECKING, NamedTuple

from .. import lifetimes as _lifetimes
from .._paths import norm
from ..admission import EVERY_RECORD
from ..in_force import in_force
from ..membership_records import GLOBAL, PROJECT_SCOPE
from ..models import Category, LinkType, Memory, TombstonedMemory
from ..store_returned import replaced_by

if TYPE_CHECKING:
    from ..membership import Membership
    from ..origin_model import Origin
    from ..store import Store

__all__ = ["check_move", "check_rename", "check_restore", "check_return", "place"]

_HELD = "key:{key} is the slot of the memory {holder}, and a slot has one value: "


class Place(NamedTuple):
    """Whose slot of a key a memory takes: two memories with the same key and
    one place are two values of one thing."""

    project: str
    #: The other projects its ``projects:<name>`` scopes name. One folder can
    #: hold the work on several (a notes or an infrastructure repository),
    #: and where one of them stands says nothing of another.
    names: frozenset[str]
    #: Outside any project, the folder. Every such folder has the one home
    #: ``global``, and two of them have no more to do with each other than two
    #: projects have. None in a project, whose slots hold in all of it.
    folder: str | None


def place(
    model: Membership, scopes: Iterable[str], project: str, origin: Origin | None
) -> Place:
    """The `Place` of a memory of `project` with `scopes`, from `origin`."""
    names = frozenset(
        scope.casefold()
        for scope in scopes
        if scope.startswith(PROJECT_SCOPE) and project not in model.named([scope])
    )
    cwd = origin.cwd if origin is not None and project == GLOBAL else None
    return Place(project, names, None if cwd is None else norm(cwd))


def _holders(
    store: Store, model: Membership, scope: str, without: Collection[str]
) -> dict[Place, Memory]:
    """The newest memory in force that carries `scope`, by place, leaving
    out the ids of `without`."""
    found = [
        memory
        for memory in store.get_many(store.ids_scoped(scope))
        if scope in memory.scopes
        and memory.category != Category.HUNCH
        and memory.id not in without
    ]
    ids = [memory.id for memory in found]
    forced = in_force(store, ids, EVERY_RECORD) if ids else {}
    homes = model.homes(ids) if ids else {}
    out: dict[Place, Memory] = {}
    for memory in sorted(found, key=lambda m: (m.updated, m.id)):
        home = homes.get(memory.id)
        read = forced[memory.id]
        if home is not None and not read.history and not read.held:
            out[place(model, memory.scopes, home.project, memory.origin)] = memory
    return out


def _taken(
    store: Store,
    model: Membership,
    memory: Memory | TombstonedMemory,
    project: str | None,
    without: Collection[str],
) -> tuple[str, str] | None:
    """The key of `memory` and the one that holds its place in `project`;
    None with no key, or where no memory but those of `without` does."""
    key = _lifetimes.key_of(memory.scopes)
    if key is None or project is None:
        return None
    slot = place(model, memory.scopes, project, memory.origin)
    holder = _holders(store, model, _lifetimes.KEY_SCOPE + key, without).get(slot)
    return None if holder is None else (key, holder.id)


def _project(model: Membership, record_id: str) -> str | None:
    home = model.homes([record_id]).get(record_id)
    return None if home is None else home.project


def check_restore(
    store: Store, model: Membership, memory: Memory | TombstonedMemory
) -> None:
    """Raise a teaching ValueError when `memory`, removed or held out of
    force, would come back beside the memory that took its slot. One that
    another memory replaced comes back as history, and one that replaced the
    holder takes its place back: neither is a second value."""
    if memory.category == Category.HUNCH or replaced_by(store, memory.id):
        return
    links = (
        store.tombstone_links(memory.id)
        if isinstance(memory, TombstonedMemory)
        else memory.links
    )
    replaces = [x.target_id for x in links if x.type == LinkType.SUPERSEDES]
    taken = _taken(
        store,
        model,
        memory,
        _project(model, memory.id),
        [memory.id, *replaces],
    )
    if taken is not None:
        key, holder = taken
        raise ValueError(
            _HELD.format(key=key, holder=holder)
            + f"{memory.id} was not brought back. If what it says is the value "
            f"now, write that with memory_write, the scope key:{key} and force=True, "
            "which replaces the holder."
        )


def check_return(
    store: Store,
    model: Membership,
    memory_id: str,
    scopes: Iterable[str],
    *,
    dropped: Sequence[str],
) -> None:
    """Raise a teaching ValueError when an edit of `memory_id`, which leaves
    it `scopes`, drops its ``supersedes`` link to a memory of `dropped` whose
    slot has a holder: without the link that one would hold it as well."""
    keeps = _lifetimes.key_of(scopes) is not None
    for memory in store.get_many(list(dropped)):
        if memory.category == Category.HUNCH or any(
            source != memory_id for source in replaced_by(store, memory.id)
        ):
            continue
        without = [memory.id] if keeps else [memory.id, memory_id]
        project = _project(model, memory.id)
        taken = _taken(store, model, memory, project, without)
        if taken is not None:
            key, holder = taken
            raise ValueError(
                _HELD.format(key=key, holder=holder)
                + f"without this link {memory.id} would hold it too. Nothing was "
                f"changed. Take the key off {memory.id} first, with "
                "memory_update(scopes=[...]), or remove it."
            )


def check_rename(store: Store, model: Membership, old: str, new: str) -> None:
    """Raise a teaching ValueError when renaming the scope `old` to `new`
    would give a memory two keys, or a slot two holders."""
    key = _lifetimes.key_of([new])
    if key is None:
        return
    renamed = [
        memory
        for memory in store.get_many(store.ids_scoped(old))
        if old in memory.scopes
    ]
    for memory in renamed:
        _lifetimes.check_one_key([new if s == old else s for s in memory.scopes])
    held = {m.id: m for m in renamed if m.category != Category.HUNCH}
    ids = list(held)
    forced = in_force(store, ids, EVERY_RECORD) if ids else {}
    homes = model.homes(ids) if ids else {}
    holders = {
        slot: memory.id for slot, memory in _holders(store, model, new, ids).items()
    }
    for memory_id in ids:
        home = homes.get(memory_id)
        if home is None or forced[memory_id].history or forced[memory_id].held:
            continue
        memory = held[memory_id]
        slot = place(model, memory.scopes, home.project, memory.origin)
        holder = holders.setdefault(slot, memory_id)
        if holder != memory_id:
            raise ValueError(
                _HELD.format(key=key, holder=holder)
                + f"the rename would give it to {memory_id} too. Nothing was "
                "renamed. Remove one of the two, or change its scopes with "
                "memory_update, and rename again."
            )


def check_move(store: Store, model: Membership, record_id: str, project: str) -> None:
    """Raise a teaching ValueError when the memory `record_id` holds a slot
    that another memory holds in `project`."""
    for memory in store.get_many([record_id]):
        if memory.category == Category.HUNCH:
            continue
        # An older value of a slot two devices filled is history only here.
        forced = in_force(store, [memory.id], EVERY_RECORD)[memory.id]
        if forced.history and replaced_by(store, memory.id):
            continue
        taken = _taken(store, model, memory, project, [memory.id])
        if taken is not None:
            key, holder = taken
            raise ValueError(
                _HELD.format(key=key, holder=holder)
                + f"{memory.id} was not moved. Remove one of the two, or change "
                "its scopes, first."
            )
