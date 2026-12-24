"""Which stored memories are rules, for the surfaces that show rules (ENG-408).

A rule is a standing record in force (`standing.standing_ids`): the
writing agent answered that it directs later work, or its category is
ambient. A store also holds rules no agent was ever asked about: the
ruling a session broke on 2026-11-26 sat in five records, each stored as a
plain fact with no standing answer. So a record with no answer for its
current body is read by its words as well (`reads_as_rule`), and one that
reads as a rule is shown as one until an agent answers for it. An answer,
either way, always wins over the words.

The words decide what is shown and what lapses, nothing else. The guard on
a change to a rule reads `standing.guarded_ids` alone, so a record whose
words match by accident can still be edited without the user.
"""

from __future__ import annotations

import re
import threading
from collections import OrderedDict
from typing import TYPE_CHECKING

from . import _caches
from . import standing as _standing
from .membership import SEARCH_AUTO_SCOPE, SUB_PROJECT
from .models import Category, Memory, Source
from .store import body_sha256

if TYPE_CHECKING:
    from collections.abc import Iterable, Sequence

    from .admission import Admission, RecordView
    from .store import Store

__all__ = [
    "RuleView",
    "USER_SOURCES",
    "directs",
    "first_paragraph",
    "reads_as_rule",
    "rule_ids",
    "said_by_user",
    "unanswered_rules",
]

#: The sources that say the words are the user's own.
USER_SOURCES = frozenset({Source.EXPLICIT, Source.CORRECTION})
_USER_VALUES = frozenset(source.value for source in USER_SOURCES)

_PARAGRAPH = re.compile(r"\n\s*\n")

#: A first paragraph that names itself a rule ("Ruling, 2026-10-23: ...").
_LABEL = re.compile(
    r"^[\s#>*_`-]*(?:owner(?:'s)?\s+|user(?:'s)?\s+|standing\s+|house\s+)?"
    r"(?:rule|ruling|standing\s+order|directive)\b[^:.\n]{0,60}:",
    re.IGNORECASE,
)
#: Words that direct later work rather than describe it. Read only in the
#: user's own words: "the job never retries" is a fact about a job when an
#: agent wrote it down, and an order when the user typed it.
_DIRECTS = re.compile(
    r"\b(?:never|always|must(?:\s+not|n't)?|do\s+not|don't|not\s+allowed|"
    r"no\s+(?:more\s+)?\w+(?:\s+\w+){0,3}\s+(?:allowed|ever)|forbidden|"
    r"from\s+now\s+on)\b",
    re.IGNORECASE,
)


def first_paragraph(body: str) -> str:
    """The body's first paragraph, stripped: what a rule says, with its
    reasons and history after it."""
    return _PARAGRAPH.split(body.strip(), maxsplit=1)[0].strip()


def directs(sentence: str) -> bool:
    """Whether a sentence of a rule names itself one or directs later work."""
    text = sentence.replace("\u2019", "'")
    return bool(_LABEL.match(text) or _DIRECTS.search(text))


def said_by_user(memory: Memory) -> bool:
    """Whether the record holds the user's own words or their correction."""
    return memory.source in USER_SOURCES


#: What the words of a first paragraph say (`_words`).
_NAMED = 2
_DIRECTING = 1
_NEITHER = 0


def _words(body: str) -> int:
    """Whether the body's first paragraph names itself a rule, or else
    directs later work, or neither."""
    text = first_paragraph(body).replace("\u2019", "'")
    if _LABEL.match(text):
        return _NAMED
    return _DIRECTING if _DIRECTS.search(text) else _NEITHER


def _is_rule(words: int, category: str | None, source: str | None) -> bool:
    if category == Category.HUNCH.value:
        return False
    return words == _NAMED or (words == _DIRECTING and source in _USER_VALUES)


def reads_as_rule(memory: Memory) -> bool:
    """Whether the record's first paragraph reads as a rule: it names
    itself one, or it is the user's own words and directs later work. A
    hunch never does."""
    category = memory.category.value if memory.category else None
    return _is_rule(_words(memory.body), category, memory.source.value)


# What each body read says (`_words`), by its sha256: a session start on a
# store of 5,000 unanswered records reads their bodies once, not each time.
_READ_BOUND = 65_536
_READ: OrderedDict[str, int] = OrderedDict()
_READ_LOCK = threading.Lock()


@_caches.register
def _clear_read() -> None:
    with _READ_LOCK:
        _READ.clear()


def _worded_as_rules(store: Store) -> list[str]:
    """The records that read as rules, of those the digest says hold no
    answer for their body (every active record where it does not say)."""
    shas = store.digest_unanswered_shas()
    if shas is None:
        shas = dict.fromkeys(store.memory_ids(), "")
    with _READ_LOCK:
        words = {i: _READ.get(sha, -1) for i, sha in shas.items()}
    for record_id, _, _, body in store.texts_of([i for i in words if words[i] < 0]):
        words[record_id] = _words(body)
        with _READ_LOCK:
            _READ[body_sha256(body)] = words[record_id]
            while len(_READ) > _READ_BOUND:
                _READ.popitem(last=False)
    worded = store.texts_of([i for i in words if words[i] > _NEITHER])
    return [
        i for i, category, source, _ in worded if _is_rule(words[i], category, source)
    ]


def unanswered_rules(store: Store, admission: RecordView) -> list[str]:
    """The admitted records with no standing answer for their current body
    that read as rules, newest ``updated`` first. History and held records
    are the caller's to drop (`in_force`)."""
    worded = _worded_as_rules(store)
    return list(_standing.backlog(store, admission, worded).ids) if worded else []


def rule_ids(store: Store, admission: RecordView) -> list[str]:
    """Every record a session is shown as a rule: the standing ones in
    force, then the unanswered ones that read as rules."""
    known = _standing.standing_ids(store, admission)
    held = set(known)
    return known + [i for i in unanswered_rules(store, admission) if i not in held]


class RuleView:
    """The records whose rules apply where the caller stands: what its
    auto-scoped search reads (its own project's and the ones written
    outside any project, `SEARCH_AUTO_SCOPE`), less its sub-projects',
    whose rules are for work there. A rule is history when a record of
    these replaces it, so no record out of the caller's sight takes one
    away."""

    def __init__(self, admission: Admission) -> None:
        self.admission = admission.on(SEARCH_AUTO_SCOPE)

    def prime(self, record_ids: Iterable[str]) -> None:
        self.admission.prime(record_ids)

    def admits_id(self, record_id: str) -> bool:
        return self.admission.admits_id(record_id) and (
            self.admission.relation(self.admission.home(record_id)) != SUB_PROJECT
        )

    def admits_row(self, scopes: Sequence[str], recorded: str | None) -> bool:
        return (
            recorded is not None
            and self.admission.admits_row(scopes, recorded)
            and self.admission.relation(self.admission.project_home(recorded))
            != SUB_PROJECT
        )
