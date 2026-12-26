"""Standing records (unit RS-F7 part 1): the records that direct future
work in their scope until they are replaced, and the answers that say
which they are.

A record is standing when it is ambient (its category says it shapes
every reply) or its standing answer is at or above `TAU_STANDING`, and it
is in force (`in_force.in_force`: no admitted active record supersedes
it). `guarded_ids` reads the same under every record, for the guard on a
change to a standing record (`handlers._guard`). The answer is the
probability that `review.STANDING_STATEMENT` holds of the record's body,
asked of the agent, never of a human:

- by the write review's fourth question, on every reviewed write;
- by memory_update, on an edit of the body (its `standing` argument);
- for a record with no answer for its current body (written before this
  unit, imported, or edited by a build that does not ask): in
  memory_show's response, and by `bettermemory review standing`,
  which a session's first output names while any such record is admitted
  for the caller (`backlog_line`).

An answer is a row of the ``standing`` table naming the body it was given
for (`store_rows.body_sha256`). A row naming another body is no answer, so an
edit by any path, this build's or another's, puts the record back to the
agent. A body is hashed once per version of its row (`log_mac`), so the
session's first output reads the backlog without reading every body.

The question is asked while the write review is in force (`asking`, the
review's own switch, `review.current_tau`): the review's fourth question,
memory_update's, memory_show's and the first-output line go together.
`review standing` takes an answer whenever it is given, but
one that makes a record standing while the review is in force
(`makes_standing`): a standing statement is read against the rules in
force before it is one (ENG-112), as memory_write settles it or by
memory_update (`handlers.standing_review`), so answer_standing sends that
answer to memory_update.

A standing record that came back into force (ENG-200: the record that
replaced it removed or unlinked, or itself restored) is held while the
review is in force: the store marked it (`store_returned`) and nothing
has read it since against the rules in force, the ones written while it
was out of force among the rest (`held_ids`). A held record is out of
force for every surface that delivers or lists one (`standing_ids`,
`in_force`) and in force for the guard (`guarded_ids`), so it is changed
only on the user's words, as it was before it was replaced. Its own
memory_update reads it against them (`makes_standing`) and the commit
releases it.

A plain fact that came back because the memory that replaced it was
removed is uncovered, and out of force too (`out_of_force`): the store
was told that its value no longer held, and the removal does not say that
it holds again. The marks and the switch are the same; the guard has no
part in it. `memory_remove` names it. It is held only where the removed
memory had replaced it for everyone it is shown to
(`handlers.uncovered`), and it is back in force by its own restore or an
edit of its text, not by a change of its scopes or its standing answer
alone. A door that means the older value back (a dropped link, a capture
undo, a rollback) puts it back itself (`bring_back`,
`bring_back_undone`).

`TAU_STANDING` is the tau round's (RS-F7 phase 2): the ENG-7 judges
answered the question blind on a stratified seeded draw of stored
records, and the threshold is the one on the 0.05 grid whose answers
agree best with their settled verdicts (ties to the lower). Set to None,
nothing is standing but ambient records.
"""

from __future__ import annotations

import contextlib
import json
import threading
from collections import OrderedDict
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
from datetime import timezone
from typing import TYPE_CHECKING, Any

from . import _caches, identity
from .in_force import EveryProject, HeldEverywhere, InForce, in_force, replacing
from .membership_records import GLOBAL
from .models import Category, LinkType, snippet_window
from .review import RELATED_CAP, RELATED_TEXT_CHARS, STANDING_STATEMENT, current_tau
from .store import NotFoundError, StandingAnswer, body_sha256
from .store_returned import (
    link_past,
    out_before,
    pass_on,
    replaced_by,
    replaced_wherever,
    say_without,
)

if TYPE_CHECKING:
    from .admission import RecordView
    from .models import Memory, TombstonedMemory
    from .store import Store

__all__ = [
    "BATCH",
    "SOURCES",
    "SOURCE_ASKED",
    "SOURCE_REVIEW",
    "SOURCE_UPDATE",
    "STANDING_STATEMENT",
    "TAU_STANDING",
    "UNCOVERED_HINT",
    "Backlog",
    "answer_of",
    "answered_by",
    "answers",
    "asking",
    "backlog",
    "backlog_line",
    "batch_hint",
    "bring_back",
    "bring_back_undone",
    "brought_back",
    "check_probability",
    "guarded_anywhere",
    "guarded_ids",
    "held_by_removal",
    "held_calls",
    "held_ids",
    "held_line",
    "held_lines",
    "hold_again",
    "home_of",
    "is_standing",
    "makes_standing",
    "out_of_force",
    "question",
    "record_text",
    "refusal_rows",
    "removed_exceptions",
    "replaced_everywhere",
    "replaced_for_all",
    "replaced_here_alone",
    "settling_calls",
    "stand_past",
    "standing_ids",
    "uncovered_ids",
]

#: The standing threshold, inclusive, measured by the tau round on 100
#: drawn records answered blind by the three ENG-7 judges: weighted kappa
#: of the thresholded answers against the settled verdicts peaks at 0.30
#: (0.637, 95% CI 0.446 to 0.816; 0.613 at 0.20, 0.612 at 0.35), where the
#: judges agree with each other at 0.764. None turns it off: nothing is
#: standing then but ambient records.
TAU_STANDING: float | None = 0.3

#: Where an answer came from: the write review's fourth question, the
#: `standing` argument of memory_update, or `bettermemory review standing`.
SOURCE_REVIEW = "review"
SOURCE_UPDATE = "update"
SOURCE_ASKED = "asked"
SOURCES = (SOURCE_REVIEW, SOURCE_UPDATE, SOURCE_ASKED)

#: The records one answer_standing response shows: one review's worth
#: (`review.RELATED_CAP`), each as a review shows a stored statement
#: (`record_text`, `review.RELATED_TEXT_CHARS`), the shape the agent
#: already answers per write.
BATCH = RELATED_CAP

_CALL = "`bettermemory review standing`"
_ANSWER_CALL = "`bettermemory review standing --answer <id>=<0 to 1> --answer ...`"

# The body sha of each record version read, keyed by the record's id and
# its row's MAC (which every put changes). Exact: an entry is the sha of
# the body that row version holds.
_SHA_BOUND = 65_536
_SHAS: OrderedDict[tuple[str, str], str] = OrderedDict()
_SHAS_LOCK = threading.Lock()


@_caches.register
def _clear_shas() -> None:
    with _SHAS_LOCK:
        _SHAS.clear()


def asking() -> bool:
    """Whether the standing question is asked: while the write review is
    in force (both its thresholds set)."""
    return current_tau() is not None


def is_standing(category: str | None, probability: float | None) -> bool:
    """Whether a record of `category` with the answer `probability` (None
    for none) is standing, before in-force is read. A hunch is not,
    whatever its answer: a standing memory is a rule in force, and a
    hunch is not a claim."""
    if category == Category.HUNCH.value:
        return False
    if category == Category.AMBIENT.value:
        return True
    if TAU_STANDING is None or probability is None:
        return False
    return probability >= TAU_STANDING


def check_probability(value: Any, name: str = "standing") -> float:
    """`value` as a probability from 0 to 1, or a teaching ValueError."""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ValueError(
            f"{name} must be a number from 0 to 1, got {type(value).__name__}"
        )
    number = float(value)
    if not 0.0 <= number <= 1.0:
        raise ValueError(f"{name} must be from 0 to 1, got {value!r}")
    return number


def answered_by() -> str:
    """Who gives an answer in this request: the declared client and
    model, ``none`` for an undeclared one."""
    actor = identity.current_actor()
    client = actor.client if actor is not None else None
    model = actor.model if actor is not None else None
    return f"{client or 'none'}/{model or 'none'}"


def answer_of(probability: float, source: str) -> StandingAnswer:
    """The answer a put writes beside its record."""
    if source not in SOURCES:
        raise ValueError(f"unknown standing source {source!r}")
    return StandingAnswer(
        probability=check_probability(probability),
        source=source,
        answered_by=answered_by(),
    )


def _current(store: Store, row: Mapping[str, Any]) -> float | None:
    """The row's answer if it was given for the record's current body."""
    probability = row["probability"]
    if probability is None:
        return None
    mac = row["log_mac"]
    key = (row["id"], mac) if mac is not None else None
    sha: str | None = None
    if key is not None:
        with _SHAS_LOCK:
            sha = _SHAS.get(key)
            if sha is not None:
                _SHAS.move_to_end(key)
    if sha is None:
        body = store.body_of(row["id"])
        if body is None:
            return None
        sha = body_sha256(body)
        if key is not None:
            with _SHAS_LOCK:
                _SHAS[key] = sha
                while len(_SHAS) > _SHA_BOUND:
                    _SHAS.popitem(last=False)
    return float(probability) if sha == row["body_sha256"] else None


def answers(store: Store, ids: Sequence[str]) -> dict[str, float | None]:
    """The current answer of each of `ids` that is an active record (None
    where it has none for its current body)."""
    return {row["id"]: _current(store, row) for row in store.standing_rows(ids)}


@dataclass(frozen=True)
class Backlog:
    """The admitted records with no answer for their current body, newest
    ``updated`` first."""

    ids: tuple[str, ...]

    @property
    def count(self) -> int:
        return len(self.ids)


def backlog(
    store: Store, admission: RecordView, among: Sequence[str] | None = None
) -> Backlog:
    """The records `admission` admits (of `among`, when given) that wait
    for a standing answer. With no `among` the rows read are those the
    digest says hold no answer for their body
    (`Store.digest_unanswered_ids`), each decided here as before; every
    record's row where the digest does not answer."""
    if among is None:
        among = store.digest_unanswered_ids()
    waiting: list[str] = []
    for row in store.standing_rows(among):
        if not admission.admits_row(row["scopes"], row["recorded"]):
            continue
        if _current(store, row) is None:
            waiting.append(row["id"])
    return Backlog(tuple(waiting))


def guarded_ids(store: Store, ids: Sequence[str]) -> list[str]:
    """The records of `ids` a change to which rests on the user's words
    (`handlers._guard`): `standing_ids` under every record
    (`admission.EVERY_RECORD`), whatever the caller is admitted to, since
    admission decides what a surface delivers, not who may change a
    record. A held record is guarded: it is the user's rule as it was
    before it was replaced, waiting only for its read. One written outside
    any project that a project's record replaced is replaced in that project
    alone (`HeldEverywhere`), so it is guarded for the rest."""
    from .admission import EVERY_RECORD

    if not ids:
        return []
    known = standing_ids(store, EVERY_RECORD, ids, held=True)
    left = [i for i in dict.fromkeys(ids) if i not in known]
    wide = [
        str(row["id"])
        for row in (store.standing_rows(left) if left else ())
        if row["recorded"] == GLOBAL
    ]
    if not wide:
        return known
    return [*known, *standing_ids(store, HeldEverywhere(store, wide), wide, held=True)]


def replaced_everywhere(store: Store, ids: Sequence[str]) -> dict[str, InForce]:
    """`in_force` for the records `ids`, written outside any project, read
    under the records that hold in every project: one that a project
    replaced for itself is not history."""
    return in_force(store, ids, HeldEverywhere(store, ids))


def replaced_for_all(store: Store, ids: Sequence[str]) -> set[str]:
    """Of `ids`, the records that one of every project replaced: history
    wherever they are, for a surface too that does not show that one."""
    forced = in_force(store, ids, EveryProject(store)) if ids else {}
    return {i for i, found in forced.items() if found.history}


def guarded_anywhere(store: Store, ids: Sequence[str]) -> list[str]:
    """`guarded_ids`, and after them the records of `ids` that only another
    project's record replaced: such a rule is still in force in its own
    project, and one written outside any project everywhere else
    (`_AtHome`). What a change through the tools is guarded by."""
    from .admission import EVERY_RECORD

    found = guarded_ids(store, ids)
    rest = [i for i in ids if i not in found]
    replaced = in_force(store, rest, EVERY_RECORD) if rest else {}
    rest = [i for i in replaced if replaced[i].history]
    if rest:
        view = _AtHome(store)
        for record_id in rest:
            view.stand_at(record_id)
            found += standing_ids(store, view, [record_id], held=True)
    return found


class _AtHome:
    """The records that count where one record is at home: the ones of its
    own project, the ones written outside any, and the ones with no home."""

    def __init__(self, store: Store) -> None:
        from .membership import GLOBAL, Membership

        # Its homes are read, with merges followed; no machine is asked for.
        self._model = Membership(store, "")
        self._global = GLOBAL
        self._homes: dict[str, str | None] = {}
        self._here: str | None = None

    def stand_at(self, record_id: str) -> None:
        self.prime([record_id])
        self._here = self._homes[record_id]

    def prime(self, record_ids: Iterable[str]) -> None:
        wanted = [i for i in dict.fromkeys(record_ids) if i not in self._homes]
        found = self._model.homes(wanted) if wanted else {}
        for record_id in wanted:
            home = found.get(record_id)
            self._homes[record_id] = None if home is None else home.project

    def admits_id(self, record_id: str) -> bool:
        self.prime([record_id])
        home = self._homes[record_id]
        return self._here is None or home in (None, self._global, self._here)

    def admits_row(self, scopes: Sequence[str], recorded: str | None) -> bool:
        return True


def makes_standing(
    store: Store,
    record_id: str,
    *,
    category: str | None,
    probability: float | None,
    body_changed: bool,
) -> bool:
    """Whether a change leaves the active record `record_id` standing with
    a statement not yet read against the rules (ENG-112): standing after it
    (`category` and `probability`, the answer for the body it leaves),
    in force as `guarded_ids` reads it, and either
    its body changed or it is not standing now (its category and its
    current answer). A record the change leaves standing as it already
    was is not a new statement; one out of force directs nothing. A held
    record (`held_ids`) is one nothing has read since it came back, so
    any change that leaves it standing reads it."""
    from .admission import EVERY_RECORD

    if not is_standing(category, probability):
        return False
    forced = in_force(store, [record_id], EVERY_RECORD)[record_id]
    if forced.history:
        rows = store.standing_rows([record_id])
        if not rows or rows[0]["recorded"] != GLOBAL:
            return False
        forced = replaced_everywhere(store, [record_id])[record_id]
        if forced.history:
            return False
    if forced.held:
        return True
    if not body_changed:
        current = store.standing_rows([record_id])
        if current and is_standing(
            current[0]["category"], answers(store, [record_id]).get(record_id)
        ):
            return False
    return True


def held_ids(store: Store, ids: Sequence[str] | None = None) -> set[str]:
    """The records (of `ids`, when given) held out of force (ENG-200):
    marked by the store as come back into force and not read
    since (`Store.returned_rows`), standing, and the review in force.
    Admission is not read: a surface reads it with its own."""
    if not asking():
        return set()
    marked = store.returned_rows(ids)
    if not marked:
        return set()
    return {
        row["id"]
        for row in store.standing_rows(list(marked))
        if is_standing(row["category"], _current(store, row))
    }


def _marks(store: Store, ids: Sequence[str] | None) -> list[tuple[str, str, bool]]:
    """The marked records (of `ids`, when given): each with the record
    whose change brought it back, and whether it is standing."""
    marks = store.returned_rows(ids)
    if not marks:
        return []
    return [
        (
            row["id"],
            marks[row["id"]]["via"],
            is_standing(row["category"], _current(store, row)),
        )
        for row in store.standing_rows(list(marks))
    ]


def out_of_force(store: Store, ids: Sequence[str] | None = None) -> set[str]:
    """The records (of `ids`, when given) that no active record supersedes
    and no surface delivers as current: the held standing ones (`held_ids`)
    and the uncovered facts, the plain ones that came back because the
    memory that replaced them was removed. A record brought back by its own
    restore names itself, and one brought back by a dropped link names a
    record still active, so neither is uncovered. The second text of a
    replaced fact that two devices edited apart is marked by a version, which
    is no record (the native build's ``received::split_off``). A restore of
    the removed record supersedes them again, which drops their marks
    (`store_returned.settle`). Nothing is with the review off."""
    if not asking():
        return set()
    marks = _marks(store, ids)
    held = {i for i, _, stands in marks if stands}
    plain = {i: via for i, via, stands in marks if not stands and via != i}
    if not plain:
        return held
    sources = store.standing_rows(list(dict.fromkeys(plain.values())))
    active = {row["id"] for row in sources}
    return held | {i for i, via in plain.items() if via not in active}


#: What a reply says of an uncovered fact (`out_of_force`), after the words
#: that say its replacement was removed and ahead of `settling_calls`.
UNCOVERED_HINT = (
    "That does not make it true again: it is out of force, so no brief "
    "delivers it and a search marks it `held`. Do not state it as current. "
)


def settling_calls(ids: Sequence[str]) -> str:
    """The calls that settle each uncovered fact of `ids`."""
    drop = ", ".join(f'memory_remove(id="{i}")' for i in ids)
    keep = ", ".join(
        f'memory_update(id="{i}", content=<its text>, standing=<0 to 1>)' for i in ids
    )
    return (
        f"If the user wants it forgotten too: {drop}. "
        f"If the user says it holds again: {keep}."
    )


def uncovered_ids(store: Store, ids: Sequence[str] | None = None) -> set[str]:
    """The uncovered facts (of `ids`, when given) of `out_of_force`."""
    return out_of_force(store, ids) - held_ids(store, ids)


def brought_back(store: Store, removed: Sequence[str]) -> list[str]:
    """The records the removal of `removed` left with no active record
    superseding them, by id. Read from the marks: a forgotten record leaves
    no tombstone whose links could be read."""
    gone = set(removed)
    return sorted(i for i, row in store.returned_rows().items() if row["via"] in gone)


def bring_back(store: Store, ids: Sequence[str]) -> None:
    """Put the plain facts of `ids` back in force: drop their marks. A
    standing one keeps its mark until a roster reads it."""
    for record_id, _, stands in _marks(store, ids):
        if not stands:
            store.release_returned(record_id)


def bring_back_undone(
    store: Store, removed: Sequence[str], put_back: Mapping[str, Sequence[str]] = {}
) -> None:
    """Settle what an undo of the writes `removed` leaves, with the slots
    `put_back` at an earlier value, each with what only the undone one replaced.
    What they replaced holds as it did before them, unless something else had
    replaced it too, and was removed since (`store_returned.out_before`). Where
    another memory still does, its link says so."""
    pass_on(store, removed)
    undone = {*removed, *put_back}
    ids = brought_back(store, removed)
    for record_id in removed:
        with contextlib.suppress(NotFoundError):
            links = store.tombstone_links(record_id)
            ids += [i.target_id for i in links if i.type == LinkType.SUPERSEDES]
    ids += [i for targets in put_back.values() for i in targets]
    for record_id in dict.fromkeys(ids):
        if not store.has_memory(record_id):
            continue
        out = out_before(store, record_id, undone)
        if out is None and not replaced_wherever(store, record_id):
            bring_back(store, [record_id])
        else:
            say_without(store, record_id, undone, out)


def made_rules(store: Store, ids: Sequence[str]) -> set[str]:
    """The records of `ids` that a call after their write made standing: the
    answer in place is not the write's own (`SOURCE_REVIEW`)."""
    wanted = list(ids)
    marks = ",".join("?" * len(wanted))
    rows = store._conn.execute(
        "SELECT record_id, probability FROM standing "
        f"WHERE source != ? AND record_id IN ({marks})",
        (SOURCE_REVIEW, *wanted),
    )
    return {str(row[0]) for row in rows if is_standing(None, row[1])}


def standing_ids(
    store: Store,
    admission: RecordView,
    ids: Sequence[str] | None = None,
    *,
    held: bool = False,
) -> list[str]:
    """The admitted records (of `ids`, when given) that are standing and
    in force, newest ``updated`` first. A held record (`held_ids`) is
    left out unless `held`, which only the guard passes. With no `ids`
    the rows read are those that can be standing
    (`Store.standing_candidate_ids`), each decided here as before; every
    record's row where the digest does not answer."""
    if ids is not None and not ids:
        return []
    if ids is None:
        ids = store.standing_candidate_ids(TAU_STANDING)
        if ids is not None and not ids:
            return []
    candidates: list[str] = []
    for row in store.standing_rows(ids):
        if row["category"] != Category.AMBIENT.value and (
            TAU_STANDING is None or row["probability"] is None
        ):
            continue
        if not admission.admits_row(row["scopes"], row["recorded"]):
            continue
        if is_standing(row["category"], _current(store, row)):
            candidates.append(row["id"])
    if not candidates:
        return []
    resolved = in_force(store, candidates, admission)
    return [
        rid
        for rid in candidates
        if not resolved[rid].history and (held or not resolved[rid].held)
    ]


def record_text(body: str) -> str:
    """A stored record as a standing batch shows it: the whole body
    (stripped) up to `review.RELATED_TEXT_CHARS` characters, else its
    head in a window of that size, as a review shows a related
    statement that shares nothing with the write."""
    text = body.strip()
    if len(text) <= RELATED_TEXT_CHARS:
        return text
    return snippet_window(text, 0, RELATED_TEXT_CHARS - 3)


def refusal_rows(
    store: Store, ids: Sequence[str], admission: RecordView
) -> list[dict[str, Any]]:
    """Each guarded record a refusal names, as a standing batch shows it
    (`record_text`), in the order asked. A record the caller is not
    admitted to is guarded all the same, but its text is not quoted
    (``text`` None, ``admitted`` false), as no surface quotes a record it
    would not deliver."""
    admission.prime(ids)
    rows: list[dict[str, Any]] = []
    for memory in store.get_many(list(dict.fromkeys(ids))):
        admitted = admission.admits_id(memory.id)
        row: dict[str, Any] = {
            "id": memory.id,
            "scopes": list(memory.scopes),
            "updated": memory.updated.astimezone(timezone.utc).date().isoformat(),
            "text": record_text(memory.body) if admitted else None,
        }
        if not admitted:
            row["admitted"] = False
        rows.append(row)
    return rows


def backlog_line(count: int) -> str:
    """The first-output line naming the backlog, or "" for none."""
    if count <= 0:
        return ""
    noun = "memory has" if count == 1 else "memories have"
    return (
        f"bettermemory: {count} {noun} no standing answer. Answer them "
        f"yourself: {_CALL} shows {BATCH} at a time."
    )


def logged_answer(
    store: Store, memory: Memory | TombstonedMemory
) -> StandingAnswer | None:
    """The last standing answer the log holds for the body of `memory`, for
    a store that puts an older body back: the answer in force names the body
    that stood in between. None when that body never had one."""
    wanted = body_sha256(memory.body)
    for raw in store.conn.execute(
        "SELECT payload FROM log WHERE kind = 'standing_put' "
        "AND instr(payload, ?) > 0 ORDER BY seq DESC",
        (memory.id,),
    ):
        row = json.loads(raw[0]).get("standing") or {}
        if row.get("record_id") == memory.id and row.get("body_sha256") == wanted:
            return StandingAnswer(
                float(row["probability"]), str(row["source"]), str(row["answered_by"])
            )
    return None


def home_of(store: Store, record_id: str) -> str | None:
    """The project the ``homes`` row of `record_id` names, active or not,
    with its merges followed."""
    from .membership import Membership

    rows = store.membership_rows("homes", where={"record_id": record_id})
    if not rows:
        return None
    # Only the projects are read; no machine is asked for.
    named = str(rows[0]["project"])
    return Membership(store, "").canonical(named) or named


def replaced_here_alone(
    store: Store, record_id: str, targets: Sequence[str]
) -> list[str]:
    """Of `targets`, which `record_id` supersedes, the active ones that hold
    somewhere it does not: the ones of every project, and another project's
    (a rule of every one taken into a project keeps the exceptions made to
    it). Each was out of force in the project of `record_id` alone. That one
    may be a tombstone, but not forgotten, which takes its home away."""
    from .admission import Admission, covers
    from .membership import SEARCH_AUTO_SCOPE, Membership

    home = home_of(store, record_id)
    if home is None:
        return []
    view = EveryProject(store)
    view.prime(targets)
    named: Sequence[str] = ()
    if home == GLOBAL:
        known = store.standing_rows([record_id])
        named = known[0]["scopes"] if known else store.get_tombstone(record_id).scopes
        if view.admits_row(named, GLOBAL):
            return []
    # Its homes are read, with merges followed; no machine is asked for.
    model = Membership(store, "")
    admission = Admission(SEARCH_AUTO_SCOPE, None, model)
    here = admission.row_home(named, home)
    homes = model.homes(targets)
    return [
        i
        for i in dict.fromkeys(targets)
        if view.admits_id(i) or (i in homes and not covers(admission, here, homes[i]))
    ]


def stand_past(store: Store, record_id: str, rules: Sequence[str]) -> None:
    """Have each memory that replaced `record_id` in its own project stand in
    place of `rules` too, which `record_id` replaced there and is about to
    let go or has (`store_returned.link_past`)."""
    home = home_of(store, record_id)
    for newer in replaced_by(store, record_id) if rules and home else ():
        if home_of(store, newer) == home:
            above = replacing(store, newer)
            link_past(store, newer, [i for i in rules if i not in above])


def hold_again(
    store: Store, record_id: str, targets: Sequence[str], *, facts: bool = False
) -> list[str]:
    """Settle the rules of `targets` (`replaced_here_alone`) that the change to
    `record_id` brought back in force: each never stopped being the
    rule elsewhere, so no mark of `record_id`'s holds it. A memory of its
    project that replaced `record_id` in turn stands in their place there
    (`stand_past`). With `facts` the plain facts among them too, unless a
    memory of another project replaced `record_id`: that one stands in no
    place of theirs, and the oldest value would come back. Returns them."""
    marks = store.returned_rows(targets)
    # The store marks none of them: the memory was not shown wherever they are.
    # An earlier build did.
    back = [
        i
        for i in targets
        if store.has_memory(i)
        and (
            marks[i]["via"] == record_id and out_before(store, i, [record_id]) is None
            if i in marks
            else not replaced_wherever(store, i)
        )
    ]
    rows = store.standing_rows(back) if back else []
    rules = {r["id"] for r in rows if is_standing(r["category"], _current(store, r))}
    if facts:
        home = home_of(store, record_id)
        facts = all(home_of(store, i) == home for i in replaced_by(store, record_id))
    back = [i for i in back if facts or i in rules]
    stand_past(store, record_id, back)
    for target in back:
        if target in marks:
            store.release_returned(target)
    return back


def removed_exceptions(store: Store, removed: Sequence[str]) -> list[str]:
    """`hold_again` for the records `removed`, set aside as tombstones, which
    keep their links and homes: the rules in force elsewhere all along."""
    back: list[str] = []
    for record_id in removed:
        try:
            links = store.tombstone_links(record_id)
        except NotFoundError:
            continue
        targets = [i.target_id for i in links if i.type == LinkType.SUPERSEDES]
        targets = replaced_here_alone(store, record_id, targets)
        back.extend(hold_again(store, record_id, targets, facts=True))
    return back


def held_by_removal(store: Store, removed: Sequence[str]) -> list[str]:
    """The records the removal of `removed` left held (`held_ids`): each
    ``supersedes`` target of a removed record's tombstone, in order. A
    record not tombstoned names none."""
    targets: list[str] = []
    for record_id in removed:
        try:
            links = store.tombstone_links(record_id)
        except NotFoundError:
            continue
        targets.extend(
            link.target_id for link in links if link.type == LinkType.SUPERSEDES
        )
    if not targets:
        return []
    held = held_ids(store, targets)
    return [i for i in dict.fromkeys(targets) if i in held]


def held_calls(ids: Sequence[str]) -> str:
    """The calls that settle each held record of `ids` (`held_ids`): a
    removal, which rests on the user's words as any of a rule's does, or
    the update that reads it against the standing roster."""
    drop = ", ".join(f'memory_remove(id="{i}", said=<the user\'s words>)' for i in ids)
    keep = ", ".join(f'memory_update(id="{i}", standing=<0 to 1>)' for i in ids)
    return (
        "That does not make it a rule again: it is out of force and not "
        f"delivered. Do not state it as current. If the user wants it gone: {drop}. "
        f"If the user says it holds: {keep}, which reads it against the rules in force."
    )


def held_lines(ids: Sequence[str]) -> list[str]:
    """A CLI report's lines naming the records it left held (`held_ids`),
    each with the update that reads it; none for none (ENG-200)."""
    if not ids:
        return []
    return [
        f"Held out of force until an agent reads it against the rules in "
        f"force ({len(ids)}):",
        *(f'  memory_update(id="{i}", standing=<0 to 1>)' for i in ids),
    ]


def held_line(ids: Sequence[str]) -> str:
    """The first-output line naming the held records (`held_ids`) the
    caller is admitted to, newest first, at most `BATCH` of them by id with
    the calls that settle one, or "" for none (ENG-200)."""
    if not ids:
        return ""
    shown = list(ids[:BATCH])
    more = len(ids) - len(shown)
    noun = "memory is" if len(ids) == 1 else "memories are"
    rest = f" ({more} more)" if more > 0 else ""
    return (
        f"bettermemory: {len(ids)} standing {noun} held out of force, no rule "
        f"now: {', '.join(shown)}{rest}. If the user wants it gone: "
        "memory_remove(id, said=<their words>). If the user says it holds: "
        "memory_update(id, standing=<0 to 1>)."
    )


def question(record_id: str) -> dict[str, Any]:
    """The standing question as a response carries it for one record."""
    return {
        "type": "probability",
        "instructions": STANDING_STATEMENT,
        "hint": (
            "This memory has no standing answer. Give the probability that "
            f'the statement holds of it: memory_update(id="{record_id}", '
            "standing=<0 to 1>)."
        ),
    }


def batch_hint(remaining: int) -> str:
    """What an answer_standing response asks next."""
    if remaining <= 0:
        return "No memory here waits for a standing answer."
    return (
        "Give each record the probability that the statement holds of its "
        f"text, in one call: {_ANSWER_CALL}. The next records come back with "
        "the reply."
    )
