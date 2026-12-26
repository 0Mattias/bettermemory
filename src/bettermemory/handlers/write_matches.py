"""Which stored memories a new text can repeat, and which it only
resembles.

The duplicate gates score a write against every record of the store, by
its words alone (`search_dedup`). Four kinds of match are no reason to
refuse it, or not the reason the refusal gave:

- a memory another one replaced, or one held out of force
  (`standing.out_of_force`). A write that says the same is news: a choice
  went from A to B and is A again (`write_settle.read_alike`);
- the memory the write itself replaces, named in ``supersedes``: the B of
  that same choice, which A often differs from by one word;
- a memory of another project. No session where the write is made is shown
  it, so refusing the write leaves the statement unknown there
  (`Sight`);
- a memory that says the same of another number, date or version. "Run 17"
  and "run 18" are two facts, and neither confirms the other
  (`states_another_value`). One that holds its words in another order, or
  a number more or less, may be either, so its writer is asked
  (`rearranges`).

`memory_write` hands the gates a `Matches`, and refuses no write for a
review answer that only a replaced memory is restated; `memory_update` and
a restore say through `still_replaced` that the memory they changed stays
replaced.
"""

from __future__ import annotations

import re
from collections.abc import Callable, Iterable, Sequence
from collections.abc import Set as AbstractSet
from typing import TYPE_CHECKING, Any

from .. import search_lexicon as _lexicon
from .. import standing as _standing
from .. import supersession as _supersession
from ..admission import Admission
from ..in_force import EveryProject, in_force
from ..membership import SEARCH_AUTO_SCOPE, SEARCH_UNSCOPED, SUB_PROJECT
from ..models import Memory, SimilarHit
from ..search import raw_content_tokens
from ..search_dedup import find_similar_in
from ..store_returned import replaced_by
from ._shared import caller_anchoring

if TYPE_CHECKING:
    from .._handlers import ToolHandlers
    from ..admission import RecordView
    from ..location import Caller
    from ..store import Store

__all__ = [
    "ANOTHER_VALUE_HINT",
    "REARRANGED_HINT",
    "Matches",
    "Sight",
    "in_force_among",
    "in_force_in_any",
    "replaces_memory",
    "rearranges",
    "states_another_value",
    "still_replaced",
]

#: The refusal of a write that reads like a stored memory and states
#: another value.
ANOTHER_VALUE_HINT = (
    "Not written. The first memory under `matches` says nearly the same with "
    "another value, so this was not counted as a repeat of it. If this write "
    "is the newer one, use memory_update on that id. If both hold, re-send "
    "this same call with force=True."
)

#: The refusal of a write that holds a stored memory's words in another
#: order, or with a number more or less.
REARRANGED_HINT = (
    "Not written. The first memory under `matches` holds the same words in "
    "another order, or one number more or less, so this was not counted as a "
    "repeat of it. Compare the two. If they say the same, there is nothing "
    "left to do. If this write is right and that memory is not, use "
    "memory_update on that id. If both hold, re-send this same call with "
    "force=True."
)

#: What a `previously_removed` refusal adds when an active memory had
#: replaced the first removed match: a restore alone brings it back replaced.
_REMOVED_REPLACED = (
    " An active memory had replaced the first one, so a restore leaves it out "
    "of force: if what it says holds again, re-send this same call with "
    'force=True and supersedes=["{id}"] instead.'
)

_STILL_REPLACED = (
    "The memory under `superseded_by` replaced this one, so this one is still "
    "out of force and no brief delivers it. If what it says holds now, store "
    'it as a new memory: memory_write(..., supersedes=["{id}"]).'
)


class Sight:
    """The records that hold where the caller stands: what its auto-scoped
    search reads (its own project's and the ones written outside any
    project), less its sub-projects', which hold for work there. A record
    no home row was written for is one of them: which project it belongs to
    is not known, so it cannot be ruled out."""

    def __init__(self, admission: Admission) -> None:
        self.admission = admission.on(SEARCH_AUTO_SCOPE)

    @classmethod
    def of(cls, caller: Caller) -> RecordView:
        """`caller`'s sight; for one whose place could not be read, which
        project a record is of rules none out, but a boundary does
        (`_Unbounded`)."""
        admission = Admission.of(SEARCH_AUTO_SCOPE, caller)
        return _Unbounded(admission) if admission.nothing else cls(admission)

    def prime(self, record_ids: Iterable[str]) -> None:
        self.admission.prime(record_ids)

    def admits_id(self, record_id: str) -> bool:
        home = self.admission.home(record_id)
        return home is None or (
            self.admission.admits_id(record_id)
            and self.admission.relation(home) != SUB_PROJECT
        )

    def admits_row(self, scopes: Sequence[str], recorded: str | None) -> bool:
        return recorded is None or (
            self.admission.admits_row(scopes, recorded)
            and self.admission.relation(self.admission.project_home(recorded))
            != SUB_PROJECT
        )


class _Unbounded:
    """Every record but the ones behind a project's boundary."""

    def __init__(self, admission: Admission) -> None:
        self.admission = admission

    def prime(self, record_ids: Iterable[str]) -> None:
        self.admission.prime(record_ids)

    def admits_id(self, record_id: str) -> bool:
        home = self.admission.home(record_id)
        return home is None or home.tenant is None

    def admits_row(self, scopes: Sequence[str], recorded: str | None) -> bool:
        return recorded is None or self.admission.project_home(recorded).tenant is None


#: Grouped digits, and the ``v`` before a version.
_DRESSED = re.compile(
    r"(?<![\w.,])[0-9]{1,3}(?:[,_][0-9]{3})+(?!\w|,[0-9])|(?<![\w.-])v(?=[0-9])",
    re.IGNORECASE,
)
_CLOCK = re.compile(
    r"(?<![\w.:])(2[0-3]|[01]?[0-9])(?::([0-5][0-9])(?::00)?)?"
    r"(?:\s?([ap])\.?m\b\.?)?(?![\w:])",
    re.IGNORECASE,
)
#: One spelling for each unit written several ways after a number.
_UNITS = (
    ("ms", "milliseconds?|millis|msecs?|ms"),
    ("s", "seconds?|secs?|s"),
    ("min", "minutes?|mins?|m"),
    ("h", "hours?|hrs?|h"),
    ("d", "days?|d"),
    *((unit, unit) for unit in ("kb", "mb", "gb", "tb", "kib", "mib", "gib", "px")),
)
_UNIT = re.compile(
    r"(?<![\w.])([0-9]+(?:\.[0-9]+)?)[ -]?(?:"
    + "|".join(f"({words})" for _unit, words in _UNITS)
    + r")\b",
    re.IGNORECASE,
)


def _clock(found: re.Match[str]) -> str:
    """A time of day as four digits of the 24-hour clock behind a ``t``; a
    number that is none, as it stands."""
    hour, minute, half = int(found[1]), found[2], (found[3] or "").lower()
    if (minute is None and not half) or (half and not 1 <= hour <= 12):
        return found[0]
    if half:
        hour = hour % 12 + (12 if half == "p" else 0)
    return f"t{hour:02}{minute or '00'}"


def _one_spelling(text: str) -> str:
    """`text` with the values people spell two ways spelled one way:
    ``10,000``, ``v3.12``, ``30 seconds`` and ``9am`` as ``10000``,
    ``3.12``, ``30s`` and ``t0900``. For a comparison only; a spelling not
    listed here reads as another value, which costs the writer a second
    look and stores nothing."""
    text = _DRESSED.sub(
        lambda m: m[0].strip("vV").replace(",", "").replace("_", ""), text
    )
    text = _CLOCK.sub(_clock, text)
    return _UNIT.sub(lambda m: m[1] + _UNITS[(m.lastindex or 2) - 2][0], text)


#: The words a unit of `_UNITS` is written out in, by its short form.
_LONG = {"ms": "milliseconds", "s": "seconds", "min": "minutes", "h": "hours"}


def spelled_alike(store: Store, body: str) -> list[SimilarHit]:
    """The memories that say what `body` says with a value spelled the other
    way ("30s" for "30 seconds"). In a short sentence that one word in three
    is another, so overlap alone reads them as two statements: it is asked
    with each spelling, and a memory counts whose words are then the same."""

    def written(m: re.Match[str]) -> str:
        short = _UNITS[(m.lastindex or 2) - 2][0]
        return f"{m[1]} {_LONG[short]}" if short in _LONG else f"{m[1]}{short}"

    found: dict[str, SimilarHit] = {}
    for form in (_one_spelling(body), _UNIT.sub(written, body)):
        if form != body:
            hits = find_similar_in(store, form)
            found.update({h.id: h for h in hits if h.relevance == "high"})
    if not found:
        return []
    wanted = sorted(_content_words(_one_spelling(body)))
    alike = {
        memory.id
        for memory in store.get_many(list(found))
        if sorted(_content_words(_one_spelling(memory.body))) == wanted
    }
    return [hit for i, hit in found.items() if i in alike]


def _digit_tokens(body: str) -> frozenset[str]:
    """The tokens of `body` that hold a digit, lowercased: numbers, dates,
    versions, and names with a number in them. Unlike
    `supersession._numeric_token_set` it keeps the long ones: two texts
    alike in every word but a commit or a ticket are about two things."""
    found = _supersession._NUMERIC_TOKEN_RE.findall(body.lower())
    return frozenset(
        token.strip(".-_")
        for token in found
        if _supersession._ASCII_DIGIT_RE.search(token) is not None
    )


def states_another_value(body: str, memory: Memory) -> bool:
    """Whether `body`, which reads like `memory`, states another value:
    each holds a number or a name the other lacks (one that only one of them
    has is detail), or the cue code finds two values in one place. The cue
    code alone would not do: it reports nothing for two facts about two
    subjects, and those repeat each other least. A value spelled another way
    is the same one (`_one_spelling`)."""
    body = _one_spelling(body)
    held = _one_spelling(_supersession._strip_provenance(memory.body))
    new, old = _digit_tokens(body), _digit_tokens(held)
    if new - old and old - new:
        return True
    if _supersession.hold_other_values(body, held):
        return True
    report = _supersession.detect_supersession(
        body, [memory.model_copy(update={"body": held})]
    )
    return bool(report.supersedes or report.conflicts)


def values_apart(
    memory: Memory, other: Memory
) -> list[tuple[AbstractSet[str], AbstractSet[str]]]:
    """The two values of one thing the cue code finds in the two, by their
    words: `memory`'s and `other`'s."""
    ours = _supersession.detect_supersession(memory.body, [other])
    theirs = _supersession.detect_supersession(other.body, [memory])
    return [
        (raw_content_tokens(mine), raw_content_tokens(its))
        for mine, its in (
            *((m.new_value, m.old_value) for m in (*ours.supersedes, *ours.conflicts)),
            *(
                (m.old_value, m.new_value)
                for m in (*theirs.supersedes, *theirs.conflicts)
            ),
        )
    ]


def replaces_memory(body: str, memory: Memory) -> bool:
    """Whether `body` says that what `memory` states has changed, or may be
    saying so (a conflict with a cue): it is no repeat of it in either case."""
    report = _supersession.detect_supersession(body, [memory])
    return bool(report.supersedes) or any(m.cue for m in report.conflicts)


#: The words that part two clauses, and the marks one ends in.
_JOINERS = frozenset({"and", "but", "or", "while"})
_CLAUSE_MARKS = ",;.!?"


def rearranges(body: str, memory: Memory) -> bool:
    """Whether `body`, which reads like `memory`, holds the same words in
    another order, or differs from it only by a number beside one they share.

    Overlap counts words and not places, so "staging uses 5432 and
    production uses 5433" is the same to it with the two ports exchanged,
    and "Node 18 and Node 20" is nearly the same without the 18. Whether
    such a text repeats the memory or corrects it is for its writer to say.
    The same clauses in another order are a repeat."""
    texts = [
        _one_spelling(text)
        for text in (body, _supersession._strip_provenance(memory.body))
    ]
    new, old = (_content_words(text) for text in texts)
    if new == old:
        return False
    if sorted(new) == sorted(old):
        clauses = [_clauses(text) for text in texts]
        return clauses[0] != clauses[1]
    # Only beside a number both hold: "Node 20" of "Node 18 and Node 20" may
    # be a correction, where a statement repeated without its one date is a
    # repeat.
    numbers = [
        {w for w in words if _supersession._ASCII_DIGIT_RE.search(w)}
        for words in (new, old)
    ]
    differ = set(new) ^ set(old)
    return bool(
        differ and numbers[0] & numbers[1] and differ <= numbers[0] | numbers[1]
    )


def _clauses(text: str) -> list[list[str]]:
    """The content words of each clause of `text`, in no order of clauses."""
    clauses: list[list[str]] = []
    for line in text.splitlines():
        clauses.append([])
        for word in line.split():
            if word.lower() in _JOINERS:
                clauses.append([])
                continue
            clauses[-1].append(word)
            if word[-1] in _CLAUSE_MARKS:
                clauses.append([])
    read = (_content_words(" ".join(words)) for words in clauses)
    return sorted(words for words in read if words)


def _content_words(text: str) -> list[str]:
    return _lexicon._strip_stopwords(_lexicon.tokenize(text))


class Matches:
    """What the duplicate gate for removed memories asks of the ones it
    found, and the scope gate of the scopes it would suggest. The caller is read when a match is found, not before."""

    def __init__(
        self,
        store: Store,
        caller: Callable[[], Caller],
    ) -> None:
        self._store = store
        self._caller = caller
        self._view: RecordView | None = None

    def _sight(self) -> RecordView:
        if self._view is None:
            self._view = Sight.of(self._caller())
        return self._view

    def seen(self, hits: list[SimilarHit]) -> list[SimilarHit]:
        """Those of `hits` that hold where the caller stands."""
        if not hits:
            return hits
        view = self._sight()
        view.prime([hit.id for hit in hits])
        return [hit for hit in hits if view.admits_id(hit.id)]

    def names(self, scope: str) -> bool:
        """Whether a memory the caller can search for, in any project,
        carries `scope`."""
        ids = self._store.ids_scoped(scope)
        caller = self._caller()
        search = Admission.of(SEARCH_UNSCOPED, caller)
        view = Sight.of(caller) if search.nothing else search
        view.prime(ids)
        return not ids or any(search.home(i) is None or view.admits_id(i) for i in ids)

    def removed_hint(self, hit: SimilarHit) -> str:
        """What the refusal adds for the removed `hit`, when a memory the
        caller sees, still active, had replaced it."""
        head = _head(self._store, hit.id, self._sight())
        return _REMOVED_REPLACED.format(id=head) if head is not None else ""


def in_force_among(store: Store, ids: Sequence[str], view: RecordView) -> list[str]:
    """Those of `ids` no other memory `view` admits replaced, and that are
    not held out of force."""
    if not ids:
        return []
    forced = in_force(store, ids, view)
    return [i for i in ids if not forced[i].history and not forced[i].held]


def in_force_in_any(
    store: Store, ids: Sequence[str], views: Sequence[RecordView]
) -> list[str]:
    """`in_force_among` under the first of `views`, the caller's own, and of
    the others those that one admits: a rule of every project may be replaced
    where the caller stands alone (`write_settle.views_of`)."""
    live = set(in_force_among(store, ids, views[0]))
    for view in views[1:]:
        left = [i for i in ids if i not in live and view.admits_id(i)]
        live.update(in_force_among(store, left, view))
    return [i for i in ids if i in live]


def _head(store: Store, memory_id: str, view: RecordView) -> str | None:
    """The memory in force under `view` that took the place of `memory_id`,
    active or removed; None when none did."""
    forced = in_force(store, [memory_id], view)[memory_id]
    if forced.history:
        return forced.id
    sources = [i for i in replaced_by(store, memory_id) if view.admits_id(i)]
    if not sources:
        return None
    return in_force(store, sources[-1:], view)[sources[-1]].id


def _holds_elsewhere(store: Store, memory_id: str) -> bool:
    """Whether the replaced `memory_id` is a rule of every project that none
    of every project replaced: out of force where an exception was made."""
    return (
        EveryProject(store).admits_id(memory_id)
        and bool(_standing.guarded_anywhere(store, [memory_id]))
        and not _standing.replaced_for_all(store, [memory_id])
    )


def still_replaced(deps: ToolHandlers, response: dict[str, Any]) -> dict[str, Any]:
    """`response` of a change to an active memory, with the one that
    replaced it under ``superseded_by`` and what to do when what it says
    holds again. Unchanged for a memory nothing the caller sees replaced, and
    for a rule of every project that only some projects made an exception to,
    which is in force (`write_settle.exception_hint` names the exception);
    the caller is read only for one that something replaced."""
    memory_id = response["id"]
    if not replaced_by(deps.store, memory_id):
        return response
    _, caller = caller_anchoring(deps.store, deps.config)
    head = _head(deps.store, memory_id, Sight.of(caller))
    if head is None or _holds_elsewhere(deps.store, memory_id):
        return response
    hint = _STILL_REPLACED.format(id=head)
    given = response.get("hint")
    return {
        **response,
        "superseded_by": [head],
        "hint": f"{given} {hint}" if given else hint,
    }
