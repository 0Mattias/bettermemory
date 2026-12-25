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
from .membership import (
    GLOBAL_RELATION,
    PROJECT_SCOPE,
    SEARCH_AUTO_SCOPE,
    SUB_PROJECT,
)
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
    "rule_text",
    "said_by_user",
    "text_reads_as_rule",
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
#: One that names several ("The user's standing rules: ..."). "Rules: see the
#: linter's docs" is a fact, so what follows has to direct as well.
_LABELS = re.compile(
    r"^[\s#>*_`-]*(?:the\s+)?(?:(?:owner|user)(?:'s)?\s+)?(?:standing\s+|house\s+)?"
    r"(?:rules|rulings|standing\s+orders|directives)\b[^:.\n]{0,60}:",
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


#: What may close a sentence after its stop.
_CLOSERS = "\"'\u2019\u201d)]*_`"
_STOPS = ".!?\u2026\u3002\uff01\uff1f"
#: A paragraph that is an item of a list.
_LISTED = re.compile(r"(?:[-*+\u2022]|[0-9]+[.)])\s")


def _paragraphs(body: str) -> list[str]:
    split = (part.strip() for part in _PARAGRAPH.split(body.strip()))
    return [part for part in split if part]


def _leads(paragraph: str) -> bool:
    """Whether the paragraph only leads to the next: a heading, a line that
    ends with the colon that introduces it, or a title, one line that is no
    list item, ends no sentence and directs nothing."""
    if paragraph.endswith(":"):
        return True
    if "\n" in paragraph:
        return False
    if paragraph.startswith("#"):
        return True
    return not (
        _LISTED.match(paragraph)
        or paragraph.rstrip(_CLOSERS).endswith(tuple(_STOPS))
        or directs(paragraph)
    )


def _statement(paragraphs: Sequence[str]) -> int:
    """How many of `paragraphs` the first statement takes: the ones that
    only lead to it, and it."""
    for at, paragraph in enumerate(paragraphs):
        if not _leads(paragraph):
            return at + 1
    return len(paragraphs)


def first_paragraph(body: str) -> str:
    """What a body says first, stripped, with its reasons and history after
    it: its first paragraph, with the next one where that only leads to it
    (a heading, a title, an introduction)."""
    paragraphs = _paragraphs(body)
    return "\n\n".join(paragraphs[: _statement(paragraphs)])


def rule_text(body: str) -> str:
    """A rule without its reasons: what it says first, every later
    paragraph that directs, and the items of a list any of these is in."""
    paragraphs = _paragraphs(body)
    first = _statement(paragraphs)
    shown = paragraphs[:first]
    in_list = bool(shown) and _LISTED.match(shown[-1]) is not None
    for paragraph in paragraphs[first:]:
        listed = _LISTED.match(paragraph) is not None
        kept = (listed and in_list) or directs(paragraph)
        in_list = listed and kept
        if kept:
            shown.append(paragraph)
    return "\n\n".join(shown)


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
    """Whether what the body says first, a title before it included, names
    itself a rule, or else directs later work, or neither."""
    paragraphs = _paragraphs(body.replace("\u2019", "'"))
    first = paragraphs[: _statement(paragraphs)]
    directing = any(_DIRECTS.search(part) for part in first)
    if any(_LABEL.match(part) or (directing and _LABELS.match(part)) for part in first):
        return _NAMED
    return _DIRECTING if directing else _NEITHER


def _is_rule(words: int, category: str | None, source: str | None) -> bool:
    if category == Category.HUNCH.value:
        return False
    return words == _NAMED or (words == _DIRECTING and source in _USER_VALUES)


def words_as_rule(body: str, category: str | None, source: str | None) -> bool:
    """`reads_as_rule` of a record by its fields."""
    return _is_rule(_words(body), category, source)


def reads_as_rule(memory: Memory) -> bool:
    """Whether the record's first paragraph reads as a rule: it names
    itself one, or it is the user's own words and directs later work. A
    hunch never does."""
    category = memory.category.value if memory.category else None
    return text_reads_as_rule(memory.body, category, memory.source.value)


def text_reads_as_rule(body: str, category: str | None, source: str | None) -> bool:
    """`reads_as_rule` for a text not stored yet."""
    return _is_rule(_words(body), category, source)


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


def rule_ids(store: Store, admission: RecordView) -> tuple[list[str], list[str]]:
    """Every record a session is shown as a rule: the standing ones in
    force, and the unanswered ones that read as rules."""
    known = _standing.standing_ids(store, admission)
    held = set(known)
    return known, [i for i in unanswered_rules(store, admission) if i not in held]


class RuleView:
    """The records whose rules apply where the caller stands: what its
    auto-scoped search reads (its own project's and the ones written
    outside any project, `SEARCH_AUTO_SCOPE`), less its sub-projects',
    whose rules are for work there, and, in a project, less the ones
    written outside any whose scopes name another one. A rule is history
    when a record of these replaces it, so no record out of the caller's
    sight takes one away."""

    def __init__(self, admission: Admission, store: Store) -> None:
        self.admission = admission.on(SEARCH_AUTO_SCOPE)
        self._store = store
        self._naming: frozenset[str] | None = None

    def prime(self, record_ids: Iterable[str]) -> None:
        self.admission.prime(record_ids)

    def _elsewhere(self, record_id: str) -> bool:
        """Whether a record written outside any project names projects, none
        of them the caller's (which would relate it as ``global_named``)."""
        if not self.admission.in_project:
            return False
        if self._naming is None:
            self._naming = frozenset(self._store.ids_scoped(PROJECT_SCOPE))
        return record_id in self._naming

    def admits_id(self, record_id: str) -> bool:
        if not self.admission.admits_id(record_id):
            return False
        relation = self.admission.relation(self.admission.home(record_id))
        if relation == GLOBAL_RELATION:
            return not self._elsewhere(record_id)
        return relation != SUB_PROJECT

    def admits_row(self, scopes: Sequence[str], recorded: str | None) -> bool:
        if recorded is None or not self.admission.admits_row(scopes, recorded):
            return False
        relation = self.admission.row_relation(scopes, recorded)
        if relation == GLOBAL_RELATION and self.admission.in_project:
            return not any(scope.startswith(PROJECT_SCOPE) for scope in scopes)
        return relation != SUB_PROJECT
