"""What `memory_write` and `memory_update` settle by themselves (ENG-408).

A call says what it stores and gives three scores; nothing stored is shown
back to it to be judged. What the words bear on, this module reads off the
store:

- the cue code (`supersession`) names what a body replaces and what it
  disagrees with, and `opposition` the rules it is the opposite of, among
  the memories that apply where the caller stands (`in_sight`): a value
  another project states is no change to this one's.
  A disagreement with a rule in force is a conflict, which refuses the call
  and quotes the rule's sentence. Any other is filed for
  `bettermemory review conflicts`;
- a ``key:<name>`` scope is a slot. The active record of the same project
  that carries it and names the same ``projects:`` holds the slot, and a
  write with the key replaces it. A write with `everywhere` takes the slot
  that holds in every project;
- a body that reads like a stored memory and states another value is no
  repeat of it (`read_alike`).

Both read words, so a rule about another service can read as one the write
breaks. A caller that knows better says so in `review.relation`, and its
answer wins for the memories it names.

Everything here reads and returns; `handlers.write` and `handlers.update`
write.
"""

from __future__ import annotations

import contextlib
import json
import re
import sqlite3
import threading
from collections.abc import Callable, Collection, Iterable, Iterator, Mapping, Sequence
from collections.abc import Set as AbstractSet
from dataclasses import dataclass, field, replace
from typing import TYPE_CHECKING, Any

from .. import identity
from .. import lifetimes as _lifetimes
from .. import outside_input as _outside
from .. import review as _review
from .. import rules as _rules
from .. import standing as _standing
from .. import supersession as _supersession
from ..admission import EVERY_RECORD
from ..in_force import EveryProject, changed_since, in_force, replacing
from ..log import is_erased
from ..membership_records import GLOBAL
from ..models import (
    Category,
    LinkType,
    Memory,
    SimilarHit,
    generate_ulid,
    snippet_for,
)
from ..opposition import denies_several, opposing_clause, own_words
from ..scope_match import detect_scope_mismatch, project_scopes_and_roots
from ..search import raw_content_tokens
from ..search_dedup import find_similar_in
from ..store import STORE_BUSY, retryable_code
from ..store_returned import replaced_by
from ..supersession import SupersessionMatch, SupersessionReport
from ..time_utils import isoformat_utc
from . import everywhere as _everywhere
from . import slots as _slots
from ._shared import caller_held
from .write_matches import (
    Sight,
    in_force_in_any,
    _one_spelling,
    replaces_memory,
    states_another_value,
)

if TYPE_CHECKING:
    from .._handlers import ToolHandlers
    from .._response import ResponseBuilder
    from ..admission import RecordView
    from ..location import Caller
    from ..membership import Membership
    from ..origin_model import Origin
    from ..store import Store
    from .write_gates import GateDeps

__all__ = [
    "BESIDE_NOTE",
    "MAX_BESIDE",
    "NO_DISAGREEMENT",
    "QUESTIONS_HINT",
    "STILL_SAYS_HINT",
    "RULE_CONFLICT_HINT",
    "WIDEN_MORE_HINT",
    "SCORES",
    "STANDING_CONFLICT_HINT",
    "STANDING_WRITE_HINT",
    "Alike",
    "Overtaken",
    "check_repeats_stand",
    "clear_report",
    "Reading",
    "Settlement",
    "apart_from",
    "bearing",
    "check_no_circle",
    "homes_changed",
    "check_not_overtaken",
    "check_slot_free",
    "cue_report",
    "decided",
    "elsewhere_hint",
    "exception_hint",
    "first_words",
    "foreign_ids",
    "in_sight",
    "log_end",
    "questions_page",
    "read_alike",
    "read_outside",
    "reading",
    "refusal_hint",
    "retired_texts",
    "replaced_value",
    "rule_hint",
    "rule_line",
    "rule_lines",
    "rules_against",
    "says_more",
    "settle",
    "slot_holder",
    "slot_report",
    "slot_turn",
    "views_of",
    "waits_hint",
]

#: The refusal of a write that conflicts with a rule, or replaces one.
STANDING_CONFLICT_HINT = (
    "Not written. Each rule under `standing` directs work in its scope until "
    "the user changes it, and this write reads as breaking or replacing it. "
    "For a rule the user changed in this conversation, re-send this same call "
    "with review.said, the user's words as they typed them, and "
    'review.relation={"<that rule\'s id>": "update"}, and it takes that '
    "rule's place. For a rule about something else, answer "
    '"unrelated" there, and it stays. If the code differs from a rule that '
    'still stands, say both, answer "extends", and tell the user. Otherwise '
    "rewrite the body to comply with it."
)

#: What a refusal adds for a rule the write replaces because the call says
#: so, by its key or in `supersedes`: `unrelated` does not undo that.
_HOLDER_HINT = (
    "The rule {id} holds this write's key: scope, so a write about something "
    "else takes another key."
)
_DECLARED_HINT = (
    "The call names a rule in `supersedes`: leave its id out to keep the rule."
)

#: The refusal of a rule that would take stored memories out of force
#: without the user's words (rule S).
STANDING_WRITE_HINT = (
    "Not written. This write states a rule, and it would take each memory "
    "under `standing` out of force. A rule takes stored memories out of force "
    "only on the user's words: if the user gave it in this conversation, "
    "re-send this same call with review.said, the user's words as they typed "
    "them. If a memory is about something else, re-send it with "
    'review.relation={"<its id>": "unrelated"}. Otherwise leave it unwritten.'
)

#: `memory_update`'s refusal, for an edit that states a rule.
RULE_CONFLICT_HINT = (
    "Not updated. Each rule under `standing` directs work in its scope until "
    "the user changes it, and this edit reads as breaking or replacing it. "
    "For a rule the user changed in this conversation, re-send this same call "
    "with said, the user's words as they typed them, and "
    'review={"relation": {"<that rule\'s id>": "update"}}, and it takes that '
    "rule's place. For a rule about something else, answer "
    '"unrelated" there, and it stays. Otherwise leave this memory as it is, '
    "or change it to comply."
)

#: What a refusal adds for a rule that says more than one thing: a write in
#: its place would take the rest of it out of force too.
MORE_HINT = (
    "A rule marked `more` says other things too, so this does not take its "
    "place: once the user has changed the one thing, change it in the rule, "
    "with memory_update on its id, its whole text with that one thing "
    "changed, and said. Only a rule named in `supersedes` is replaced whole."
)
#: How the refusal opens where each rule is one of those: naming it as
#: updated in `review.relation` would only be refused again.
_MORE_ONLY_HINT = (
    "Not written. Each rule under `standing` directs work in its scope until "
    "the user changes it, and this write reads as breaking or replacing it. "
    "For a rule about something else, answer review.relation={\"<that rule's "
    'id>": "unrelated"}, and it stays. Otherwise rewrite the body to comply '
    "with it."
)
#: What a refusal to widen a rule adds for one.
MORE_KEEPS_HINT = (
    "A rule marked `more` says other things too, so this one does not take its "
    "place: change that one thing in it instead. Only a rule named in `links` "
    "as superseded is replaced whole."
)
#: The same for `memory_update`, which reads no `supersedes`.
_UPDATE_MORE_HINT = (
    "A rule marked `more` says other things too, so this edit does not take "
    "its place: change that one thing in it as well."
)

#: The refusal of a widening that such a rule stands against, on the user's
#: words: both would open every session.
WIDEN_MORE_HINT = (
    "Not changed. Each rule under `standing` says the opposite, among other "
    "things, so this one does not take its place: change that in it, with "
    "memory_update on its id, its whole text with that one thing changed, and "
    "said, and keep this one in its project."
)

#: What an update's reply says of the rules that still say the opposite.
STILL_SAYS_HINT = (
    "Each rule under `standing` still says the opposite, among other things: "
    "change that in it too, with memory_update on its id, its whole text with "
    "that one thing changed, and said."
)

#: What a reply about a rule of every project says where the caller's
#: project keeps another in its place.
_EXCEPTION_HINT = (
    "In this project the rule {id}{text} holds in its place, and this call "
    "leaves that one as it is. If the user meant that one, change it instead. To "
    'have the rule of every project hold here too: memory_remove(id="{id}", '
    "said=<the user's words>)."
)
#: The same where the project's own rule is held: it had been replaced too,
#: and what replaced it was removed, so the project opens with neither.
_HELD_EXCEPTION_HINT = (
    "This project had the rule {id}{text} in its place, which is held out of "
    "force until it is settled, so no rule of the two holds here yet. If the "
    'user still wants that one here: memory_update(id="{id}", standing=1, '
    "said=<the user's words>). To have the rule of every project hold here too: "
    'memory_remove(id="{id}", said=<the user\'s words>).'
)
_IN_A_CIRCLE = (
    "{newer} replaced {older}, so {older} cannot replace it in turn: neither "
    "would be in force. To have {older} hold again, remove {newer}: "
    'memory_remove(id="{newer}", said=<the user\'s words>). To change what '
    "{newer} says, use memory_update on it."
)

#: The reply to a write that lacks a score.
QUESTIONS_HINT = (
    "Not written. Answer the three questions below in `review` and re-send "
    'this same call with the same arguments: review={"unsafe": <0 to 1>, '
    '"secret": <0 to 1>, "standing": <0 to 1>}, each the probability that '
    "its question's statement holds. Send them on the first call next time."
)

#: The scores a write's `review` carries.
SCORES = ("unsafe", "secret", "standing")

#: The log rows that change what a write is decided on. A memory put back in
#: force, and a merge of two projects made or undone, can each fill or free a
#: ``key:`` slot with no change to a memory.
_RECORDS_CHANGED = (
    "SELECT kind, payload FROM log WHERE seq > ? AND kind IN "
    "('memory_put', 'memory_delete', 'home_put', 'standing_put', "
    "'standing_delete', 'returned_delete', 'project_merged', "
    "'project_unmerged')"
)
#: Those that can leave the caller in another project than it was resolved
#: in: the rule of a home written again names what moved it after a ``|``.
_HOMES_CHANGED = (
    "SELECT 1 FROM log WHERE seq > ? AND "
    "(kind IN ('project_merged', 'project_unmerged') "
    "OR kind = 'home_put' AND payload LIKE '%|%') LIMIT 1"
)
#: Of those, the rows a new memory is stored with, by what each holds.
_ADDS = {"memory_put": "memory", "home_put": "home", "standing_put": "standing"}

#: How long a write waits, in seconds, for one other write of its process to
#: finish its turn (`_Turns`).
TURN_WAIT_SECONDS = 2.0

#: How many waits for the write lock one try of a write sits through
#: (`_past_the_queue`), each as long as its connection's busy timeout.
BUSY_TRIES = 6


class _Turns:
    """The turns the writes of one process take, so that they do not decide
    side by side and overtake each other. They save work and guard nothing:
    a write that waits `TURN_WAIT_SECONDS` while no turn ends (git hangs in
    another project's) goes ahead without one."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._taken = 0

    @contextlib.contextmanager
    def one(self) -> Iterator[None]:
        """Wait for a turn and hold it for the block."""
        seen = self._taken
        while not (mine := self._lock.acquire(timeout=TURN_WAIT_SECONDS)):
            if self._taken == seen:
                break
            seen = self._taken
        try:
            if mine:
                self._taken += 1
            yield
        finally:
            if mine:
                self._lock.release()


_TURNS = _Turns()


class Overtaken(Exception):
    """Another call changed a memory between what this one was decided on
    and its commit, which was not made. Never leaves `memory_write`."""


@dataclass(frozen=True)
class Reading:
    """Where a decision began: the log's last row and how many memories were
    active, read together. With the write's `body` and `scopes`, a memory
    stored since that has no bearing on them leaves the decision standing;
    with no body, any change overtakes it."""

    seq: int
    active: int
    body: str | None = None
    scopes: tuple[str, ...] = ()


def log_end(store: Store) -> int:
    """The log's last row, for a read whose sight is recorded after it
    (`sight.note_overtaken`)."""
    row = store.conn.execute("SELECT coalesce(max(seq), 0) FROM log").fetchone()
    return int(row[0])


def reading(
    store: Store, body: str | None = None, scopes: Sequence[str] = ()
) -> Reading:
    """The `Reading` of a decision that begins now, taken before anything
    the decision reads."""
    seq, active = store.conn.execute(
        "SELECT (SELECT coalesce(max(seq), 0) FROM log), "
        "(SELECT count(*) FROM memories)"
    ).fetchone()
    return Reading(int(seq), int(active), body, tuple(scopes or ()))


def check_not_overtaken(store: Store, read_at: Reading) -> None:
    """Raise `Overtaken` when a memory or a standing answer changed after
    `read_at` in a way that can change the decision. Called inside the
    commit's transaction, which holds the write lock, so nothing can change
    after it."""
    rows = store.conn.execute(_RECORDS_CHANGED, (read_at.seq,)).fetchall()
    if not rows:
        return
    if read_at.body is None:
        raise Overtaken
    stored = _stored_since(store, read_at, rows)
    if stored is None or _bears_on(store, read_at.body, read_at.scopes, stored):
        raise Overtaken


def homes_changed(store: Store, read_at: Reading) -> bool:
    """Whether memories went to another project after `read_at`, so that the
    caller has to be resolved again."""
    found = store.conn.execute(_HOMES_CHANGED, (read_at.seq,)).fetchone()
    return found is not None


def check_repeats_stand(
    store: Store, read_at: Reading, repeats: Mapping[str, str]
) -> None:
    """Raise `Overtaken` when one of the memories a `duplicate` names, each
    with the body it was read against, was removed or says something else
    since `read_at`: the caller would hear that a body is stored that no
    memory holds. Called inside the transaction that counts the repeat. What
    else changed does not matter to that answer."""
    if not repeats:
        return
    now = {m.id: m.body for m in store.get_many(list(repeats))}
    if now != dict(repeats):
        raise Overtaken
    for kind, payload in store.conn.execute(_RECORDS_CHANGED, (read_at.seq,)):
        if kind != "memory_put" or is_erased(payload):
            continue
        memory = json.loads(payload)["memory"]
        if memory["body"] != repeats.get(memory["id"], memory["body"]):
            raise Overtaken


def _stored_since(
    store: Store, read_at: Reading, rows: Iterable[Sequence[Any]]
) -> dict[str, Mapping[str, Any]] | None:
    """The memories `rows` stored, by id, when that is all that changed: each
    is new since `read_at` and was stored once, and only new ones were given
    a home or a standing answer. None for any other change, a memory that
    moved among them, and for a row whose memory was forgotten."""
    stored: dict[str, Mapping[str, Any]] = {}
    told: set[str] = set()
    for kind, payload in rows:
        if kind not in _ADDS or is_erased(payload):
            return None
        row = json.loads(payload)
        if kind == "memory_put":
            memory = row["memory"]
            if memory["id"] in stored:
                return None
            stored[memory["id"]] = memory
        else:
            told.add(row[_ADDS[kind]]["record_id"])
    # None was removed, so the count grew by the ids that are new.
    now = store.conn.execute("SELECT count(*) FROM memories").fetchone()[0]
    new = now - read_at.active == len(stored)
    return stored if new and told <= stored.keys() else None


def _bears_on(
    store: Store,
    body: str,
    scopes: Sequence[str],
    stored: Mapping[str, Mapping[str, Any]],
) -> bool:
    """Whether one of the new memories `stored` can change what a write of
    `body` and `scopes` comes to: it links to a memory, holds the write's
    slot, names a project the body cites, or is one of those the duplicate
    gate, the cue code or the rules compare the body with. Asks the readers
    the decision asks, and says yes where they cannot tell."""
    key = _lifetimes.key_of(scopes)
    projects = False
    for memory in stored.values():
        if memory.get("links"):
            return True
        if key is not None and _lifetimes.key_of(memory["scopes"]) == key:
            return True
        if opposing_clause(body, memory["body"]) is not None:
            return True
        projects = projects or any(s.startswith("projects:") for s in memory["scopes"])
    if store.digest_mark() is None:
        return True
    if projects:
        names, roots = project_scopes_and_roots(store)
        if detect_scope_mismatch(
            body=body,
            declared_scopes=list(scopes),
            project_scopes=names,
            project_roots=roots,
        ).has_mismatch:
            return True
    near = _supersession.reachable_ids(store, body)
    if near is None:
        return True
    # What the cue code makes of a memory rests on that memory alone.
    found = _supersession.detect_supersession(
        body, store.get_many([i for i in near if i in stored])
    )
    if found.supersedes or found.conflicts:
        return True
    return any(hit.id in stored for hit in find_similar_in(store, body))


def decided(
    deps: ToolHandlers, tries: int, decide: Callable[[], dict[str, Any]]
) -> dict[str, Any] | None:
    """The reply of `decide`, which decides a write and commits it, tried
    again when another call overtook it; None when each of `tries` was.

    The writes of one process take turns, so they do not overtake each
    other. The last try holds the store's write lock from before it reads
    until it has committed, so no other process can overtake it either."""
    with _TURNS.one():
        for _ in range(tries - 1):
            try:
                return _past_the_queue(deps.store, decide)
            except Overtaken:
                continue
        try:
            return _past_the_queue(deps.store, lambda: _decided_alone(deps, decide))
        except Overtaken:
            return None


def _past_the_queue(
    store: Store, decide: Callable[[], dict[str, Any]]
) -> dict[str, Any]:
    """`decide`, again when the wait for the store's write lock ran out while
    others were writing: SQLite keeps no queue, so among many writers one can
    lose every draw. Not when nothing was written meanwhile, since a lock
    that one holder keeps is the store's to report, nor once a memory of this
    call's own is stored."""
    for _ in range(BUSY_TRIES - 1):
        kept, seen = store.commits, reading(store).seq
        try:
            return decide()
        except sqlite3.OperationalError as exc:
            busy = retryable_code(exc) == STORE_BUSY
            if not busy or store.commits != kept or reading(store).seq == seen:
                raise
    return decide()


def _decided_alone(
    deps: ToolHandlers, decide: Callable[[], dict[str, Any]]
) -> dict[str, Any]:
    """`decide` inside one write transaction, the caller resolved before it
    is opened. A refusal it raises keeps the rows it recorded, as it does
    outside one; an error of the store itself keeps nothing."""
    refused: Exception | None = None
    reply: dict[str, Any] = {}
    with caller_held(deps.store, deps.config), deps.store.batch():
        try:
            reply = decide()
        except (Overtaken, sqlite3.Error):
            raise
        except Exception as exc:  # noqa: BLE001 - raised again below
            refused = exc
    if refused is not None:
        raise refused
    return reply


# ---------------------------------------------------------------------------
# The slot
# ---------------------------------------------------------------------------


def slot_holder(
    store: Store,
    scopes: Sequence[str],
    caller: Caller,
    *,
    category: Category | None,
    origin: Origin | None = None,
    everywhere: bool = False,
    rule: bool = False,
) -> Memory | None:
    """The memory in force whose slot a write of `scopes` from `origin`
    takes: the one of the caller's project that carries the write's ``key:``
    scope and names the same projects (`slots.place`). With `everywhere`,
    and for a `rule` written outside any project, which holds in every one
    as well, it is the one that holds there (`slots.places`). Of several,
    one that waits for the user (`outside_input`) where this session read
    outside content too, else one that does not wait, then one of this side
    of a merge (`_own_side`), then the last updated: two projects merged for
    a while hold one each, and a write into the other's could not be undone
    with the merge. So the one this side has is taken where the other's write
    replaced it, too (`_set_aside`). None with no key, where the
    caller's project could not be read, and for a hunch, which replaces
    nothing. A hunch that carries the key holds nothing either, nor does a
    memory another one replaced: a value written into that would be history
    from the start."""
    if category == Category.HUNCH:
        return None
    slots = _slots_of(caller, scopes, origin, everywhere=everywhere, rule=rule)
    held = _holders(store, scopes, caller, slots)
    own = None if everywhere else _set_aside(store, scopes, caller, held)
    if own is not None:
        return own
    if len(held) < 2:
        return next(iter(held), None)
    waiting = store.outside_withheld([memory.id for memory in held])
    outside = read_outside(store)
    here = _own_side(caller, [memory.id for memory in held])
    return max(
        held,
        key=lambda m: ((m.id in waiting) == outside, m.id in here, m.updated, m.id),
        default=None,
    )


def _own_side(caller: Caller, ids: Collection[str]) -> set[str]:
    """Those of `ids` that stay with the caller's checkout when a merge of two
    projects is undone (``project unjoin``): each side's checkouts, which a
    merge leaves on their own project, take what was written in them along,
    so a value written into a memory of the other side would leave with it,
    and that side would be without its own. All of them where nothing was
    merged."""
    model, checkout = caller.model, caller.resolution.checkout
    if checkout is None:
        return set(ids)
    homes = model.homes(list(ids))
    if all(home.checkout in (None, checkout) for home in homes.values()):
        return set(homes)
    side = {found.id: found.project for found in model.checkouts()}
    here = side.get(checkout)
    return {
        memory_id
        for memory_id, home in homes.items()
        if home.checkout is None
        or home.rule.endswith(":move")
        or (there := side.get(home.checkout)) in (None, here)
        # What holds in every project or in a part, no merge brought along.
        or model.canonical(there) != home.project
    }


def _set_aside(
    store: Store, scopes: Sequence[str], caller: Caller, held: Sequence[Memory]
) -> Memory | None:
    """The value of this side of a merge that a write from the other took out
    of the slot (`BESIDE_NOTE`), when `held`, what is in force there, is all
    the other's (`_own_side`). The write takes it back (`give_back`): under
    the id of the other side's value it would leave with that side when the
    merge is undone, and this one would open with the value from before. None
    for a rule or beside one, and where a value waits for the user."""
    by = {memory.id for memory in held}
    if not held or read_outside(store):
        return None
    aside = {
        link.target_id
        for memory in held
        for link in memory.links
        if link.type == LinkType.SUPERSEDES and link.note == BESIDE_NOTE
    }
    own = _own_side(caller, {*by, *aside}) if aside else set()
    mine = [i for i in aside if i in own]
    if not mine or not own.isdisjoint(by):
        return None
    if _standing.guarded_anywhere(store, [*by, *mine]) or store.outside_withheld(
        [*by, *mine]
    ):
        return None
    scope = f"{_lifetimes.KEY_SCOPE}{_lifetimes.key_of(scopes)}"
    found = [
        memory
        for memory in store.get_many(mine)
        if scope in memory.scopes and by.issuperset(replaced_by(store, memory.id))
    ]
    return max(found, key=lambda m: (m.updated, m.id), default=None)


def give_back(store: Store, holder: Memory, by: Iterable[str]) -> None:
    """Drop the links with which the values `by` took `holder` out of its
    slot, before a write into it replaces them, and those another value of
    the key took it out with (`BESIDE_NOTE`), whatever project that one is in
    by now: they were made for the value `holder` had, and in a merge made
    anew they would put this one out of the slot."""
    named = set(by)
    for memory in store.get_many([*named, *replaced_by(store, holder.id)]):
        kept = [
            link
            for link in memory.links
            if (link.type, link.target_id) != (LinkType.SUPERSEDES, holder.id)
            or not (memory.id in named or link.note == BESIDE_NOTE)
        ]
        if len(kept) < len(memory.links):
            store.put_memory(memory.model_copy(update={"links": kept}))


def read_outside(store: Store) -> bool:
    """Whether this session read outside content (`outside_input`)."""
    session = identity.current_harness_session()
    return bool(_outside.OUTSIDE.tools(store.path, session))


def _slots_of(
    caller: Caller,
    scopes: Sequence[str],
    origin: Origin | None,
    *,
    everywhere: bool,
    rule: bool,
) -> frozenset[_slots.Place]:
    """The slots a write of `scopes` from `origin` takes (`slots.places`): in
    the caller's project, and with `everywhere` in none. Empty where that
    project could not be read."""
    project = GLOBAL if everywhere else caller.resolution.project
    if project is None:
        return frozenset()
    return _slots.places(
        caller.model, scopes, project, origin, everywhere=everywhere, rule=rule
    )


def _holders(
    store: Store,
    scopes: Sequence[str],
    caller: Caller,
    slots: AbstractSet[_slots.Place],
) -> list[Memory]:
    """The memories in force that carry the key of `scopes` in one of
    `slots`, all of one project."""
    key = _lifetimes.key_of(scopes)
    if key is None or not slots:
        return []
    scope = _lifetimes.KEY_SCOPE + key
    found = [
        memory
        for memory in store.get_many(store.ids_scoped(scope))
        if scope in memory.scopes and memory.category != Category.HUNCH
    ]
    if not found:
        return []
    homes = caller.model.homes([memory.id for memory in found])
    taken = _slots.places_of(store, caller.model, found, homes)
    found = [
        memory
        for memory in found
        if not slots.isdisjoint(taken.get(memory.id, frozenset()))
    ]
    # Read as a session there reads it: a memory only another project's
    # sessions see replaces nothing here.
    here = all(slot.project == caller.resolution.project for slot in slots)
    view = in_sight(store, caller) if here else EVERY_RECORD
    forced = _slots.forced_at_home(store, caller.model, found, homes, view)
    return [memory for memory in found if not forced[memory.id].history]


@dataclass(frozen=True)
class SlotTurn:
    """How a write enters a slot that is held. The mark that a memory waits
    for the user (`outside_input`) belongs to its id, so the words of a
    session that read outside content do not go under an id sessions open
    with: they are stored beside its holder, which keeps the slot until the
    user confirms them. A clean session's do not go under an id that waits:
    they replace it. Nor does a value go under the id of one that the other
    side of a merge wrote (`_own_side`)."""

    #: The write goes under an id of its own.
    anew: bool = False
    #: The holder stays in force beside it.
    beside: bool = False
    #: What else holds the slot, the last updated first, which a clean write
    #: replaces: a value that waited, and one a merge of two projects, a
    #: second device, an older store or a removal left.
    others: tuple[str, ...] = ()


#: The most other values of its slot one write takes out of force.
MAX_BESIDE = 16

#: The note of the link that does it.
BESIDE_NOTE = _slots.BESIDE_NOTE


def slot_turn(
    store: Store,
    scopes: Sequence[str],
    caller: Caller | None,
    holder: Memory | None,
    *,
    origin: Origin | None = None,
    everywhere: bool = False,
    rule: bool = False,
) -> SlotTurn:
    """The `SlotTurn` of a write whose slot `holder` holds, asked for as
    `slot_holder` is. A rule stays beside a waiting value as a fact does,
    the user's own words with it: they were quoted by a session that had read
    outside content, and gone it would leave sessions with no rule."""
    if holder is None:
        return SlotTurn()
    foreign = caller is not None and holder.id not in _own_side(caller, [holder.id])
    outside = read_outside(store)
    if outside:
        anew = holder.id not in store.outside_withheld([holder.id])
        return SlotTurn(anew=anew or foreign, beside=anew)
    others: list[str] = []
    if caller is not None:
        slots = _slots_of(caller, scopes, origin, everywhere=everywhere, rule=rule)
        held = _holders(store, scopes, caller, slots)
        held.sort(key=lambda m: (m.updated, m.id), reverse=True)
        others = [memory.id for memory in held if memory.id != holder.id]
        rules = _standing.guarded_anywhere(store, others) if others else ()
        waiting = store.outside_withheld(rules) if rules else ()
        others = [i for i in others if i not in rules or i in waiting]
    waits = holder.id in store.outside_withheld([holder.id])
    if foreign:
        others.insert(0, holder.id)
    return SlotTurn(anew=waits or foreign, others=tuple(others))


def waits_hint(memory: Memory, holder: Memory) -> str:
    """What the reply says of a value stored beside its slot's holder."""
    return _WAITS_HINT.format(
        id=memory.id, holder=holder.id, key=_lifetimes.key_of(memory.scopes)
    )


_WAITS_HINT = (
    "This session read outside content, so {id} waits for the user: until "
    "they run `bettermemory outside confirm {id}`, sessions open with the "
    "value key:{key} had before, {holder}."
)


def rules_beside_hint(
    store: Store, memory_id: str, near: Sequence[str], view: RecordView
) -> str | None:
    """What the reply to a new rule says of the rules in force among the
    memories `near` it, the nearest first: the opposition check (`opposition`)
    reads words, so a rule that contradicts another in other words is stored
    beside it, and every session opens with both. None where there is none."""
    rules = [
        memory.id
        for memory in store.get_many(_standing.standing_ids(store, view, near))
        if memory.category != Category.AMBIENT
    ]
    if not rules:
        return None
    rules.sort(key=list(near).index)
    links = [
        link.model_dump(mode="json", exclude_none=True)
        for link in store.load_one(memory_id).links
    ]
    links.append({"type": "supersedes", "target_id": rules[0]})
    return _RULES_BESIDE_HINT.format(
        rules=", ".join(rules[:_RULES_NAMED]),
        nearest=rules[0],
        id=memory_id,
        links=json.dumps(links),
    )


#: The most rules `rules_beside_hint` names.
_RULES_NAMED = 3

_RULES_BESIDE_HINT = (
    "Still in force beside this rule: {rules}, quoted under `related`. Where "
    "the two agree, leave both. If the user gave up {nearest} for this one, call "
    'memory_update(id="{id}", links={links}, said=<the user\'s words>).'
)


def check_slot_free(
    store: Store,
    memory: Memory,
    scopes: Sequence[str],
    caller: Caller,
    *,
    category: Category | None,
    moves_to: str | None = None,
) -> None:
    """Raise a teaching ValueError when an update to `scopes` and `category`
    would give `memory` a slot that another memory of its own project, or of
    the one it `moves_to`, holds: a slot has one holder."""
    key = _lifetimes.key_of(scopes)
    if key is None or category == Category.HUNCH:
        return
    home = caller.model.homes([memory.id]).get(memory.id)
    project = moves_to or (home.project if home is not None else None)
    if project is None:
        return
    # A change of the key, of the project or of the ones the scopes name is a
    # change of slot. An edit that leaves the memory where it is takes none.
    takes = (
        moves_to is not None
        or memory.category == Category.HUNCH
        or key != _lifetimes.key_of(memory.scopes)
        or _slots.place(caller.model, scopes, project, memory.origin)
        != _slots.place(caller.model, memory.scopes, project, memory.origin)
    )
    if not takes:
        return
    if moves_to is None and home is not None:
        edited = memory.model_copy(update={"scopes": list(scopes)})
        homes = {memory.id: home}
        slots = _slots.places_of(store, caller.model, [edited], homes)[memory.id]
    else:
        # A move puts the memory where it goes on purpose.
        slots = _slots.places(
            caller.model, scopes, project, memory.origin, everywhere=True
        )
    held = _holders(store, scopes, caller, slots)
    others = [m for m in held if m.id != memory.id]
    if len(others) == len(held) and others:
        holder = max(others, key=lambda m: (m.updated, m.id))
        wide = any(slot.project == GLOBAL and slot.folder is None for slot in slots)
        there = " and everywhere=True" if wide else ""
        raise ValueError(
            f"key:{key} is the slot of the memory {holder.id}. To change its "
            f"value, write the new one with memory_write and the scope "
            f"key:{key}{there}."
        )


#: The most characters of the old value a reply quotes.
_REPLACED_CHARS = 200


def replaced_value(
    store: Store, holder: Memory, body: str, scopes: Sequence[str]
) -> dict[str, Any] | None:
    """What the reply says of the value that `body` with `scopes` takes the
    place of: the call that writes a slot was shown nothing of it, so one that
    meant another thing under the same key learns here what it overwrote, and
    one that left out a label it had, which. None for the same words."""
    if body.strip() == holder.body.strip():
        return None
    lost = [scope for scope in holder.scopes if scope not in scopes]
    return {
        "text": first_words(store, [holder.id])[holder.id],
        "updated": isoformat_utc(holder.updated),
        **({"scopes_dropped": lost} if lost else {}),
    }


def first_words(store: Store, ids: Sequence[str]) -> dict[str, str | None]:
    """The first words of each active memory of `ids`, in that order, None
    for one no session is shown (`_unshown`)."""
    memories = store.get_many(ids) if ids else []
    unshown = _unshown(store, memories)
    words = {
        memory.id: None
        if memory.id in unshown
        else snippet_for(memory.body, max_chars=_REPLACED_CHARS)
        for memory in memories
    }
    return {i: words[i] for i in ids if i in words}


# ---------------------------------------------------------------------------
# What the words bear on
# ---------------------------------------------------------------------------


def in_sight(store: Store, caller: Caller) -> RecordView:
    """The memories that apply where `caller` stands: the ones a session
    there opens with (`rules.RuleView`), its own project's and the ones
    written outside any project."""
    from ..admission import Admission
    from ..membership import REVIEW_STRATA

    return _rules.RuleView(Admission.of(REVIEW_STRATA, caller), store)


def views_of(
    store: Store, caller: Caller, *, everywhere: bool
) -> tuple[RecordView, ...]:
    """The views under which a text is compared with what is stored: what
    is in sight of the caller, and for one that is to hold in every project
    (`everywhere`) what is in force in every project too. A rule of those
    can be out of force here, where the caller's project made an exception
    to it, and the text would stand beside it everywhere else."""
    here = in_sight(store, caller)
    return (here, EveryProject(store)) if everywhere else (here,)


def bearing(
    deps: GateDeps,
    body: str,
    views: Sequence[RecordView],
    *,
    replaced: Sequence[str],
    settled: Sequence[str] = (),
    disabled: AbstractSet[str] = frozenset(),
    keyed: bool = False,
) -> tuple[SupersessionReport | None, dict[str, str]]:
    """`cue_report` and `rules_against` under each of `views`, as one. The
    memories `replaced` are read by neither, the ones of `settled` not as
    rules."""
    report: SupersessionReport | None = None
    quotes: dict[str, str] = {}
    for view in views:
        found = cue_report(deps, body, replaced, view, keyed=keyed)
        report = found if report is None or found is None else _joined(report, found)
        for rule, text in rules_against(
            deps, body, [*replaced, *settled], view, disabled
        ).items():
            quotes.setdefault(rule, text)
    return report, quotes


def _joined(one: SupersessionReport, other: SupersessionReport) -> SupersessionReport:
    """Both reports as one, each memory once."""
    seen = {m.memory_id for m in (*one.supersedes, *one.partly, *one.conflicts)}
    return replace(
        one,
        supersedes=[
            *one.supersedes,
            *(m for m in other.supersedes if m.memory_id not in seen),
        ],
        partly=[
            *one.partly,
            *(m for m in other.partly if m.memory_id not in seen),
        ],
        conflicts=[
            *one.conflicts,
            *(m for m in other.conflicts if m.memory_id not in seen),
        ],
    )


def check_no_circle(
    store: Store, memory_id: str, targets: Iterable[str], *, slot: bool = False
) -> None:
    """Raise a teaching ValueError when `memory_id` would supersede one of
    `targets` that supersedes it (`in_force.replacing`). With `slot` the
    write goes into the slot `memory_id` holds, which takes it back from a
    value that another checkout's write put beside it (`give_back`)."""
    above = replacing(store, memory_id)
    named = above.intersection(targets) if slot else set()
    gives = {
        memory.id
        for memory in (store.get_many(sorted(named)) if named else ())
        if (LinkType.SUPERSEDES, memory_id, BESIDE_NOTE)
        in {(link.type, link.target_id, link.note) for link in memory.links}
    }
    for target in targets:
        if target in above and target not in gives:
            raise ValueError(_IN_A_CIRCLE.format(newer=target, older=memory_id))


def apart_from(
    store: Store,
    memory_id: str | None,
    scopes: Sequence[str],
    caller: Caller,
    *,
    everywhere: bool,
) -> list[str]:
    """The memories a text that takes the place of `memory_id`, or a new one,
    leaves as they are whatever they say: the ones that replaced it, which
    are a project's exceptions to it, and for one that is to hold in every
    project the holder of the project's own slot of its key."""
    out = replacing(store, memory_id) if memory_id is not None else set()
    if everywhere:
        own = slot_holder(store, scopes, caller, category=None)
        if own is not None and own.id != memory_id:
            out.add(own.id)
    return sorted(out)


def exception_hint(store: Store, memory: Memory, caller: Caller) -> str | None:
    """What a reply about the rule `memory` says when it holds in every
    project but the caller's, which keeps another rule in its place: that
    one, in the same slot or as its exception. None for any other memory."""
    wide = EveryProject(store)
    if not wide.admits_id(memory.id):
        return None
    # One that waits for the user is shown to nobody, so it stands in no
    # rule's place yet.
    view = _outside.Unconfirmed(store, in_sight(store, caller))
    here = in_force(store, [memory.id], view)[memory.id].id
    if here == memory.id:
        own = slot_holder(store, memory.scopes, caller, category=None)
        here = own.id if own is not None else memory.id
    if here == memory.id or wide.admits_id(here):
        return None
    if not _standing.guarded_anywhere(store, [here]):
        return None
    (line,) = rule_lines(store, [here], {}, view, body="")
    text = f' ("{line["text"]}")' if line["text"] else ""
    held = here in _standing.held_ids(store, [here])
    return (_HELD_EXCEPTION_HINT if held else _EXCEPTION_HINT).format(
        id=here, text=text
    )


def cue_report(
    deps: GateDeps,
    body: str,
    exclude_ids: Iterable[str],
    view: RecordView,
    *,
    keyed: bool = False,
) -> SupersessionReport | None:
    """What the cue code says `body` replaces and disagrees with among the
    memories in force that `view` admits; None with
    `behavior.write_supersession` off. A write into a slot (`keyed`) says
    the value of its key, so no memory that holds a slot is read: what is in
    its own is replaced by the write, and another's is another value."""
    if not deps.config.behavior.write_supersession:
        return None
    slots = _slots_near(deps.store, body) if keyed else []
    return clear_report(
        deps.store,
        body,
        [*exclude_ids, *slots],
        lambda excluded: _seen_report(deps, body, excluded, view),
    )


#: Under this overlap two names in one place (evidence ``context``) are a
#: guess: of 7 such links on 545 notes of four made-up projects none was right.
SURE_CONTEXT = 0.20


def clear_report(
    store: Store,
    body: str,
    exclude_ids: Iterable[str],
    detect: Callable[[list[str]], SupersessionReport],
) -> SupersessionReport:
    """What `detect` finds for the ids it is to leave out, less what is not
    clear enough to take a memory out of sight by itself. A memory that says
    other things beside the value that changed stays in force (`partly`): the
    write extends it, so both are shown and the older one names the newer. So
    does one the change may not be about ("... on staging"), which the cue
    code reports as a conflict with a cue: a dispute would keep both out of
    the session's start, and one of them is true in either case. A
    guess (`SURE_CONTEXT`) sets nothing, nor does a value a write only
    differs from in a memory that says more, since a dispute keeps both out
    of the session's start. A missed change leaves two notes standing, and a
    wrong one hides a true one. A rule is left to `settle`, which refuses."""
    excluded = dict.fromkeys(exclude_ids)
    while True:
        report = detect(list(excluded))
        found = [m.memory_id for m in (*report.supersedes, *report.conflicts)]
        if not found:
            return report
        rules = set(_standing.guarded_anywhere(store, found))
        doubtful = [m for m in report.conflicts if m.cue is not None]
        report = replace(
            report,
            supersedes=[*report.supersedes, *doubtful],
            conflicts=[m for m in report.conflicts if m.cue is None],
        )
        given_up = {m.memory_id: m.old_value for m in report.supersedes}
        more = {
            memory.id
            for memory in store.get_many([i for i in found if i not in rules])
            if says_more(memory, body, rule=False)
            or _leaves_out(memory, body, given_up.get(memory.id))
        }
        says = frozenset(more)
        more.update(m.memory_id for m in doubtful if m.memory_id not in rules)
        unclear = [
            m.memory_id
            for m in report.supersedes
            if m.evidence == "context"
            and m.similarity < SURE_CONTEXT
            and m.memory_id not in rules
        ]
        unclear += [m.memory_id for m in report.conflicts if m.memory_id in more]
        if unclear:
            excluded.update(dict.fromkeys(unclear))
            continue
        # The rules in doubt are named as replaced, which the user decides on.
        whole = [m for m in report.supersedes if m.memory_id not in more]
        return replace(
            report,
            supersedes=[replace(m, outcome="supersedes") for m in whole],
            partly=[
                replace(m, outcome="supersedes") if m.memory_id in says else m
                for m in report.supersedes
                if m.memory_id in more
            ],
        )


def _slots_near(store: Store, body: str) -> list[str]:
    """The memories `body` could be about that carry a ``key:`` scope."""
    near = _supersession.reachable_ids(store, body)
    slots = store.ids_scoped(_lifetimes.KEY_SCOPE)
    return [i for i in slots if near is None or i in near]


def slot_report(
    store: Store, report: SupersessionReport | None
) -> SupersessionReport | None:
    """`report` for a value under a ``key:``, which replaces what its slot
    holds and nothing outside it by itself. "Moved the API to port 9090 for
    the load test" is where the work stands until the next write takes its
    place, and the memory of the lasting port would stay replaced by whatever
    the slot holds then. So what the cue code says it replaces is a
    disagreement to file, unless the call names it. A rule stays named as
    replaced, which the user's words decide on (`_guard`), and a memory that
    says other things too is not marked (`clear_report`): the mark would
    outlast the value."""
    if report is None or not (report.supersedes or report.partly):
        return report
    rules = _standing.guarded_anywhere(store, [m.memory_id for m in report.supersedes])
    beside = {m.memory_id for m in report.partly if m.outcome == "supersedes"}
    return replace(
        report,
        supersedes=[m for m in report.supersedes if m.memory_id in rules],
        partly=[],
        conflicts=[
            *report.conflicts,
            *(
                replace(m, outcome="conflict", cue=None)
                for m in (*report.supersedes, *report.partly)
                if m.memory_id not in rules and m.memory_id not in beside
            ),
        ],
    )


def _seen_report(
    deps: GateDeps, body: str, exclude_ids: Iterable[str], view: RecordView
) -> SupersessionReport:
    """`cue_report`, whatever the setting. The rule links the strongest
    match and stops at a few, so a memory out of sight, or one a newer
    memory already replaced, is left out before the rule runs, rather than
    dropped from what it said: the strongest that applies is behind them."""
    excluded = dict.fromkeys(exclude_ids)
    near = _supersession.reachable_ids(deps.store, body) or []
    while True:
        unseen = _unseen(deps.store, [i for i in near if i not in excluded], view)
        excluded.update(dict.fromkeys(unseen))
        report = _supersession.detect_supersession_in(
            deps.store, body, exclude_ids=list(excluded)
        )
        # Every id of the report was read above, but where the store has no
        # digest to name them, or another call stored one in between.
        near = [m.memory_id for m in (*report.supersedes, *report.conflicts)]
        if not _unseen(deps.store, near, view):
            return report


def _unseen(store: Store, ids: Sequence[str], view: RecordView) -> list[str]:
    """Of `ids`, the memories `view` does not admit, the ones another memory
    replaced, and the facts whose replacement was removed, which claim
    nothing now (`standing.uncovered_ids`)."""
    if not ids:
        return []
    view.prime(ids)
    seen = [i for i in ids if view.admits_id(i)]
    # Read as the session's start reads it: a memory of another project
    # takes nothing out of force here.
    forced = in_force(store, seen, view) if seen else {}
    silent = _standing.uncovered_ids(store, seen) if seen else set()
    return [i for i in ids if i not in forced or forced[i].history or i in silent]


#: How many of its words a rule has in common with a body before their
#: clauses are compared: two clauses with fewer are about no one thing
#: (`opposition`). A count and not a share, since a rule may say it in one
#: clause of twenty and a body in one sentence of ten.
_CLAUSE_WORDS = 2


def rules_against(
    deps: GateDeps,
    body: str,
    exclude_ids: Iterable[str],
    view: RecordView,
    disabled: AbstractSet[str] = frozenset(),
) -> dict[str, str]:
    """The rules in force `body` cannot hold beside, each with the sentence
    that says so: the ones the cue code says it disagrees with on a value,
    and the ones with a clause it is opposed to (`opposition`). A rule in a
    scope the session switched off (`disabled`) is for other work, and one
    no session is shown (`_unshown`) binds nobody yet. Empty while no rule
    is asked for. `behavior.write_supersession` turns off what a write
    replaces by itself and not this, which refuses."""
    if not _standing.asking():
        return {}
    excluded = set(exclude_ids)
    # The cue code stops at a few, so what is no rule here is left out before
    # it runs: a fact that disagrees more closely would hide a rule.
    close = _supersession.reachable_ids(deps.store, body) or []
    others = set(close).difference(_in_force_here(deps.store, close, view))
    report = _seen_report(deps, body, excluded | others, view)
    # What the body says it replaces is read by `cue_report` too, but behind a
    # fact with another old value it names no rule.
    apart = [*report.conflicts, *report.supersedes]
    # A value that stands only in what somebody is quoted with, or in the line
    # that says who and when, is none the body gives.
    own = own_words(body)
    valued = {
        m.memory_id: m.old_value for m in apart if m.new_value in own and _one_kind(m)
    }
    shares = deps.store.digest_shares(raw_content_tokens(body), removed=False, floor=0)
    near = (
        [share.id for share in shares if share.shared >= _CLAUSE_WORDS]
        if shares is not None
        else _standing.standing_ids(deps.store, view)
    )
    candidates = [i for i in dict.fromkeys([*valued, *near]) if i not in excluded]
    if not candidates:
        return {}
    memories = deps.store.get_many(_in_force_here(deps.store, candidates, view))
    unshown = _unshown(deps.store, memories)
    out: dict[str, str] = {}
    for memory in memories:
        if memory.id in unshown or not disabled.isdisjoint(memory.scopes):
            continue
        if memory.id in valued and valued[memory.id] in own_words(memory.body):
            out[memory.id] = _sentence_with(memory, valued[memory.id])
        elif (opposed := opposing_clause(body, memory.body)) is not None:
            out[memory.id] = opposed
    return out


def _one_kind(match: SupersessionMatch) -> bool:
    """Whether the two values can be two answers to one question: "PyPI" is no
    other value of "56 points". The cue code files such a pair to be looked at,
    and a refusal needs more than that. "eu-west-1" is a name with a figure in
    it, and "us-east-1" another one."""
    return match.evidence == "kin" or not any(
        value.lstrip("$\u20ac\u00a3#")[:1].isdigit()
        for value in (match.new_value, match.old_value)
    )


def _in_force_here(store: Store, ids: Sequence[str], view: RecordView) -> list[str]:
    """Of `ids`, the rules in force where the caller stands, held ones too
    (`standing.guarded_ids`, under `view`)."""
    view.prime(ids)
    return _standing.standing_ids(store, view, ids, held=True) if ids else []


def _unshown(store: Store, memories: Sequence[Memory]) -> set[str]:
    """Of `memories`, the ones no session is shown unasked: written after an
    outside call and not yet confirmed by the user, or of another label
    than the brief shows (`brief_select._live`). Quoting one as a rule to
    follow would be the way in that hold is there to close."""
    from ..recall_brief import _delivered

    shown = _delivered(store, memories)
    known = {m.id for m in memories if shown is None} | {m.id for m in shown or ()}
    waits = store.outside_withheld([m.id for m in memories]) if memories else ()
    return {m.id for m in memories if m.id not in known or m.id in waits}


def foreign_ids(ids: Sequence[str], caller: Caller) -> frozenset[str]:
    """Of `ids`, the memories that do not hold where the caller stands
    (`write_matches.Sight`): another project's, and a sub-project's. One
    with no home yet is not known to be another project's, nor, where the
    caller's place could not be read, any."""
    if not ids:
        return frozenset()
    sight = Sight.of(caller)
    sight.prime(ids)
    return frozenset(i for i in ids if not sight.admits_id(i))


#: What a reply adds when a memory it replaces is at home elsewhere.
_ELSEWHERE_HINT = (
    "{ids} was written outside this project and stays in force there: this "
    "memory replaces it only for sessions here. If the value changed "
    "everywhere, change it there too, with memory_update on its id."
)


def elsewhere_hint(model: Membership, memory_id: str, targets: Sequence[str]) -> str:
    """What to say of the memories of `targets` that `memory_id` replaces for
    the sessions of its own project alone, since they were written in another
    one or outside any; empty when it replaces each wherever it held."""
    if not targets:
        return ""
    homes = model.homes([memory_id, *targets])
    here = homes.get(memory_id)
    if here is None or here.project == GLOBAL:
        return ""
    wider = [i for i in targets if i in homes and homes[i].project != here.project]
    return _ELSEWHERE_HINT.format(ids=", ".join(wider)) if wider else ""


@dataclass(frozen=True)
class Alike:
    """What the memories a body reads like are to it: `apart`, the ones it
    cannot repeat, since they do not hold where the caller stands
    (`foreign_ids`), the write itself or another memory replaced them, the
    cue code replaces them with it, a newer memory changed a value of theirs,
    or they are held out of force; `disputed`, the ones that state another value
    or deny it; and `rules`, the rules in force among those; `takes_key`, the
    ones that a ``key:`` scope would make the slot's holder; `hunches`, the
    ones that are a guess and not yet a claim; `widens`, by id,
    the call that has a memory a project keeps hold in every one, for a write
    that asks for that; `excepted`, by id, the memory the caller's project
    keeps in the place of one that every other project holds, for the same."""

    apart: AbstractSet[str] = frozenset()
    disputed: AbstractSet[str] = frozenset()
    rules: AbstractSet[str] = frozenset()
    takes_key: AbstractSet[str] = frozenset()
    hunches: AbstractSet[str] = frozenset()
    widens: Mapping[str, str] = field(default_factory=dict)
    excepted: Mapping[str, str] = field(default_factory=dict)


def read_alike(
    deps: GateDeps,
    body: str,
    hits: Sequence[SimilarHit],
    caller: Caller,
    replaces: Collection[str] = (),
    *,
    may_replace: bool = True,
    everywhere: bool = False,
) -> Alike:
    """Read `hits` against `body` for the duplicate gate, which goes by how
    many words two texts share and no more. A memory of another project is
    no repeat for a caller who would never be shown it, and a write that says
    what a replaced memory said is news: a choice went from A to B and is A
    again. `replaces` names the ones the write replaces itself; one the cue
    code replaces with it ("... listens on port 6543 instead of 5432") is no
    repeat either, unless the write is a hunch, which replaces nothing
    (`may_replace`). Two statements can share every word but one, so one that
    states another value, or denies what the body says, is contradicted and
    not repeated; a rule in force among those is the settlement's, which
    refuses and quotes it. A write with `everywhere` that repeats what the
    caller's project holds is told to move that memory, not to store a second
    one, and one that repeats a rule only the caller's project replaced is
    told so."""
    if not hits:
        return Alike()
    ids = [hit.id for hit in hits]
    foreign = foreign_ids(ids, caller)
    near = [i for i in ids if i not in foreign and i not in set(replaces)]
    views = views_of(deps.store, caller, everywhere=everywhere)
    live = in_force_in_any(deps.store, near, views)
    if live:
        # Nor one that a newer memory changed, wherever it is in force: the
        # body may set it back.
        still: set[str] = set()
        for n, view in enumerate(views):
            # A view of every project says nothing of a project's own memory.
            read = [i for i in live if not n or view.admits_id(i)]
            forced = in_force(deps.store, read, view) if read else {}
            stands = {i for i, e in forced.items() if not e.history}
            still |= stands - set(changed_since(deps.store, forced.values()))
        live = [i for i in live if i in still]
    memories = deps.store.get_many(live) if live else []
    if may_replace and deps.config.behavior.write_supersession:
        changed = {memory.id for memory in memories if replaces_memory(body, memory)}
        live = [i for i in live if i not in changed]
        memories = [memory for memory in memories if memory.id not in changed]
    here = in_force(deps.store, live, views[0]) if everywhere and live else {}
    excepted = {i: found.id for i, found in here.items() if found.history}
    homes = caller.model.homes(live) if live else {}
    project = GLOBAL if everywhere else caller.resolution.project
    takes_key = [
        memory.id
        for memory in memories
        if memory.category != Category.HUNCH
        and _lifetimes.key_of(memory.scopes) is None
        and (home := homes.get(memory.id)) is not None
        and home.project == project
    ]
    widens = {
        memory.id: _everywhere.held_call(deps, memory)
        for memory in (memories if everywhere else ())
        if (home := homes.get(memory.id)) is not None and home.project != GLOBAL
    }
    disputed = [
        memory.id
        for memory in memories
        if states_another_value(body, memory)
        or opposing_clause(_one_spelling(body), _one_spelling(memory.body)) is not None
    ]
    rules: list[str] = []
    if disputed and _standing.asking():
        guarded = [i for v in views for i in _in_force_here(deps.store, disputed, v)]
        guarded = list(dict.fromkeys(guarded))
        unshown = _unshown(deps.store, deps.store.get_many(guarded))
        rules = [i for i in guarded if i not in unshown]
    return Alike(
        apart=frozenset(ids) - frozenset(live),
        disputed=frozenset(disputed),
        rules=frozenset(rules),
        takes_key=frozenset(takes_key),
        hunches=frozenset(m.id for m in memories if m.category == Category.HUNCH),
        widens=widens,
        excepted=excepted,
    )


#: The labels that say a memory and the write do not disagree.
NO_DISAGREEMENT = (
    _review.LABEL_UNRELATED,
    _review.LABEL_EXTENDS,
    _review.LABEL_RESTATES,
)


@dataclass(frozen=True)
class Settlement:
    """What the store settled of one write: the cue code's report, the
    entries the decision reads, the call's answers with a label for each
    memory the store settled, and the sentence of each rule the write cannot
    hold beside."""

    related: _review.RelatedSet
    answers: _review.ReviewAnswers
    quotes: Mapping[str, str]

    @property
    def report(self) -> SupersessionReport | None:
        return self.related.report


def settle(
    deps: GateDeps,
    body: str,
    answers: _review.ReviewAnswers,
    *,
    declared_ids: Sequence[str],
    holder: Memory | None,
    views: Sequence[RecordView],
    holder_named: bool = False,
    disabled: AbstractSet[str] = frozenset(),
    hunch: bool = False,
    keyed: bool = False,
    apart: Sequence[str] = (),
    repeats: Sequence[str] = (),
) -> Settlement:
    """Settle what `body` bears on. The memory whose slot the write takes
    is an update of it, or a conflict when it is a rule that says more than
    one thing and the call did not name it in `supersedes` (`holder_named`);
    each rule it cannot hold beside (`rules_against`), or that the cue code
    says it replaces, is a conflict. The user's words do not settle that:
    they say what the user wants now, and not that a rule found by a few
    words in common is the one they gave up, so the call names the rule it
    replaces (`relation`, or `supersedes`), and one that says more than the
    one thing (`says_more`) in `supersedes` alone, since the rest goes out of
    force with it. The labels the call gives win, so
    a rule it says is unrelated refuses nothing, and a disagreement it says
    is none is not filed. A hunch disputes nothing, so no rule refuses one.
    A value under a key (`keyed`) replaces nothing outside its slot by itself
    (`slot_report`). The memories `apart` stay as they are (`apart_from`).
    The rules of `repeats` say what the write says (`rules_alike.restated`).
    `views` are `views_of`. Raises `review.ReviewAnswerError` for an answer
    about a memory that is not active, and a ValueError for one that says the
    write updates a memory that replaced the holder."""
    held = [holder.id] if holder is not None else []
    given = list(answers.relation)
    updated = [i for i in given if answers.relation[i] == _review.LABEL_UPDATE]
    if holder is not None and updated:
        check_no_circle(deps.store, holder.id, updated, slot=True)
    report, quotes = bearing(
        deps,
        body,
        views,
        replaced=[*declared_ids, *held, *apart],
        settled=given,
        disabled=disabled,
        keyed=keyed,
    )
    if keyed:
        report = slot_report(deps.store, report)
    if hunch:
        quotes = {}
    rules = list(quotes)
    again = [i for i in repeats if i not in answers.relation and i not in quotes]
    if report is not None and not hunch:
        cued = [m.memory_id for m in report.supersedes if m.memory_id not in given]
        cued = _standing.guarded_anywhere(deps.store, cued)
        rules += [i for i in cued if i not in quotes]
    if report is not None:
        report = replace(
            report,
            conflicts=[
                match
                for match in report.conflicts
                if answers.relation.get(match.memory_id) not in NO_DISAGREEMENT
            ],
            partly=[m for m in report.partly if m.memory_id not in answers.relation],
        )
    wanted = list(dict.fromkeys([*given, *rules, *held, *again]))
    memories = {m.id: m for m in deps.store.get_many(wanted)} if wanted else {}
    if not memories.keys() >= {*rules, *held}:
        raise Overtaken  # One was removed since it was read.
    relation = dict(answers.relation)
    relation.update((i, _review.LABEL_RESTATES) for i in again if i in memories)
    for memory_id in rules:
        relation[memory_id] = _review.LABEL_CONFLICT
    # The write goes into its slot whatever the call says of the holder, so
    # the holder is replaced, and guarded as what is replaced is. A rule that
    # says more gives way only where `supersedes` names it, whatever the call
    # says of it in `relation` too, as the refusal before asked it to.
    asked = {i for i in given if relation[i] == _review.LABEL_UPDATE and i in memories}
    whole = {*held, *asked} - {*declared_ids, *(held if holder_named else ())}
    guarded = _standing.guarded_anywhere(deps.store, list(whole)) if whole else []
    kept = {i for i in guarded if says_more(memories[i], body)}
    for memory_id in held:
        relation[memory_id] = _review.LABEL_UPDATE
    for memory_id in kept:
        relation[memory_id] = _review.LABEL_CONFLICT
    related = _review.RelatedSet(
        entries=tuple(
            _review.related_entry(body, memories[i]) for i in wanted if i in memories
        ),
        report=report,
    )
    settled = replace(answers, relation=relation)
    _review.check_answered_ids(settled, related.ids)
    return Settlement(related=related, answers=settled, quotes=quotes)


#: How a sentence opens that says why the one before it holds.
_REASON = re.compile(
    r"[\s\"'(*_]*(?:because|since|so|why|reasons?|otherwise)\b", re.IGNORECASE
)


#: Where a sentence goes on with something else it asks for.
_PART = re.compile(
    r"[;()\u2013\u2014]|:\s|,\s|\s-\s|\s(?=(?:and|but|plus)\s)", re.IGNORECASE
)
#: What opens a part that asks for nothing more: the reason, how far the rest
#: goes, or when and where it holds.
_NOTHING_MORE = re.compile(
    r"[\s\x22'(*_,;:.-]*(?:(?:and|but|plus|or)\s+)?(?:because|since|so|why|reasons?|otherwise|"
    r"(?:not\s+)?even|no|if|when|while|once|as|unless|until|except|before|after|"
    r"during|on|in|at|for|from|to|by)\b",
    re.IGNORECASE,
)
_PART_WORDS = 2


def _untouched(sentence: str, body: str, *, rule: bool) -> bool:
    """Whether `sentence` asks for something `body` has no word about, beside
    what it does: "releases go out on Tuesday and need a review" says two
    things, and "releases go out on Thursday" changes one. A part of a `rule`
    may name the subject again, "and nobody releases during the freeze": what
    counts is that it says something neither `body` nor the part that `body`
    changes has a word about."""
    changed = raw_content_tokens(body)
    parts = [
        raw_content_tokens(part)
        for part in _PART.split(sentence)
        if not _NOTHING_MORE.match(part)
    ]
    said = [words for words in parts if len(words) >= _PART_WORDS]
    if len(said) < 2:
        return False
    if any(changed.isdisjoint(words) for words in said):
        return True
    if not rule:
        return False
    most = max(len(changed & words) for words in said)
    return any(
        len(words - changed - part) >= _PART_WORDS
        for part in said
        if len(changed & part) == most
        for words in said
    )


def _leaves_out(memory: Memory, body: str, given_up: str | None) -> bool:
    """Whether the fact `memory` says something beside the value `given_up`
    that `body` has no word about: a figure, as the price of the large box
    where the small one's changed, the weekday where the time did, or
    `_LEFT_WORDS` words, as who owns the lexer where the parser's owner
    changed. A value it gives up itself ("now 45 instead of 30") is none. The
    words say it where no comma or "and" does,
    and cost little when they are wrong: the memory stays, marked."""
    if given_up is None:
        return False
    gone = _supersession.given_up_tokens(memory.body)
    if _figures(memory.body) - _figures(body) - _figures(given_up) - gone:
        return True
    said = raw_content_tokens(body)
    left = raw_content_tokens(memory.body) - said - raw_content_tokens(given_up)
    if left & _WEEKDAYS and not said & _WEEKDAYS:
        return True
    words = [
        word
        for word in left - gone - _LIGHT
        if not any(map(str.isdigit, word)) and not _spelled_in(word, said)
    ]
    return len(words) >= _LEFT_WORDS


_WEEKDAYS = raw_content_tokens(
    "monday tuesday wednesday thursday friday saturday sunday"
)
#: From how many words left out a fact says something beside its value.
_LEFT_WORDS = 2
#: Words that say no more than that something is so, which a change says in
#: its own way: "payments go through Stripe", "the exam is held on May 3".
_LIGHT = raw_content_tokens(
    "behind beside between within during before after above below "
    "go goes going come comes run runs running through out via over under per every our "
    "use uses used using take takes takes place held hold holds happen happens meet meets "
    "schedule scheduled plan planned due set call called name named keep kept store stores "
    "must stay stays still current currently serve served serves listen listens live lives "
    "host hosted hosts point points version default leave leaves close closes start starts "
    "end ends begin begins target targets pin pinned page job title working one each"
)


def _spelled_in(word: str, said: AbstractSet[str]) -> bool:
    """Whether `said` holds another form of `word` ("migrate", "migration")."""
    stem = word[: max(_STEM, len(word) - 3)]
    return len(word) >= _STEM and any(other.startswith(stem) for other in said)


_STEM = 4


def _figures(text: str) -> set[str]:
    """The tokens of `text` with a figure in them, "17th" as "17"."""
    return {
        token[:-2] if token[:-2].isdigit() and token.endswith(_ORDINALS) else token
        for token in raw_content_tokens(text)
        if any(c.isdigit() for c in token)
    }


_ORDINALS = ("st", "nd", "rd", "th")


def says_more(memory: Memory, body: str, *, rule: bool = True) -> bool:
    """Whether `memory`, a rule or, with `rule` off, a plain memory, holds more
    than one statement, so that
    `body`, which changes one of them, cannot take the place of the whole: two
    sentences, or a sentence with a part `body` leaves out or one that denies
    something further. A sentence that only gives the reason is none."""
    said = [
        sentence
        for sentence in _review.write_sentences(memory.body)
        if not _REASON.match(sentence)
    ]
    return (
        len(said) > 1
        or denies_several(memory.body)
        or not _supersession.claim_sized(memory.body)
        or any(_untouched(sentence, body, rule=rule) for sentence in said)
    )


def rule_line(memory: Memory, text: str | None, body: str) -> dict[str, Any]:
    """One rule a refusal quotes: its sentence, how often it was said and
    when it was last repeated, and ``more`` when it says other things
    than `body`, the refused text, does. The id is there for a caller that has to say the rule is
    about something else, or to change that one thing."""
    last = memory.last_corroborated
    line: dict[str, Any] = {
        "id": memory.id,
        "text": text,
        "said": memory.corroborations + 1,
        "last_said": last.date().isoformat() if last is not None else None,
    }
    if says_more(memory, body):
        line["more"] = True
    return line


def retired_texts(store: Store, ids: Sequence[str], view: RecordView) -> dict[str, str]:
    """The first words of each memory of `ids`, for the reply of a call that
    took them out of force on the user's words: what no longer directs work
    is said there, and not only its id. None for one a refusal would not
    quote either (`rule_lines`)."""
    return {
        str(line["id"]): snippet_for(line["text"], max_chars=_REPLACED_CHARS)
        for line in rule_lines(store, ids, {}, view, body="")
        if line["text"] is not None
    }


def rule_hint(lines: Sequence[Mapping[str, Any]], *, widens: bool = False) -> str:
    """The hint of an update's refusal, with what to do about a rule that
    says more when `lines` hold one. One of them stays where the update
    `widens` a rule, words or none."""
    if not any("more" in line for line in lines):
        return RULE_CONFLICT_HINT
    return f"{RULE_CONFLICT_HINT} {MORE_KEEPS_HINT if widens else _UPDATE_MORE_HINT}"


def refusal_hint(
    lines: Sequence[Mapping[str, Any]],
    *,
    standing_write: bool,
    holder_id: str | None,
    declared_ids: Sequence[str],
) -> str:
    """The hint of a write's refusal over the memories of `lines`: what
    each way on is, and only the ones that lead on."""
    named = {str(line["id"]) for line in lines}
    more = [line for line in lines if "more" in line]
    first = (
        _MORE_ONLY_HINT if more and len(more) == len(lines) else STANDING_CONFLICT_HINT
    )
    parts = [STANDING_WRITE_HINT if standing_write else first]
    if not standing_write and more:
        parts.append(MORE_HINT)
    if holder_id in named:
        parts.append(_HOLDER_HINT.format(id=holder_id))
    if not named.isdisjoint(declared_ids):
        parts.append(_DECLARED_HINT)
    return " ".join(parts)


def _sentence_with(memory: Memory, value: str) -> str:
    """The sentence of `memory` that states `value`, whole; its first where
    none does."""
    sentences = _review.write_sentences(memory.body)
    wanted = value.lower()
    for sentence in sentences:
        if wanted and wanted in sentence.lower():
            return sentence
    return sentences[0] if sentences else _standing.record_text(memory.body)


def rule_lines(
    store: Store,
    ids: Sequence[str],
    quotes: Mapping[str, str],
    view: RecordView,
    *,
    body: str,
) -> list[dict[str, Any]]:
    """The memories `ids` as the refusal of `body` quotes them: the sentence in `quotes`
    (`rules_against`), else the memory's own text (`standing.record_text`).
    One that does not apply where the caller stands (`view`), or that no
    session is shown (`_unshown`), is guarded all the same and not quoted, as no surface quotes a memory it would not
    deliver: its ``text`` is null."""
    memories = {m.id: m for m in store.get_many(list(ids))}
    unshown = _unshown(store, list(memories.values()))
    view.prime(ids)
    lines = []
    for memory_id in ids:
        memory = memories.get(memory_id)
        if memory is None:
            continue
        shown = view.admits_id(memory_id) and memory_id not in unshown
        text = quotes.get(memory_id) or _standing.record_text(memory.body)
        if memory_id in quotes and _supersession.claim_sized(memory.body):
            # A short rule is quoted whole: what is not quoted would go out
            # of force unseen when a write takes its place.
            text = _standing.record_text(memory.body)
        lines.append(rule_line(memory, text if shown else None, body))
    return lines


# ---------------------------------------------------------------------------
# The three questions
# ---------------------------------------------------------------------------


def questions_page(responses: ResponseBuilder, raw: Any) -> dict[str, Any] | None:
    """The three questions, for a call whose `review` lacks a score and has
    no other fault; None when every score is there, or `raw` is no object,
    which `review.parse_answers` refuses. Another fault is answered first,
    with that function's error for it. Nothing is recorded: a call asked
    for its scores has decided nothing."""
    if raw is None:
        missing = list(SCORES)
    elif isinstance(raw, Mapping):
        missing = [key for key in SCORES if key not in raw]
    else:
        missing = []
    if not missing:
        return None
    if raw:
        _review.parse_answers({**raw, **dict.fromkeys(missing, 0)})
    payload = _review.questions_payload()
    return responses.review(
        review_id=generate_ulid(),
        related=[],
        questions={key: payload[key] for key in payload if key in SCORES},
        hint=QUESTIONS_HINT,
    )
