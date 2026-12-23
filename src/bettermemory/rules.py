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
from typing import TYPE_CHECKING

from . import standing as _standing
from .models import Category, Memory, Source

if TYPE_CHECKING:
    from .admission import RecordView
    from .store import Store

__all__ = [
    "USER_SOURCES",
    "first_paragraph",
    "reads_as_rule",
    "rule_ids",
    "said_by_user",
    "unanswered_rules",
]

#: The sources that say the words are the user's own.
USER_SOURCES = frozenset({Source.EXPLICIT, Source.CORRECTION})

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


def said_by_user(memory: Memory) -> bool:
    """Whether the record holds the user's own words or their correction."""
    return memory.source in USER_SOURCES


def reads_as_rule(memory: Memory) -> bool:
    """Whether the record's first paragraph reads as a rule: it names
    itself one, or it is the user's own words and directs later work. A
    hunch never does."""
    if memory.category == Category.HUNCH:
        return False
    text = first_paragraph(memory.body).replace("\u2019", "'")
    if _LABEL.search(text):
        return True
    return said_by_user(memory) and _DIRECTS.search(text) is not None


def unanswered_rules(store: Store, admission: RecordView) -> list[str]:
    """The admitted records with no standing answer for their current body
    that read as rules, newest ``updated`` first. History and held records
    are the caller's to drop (`in_force`)."""
    waiting = _standing.backlog(store, admission).ids
    if not waiting:
        return []
    return [memory.id for memory in store.get_many(waiting) if reads_as_rule(memory)]


def rule_ids(store: Store, admission: RecordView) -> list[str]:
    """Every record a session is shown as a rule: the standing ones in
    force, then the unanswered ones that read as rules."""
    known = _standing.standing_ids(store, admission)
    held = set(known)
    return known + [i for i in unanswered_rules(store, admission) if i not in held]
