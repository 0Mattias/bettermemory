"""One holder for each ``key:`` slot, whatever door a memory comes in by.

A memory in force that carries a ``key:`` scope holds that slot in its
project (`place`), or, for one of every project, the slot that is no project's
and no folder's (`places`), and `memory_write` replaces it
(`write_settle.slot_holder`). Four other changes can put a second one beside
it: a removed memory restored, a ``supersedes`` link dropped, a scope renamed
and a memory moved to another project. Each asks here first and is refused in
words that name the holder, before anything changes. A value the user confirms
(`outside_input`) takes the place of the one it stood beside (`beside`). Two projects joined into
one keep both memories: the newest is the value there, as
`write_settle.slot_holder` and the session's start read it.
"""

from __future__ import annotations

from collections.abc import Collection, Iterable, Mapping, Sequence
from typing import TYPE_CHECKING, NamedTuple

from .. import lifetimes as _lifetimes
from .. import standing as _standing
from .._paths import norm
from ..admission import EVERY_RECORD
from ..in_force import EveryProject, InForce, in_force
from ..membership_records import GLOBAL, PROJECT_SCOPE
from ..models import Category, LinkType, Memory, TombstonedMemory
from ..store_returned import replaced_by
from . import everywhere as _everywhere

if TYPE_CHECKING:
    from ..admission import RecordView
    from ..membership import Home, Membership
    from ..origin_model import Origin
    from ..store import Store

__all__ = [
    "beside",
    "check_move",
    "check_rename",
    "check_restore",
    "check_return",
    "forced_at_home",
    "in_other_folders",
    "place",
    "places",
    "places_of",
]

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
    #: projects have. None in a project, whose slots hold in all of it, and
    #: for what holds in every project, which is no folder's (`places`).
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


def places(
    model: Membership,
    scopes: Collection[str],
    project: str,
    origin: Origin | None,
    *,
    everywhere: bool = False,
    rule: bool = False,
) -> frozenset[Place]:
    """Every `Place` such a memory takes: its own, and outside any project
    the one of no folder for a memory put there on purpose (`everywhere`),
    whichever folder that was asked in. A `rule` takes both, since every
    session opens with it wherever it was written."""
    own = place(model, scopes, project, origin)
    if project != GLOBAL or not (everywhere or rule):
        return frozenset({own})
    wide = place(model, scopes, project, None)
    return frozenset({wide} if everywhere else {wide, own})


def places_of(
    store: Store,
    model: Membership,
    memories: Iterable[Memory | TombstonedMemory],
    homes: Mapping[str, Home],
) -> dict[str, frozenset[Place]]:
    """`places` of each stored memory of `memories` that `homes` has, by id."""
    found = {memory.id: memory for memory in memories if memory.id in homes}
    outside = [i for i in found if homes[i].project == GLOBAL]
    answers = _standing.answers(store, outside) if outside else {}
    out = {}
    for memory_id, memory in found.items():
        answer = answers.get(memory_id)
        if isinstance(memory, TombstonedMemory) and memory_id in outside:
            logged = _standing.logged_answer(store, memory)
            answer = logged.probability if logged is not None else None
        out[memory_id] = places(
            model,
            memory.scopes,
            homes[memory_id].project,
            memory.origin,
            everywhere=_everywhere.homed_everywhere(homes[memory_id]),
            rule=_everywhere.rule_after(memory.category, answer),
        )
    return out


def forced_at_home(
    store: Store,
    model: Membership,
    memories: Iterable[Memory],
    homes: Mapping[str, Home],
    view: RecordView = EVERY_RECORD,
) -> dict[str, InForce]:
    """`in_force` for `memories` under `view`, but for those that hold in
    every project: one that a project made an exception to is still the
    value of its slot (`standing.replaced_everywhere`)."""
    wide, rest = [], []
    for memory in memories:
        home = homes.get(memory.id)
        everywhere = home is not None and home.project == GLOBAL
        if everywhere and not place(model, memory.scopes, GLOBAL, None).names:
            wide.append(memory.id)
        else:
            rest.append(memory.id)
    out = in_force(store, rest, view) if rest else {}
    if wide:
        out.update(_standing.replaced_everywhere(store, wide))
    return out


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
    homes = model.homes([memory.id for memory in found]) if found else {}
    forced = forced_at_home(store, model, found, homes)
    taken = places_of(store, model, found, homes)
    out: dict[Place, Memory] = {}
    for memory in sorted(found, key=lambda m: (m.updated, m.id)):
        read = forced[memory.id]
        if memory.id in taken and not read.history and not read.held:
            out.update(dict.fromkeys(taken[memory.id], memory))
    return out


def in_other_folders(store: Store, model: Membership, memory: Memory) -> list[str]:
    """The memories in force that hold the key of `memory`, a memory kept
    outside any project, for another folder outside any: the same key and the
    same projects named, and each its own value (`Place.folder`)."""
    key = _lifetimes.key_of(memory.scopes)
    if key is None or memory.category == Category.HUNCH:
        return []
    mine = place(model, memory.scopes, GLOBAL, memory.origin)
    held = _holders(store, model, _lifetimes.KEY_SCOPE + key, [memory.id])
    return [
        other.id
        for slot, other in held.items()
        if slot.folder not in (None, mine.folder)
        and slot._replace(folder=mine.folder) == mine
    ]


def _taken(
    store: Store,
    model: Membership,
    memory: Memory | TombstonedMemory,
    slots: Iterable[Place],
    without: Collection[str],
) -> tuple[str, str] | None:
    """The key of `memory` and the one that holds a place of `slots` under
    it; None with no key, or where no memory but those of `without` does."""
    key = _lifetimes.key_of(memory.scopes)
    if key is None:
        return None
    holders = _holders(store, model, _lifetimes.KEY_SCOPE + key, without)
    held = [holders[slot] for slot in slots if slot in holders]
    if not held:
        return None
    return key, max(held, key=lambda m: (m.updated, m.id)).id


def _stored(
    store: Store, model: Membership, memory: Memory | TombstonedMemory
) -> frozenset[Place]:
    """`places_of` one memory; none for one with no home."""
    homes = model.homes([memory.id])
    return places_of(store, model, [memory], homes).get(memory.id, frozenset())


def _replaced(
    store: Store, slots: Iterable[Place], memory_id: str, but: str | None = None
) -> bool:
    """Whether a memory other than `but` replaced `memory_id`, which takes
    `slots`: a project's exception leaves one of every project its slot."""
    sources = [source for source in replaced_by(store, memory_id) if source != but]
    if any(slot.project == GLOBAL and not slot.names for slot in slots):
        view = EveryProject(store)
        view.prime(sources)
        sources = [source for source in sources if view.admits_id(source)]
    return bool(sources)


def beside(store: Store, model: Membership, memory: Memory) -> list[Memory]:
    """The other memories in force that hold a slot of `memory`, newest
    first; none where it holds none itself."""
    if memory.category == Category.HUNCH:
        return []
    homes = model.homes([memory.id])
    if forced_at_home(store, model, [memory], homes)[memory.id].history:
        return []
    slots = _stored(store, model, memory)
    out: list[Memory] = []
    while taken := _taken(
        store, model, memory, slots, [memory.id, *(m.id for m in out)]
    ):
        out.append(store.load_one(taken[1]))
    return out


def check_restore(
    store: Store, model: Membership, memory: Memory | TombstonedMemory
) -> None:
    """Raise a teaching ValueError when `memory`, removed or held out of
    force, would come back beside the memory that took its slot. One that
    another memory replaced comes back as history, and one that replaced the
    holder takes its place back: neither is a second value."""
    if memory.category == Category.HUNCH or _lifetimes.key_of(memory.scopes) is None:
        return
    slots = _stored(store, model, memory)
    if _replaced(store, slots, memory.id):
        return
    links = (
        store.tombstone_links(memory.id)
        if isinstance(memory, TombstonedMemory)
        else memory.links
    )
    replaces = [x.target_id for x in links if x.type == LinkType.SUPERSEDES]
    taken = _taken(store, model, memory, slots, [memory.id, *replaces])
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
        if memory.category == Category.HUNCH:
            continue
        slots = _stored(store, model, memory)
        if _replaced(store, slots, memory.id, but=memory_id):
            continue
        without = [memory.id] if keeps else [memory.id, memory_id]
        taken = _taken(store, model, memory, slots, without)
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
    homes = model.homes(ids) if ids else {}
    forced = forced_at_home(store, model, held.values(), homes)
    slots = places_of(store, model, held.values(), homes)
    holders = {
        slot: memory.id for slot, memory in _holders(store, model, new, ids).items()
    }
    for memory_id in ids:
        if forced[memory_id].history or forced[memory_id].held:
            continue
        for slot in slots.get(memory_id, ()):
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
        homes = model.homes([memory.id])
        if forced_at_home(store, model, [memory], homes)[memory.id].history:
            continue
        # A move puts the memory where it goes on purpose.
        slots = places(model, memory.scopes, project, memory.origin, everywhere=True)
        taken = _taken(store, model, memory, slots, [memory.id])
        if taken is not None:
            key, holder = taken
            raise ValueError(
                _HELD.format(key=key, holder=holder)
                + f"{memory.id} was not moved. Remove one of the two, or change "
                "its scopes, first."
            )
