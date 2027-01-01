"""A memory that holds in every project: `everywhere` of `memory_write` and
`memory_update`.

Such a memory is homed outside any project (`membership_records.GLOBAL`),
as one written in a folder of no project is, so a session anywhere opens
with it when it is a rule (`rules.RuleView`) and finds it by search. This
module says which calls may put a memory there, moves one there and back,
and tells the caller where a rule holds.

- Claims name files of one repository, and a ``projects:<name>`` scope on a
  memory homed outside any project keeps it to the projects it names
  (`membership_records.GLOBAL_NAMED`): neither goes with `everywhere`.
- A move changes which projects a rule directs work in, so it rests on the
  user's words, as an edit of the rule does (`_guard`).
- `everywhere` is for rules (`shown_as_rule`): no session start prints a
  plain fact of no project, so one kept there would be lost to its own.
- A rule kept to one project whose words say that it is for all the user's
  work gets a hint in the reply (`names_all_work`). A hint too few costs the
  user one sentence, one too many teaches the agent to spread a repository's
  rules.
- A project's exception to a rule stays one when the rule is changed or
  replaced (`carry_exceptions`), and a rule that came back into force where
  the one in its place went is named in the reply (`holds_again`).
"""

from __future__ import annotations

import dataclasses
import json
import os
from collections.abc import Callable, Iterable, Mapping, Sequence
from dataclasses import dataclass
from typing import TYPE_CHECKING, Any

from .. import review as _review
from ..admission import EVERY_RECORD
from .. import rules as _rules
from .. import standing as _standing
from .._printable import quoted
from ..in_force import EveryProject, replacing, superseding
from ..lifetimes import KEY_SCOPE, key_of
from ..membership import GLOBAL, Declaration, Home, Membership
from ..membership_records import PROJECT_SCOPE
from ..models import Category, LinkType, Memory
from ..scope_match import is_common_name
from ..search_dedup import find_similar_in
from ..store import RecordHome
from ..store_returned import link_past
from . import _guard
from ._shared import caller_anchoring

if TYPE_CHECKING:
    from .._handlers import ToolHandlers
    from ..admission import RecordView
    from ..location import Caller
    from ..store import Store

__all__ = [
    "EVERY_PROJECT",
    "HOME",
    "Excepted",
    "Move",
    "Named",
    "apply",
    "before_removal",
    "carry_exceptions",
    "check_is_rule",
    "check_scored_rule",
    "check_widened",
    "excepted",
    "from_nowhere",
    "guard_move",
    "held_call",
    "holds_again",
    "holds_in",
    "homed_everywhere",
    "in_a_project",
    "names_all_work",
    "names_here",
    "names_here_hint",
    "needs_words",
    "plan",
    "put_back",
    "raised_refusal",
    "raises_everywhere",
    "recorded_everywhere",
    "reply_fields",
    "rule_after",
    "rules_uncovered",
    "scored_a_rule",
    "shown_as_rule",
    "twin_of",
    "widen_call",
    "with_hint",
]

#: The home of a memory written with ``everywhere=True``: the one a write
#: outside any project gets, with the rule that says why.
HOME = RecordHome(GLOBAL, None, "everywhere")

EVERY_PROJECT = "every project"
_EVERY_OTHER = "every other project"
_HELD_ELSEWHERE = "no project: it was held out of force before, and still is"
_NO_EXCEPTION = "every project that made no exception to it"
#: Where a memory written in a folder nothing could be read of holds
#: (decision B6).
_NO_PROJECT_YET = "no project yet: the folder could not be read"

_CLAIMS = (
    "everywhere=True takes no `claims`: they name files of this repository. "
    "Leave the claims out and state the rule without them, or leave "
    "`everywhere` out to keep the memory in this project."
)
_STORED_CLAIMS = (
    "this memory declares claims about files of its repository, so it cannot "
    "hold in every project as it stands; new content drops the claims. To have "
    "it hold in every project: {call}."
)
_SCOPED = (
    "everywhere=True does not go with the scope {scope}, which would keep the "
    "memory to that project. To have it hold in every project, send `scopes` "
    "without it; to keep it to the project, leave `everywhere` out."
)
_STORED_SCOPED = (
    "everywhere=True does not go with the scope {scope}, which would keep the "
    "memory to that project. To have it hold in every project: {call}."
)
_NOWHERE_TO_GO = (
    "everywhere=False moves a memory into the project you stand in, and you "
    "stand in none. Send it from a session in that project's folder, or run "
    "`bettermemory memory move {id} --project <id>`; `bettermemory project "
    "list` names them."
)
_ANOTHERS = (
    "this memory belongs to {project} and holds there alone, so "
    "everywhere=False has nothing to change. To have it in this project too, "
    "write it here with memory_write."
)
_NO_HOME = (
    "the store does not say which project {id} belongs to, so `everywhere` "
    "cannot move it; `bettermemory project pending` lists what waits for an "
    "answer."
)

_MOVE_HINT = (
    "Not changed: the memory is a rule, quoted in `standing`, and `everywhere` "
    "changes which projects it directs work in. When the user asked for that "
    "in this conversation, re-send this same call with said=<the user's words "
    "as they typed them>. Otherwise ask them."
)
#: The same for a memory that is no rule yet.
_MOVE_TO_RULE_HINT = (
    "Not changed: this call would leave the memory, quoted in `standing`, a rule "
    "that directs work in other projects than it does now. When the user asked "
    "for that in this conversation, re-send this same call with said=<the user's "
    "words as they typed them>. Otherwise ask them."
)
_WORDS_HINT = (
    "Not written: everywhere=True makes a rule for all the user's projects, "
    "and the user gave it in this one. If they meant all their work, re-send "
    "this same call with review.said=<the user's words as they typed them; "
    "after a short yes, the prompt that gave the rule>. Otherwise leave "
    "`everywhere` out, and the rule {else_}, or ask them."
)
_NOWHERE_HINT = (
    "Not written: this folder belongs to no project, so the rule would hold in "
    "every one. If the user meant all their work, re-send this same call with "
    "everywhere=True and review.said=<the user's words as they typed them>. "
    "Otherwise send it from a session in the project's folder, or ask them."
)
_RAISED_HINT = (
    "Not changed: the memory belongs to no project, so as a rule it would hold "
    "in every one. If the user meant all their work, re-send this same call with "
    "said=<the user's words as they typed them>. Otherwise leave it a fact, or "
    "ask them."
)
_HERE_ALONE = "holds in this project"
#: Where nothing could be read of the folder, a deleted one for example.
_NOWHERE_YET = "is kept apart until this folder can be read"
_ALL_WORK_HINT = (
    "If the user meant all their work, not this project alone, widen it: {call}."
)
_NO_RULE = (
    "everywhere is for rules and preferences, which every session opens with, "
    "and this is neither ({why}). If later sessions must follow it, it is a rule: "
    "send it with a `standing` score of 1. Otherwise leave `everywhere` out."
)
_NO_HUNCH = (
    "everywhere is for rules and preferences, which every session opens with, "
    "and a hunch is neither. Leave `everywhere` out."
)
_NAMES_HERE_HINT = (
    "The text names {evidence}, which belongs to this project. If it is no rule "
    "for the others, leave it here; else send `content` that says it without."
)
_AGAIN_HINT = (
    "Each rule under `holds_again` is in force again where its `holds_in` says, "
    "since nothing stands in its place there now. Tell the user. If they want "
    "it gone too: {calls}."
)
_WOULD_HOLD_HINT = (
    "Each rule under `holds_again`, which this one had replaced, would then be "
    "in force again where its `holds_in` says."
)
_EXCEPTIONS_HINT = "{count} other {noun} an exception to this rule{own}, as before."
#: What that hint adds where another project's own rule says otherwise.
_OWN_AGAINST = " or a rule of its own that says otherwise"
#: The note of the link that keeps a project's exception one.
_CARRIED = "an exception to the rule this one replaced"


def check_widened(
    scopes: Sequence[str], *, claims: bool, stored: Callable[[], str] | None = None
) -> None:
    """Raise a teaching ValueError when a memory with `scopes`, and with
    claims, cannot hold in every project. `stored` gives the call that
    widens a memory the store holds (`held_call`)."""
    if claims:
        raise ValueError(
            _CLAIMS if stored is None else _STORED_CLAIMS.format(call=stored())
        )
    for scope in scopes:
        if scope.strip().lower().startswith(PROJECT_SCOPE):
            raise ValueError(
                _SCOPED.format(scope=scope.strip())
                if stored is None
                else _STORED_SCOPED.format(scope=scope.strip(), call=stored())
            )


def shown_as_rule(
    body: str, category: str | None, source: str | None, answer: float | None
) -> bool:
    """Whether a memory with these is printed as a rule at a session's
    start: it is standing, or has no answer and reads as one (`rules`)."""
    return _standing.is_standing(category, answer) or (
        answer is None and _rules.text_reads_as_rule(body, category, source)
    )


def check_is_rule(
    body: str, category: str | None, source: str | None, answer: float | None
) -> None:
    """Raise a teaching ValueError when `everywhere` is asked for what is no
    rule."""
    if not shown_as_rule(body, category, source, answer):
        if category == Category.HUNCH.value:
            raise ValueError(_NO_HUNCH)
        why = "by its words" if answer is None else f"standing {answer:g}"
        raise ValueError(_NO_RULE.format(why=why))


def check_scored_rule(
    body: str, category: str | None, source: str | None, review: Any
) -> None:
    """`check_is_rule` for a write, on the score its `review` carries. One
    that carries none is asked for it first (`write_settle.questions_page`)."""
    scored = review.get("standing") if isinstance(review, Mapping) else None
    if _review.current_tau() is None:
        scored = None
    elif category != Category.HUNCH.value and (
        isinstance(scored, bool) or not isinstance(scored, (int, float))
    ):
        return
    check_is_rule(body, category, source, scored)


def scored_a_rule(category: Category | None, review: Any) -> bool:
    """Whether a write says that what it stores is a rule, by its category or
    the score its `review` carries."""
    scored = review.get("standing") if isinstance(review, Mapping) else None
    if isinstance(scored, bool) or not isinstance(scored, (int, float)):
        scored = None
    return rule_after(category, scored)


# ---------------------------------------------------------------------------
# A move
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class Move:
    """What `everywhere` asks of a stored memory: the project it goes to
    (`membership_records.GLOBAL` for every one), None when it is there."""

    caller: Caller
    target: str | None

    @property
    def widens(self) -> bool:
        return self.target == GLOBAL


def plan(deps: ToolHandlers, memory: Memory, everywhere: bool | None) -> Move | None:
    """Take an update's `everywhere`; return the move it asks for, None when
    it was not given. Raises a teaching ValueError where False has no project
    to move the memory into."""
    if everywhere is None:
        return None
    _, caller = caller_anchoring(deps.store, deps.config)
    home = caller.model.home(memory.id)
    if home is None:
        raise ValueError(_NO_HOME.format(id=memory.id))
    if everywhere:
        return Move(caller, GLOBAL if home.project != GLOBAL else None)
    here = caller.resolution.project
    if here is None or here == GLOBAL:
        raise ValueError(_NOWHERE_TO_GO.format(id=memory.id))
    if home.project == GLOBAL:
        return Move(caller, here)
    if home.project not in (caller.resolution.chain or (here,)):
        raise ValueError(_ANOTHERS.format(project=_project(caller, home.project)))
    return Move(caller, None)


def in_a_project(caller: Caller) -> bool:
    """Whether `caller` stands in a project, or in a folder that could not be
    read, where a rule for every project reaches further than the place it
    was given in."""
    return caller.resolution.project != GLOBAL


def from_nowhere(caller: Caller, scopes: Sequence[str]) -> bool:
    """Whether a rule `caller` writes with `scopes` would hold in every
    project only because the folder belongs to none."""
    return not in_a_project(caller) and not any(
        scope.strip().lower().startswith(PROJECT_SCOPE) for scope in scopes
    )


def raises_everywhere(store: Store, memory: Memory) -> bool:
    """Whether a rule made of `memory` would hold in every project though it
    was stored as a plain fact: it was written in a folder of no project. One
    never asked about, as an import leaves it, is asked about on its own
    (`handlers.standing`)."""
    answer = _standing.answers(store, [memory.id]).get(memory.id)
    if answer is None or rule_after(memory.category, answer):
        return False
    return recorded_everywhere(store, memory.id)


def raised_refusal() -> dict[str, Any]:
    """The refusal of that rule without the user's words."""
    return {"status": "refused_standing", "standing": [], "hint": _RAISED_HINT}


def needs_words(
    deps: ToolHandlers,
    scopes: Sequence[str],
    fields: Mapping[str, Any],
    *,
    nowhere: bool = False,
    unread: bool = False,
) -> dict[str, Any]:
    """The refusal of a rule written for every project from inside one, or
    from a folder of none (`nowhere`), without the user's words: it would
    direct work the user may not have meant. `unread` says that nothing could
    be read of the folder, so the rule would not hold here either."""
    deps.recorder.record(
        "write",
        status="refused_standing",
        scopes=list(scopes),
        forced=False,
        standing=[],
        **{**fields, "review_action": "refused_standing"},
    )
    if nowhere:
        hint = _NOWHERE_HINT
    else:
        hint = _WORDS_HINT.format(else_=_NOWHERE_YET if unread else _HERE_ALONE)
    return {"status": "refused_standing", "standing": [], "hint": hint}


def guard_move(
    deps: ToolHandlers, memory: Memory, move: Move | None, *, stands: bool, said: Any
) -> tuple[dict[str, Any] | None, _guard.Held | None]:
    """Take a planned move and whether the memory is a rule after the call
    (`stands`); return the refusal of a rule's move without the user's words,
    or the words it rests on, whose row is written once it commits."""
    if move is None or move.target is None or not _standing.asking():
        return None, None
    is_rule = bool(_standing.guarded_anywhere(deps.store, [memory.id]))
    if not stands and not is_rule:
        return None, None
    words = _guard.read_words(deps, move.caller, said)
    if words is not None:
        return None, _guard.Held("memory_update", (memory.id,), words)
    from ..admission import Admission
    from ..membership import SEARCH_AUTO_SCOPE

    rows = _standing.refusal_rows(
        deps.store, [memory.id], Admission.of(SEARCH_AUTO_SCOPE, move.caller)
    )
    hint = _MOVE_HINT if is_rule else _MOVE_TO_RULE_HINT
    return {"status": "refused_standing", "standing": rows, "hint": hint}, None


def apply(memory: Memory, move: Move | None) -> None:
    """Re-home `memory` as `bettermemory memory move` does, inside the
    caller's transaction. Its id, body, links and answers stay."""
    if move is None or move.target is None:
        return
    from .questions import _principal

    move.caller.model.declare(
        Declaration("move", _principal(), record=memory.id, target=move.target)
    )


def twin_of(deps: ToolHandlers, memory: Memory, body: str) -> Memory | None:
    """The memory that holds the rule `body` in every project already, word
    for word, when `memory` is to be widened with it: a second one would
    say it twice in each."""
    wanted = _spelled(body)
    near = [hit.id for hit in find_similar_in(deps.store, body) if hit.id != memory.id]
    view = EveryProject(deps.store)
    view.prime(near)
    held = set(_standing.standing_ids(deps.store, view, near)) if near else set()
    for twin in deps.store.get_many([i for i in near if i in held]):
        if _spelled(twin.body) == wanted:
            return twin
    return None


def _spelled(body: str) -> list[str]:
    """The words of `body`, without its case and its marks."""
    return "".join(c if c.isalnum() else " " for c in body.casefold()).split()


# ---------------------------------------------------------------------------
# What a change leaves in the other projects
# ---------------------------------------------------------------------------


def _superseded(memory: Memory) -> list[str]:
    return [i.target_id for i in memory.links if i.type == LinkType.SUPERSEDES]


def _exceptions(store: Store, memory_id: str) -> dict[str, str]:
    """The memories that replaced one of every project for themselves, each
    with the project it belongs to, its merges followed, or the scopes that
    name its projects."""
    sources = superseding(store, [memory_id])
    out: dict[str, str] = {}
    model = Membership(store, "")
    for row in store.standing_rows(sources) if sources else ():
        named = [scope for scope in row["scopes"] if scope.startswith(PROJECT_SCOPE)]
        if row["recorded"] not in (None, GLOBAL):
            recorded = str(row["recorded"])
            out[row["id"]] = model.canonical(recorded) or recorded
        elif named:
            out[row["id"]] = " ".join(named)
    return out


def carry_exceptions(store: Store, memory: Memory) -> None:
    """Have each project's exception to a rule that `memory`, which holds in
    every project, replaced be one to `memory` too, inside the caller's
    transaction. Else that project would open with both. Not one that
    `memory` replaced as well."""
    if not recorded_everywhere(store, memory.id):
        return
    view = EveryProject(store)
    for target in _superseded(memory):
        if not view.admits_id(target):
            continue
        for exception in _exceptions(store, target):
            if exception != memory.id and memory.id not in replacing(store, exception):
                link_past(store, exception, [memory.id], note=_CARRIED)


class _Without:
    """A view less one memory: what would be in force under it without."""

    def __init__(self, view: RecordView, left_out: str) -> None:
        self._view = view
        self._left_out = left_out

    def prime(self, record_ids: Iterable[str]) -> None:
        self._view.prime(record_ids)

    def admits_id(self, record_id: str) -> bool:
        return record_id != self._left_out and self._view.admits_id(record_id)

    def admits_row(self, scopes: Sequence[str], recorded: str | None) -> bool:
        return self._view.admits_row(scopes, recorded)


def rules_uncovered(store: Store, memory: Memory, move: Move | None) -> dict[str, str]:
    """The rules that `memory`, which holds in every project, had replaced
    and a move into one uncovers, each with where: the ones of every project
    in the others, and those of another project in that. Read before the
    move."""
    if move is None or move.target is None or move.widens:
        return {}
    out = dict.fromkeys(_bared(store, memory), _EVERY_OTHER)
    targets = _superseded(memory)
    view = _Without(EVERY_RECORD, memory.id)
    for row in store.standing_rows(
        _standing.standing_ids(store, view, targets) if targets else ()
    ):
        home = move.caller.model.canonical(row["recorded"] or GLOBAL)
        if home not in (None, GLOBAL, move.target):
            out[row["id"]] = _project(move.caller, home)
    return out


def _in_force_everywhere(store: Store, rules: Sequence[str]) -> list[str]:
    """Of `rules`, the ones in force in every project without an exception."""
    return _standing.standing_ids(store, EveryProject(store), rules)


def _bared(store: Store, memory: Memory) -> list[str]:
    """The rules of every project that nothing but `memory`, which is one,
    replaced in every project."""
    if not recorded_everywhere(store, memory.id):
        return []
    targets = _superseded(memory)
    if not targets:
        return []
    view = EveryProject(store)
    view.prime(targets)
    wide = [i for i in targets if view.admits_id(i)]
    return _standing.standing_ids(store, _Without(view, memory.id), wide)


@dataclass(frozen=True)
class Excepted:
    """What the memory `id` replaced: the `rules` that it replaced in its own
    project (`project`) alone (`standing.replaced_here_alone`), or, where it
    holds in every project itself, those of every project `bared` by its
    going. Read before the change: a
    forgotten memory leaves nothing that says whose it was."""

    id: str
    project: str | None = None
    rules: tuple[str, ...] = ()
    bared: tuple[str, ...] = ()


def excepted(store: Store, memory: Memory, targets: Sequence[str]) -> Excepted:
    """Read `Excepted` for the change that takes from `memory` its
    ``supersedes`` links to `targets`."""
    if not targets:
        return Excepted(memory.id)
    return Excepted(
        memory.id,
        _standing.home_of(store, memory.id),
        rules=tuple(_standing.replaced_here_alone(store, memory.id, targets)),
        bared=tuple(i for i in _bared(store, memory) if i in targets),
    )


def _same_slot(store: Store, memory: Memory) -> list[str]:
    """The rules of every project under the key of `memory`, a rule of one,
    which its project opens with in their place (`brief_select`)."""
    key = key_of(memory.scopes)
    if key is None or _standing.home_of(store, memory.id) in (None, GLOBAL):
        return []
    ids = store.ids_scoped(KEY_SCOPE + key)
    if memory.id not in _standing.guarded_anywhere(store, [memory.id]):
        return []
    return _standing.standing_ids(store, EveryProject(store), ids)


def before_removal(store: Store, memory_id: str) -> Excepted:
    """`excepted` for the removal of a memory. A memory of its project that
    replaced it stands in place of those rules too, and gets the links that
    say so (`store_returned.link_past`)."""
    if not store.has_memory(memory_id):
        return Excepted(memory_id)
    memory = store.load_one(memory_id)
    found = excepted(store, memory, _superseded(memory))
    slot = _same_slot(store, memory)
    if slot:
        found = dataclasses.replace(
            found,
            project=_standing.home_of(store, memory_id),
            rules=tuple(dict.fromkeys([*found.rules, *slot])),
        )
    _standing.stand_past(store, memory_id, found.rules)
    return found


def put_back(
    deps: ToolHandlers, found: Excepted, response: dict[str, Any]
) -> dict[str, Any]:
    """After the change: put the rules it had made an exception to in force
    again and say so in `response` (`holds_again`). A rule it had replaced in
    every project is held while the write review is in force, and so is one
    held before the exception to it was made. Of a rule that another project
    kept for itself all along, and that no session of this one is shown,
    nothing is said."""
    held = _standing.held_ids(deps.store, found.bared)
    bared = [i for i in found.bared if i not in held]
    response = holds_again(deps, response, dict.fromkeys(bared, _NO_EXCEPTION))
    _standing.hold_again(deps.store, found.id, found.rules)
    back = [
        rule
        for rule in _in_force_everywhere(deps.store, found.rules)
        if found.project not in _exceptions(deps.store, rule).values()
    ]
    if not found.rules or found.project is None:
        return response
    _, caller = caller_anchoring(deps.store, deps.config)
    back += _of_a_parent(deps.store, caller, found)
    if not back:
        return response
    where = _project(caller, found.project)
    if found.project == GLOBAL:
        where = "the projects its exception named"
    return holds_again(deps, response, dict.fromkeys(back, where))


def _of_a_parent(store: Store, caller: Caller, found: Excepted) -> list[str]:
    """Of the rules `found` had made an exception to, the ones in force again
    that a project above its own keeps, which its sessions are shown too."""
    from ..admission import Admission
    from ..membership import SEARCH_AUTO_SCOPE

    above = set(caller.model.chain_of(found.project)) - {found.project}
    homes = caller.model.homes(found.rules) if above else {}
    ids = [i for i, home in homes.items() if home.project in above]
    view = Admission.of(SEARCH_AUTO_SCOPE, caller)
    return _standing.standing_ids(store, view, ids) if ids else []


def holds_again(
    deps: ToolHandlers,
    response: dict[str, Any],
    places: Mapping[str, str],
    *,
    done: bool = True,
) -> dict[str, Any]:
    """`response` with the rules of `places` under ``holds_again``, each in
    force again where that says, and the hint for them; as it is for none.
    Not `done` for a refusal, which says what the change would do."""
    if not places:
        return response
    from ..admission import Admission
    from ..membership import SEARCH_AUTO_SCOPE

    _, caller = caller_anchoring(deps.store, deps.config)
    rows = _standing.refusal_rows(
        deps.store, list(places), Admission.of(SEARCH_AUTO_SCOPE, caller)
    )
    calls = ", ".join(f'memory_remove(id="{i}", said=<their words>)' for i in places)
    hint = _AGAIN_HINT.format(calls=calls) if done else _WOULD_HOLD_HINT
    return with_hint(
        {
            **response,
            "holds_again": [{**row, "holds_in": places[row["id"]]} for row in rows],
        },
        hint,
    )


def with_hint(response: dict[str, Any], hint: str | None) -> dict[str, Any]:
    """`response` with `hint` after the one it has."""
    if hint is None:
        return response
    return {**response, "hint": " ".join(filter(None, [response.get("hint"), hint]))}


# ---------------------------------------------------------------------------
# What a reply says
# ---------------------------------------------------------------------------


def _project(caller: Caller, project: str) -> str:
    """The project by its name, quoted since a folder chose it (ENG-193)."""
    model = caller.model
    try:
        name = model.project(model.canonical(project) or project).name
    except KeyError:
        name = project
    word = "this project" if project == caller.resolution.project else "the project"
    return f"{word} ({quoted(name)})"


def holds_in(caller: Caller, home: Home | None, scopes: Sequence[str]) -> str | None:
    """Where a memory with this `home` and these `scopes` holds, in words;
    None for one with no home."""
    if home is None:
        return None
    if home.unresolved:
        return _NO_PROJECT_YET
    if home.project != GLOBAL:
        return _project(caller, home.project)
    named = [scope for scope in scopes if scope.startswith(PROJECT_SCOPE)]
    return f"only {', '.join(named)}" if named else EVERY_PROJECT


def recorded_everywhere(store: Store, memory_id: str) -> bool:
    """Whether an active memory holds in every project, by its home row."""
    rows = store.standing_rows([memory_id])
    return (
        bool(rows)
        and rows[0]["recorded"] == GLOBAL
        and not any(scope.startswith(PROJECT_SCOPE) for scope in rows[0]["scopes"])
    )


def homed_everywhere(home: Home | None) -> bool:
    """Whether a memory was put outside every project on purpose, by
    `everywhere` or a move, and not by the folder it was written in."""
    return (
        home is not None
        and home.project == GLOBAL
        and (home.rule == HOME.rule or home.rule.endswith(":move"))
    )


def widen_call(memory: Memory, *, rule: bool) -> str:
    """The `memory_update` call that has `memory` hold in every project."""
    args = [f'id="{memory.id}"', "everywhere=True"]
    kept = [scope for scope in memory.scopes if not scope.startswith(PROJECT_SCOPE)]
    if len(kept) < len(memory.scopes):
        args.append(f"scopes={json.dumps(kept or ['tools'], ensure_ascii=False)}")
    if memory.claims:
        args.append("content=<its text without this repository's files>")
    if memory.claims or not rule:
        args.append("standing=1")
    args.append("said=<the user's words>")
    return f"memory_update({', '.join(args)})"


def held_call(deps: Any, memory: Memory) -> str:
    """`widen_call` for a stored memory, a rule or not as its answer says."""
    answer = _standing.answers(deps.store, [memory.id]).get(memory.id)
    return widen_call(memory, rule=rule_after(memory.category, answer))


def reply_fields(
    deps: ToolHandlers,
    caller: Caller,
    memory: Memory,
    response: dict[str, Any],
    *,
    rule: bool,
    asked: bool = False,
    new_words: bool = True,
) -> None:
    """Add to a committed reply where the rule `memory` holds, that a rule
    this one replaced in its project alone still holds in the others, how
    many projects keep an exception to it, and the hint for a rule whose
    words name all the user's work (`new_words`: the call gave its text or
    made it a rule), unless it is itself an exception to a rule of every
    project. `asked` says the call gave `everywhere`, so its reply says
    where the memory holds, a rule or not. The reply to any other write of a
    plain fact is left as it is."""
    if not rule and not asked:
        return
    home = caller.model.homes([memory.id]).get(memory.id)
    where = holds_in(caller, home, memory.scopes)
    if home is None or where is None:
        return
    response["holds_in"] = where
    hint = None
    if home.project == GLOBAL and (asked or new_words):
        kept = _exceptions(deps.store, memory.id)
        against = _against(deps, caller, memory, kept) if rule else set()
        count = len({*kept.values(), *against} - {caller.resolution.project})
        if count:
            noun = "project keeps" if count == 1 else "projects keep"
            own = _OWN_AGAINST if against else ""
            hint = _EXCEPTIONS_HINT.format(count=count, noun=noun, own=own)
    elif home.project != GLOBAL and rule:
        _name_exceptions(deps, caller, response)
        if (
            new_words
            and not home.unresolved
            and names_all_work(memory, caller)
            and not _standing.replaced_here_alone(
                deps.store, memory.id, _superseded(memory)
            )
        ):
            hint = _ALL_WORK_HINT.format(call=widen_call(memory, rule=True))
    response.update(with_hint(response, hint))


def _against(
    deps: ToolHandlers, caller: Caller, memory: Memory, kept: Iterable[str]
) -> set[str]:
    """The other projects with a rule of their own that `memory`, which holds
    in every project, cannot hold beside, less the exceptions `kept` to it.
    The check of the write read what the caller is shown and what holds in
    every project (`write_settle.views_of`), so none of them refused it."""
    from .write_settle import rules_against

    known = [memory.id, *_superseded(memory), *kept]
    found: list[str] = []
    # The check names a few at a time, and the reply says how many there are.
    while more := rules_against(deps, memory.body, [*known, *found], EVERY_RECORD):
        found += more
    held = _standing.held_ids(deps.store, found) if found else set()
    homes = caller.model.homes([i for i in found if i not in held]) if found else {}
    here = {GLOBAL, caller.resolution.project}
    return {h.project for h in homes.values() if h.project not in here}


def _name_exceptions(
    deps: ToolHandlers, caller: Caller, response: dict[str, Any]
) -> None:
    """Mark the rules of every project among the ones a project's rule
    replaced: `in_force` takes one out of force in that project only, and one
    that was held stays held in the others."""
    rows: list[dict[str, Any]] = response.get("supersedes") or []
    ids = [str(row["id"]) for row in rows]
    if not ids:
        return
    homes = caller.model.homes(ids)
    rules = set(_standing.guarded_anywhere(deps.store, ids))
    held = _standing.held_ids(deps.store, ids)
    for row in rows:
        home = homes.get(row["id"])
        if home is not None and home.project == GLOBAL and row["id"] in rules:
            row["holds_in"] = _HELD_ELSEWHERE if row["id"] in held else _EVERY_OTHER


# ---------------------------------------------------------------------------
# All the user's work, or this project, by the words
# ---------------------------------------------------------------------------


def _phrases(*groups: str) -> tuple[str, ...]:
    """Each phrase of `groups` (``|`` between two) as `_line` spells it."""
    return tuple(f" {phrase} " for group in groups for phrase in group.split("|"))


_EDGES = ".,;:!?()[]*\"'\u201c\u201d\u2018"
_STOPS = (".", ",", ";", ":", "!", "?", ")")
#: What stands for a stop in the words `_words` reads.
_STOP = "|"

_REPOS = frozenset(
    "repo repos repository repositories project projects codebase codebases".split()
)
_WHOSE = frozenset("my our their".split())
_ALL_WORK = _phrases("all my work|all their work|all the user's work|wherever i work")
_ALWAYS = _phrases("always|never|whenever|every time|each time|from now on|don't ever")
#: What says "always" of the user's own habit, in their words.
_MINE = _phrases(
    "i prefer|i always prefer|i like|i love|i hate|i dislike",
    "my commits|my commit messages|my pull requests|my prs|my branches|my code",
)

#: What names one repository or something in it.
_CODE = ("`", "::", "/", "\\", "_", "@")
_PARTS = _REPOS | frozenset(
    "package module service app folder directory branch".split()
)
_THIS = frozenset("this the our its that".split())
_LOCAL = _phrases("here|except|unless in")
#: A habit is said in a sentence or two.
_HABIT_CHARS = 300


def names_all_work(memory: Memory, caller: Caller) -> bool:
    """Whether the words of a rule kept to one project say, in English, that
    it is for all the user's work: they name it ("in every repo"), or say
    "always" of what the user calls their own ("I prefer", "my commits").
    Never for a text that names this repository or something in it, nor for
    a memory with claims, or with a ``projects:`` or ``key:`` scope."""
    text = memory.body.strip()
    if (
        memory.claims
        or memory.category == Category.HUNCH
        or len(text) > _HABIT_CHARS
        or any(scope.startswith((PROJECT_SCOPE, KEY_SCOPE)) for scope in memory.scopes)
    ):
        return False
    words = _words(text)
    line = f" {' '.join(words).lower()} "
    lowered = line.split()
    if (
        _names_code(text, words)
        or _has(line, _LOCAL)
        or _names_a_part(lowered)
        or names_here(text, caller, memory.origin.repo if memory.origin else None)
    ):
        return False
    return (
        _says_every_repo(lowered)
        or _has(line, _ALL_WORK)
        or (_has(line, _ALWAYS) and _has(line, _MINE))
    )


def _words(text: str) -> list[str]:
    """The words of `text` without the marks around them, and `_STOP`
    where one ended with a stop, as the last always does."""
    out = []
    for raw in text.replace("\u2019", "'").split():
        word = raw.strip(_EDGES)
        if word:
            out.append(word)
        if raw.endswith(_STOPS):
            out.append(_STOP)
    return [*out, _STOP]


def _has(line: str, phrases: Sequence[str]) -> bool:
    return any(phrase in line for phrase in phrases)


def _says_every_repo(words: Sequence[str]) -> bool:
    """Whether `words` say "in every repo", "across all my projects" and the
    like, the noun ending its phrase: "in every project file" does not."""
    for at, word in enumerate(words):
        if word not in _REPOS:
            continue
        if words[at + 1] != _STOP and list(words[at + 1 : at + 3]) != ["of", "mine"]:
            continue
        before = list(words[:at])
        whose = False
        while before and before[-1] in {"of", "the", "other", *_WHOSE}:
            whose = before.pop() in _WHOSE or whose
        every = bool(before) and before[-1] in {"every", "any", "all", "each"}
        if every:
            before.pop()
        reach = before[-1] if before else ""
        if reach in {"in", "for", "across", "on"} and every:
            return True
        if reach == "across" and whose:
            return True
    return False


def _names_code(text: str, words: Sequence[str]) -> bool:
    """Whether `text` holds a path, a file, a flag or a name in code."""
    return any(mark in text for mark in _CODE) or any(
        "." in word or word[0] == "-" or (word[0].islower() and word != word.lower())
        for word in words
    )


def _names_a_part(words: Sequence[str]) -> bool:
    """Whether `words` name one repository or a part of it: "this repo",
    "the ledger service"."""
    return any(
        word in _PARTS and not _THIS.isdisjoint(words[max(0, at - 3) : at])
        for at, word in enumerate(words)
    )


@dataclass(frozen=True)
class Named:
    """What a text names of the project it is written in: its name (`kind`
    ``this_project``) or a path that is there (``this_project_path``)."""

    kind: str
    evidence: str

    def to_dict(self) -> dict[str, str]:
        return {"kind": self.kind, "evidence": self.evidence}


def names_here(text: str, caller: Caller, repo: str | None) -> list[Named]:
    """What `text` names of the caller's project, by its name, its remote's
    last part (`repo`) or a path in its checkout. A name that is an everyday
    word says nothing (`scope_match.is_common_name`)."""
    project = caller.resolution.project
    if project is None or project == GLOBAL:
        return []
    names = set()
    try:
        names.add(caller.model.project(project).name)
    except KeyError:
        pass
    if repo:
        last = repo.rstrip("/").replace(":", "/").rsplit("/", 1)[-1]
        names.add(last.removesuffix(".git"))
    found = [
        Named("this_project", name)
        for name in sorted(names)
        if not is_common_name(name) and _holds_word(text.lower(), name.lower())
    ]
    root = caller.location.root
    for raw in text.split() if root is not None else ():
        path = raw.strip(_EDGES + "`")
        if _is_path_in(str(root), path):
            found.append(Named("this_project_path", path))
    return found[:_NAMED_MOST]


#: How much of what a text names a reply lists.
_NAMED_MOST = 5


def _holds_word(text: str, word: str) -> bool:
    """Whether `text` holds `word` as a word of its own: "shop", and not
    "shopping", "web-shop" or "shop.example"."""
    at = text.find(word)
    while at >= 0:
        before = text[at - 1 : at]
        after = text[at + len(word) :]
        joined = before.isalnum() or before in tuple("_.-")
        joined = joined or after[:1].isalnum() or after[:1] in tuple("_-")
        if not joined and (after[:1] != "." or not after[1:2].strip()):
            return True
        at = text.find(word, at + 1)
    return False


def _is_path_in(root: str, path: str) -> bool:
    """Whether `path`, a word spelled as a path, is a file or folder below
    `root`. A plain word that is a folder's name too is no path."""
    if not ("/" in path or "." in path.strip(".")) or "\0" in path:
        return False
    full = os.path.normpath(os.path.join(root, path))
    inside = full.startswith(os.path.normpath(root) + os.sep)
    return inside and os.path.lexists(full)


def names_here_hint(named: Sequence[Named]) -> str | None:
    """What the reply to a widening says of a text that names its project."""
    if not named:
        return None
    evidence = ", ".join(quoted(each.evidence) for each in named)
    return _NAMES_HERE_HINT.format(evidence=evidence)


def rule_after(category: Category | None, probability: float | None) -> bool:
    """Whether a memory of `category` with that answer is a rule."""
    return _standing.is_standing(
        category.value if category is not None else None, probability
    )
