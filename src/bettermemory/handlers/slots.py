"""One holder for each ``key:`` slot, whatever door a memory comes in by.

A memory in force that carries a ``key:`` scope holds that slot in its
project (`place`), or, for one of every project, the slot that is no project's
and no folder's (`places`), and `memory_write` replaces it
(`write_settle.slot_holder`). Other changes can put a second one beside it. A
removed memory restored, a ``supersedes`` link dropped, a scope renamed and a
memory moved to another project ask here first and are refused in words that
name the holder, before anything changes. A value the user confirms
(`outside_input`) takes the place of the one it stood beside (`beside`). Where
two projects are joined, or one is taken apart, the newest value takes the
place of the others (`declare`), as a write there would have it. A rollback
and a capture undo leave the value they would bring back beside a holder out
of force (`free`). What a session finds to be one project without asking, and
an older store, can still have two: the newest is the value there, as
`write_settle.slot_holder` and the session's start read it.

One value and one that waits for the user stand beside each other, as
`memory_write` leaves them, so neither keeps the other out.
"""

from __future__ import annotations

from collections.abc import Callable, Collection, Iterable, Mapping, Sequence
from dataclasses import replace
from typing import TYPE_CHECKING, Any, NamedTuple

from .. import lifetimes as _lifetimes
from .. import rules as _rules
from .. import standing as _standing
from .._paths import norm
from ..admission import Admission
from ..durability import find_transient_markers
from ..in_force import EveryProject, InForce, in_force
from ..membership_records import (
    GLOBAL,
    PROJECT_SCOPE,
    REVIEW_STRATA,
    SILENT,
    Resolution,
)
from ..models import Category, LinkType, Memory, TombstonedMemory
from ..store_returned import link_past, replaced_by
from . import everywhere as _everywhere

if TYPE_CHECKING:
    from ..admission import RecordView
    from ..membership import Declaration, Declared, Home, Membership
    from ..origin_model import Origin
    from ..store import Store

__all__ = [
    "beside",
    "check_move",
    "check_rename",
    "check_restore",
    "check_return",
    "declare",
    "forced_at_home",
    "free",
    "in_other_folders",
    "left_the_slot",
    "place",
    "places",
    "places_of",
    "rename_scope",
    "under_other_names",
]

#: The note of a link with which one value of a key takes another out of its
#: slot.
BESIDE_NOTE = "set at write time: another value of the same key"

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


def _view(store: Store, model: Membership, project: str) -> RecordView:
    """The memories that replace one another in `project`, as a session there
    has them (`write_settle.in_sight`): one of another project that names a
    holder in ``supersedes`` leaves it in force here."""
    here = Resolution(outcome=SILENT, project=project, checkout=None, rule="")
    if project != GLOBAL:
        here = replace(
            here,
            chain=tuple(model.chain_of(project)),
            tenant=model.project(project).tenant,
        )
    return _rules.RuleView(Admission(REVIEW_STRATA, here, model), store)


def forced_at_home(
    store: Store,
    model: Membership,
    memories: Iterable[Memory],
    homes: Mapping[str, Home],
    view: RecordView | None = None,
) -> dict[str, InForce]:
    """`in_force` for `memories` under `view`, or each where it belongs
    (`_view`), but for those that hold in every project: one that a project
    made an exception to is still the value of its slot
    (`standing.replaced_everywhere`)."""
    wide: list[str] = []
    rest: dict[str, list[str]] = {}
    for memory in memories:
        home = homes.get(memory.id)
        project = GLOBAL if home is None else home.project
        everywhere = home is not None and project == GLOBAL
        if everywhere and not place(model, memory.scopes, GLOBAL, None).names:
            wide.append(memory.id)
        else:
            rest.setdefault("" if view else project, []).append(memory.id)
    out: dict[str, InForce] = {}
    for project, ids in rest.items():
        out.update(in_force(store, ids, view or _view(store, model, project)))
    if wide:
        out.update(_standing.replaced_everywhere(store, wide))
    return out


#: The key, whose it is, and whether its value waits for the user.
Slot = tuple[str, Place, bool]


def _by_slot(
    store: Store,
    model: Membership,
    memories: Iterable[Memory],
    scopes: Callable[[Memory], list[str]] = lambda memory: memory.scopes,
) -> dict[Slot, list[Memory]]:
    """Those of `memories` that hold a slot, by slot, the newest last: the
    ones with a key that are no hunch and in force where they belong. `scopes`
    gives the scopes each is read with."""
    keyed = {
        memory.id: memory.model_copy(update={"scopes": scopes(memory)})
        for memory in memories
        if memory.category != Category.HUNCH
        and _lifetimes.key_of(scopes(memory)) is not None
    }
    if not keyed:
        return {}
    homes = model.homes(list(keyed))
    forced = forced_at_home(store, model, keyed.values(), homes)
    taken = places_of(store, model, keyed.values(), homes)
    waiting = store.outside_withheld(list(keyed))
    out: dict[Slot, list[Memory]] = {}
    for memory in sorted(keyed.values(), key=lambda m: (m.updated, m.id)):
        if forced[memory.id].history or forced[memory.id].held:
            continue
        key = str(_lifetimes.key_of(memory.scopes))
        for slot in taken.get(memory.id, ()):
            out.setdefault((key, slot, memory.id in waiting), []).append(memory)
    return out


def _keyed(store: Store) -> list[Memory]:
    return store.get_many(store.ids_scoped(_lifetimes.KEY_SCOPE))


def _crowded(
    now: Mapping[Slot, list[Memory]], then: Mapping[Slot, list[Memory]]
) -> dict[str, list[tuple[bool, list[Memory]]]]:
    """By key, the memories of each slot that has several in `then` which did
    not share one `now` already, and whether they wait for the user."""
    shared = [{memory.id for memory in held} for held in now.values()]
    out: dict[str, list[tuple[bool, list[Memory]]]] = {}
    for (key, _place, waits), held in then.items():
        ids = {memory.id for memory in held}
        if len(ids) > 1 and not any(ids <= before for before in shared):
            out.setdefault(key, []).append((waits, held))
    return out


def declare(
    store: Store, model: Membership, declaration: Declaration
) -> tuple[Declared, str]:
    """Make `declaration`, which changes what project memories belong to, and
    leave each slot it filled twice one value: the newest replaces the
    others, by the link a write there would set (`BESIDE_NOTE`), so a merge
    undone gives each side its own back. A rule is replaced on the user's
    words alone and stays. Returns what the reply says of it, "" for
    nothing."""
    with store.batch():
        before = _by_slot(store, _now(store), _keyed(store))
        done = model.declare(declaration)
        for memory in {m.id: m for held in before.values() for m in held}.values():
            _drop_older(store, memory)
        model = _now(store)
        after = _by_slot(store, model, _keyed(store))
        said = _taken_over(store, model, before, after)
        said += [
            line
            for key, slots in _crowded(before, after).items()
            for waits, held in slots
            if not waits and (line := _one_value(store, key, held))
        ]
    return done, " ".join(dict.fromkeys(said))


def _drop_older(store: Store, memory: Memory) -> None:
    """Drop the links with which another value of the key took `memory` out
    of its slot (`BESIDE_NOTE`) before it was changed, in a merge undone
    since: they were made for the value it had."""
    for newer in store.get_many(replaced_by(store, memory.id)):
        kept = [
            link
            for link in newer.links
            if (link.target_id, link.note) != (memory.id, BESIDE_NOTE)
        ]
        if len(kept) < len(newer.links) and newer.updated < memory.updated:
            store.put_memory(newer.model_copy(update={"links": kept}))


def _taken_over(
    store: Store,
    model: Membership,
    before: Mapping[Slot, list[Memory]],
    after: Mapping[Slot, list[Memory]],
) -> list[str]:
    """A line for each value of `before` that another memory takes the place
    of now by a link it had: two projects merged a second time still have the
    links of the first."""
    still = {memory.id for held in after.values() for memory in held}
    gone = {
        memory.id: memory
        for held in before.values()
        for memory in held
        if memory.id not in still
    }
    if not gone:
        return []
    homes = model.homes(list(gone))
    forced = forced_at_home(store, model, gone.values(), homes)
    return [
        _REPLACES.format(
            key=_lifetimes.key_of(memory.scopes), newest=forced[i].id, older=i
        )
        for i, memory in gone.items()
        if forced[i].history
    ]


def _one_value(store: Store, key: str, held: Sequence[Memory]) -> str:
    newest = held[-1].id
    older = [memory.id for memory in held[:-1]]
    rules = _standing.guarded_anywhere(store, older)
    older = [i for i in older if i not in rules]
    said = []
    if older and link_past(store, newest, older, note=BESIDE_NOTE):
        said.append(_REPLACES.format(key=key, newest=newest, older=", ".join(older)))
    if rules:
        said.append(_STAND.format(key=key, newest=newest, rules=", ".join(rules)))
    return " ".join(said)


_REPLACES = (
    "key:{key} had more than one value here: the newest, {newest}, replaces {older}."
)
_STAND = (
    "key:{key} has the value {newest}, and the rule {rules} stands beside it: "
    "ask the user which of them holds, and remove the other."
)


def _now(store: Store) -> Membership:
    """The projects as they stand now, for a check inside the transaction of
    its change: a model read before it may not know that two were joined."""
    from ..location import NO_MACHINE
    from ..membership import Membership

    return Membership(store, NO_MACHINE)


def free(store: Store, ids: Collection[str]) -> list[str]:
    """Those of `ids`, memories out of force since what replaced them is
    gone, that can come back with no slot given a second holder: not beside
    one that has taken the slot since, nor beside a newer one of `ids`."""
    memories = store.get_many(list(ids))
    keyed = [
        memory
        for memory in memories
        if memory.category != Category.HUNCH
        and _lifetimes.key_of(memory.scopes) is not None
    ]
    if not keyed:
        return list(ids)
    model = _now(store)
    taken = places_of(store, model, keyed, model.homes([m.id for m in keyed]))
    waiting = store.outside_withheld([memory.id for memory in keyed])
    held = {
        slot: {memory.id for memory in found}
        for slot, found in _by_slot(store, model, _keyed(store)).items()
    }
    out = []
    for memory in sorted(memories, key=lambda m: (m.updated, m.id), reverse=True):
        key = str(_lifetimes.key_of(memory.scopes))
        slots = [(key, slot, memory.id in waiting) for slot in taken.get(memory.id, ())]
        if any(held.get(slot, set()) - {memory.id} for slot in slots):
            continue
        for found in slots:
            held.setdefault(found, set()).add(memory.id)
        out.append(memory.id)
    return out


def _holders(
    store: Store,
    model: Membership,
    scope: str,
    without: Collection[str],
    waits: bool | None = None,
) -> dict[Place, Memory]:
    """The newest memory in force that carries `scope`, by place, leaving
    out the ids of `without`; with `waits`, of the ones that wait for the
    user or of the others."""
    found = [
        memory
        for memory in store.get_many(store.ids_scoped(scope))
        if scope in memory.scopes and memory.id not in without
    ]
    out: dict[Place, Memory] = {}
    for (_key, slot, waiting), held in _by_slot(store, model, found).items():
        if waits is not None and waits != waiting:
            continue
        if slot not in out or (out[slot].updated, out[slot].id) < (
            held[-1].updated,
            held[-1].id,
        ):
            out[slot] = held[-1]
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


def under_other_names(store: Store, model: Membership, memory: Memory) -> list[str]:
    """The memories in force that hold the key of `memory` in its own project
    for another project their scopes name, or for none: another slot
    (`Place.names`), which one name left out opens."""
    key = _lifetimes.key_of(memory.scopes)
    home = model.homes([memory.id]).get(memory.id)
    if key is None or home is None or memory.category == Category.HUNCH:
        return []
    mine = place(model, memory.scopes, home.project, memory.origin)
    held = _holders(store, model, _lifetimes.KEY_SCOPE + key, [memory.id])
    return [
        other.id
        for slot, other in held.items()
        if slot.names != mine.names and slot._replace(names=mine.names) == mine
    ]


def _taken(
    store: Store,
    model: Membership,
    memory: Memory | TombstonedMemory,
    slots: Iterable[Place],
    without: Collection[str],
    *,
    waits: bool | None = None,
) -> tuple[str, str] | None:
    """The key of `memory` and the one that holds a place of `slots` under
    it; None with no key, or where no memory but those of `without` does.
    `waits` is `_holders`'."""
    key = _lifetimes.key_of(memory.scopes)
    if key is None:
        return None
    holders = _holders(store, model, _lifetimes.KEY_SCOPE + key, without, waits)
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


def _waits(store: Store, memory_id: str) -> bool:
    return memory_id in store.outside_withheld([memory_id])


def _replaced(
    store: Store,
    model: Membership,
    slots: Collection[Place],
    memory_id: str,
    but: str | None = None,
) -> bool:
    """Whether a memory other than `but` replaced `memory_id`, which takes
    `slots`, there: a project's exception leaves one of every project its
    slot, and one of another project replaces nothing here."""
    sources = [source for source in replaced_by(store, memory_id) if source != but]
    if not sources or not slots:
        return bool(sources)
    view: RecordView = (
        EveryProject(store)
        if any(slot.project == GLOBAL and not slot.names for slot in slots)
        else _view(store, model, next(iter(slots)).project)
    )
    view.prime(sources)
    return any(view.admits_id(source) for source in sources)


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
    model = _now(store) if store.in_batch else model
    slots = _stored(store, model, memory)
    if _replaced(store, model, slots, memory.id):
        return
    links = (
        store.tombstone_links(memory.id)
        if isinstance(memory, TombstonedMemory)
        else memory.links
    )
    replaces = [x.target_id for x in links if x.type == LinkType.SUPERSEDES]
    without, waits = [memory.id, *replaces], _waits(store, memory.id)
    taken = _taken(store, model, memory, slots, without, waits=waits)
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
        if _replaced(store, model, slots, memory.id, but=memory_id):
            continue
        without = [memory.id] if keeps else [memory.id, memory_id]
        waits = _waits(store, memory.id)
        taken = _taken(store, model, memory, slots, without, waits=waits)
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
    would give a memory two keys, or a slot two holders. A ``projects:``
    scope tells two slots of one key apart (`place`), so its rename can do
    the second too."""

    def then(memory: Memory) -> list[str]:
        return [new if scope == old else scope for scope in memory.scopes]

    to_key = _lifetimes.key_of([new]) is not None
    if not (to_key or old.startswith(PROJECT_SCOPE) or new.startswith(PROJECT_SCOPE)):
        return
    model = _now(store) if store.in_batch else model
    renamed = {
        memory.id: memory
        for memory in store.get_many(store.ids_scoped(old))
        if old in memory.scopes
    }
    for memory in renamed.values():
        _lifetimes.check_one_key(then(memory))
    every = {**{memory.id: memory for memory in _keyed(store)}, **renamed}.values()
    crowded = _crowded(
        _by_slot(store, model, every), _by_slot(store, model, every, then)
    )
    for key, slots in crowded.items():
        ids = [memory.id for _waits, held in slots for memory in held]
        holder = next((i for i in ids if i not in renamed), ids[0])
        other = next(i for i in ids if i in renamed and i != holder)
        raise ValueError(
            _HELD.format(key=key, holder=holder)
            + f"the rename would give it to {other} too. Nothing was "
            "renamed. Remove one of the two, or change its scopes with "
            "memory_update, and rename again."
        )


def rename_scope(
    store: Store,
    model: Membership,
    old: str,
    new: str,
    *,
    include_tombstones: bool = True,
) -> dict[str, list[Any]]:
    """`Store.rename_scope` after `check_rename`. One to a ``key:`` scope is
    checked and made in one transaction, so no write takes a slot between the
    two. Any other is made in the store's own chunks, since a scope can be on
    thousands of memories."""
    if _lifetimes.key_of([new]) is None:
        check_rename(store, model, old, new)
        return store.rename_scope(old, new, include_tombstones=include_tombstones)
    with store.batch():
        check_rename(store, model, old, new)
        return store.rename_scope(old, new, include_tombstones=include_tombstones)


def left_the_slot(store: Store, old: str, new: str, ids: Sequence[str]) -> str | None:
    """What the reply to a rename of a ``key:`` scope to one that is none says:
    the memories `ids` are lasting ones from here on, which nothing replaces,
    and the check for passing states never read them. None for another
    rename, and where none is left."""
    key = _lifetimes.key_of([old])
    if key is None or _lifetimes.key_of([new]) is not None or not ids:
        return None
    passing = [
        memory.id
        for memory in store.get_many(list(ids))
        if find_transient_markers(memory.body)
    ]
    said = _LEFT.format(key=key)
    return f"{said} {_PASSING.format(ids=', '.join(passing))}" if passing else said


_LEFT = (
    "What held key:{key} is no longer its value: the next one saved under the "
    "key stands beside it."
)
_PASSING = (
    "This reads as a passing state and stays until somebody changes or removes "
    "it: {ids}."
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
        waits = _waits(store, memory.id)
        taken = _taken(store, model, memory, slots, [memory.id], waits=waits)
        if taken is not None:
            key, holder = taken
            raise ValueError(
                _HELD.format(key=key, holder=holder)
                + f"{memory.id} was not moved. Remove one of the two, or change "
                "its scopes, first."
            )
