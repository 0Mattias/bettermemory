"""What the session brief shows (ENG-408): which rules, current values and
recent memories, in which order. `brief_text` prints them.

- Rules: every record `rules.rule_ids` names that applies where the
  session starts, the ones of the caller's project first, then the ones
  written outside any project. In each group the ones an agent answered
  for come before the ones that only read as rules, then the ones the user
  repeated, and a rule two records hold prints once. One is printed whole,
  or without its reasons (`rules.rule_text`) when there is no room. One of
  every project gives way to the project's rule with its ``key:``. A
  session outside any project is shown the rules written there that name no
  project, and nothing else.
- Current values: the project's records in a ``key:`` slot, the newest
  record of each.
- Recent: the project's other records, eight at most, the ones the
  conversation bears on first.

A record of another label than local, imported or synced, one that waits
after an outside call, and one that is history or held out of force are in
none of them. One whose files are gone or say otherwise is shown with a mark
(`recall_checked`). A lapsed memory (`lifetimes`) and one with an open contradiction are
in neither of the last two.
"""

from __future__ import annotations

from collections.abc import Callable, Collection, Iterable, Mapping, Sequence
from dataclasses import dataclass, field
from datetime import datetime
from typing import TYPE_CHECKING

from . import lifetimes as _lifetimes
from . import outside_input as _outside
from . import rules as _rules
from .admission import Admission
from .brief_text import Item, Layout, lay_out, opening
from .config import Config
from .in_force import changed_since, in_force
from .membership import GLOBAL_RELATION, POOL_PREFILTER
from .membership_records import PROJECT_SCOPE
from .models import Category, Memory, Source
from .recall_admission import _contradiction_open
from .recall_checked import no_longer_so
from .recall_brief import _delivered, _ranked, _ranked_by, _suppressed_reason
from .recall_state import _DELIVERED_PROVENANCE
from .store import Store

if TYPE_CHECKING:
    from .admission import RecordView

__all__ = ["BRIEF_WORK", "BriefSelection", "brief_layout"]

#: How many recent memories the brief shows. Stage C (2026-10-24, 41
#: session starts replayed, the replies judged blind) scored eight standing
#: and eight recent pointers at +0.45 [+0.11, +0.82] against no brief, and
#: three of each at +0.16 [-0.17, +0.55]. The rules are not counted since
#: ENG-408: a rule that is left out is a rule that is broken.
BRIEF_WORK = 8
#: How many withheld candidates a `recall_suppressed` row names (design 4,
#: failure 8).
_SUPPRESSED_NAMED = 8


@dataclass(frozen=True)
class BriefSelection:
    """What the brief may show, in the order it is shown, or why there is
    nothing. `standing` holds the rules, the ones of `everywhere` last;
    `work` the current values (`values`), then the recent memories."""

    standing: list[Memory]
    work: list[Memory]
    #: "probe" when the owner's words ranked the lists, "recency" when
    #: there were none.
    ranked_by: str
    suppressed: tuple[dict[str, str], ...] = ()
    candidates: int = 0
    #: The rules written outside any project.
    everywhere: frozenset[str] = frozenset()
    #: How often the user said a rule, for the ones said more than once.
    said: Mapping[str, int] = field(default_factory=dict)
    #: The rules another record holds with other reasons, which only a
    #: search shows.
    varied: frozenset[str] = frozenset()
    values: frozenset[str] = frozenset()
    #: The records a part of which a newer one says has changed.
    changed: frozenset[str] = frozenset()
    #: The values a newer one waits beside (`_newer_waits`).
    waits: frozenset[str] = frozenset()
    #: What the files say against a record (`recall_checked.no_longer_so`).
    untrue: Mapping[str, str] = field(default_factory=dict)


def _live(
    store: Store, memories: Sequence[Memory], view: RecordView
) -> list[Memory] | None:
    """`memories` less the ones of another label than local, imported or
    synced, the ones written after an outside call and not yet confirmed, and the
    ones out of force under `view`; None when the store verifies no
    label.

    `view` is the rules' for every list. The brief shows no fact written
    outside any project, but one that replaced a record of this project
    still replaces it: `memory move ID --project global` moves the new
    value out of the project, not back to the old one."""
    found = _delivered(store, memories)
    if not found:
        return found
    ids = [memory.id for memory in found]
    outside = store.outside_withheld(ids)
    forced = in_force(store, ids, _outside.Unconfirmed(store, view))
    return [
        memory
        for memory in found
        if memory.id not in outside
        and not forced[memory.id].history
        and not forced[memory.id].held
    ]


def _coming_up(store: Store, memories: list[Memory], now: datetime) -> list[Memory]:
    """`memories` less the ones with an open contradiction and the lapsed
    ones. Neither is asked of a rule."""
    if not memories:
        return memories
    contradicted = store.contradicted_at([memory.id for memory in memories])
    lapsed = _lifetimes.lapsed_ids(store, memories, now=now)
    return [
        memory
        for memory in memories
        if memory.id not in lapsed and not _contradiction_open(memory, contradicted)
    ]


def _merged(
    rules: Sequence[Memory], everywhere: Collection[str], guessed: Collection[str]
) -> tuple[list[Memory], dict[str, int], frozenset[str]]:
    """`rules` with each one once, how often the user said the ones said
    more than once, and the ones another record holds with other reasons. Of
    two records that hold one rule the project's is kept, then one an agent
    answered for, then the one said more often, then the newer, whatever the
    conversation bears on, so that a second brief of the session does not
    print the other one."""
    kept: dict[str, Memory] = {}
    said: dict[str, int] = {}
    varied: set[str] = set()
    for memory in sorted(
        sorted(rules, key=lambda m: (m.updated, m.id), reverse=True),
        key=lambda m: (
            m.source is not Source.EXPLICIT,
            m.id in everywhere,
            m.id in guessed,
            -m.corroborations,
        ),
    ):
        first = kept.setdefault(
            " ".join(_rules.rule_text(memory.body).split()).casefold(), memory
        )
        times = 1 + memory.corroborations
        if times > said.get(first.id, 1):
            said[first.id] = times
        if memory.body.split() != first.body.split():
            varied.add(first.id)
    chosen = {memory.id for memory in kept.values()}
    return [m for m in rules if m.id in chosen], said, frozenset(varied)


def _slot(memory: Memory, admission: Admission) -> tuple[str | None, frozenset[str]]:
    """The slot of the caller's project that `memory`, one of its own, takes,
    as a save reads it (`handlers.slots.place`): its key and the other
    projects its scopes name. Any name its own project has or had is none."""
    # Imported here, as in `_select_brief`.
    from .handlers.slots import place

    key, caller = _lifetimes.key_of(memory.scopes), admission.caller
    if admission.model is None or caller is None:
        return key, frozenset()
    found = place(admission.model, memory.scopes, str(caller.project), memory.origin)
    return key, found.names


def _values(
    store: Store,
    admission: Admission,
    view: RecordView,
    rules: Collection[str],
    now: datetime,
) -> list[Memory] | None:
    """The current values, newest first: of the records the brief is
    admitted to that hold a ``key:`` slot and are no rule, the newest of
    each slot, the caller's own project before any other. What `view` admits decides which
    are replaced (`_live`). None when the store verifies no label."""
    ids = store.ids_scoped(_lifetimes.KEY_SCOPE)
    admission.prime(ids)
    held = _live(
        store,
        [
            memory
            for memory in store.light_by_ids(
                [i for i in ids if i not in rules and admission.admits_id(i)]
            )
            if memory.category != Category.HUNCH
        ],
        view,
    )
    if held is None:
        return None
    # A key is a slot of its project, so the caller's own is its value here,
    # whatever a project around it or a record outside any holds under it.
    # Two of the caller's own that name other projects in their scopes are
    # two slots (`_slot`).
    own = {
        memory.id
        for memory in held
        if (home := admission.home(memory.id)) is not None
        and admission.caller is not None
        and home.project == admission.caller.project
    }
    newest: dict[tuple[str, frozenset[str]], Memory] = {}
    here: set[str] = set()
    for memory in sorted(held, key=lambda memory: memory.id not in own):
        key = _lifetimes.key_of(memory.scopes)
        if key is None:
            continue
        names: frozenset[str] = frozenset()
        if memory.id in own:
            here.add(key)
            _, names = _slot(memory, admission)
        elif key in here:
            continue
        newest.setdefault((key, names), memory)
    shown = sorted(newest.values(), key=lambda m: (m.updated, m.id), reverse=True)
    return _coming_up(store, shown, now)


def _names_a_project(memory: Memory) -> bool:
    return any(scope.startswith(PROJECT_SCOPE) for scope in memory.scopes)


def _newer_waits(
    store: Store, admission: Admission, values: Sequence[Memory]
) -> set[str]:
    """The ids of `values` whose slot holds a newer value beside them, one
    that waits for the user (`outside_input`) and replaces nothing until they
    confirm it: the one shown is the last clean value, not the current one."""
    if not values or admission.caller is None:
        return set()
    waiting = list(store.outside_withheld(store.ids_scoped(_lifetimes.KEY_SCOPE)))
    here = admission.caller.project

    def own(memory: Memory) -> bool:
        home = admission.home(memory.id)
        return home is not None and home.project == here

    shown = {_slot(memory, admission): memory for memory in values if own(memory)}
    out: set[str] = set()
    for memory in store.light_by_ids([i for i in waiting if admission.admits_id(i)]):
        value = shown.get(_slot(memory, admission))
        if (
            value is not None
            and own(memory)
            and memory.category != Category.HUNCH
            and memory.updated > value.updated
        ):
            out.add(value.id)
    return out


def _enough(memories: Iterable[Memory]) -> bool:
    """Whether `BRIEF_WORK` of `memories` can be shown."""
    left = BRIEF_WORK
    for memory in memories:
        if opening(memory.body):
            left -= 1
            if left == 0:
                return True
    return False


def _select_brief(
    store: Store,
    *,
    admission: Admission,
    probe: str,
    cfg: Config,
    now: datetime,
    rules_only: bool = False,
) -> BriefSelection:
    """The brief's records (the module's docstring says which), under the
    SESSION_BRIEF `admission`; the rules under `_rules.RuleView`. With
    `rules_only` the rules alone, and the other lists are not read.

    The recent memories come from the production pool over `probe`
    (`resolve_search_pool` on the pool prefilter surface, which admits more
    than the brief does, so each row is admitted again here) and from the
    newest records, which fill the places the ranker leaves. Each list but
    the values is ranked by the probe (`_ranked`).

    When there is nothing to show and the store holds candidates of a
    deliverable label the admission withholds, the selection names the
    newest `_SUPPRESSED_NAMED` of them with why, and how many there were,
    for the `recall_suppressed` row (design 4, failure 8). A store opened
    without its key verifies no label, so it shows nothing."""
    # Imported here: the handlers import `recall`'s word table
    # (`handlers.questions`), so a module-level import would be a cycle.
    from .handlers.search import (
        POOL_SIZE,
        SearchPool,
        newest_within,
        resolve_search_pool,
    )

    nothing = BriefSelection([], [], _ranked_by(probe))
    view = _rules.RuleView(admission, store)
    # As `_live` reads them: what waits for the user takes no rule away.
    answered, worded = _rules.rule_ids(store, _outside.Unconfirmed(store, view))
    known = [*answered, *worded]
    # A ranking reads their tokens, and without a probe there is none.
    seeded = bool(known and probe.strip()) and store.index_spelled_here()
    rules = _live(store, store.light_by_ids(known, seed_tokens=seeded), view)
    excluded = set(known)
    here = admission.in_project
    more_than_rules = here and not rules_only
    values = _values(store, admission, view, excluded, now) if more_than_rules else []
    if rules is None or values is None:
        return nothing
    if not here:
        # No project's rules are for work outside any, its named ones
        # included, whichever folder they were written in.
        rules = [memory for memory in rules if not _names_a_project(memory)]
    if not rules and not more_than_rules:
        return nothing
    prefilter = admission.on(POOL_PREFILTER)
    # The rules alone, with no words to rank them by, need no pool: a
    # subagent's start spent more than half its time on one.
    pool = SearchPool([], None)
    if more_than_rules or probe.strip():
        pool = resolve_search_pool(
            store, probe, excluded_scopes=set(), admission=prefilter
        )
    # The newest are read a pool's worth at a time, until enough of them
    # can be shown or there are no more: a store's worth is never read to
    # show eight. Of a read past the first pool only the rows the brief is
    # admitted to are built (`newest_within`).
    size = POOL_SIZE
    recent: list[Memory] = []
    while more_than_rules:
        if probe.strip() or size != POOL_SIZE:
            newest, more = newest_within(
                store, admission=prefilter, within=admission, size=size
            )
        else:
            newest, more = pool.memories, pool.more
        ranked = {memory.id for memory in pool.memories} if probe.strip() else set()
        rows = [
            *(pool.memories if probe.strip() else []),
            *(memory for memory in newest if memory.id not in ranked),
        ]
        admission.prime([memory.id for memory in rows])
        found = _live(
            store,
            [
                memory
                for memory in rows
                if memory.id not in excluded
                and _lifetimes.key_of(memory.scopes) is None
                and admission.admits_id(memory.id)
            ],
            view,
        )
        if found is None:
            return nothing
        recent = _coming_up(store, found, now)
        fresh = {memory.id for memory in newest}
        # A pool leaves its hunches out, so its length does not tell its end.
        if not more or _enough(m for m in recent if m.id in fresh and m.updated <= now):
            break
        size *= 4
    if not rules and not values and not recent:
        # Withheld means not admitted: a deliverable record of the
        # caller's own project that the pool's slice over the probe did
        # not reach is not withheld, and is not named.
        candidates = store.brief_rows(
            admit=lambda _scopes, _home: True, provenance=_DELIVERED_PROVENANCE
        )
        admission.prime(candidates)
        withheld = [rid for rid in candidates if not admission.admits_id(rid)]
        return BriefSelection(
            [],
            [],
            _ranked_by(probe),
            suppressed=tuple(
                {"id": rid, "reason": _suppressed_reason(admission, rid)}
                for rid in withheld[:_SUPPRESSED_NAMED]
            ),
            candidates=len(withheld),
        )

    def rank(memories: Sequence[Memory], limit: int, under: Admission) -> list[Memory]:
        return _ranked(
            memories,
            probe,
            limit=limit,
            admission=under,
            pool=pool,
            cfg=cfg,
            now=now,
        )

    view.prime([memory.id for memory in rules])
    outside = frozenset(
        memory.id
        for memory in rules
        if view.admission.relation(view.admission.home(memory.id)) == GLOBAL_RELATION
    )
    # A project's value of a key stands before the one of every project, but
    # for one whose scopes name other projects, which is another slot
    # (`handlers.slots.place`).
    own_keys = {
        _lifetimes.key_of(memory.scopes)
        for memory in rules
        if memory.id not in outside
        and not view.admission.names_another(memory.id, memory.scopes)
    } - {None}
    rules = [
        memory
        for memory in rules
        if memory.id not in outside or _lifetimes.key_of(memory.scopes) not in own_keys
    ]
    guessed = frozenset(worded)
    rules, said, varied = _merged(rules, outside, guessed)

    def repeated_first(memories: list[Memory]) -> list[Memory]:
        # What an agent answered for comes before what only reads as a rule:
        # a store from before the question holds many of those, and they
        # must not take a rule's room.
        return sorted(
            memories,
            key=lambda memory: (memory.id in guessed, -said.get(memory.id, 1)),
        )

    own = rank([m for m in rules if m.id not in outside], len(rules), view.admission)
    rest = rank([m for m in rules if m.id in outside], len(rules), view.admission)
    # A date to come was saved while the clock was wrong. By it the memory
    # would stand before each one saved since, so it takes a place they leave.
    on_time = [m for m in recent if m.updated <= now]
    ahead = [m for m in recent if m.updated > now]

    def newest_work(shows: Callable[[Memory], object]) -> list[Memory]:
        picked = rank([m for m in on_time if shows(m)], BRIEF_WORK, admission)
        left = BRIEF_WORK - len(picked)
        return [*picked, *rank([m for m in ahead if shows(m)], left, admission)]

    top = newest_work(lambda _memory: True)
    if not all(opening(memory.body) for memory in top):
        top = newest_work(lambda memory: opening(memory.body))
    standing = [*repeated_first(own), *repeated_first(rest)]
    return BriefSelection(
        standing,
        [*values, *top],
        _ranked_by(probe),
        everywhere=frozenset(memory.id for memory in rest),
        said=said,
        varied=varied,
        values=frozenset(memory.id for memory in values),
        changed=frozenset(
            changed_since(
                store,
                in_force(store, [m.id for m in (*rules, *values, *top)], view).values(),
            )
        ),
        waits=frozenset(_newer_waits(store, admission, values)),
        # The recent ones first: they are the ones that go out of date.
        untrue=no_longer_so([*top, *values, *standing], admission),
    )


def brief_layout(
    selection: BriefSelection,
    *,
    disputed: Collection[str] = (),
    shown: Collection[str] = (),
) -> Layout:
    """The selection laid out for printing (`brief_text.lay_out`), without
    the records of `shown`, which the segment has seen: the room they
    would take goes to the ones that found none before."""

    def item(
        memory: Memory, text: str, name: str = "", short: str = "", source: str = ""
    ) -> Item:
        return Item(
            id=memory.id,
            text=text,
            short=short,
            name=name,
            more=memory.id in selection.varied,
            said=selection.said.get(memory.id, 1),
            disputed=memory.id in disputed,
            changed=memory.id in selection.changed,
            waits=memory.id in selection.waits,
            untrue=selection.untrue.get(memory.id, ""),
            source=source,
        )

    rules: list[Item] = []
    everywhere: list[Item] = []
    values: list[Item] = []
    recent: list[Item] = []
    for memory in selection.standing:
        if memory.id not in shown:
            group = everywhere if memory.id in selection.everywhere else rules
            short = _rules.rule_text(memory.body)
            own = memory.source is Source.EXPLICIT
            source = "" if own else memory.source.value
            group.append(item(memory, memory.body, short=short, source=source))
    for memory in selection.work:
        if memory.id in shown:
            continue
        if memory.id in selection.values:
            name = _lifetimes.key_of(memory.scopes) or ""
            values.append(item(memory, memory.body, name))
        else:
            recent.append(item(memory, opening(memory.body)))
    return lay_out(rules, everywhere, values, recent)
