"""Whether two texts say opposite things about one subject (ENG-408).

The cue code (`supersession`) reads values: it sees that a port or a
version changed, and it reads single claims. It does not see that "Always
sign commits" and "Never sign commits" cannot both hold, nor a rule stated
in the middle of a long ruling. This reads clauses:

- two that share their content words and differ in polarity, one affirming
  what the other denies, are opposed. The polarity of a clause is the
  parity of the words that negate in it, so "no migration runs without a
  dry run" affirms the dry run. A denial added to a clause ("never push to
  main, not even for hotfixes") does not undo the first one
  (`_statements`);
- two of one polarity that differ in one word each ("deploys from the tools
  folder", "deploys from the infra folder") are opposed as well: that word
  is the value.

Lexical, like the cue code, and wrong as often as words are: what it finds
is put to the writer, who can say that the two are about different things
(`handlers.write_settle`).
"""

from __future__ import annotations

import re
from collections.abc import Iterator
from functools import lru_cache
from typing import NamedTuple

from .search import raw_content_tokens

__all__ = ["opposing_clause"]

#: The words that negate a clause, once each time they occur.
_NEGATES = re.compile(
    r"\b(?:never|not|no|none|nobody|nothing|without|cannot|\w+n't|"
    r"stop(?:s|ped)?|avoid(?:s|ed)?|forbid(?:s|den)?|ban(?:s|ned)?|"
    r"blocked|refus(?:e|es|ed)|reject(?:s|ed)?|"
    r"prohibited|disallowed|disabled?)\b",
    re.IGNORECASE,
)
#: "no longer" denies, once; "not only" and "no matter" deny nothing.
_NEUTRAL = re.compile(r"\b(?:not only|no matter|not just)\b", re.IGNORECASE)
#: Content words that say how strongly or when a clause holds, not what
#: about: sharing them is no shared subject.
_FORCE = raw_content_tokens(
    "never always not no none without cannot must should shall may will only "
    "ever longer stop stops stopped avoid avoids avoided forbid forbids "
    "forbidden ban bans banned blocked refuse refuses refused "
    "reject rejects rejected prohibited disallowed disable disabled allowed "
    "allow required require now again first rule ruling"
)
#: The two ways to say one exception: "only when Dana approves" and "never
#: unless Dana approves" agree, though one affirms and the other denies.
_ONLY = re.compile(r"\bonly\b", re.IGNORECASE)
_UNLESS = re.compile(r"\b(?:unless|until|except|without)\b", re.IGNORECASE)
#: Where a clause goes on with a denial of its own, "always" or "even".
_ADDED = re.compile(
    r"(?:\s*,\s*(?:(?:and|or|but)\s+)?|\s+(?:and|but)\s+)"
    r"(?=(?:not|never|no|none|nobody|nothing|always|even|(?:do|does|must|should|may|can|is|are)\s+not|"
    r"cannot|\w+n't)\b)",
    re.IGNORECASE,
)
#: An addition that only says how far the clause goes, and one with no
#: subject of its own, which it takes from the clause.
_STRESS = re.compile(r"(?:not\s+)?even\b", re.IGNORECASE)
_SHORT = re.compile(
    r"(?:not|never)\s+(?:on|in|at|for|to|from|with|by|via|over|when|while|if|"
    r"during|before|after)\b",
    re.IGNORECASE,
)
#: A clause that opens with its condition states nothing before the comma.
_CONDITION = re.compile(
    r"[\s\x22'(*_,;:.-]*(?:if|when|while|once|as|unless|until|without|except|before|after|"
    r"during|on|in|at|for|from|with)\b",
    re.IGNORECASE,
)
#: "without tests or without a review" lacks one or the other, once.
_WITHOUT_AGAIN = re.compile(
    r"(\bwithout\b[^,]*?(?:,|\band|\bor)(?:\s+(?:and|or))?\s+)without\b",
    re.IGNORECASE,
)
_CLAUSE = re.compile(r"(?:[!?;:\n]|(?<!\d)\.|\.(?!\d))+")
_SENTENCE = re.compile(r"(?<=[.!?])\s+|\n+")

#: The share of the shorter clause's content words the other one holds, and
#: how many at least, for the two to be about one thing.
_SHARED = 0.75
_SHARED_WORDS = 2
#: How many words two clauses share before one other word in each reads as
#: two values of one thing.
_VALUE_WORDS = 3


class _Clause(NamedTuple):
    """One clause: what it states, each the words, less the ones that carry
    only force, and whether it denies; its text and its sentence."""

    says: tuple[tuple[frozenset[str], bool], ...]
    text: str
    sentence: str


def _only_without(clause: str) -> bool:
    """Whether nothing in `clause` negates but "without": it tells to do a
    thing in a way, and does not forbid it."""
    return {word.lower() for word in _NEGATES.findall(clause)} <= {"without"}


def _apart(
    clause: str, words: frozenset[str], other: str, others: frozenset[str]
) -> bool:
    """Whether of two clauses that deny, one lacks a thing the other does
    not name: "commit on Fridays without tests" does not say "do not commit
    on Fridays"."""
    if _only_without(clause) == _only_without(other):
        return False
    lacking, held = (clause, others) if _only_without(clause) else (other, words)
    limit = _UNLESS.search(lacking)
    return limit is not None and held.isdisjoint(_words(lacking[limit.start() :]))


def _limits(clause: str, other: str) -> bool:
    """Whether the two clauses state one exception in the two ways. The one
    with "unless" has to deny besides: "without a review" alone is what
    "only after a review" rules out."""

    def denied(text: str) -> bool:
        return _UNLESS.search(text) is not None and not _only_without(text)

    return bool(
        (_ONLY.search(clause) and denied(other))
        or (_ONLY.search(other) and denied(clause))
    )


@lru_cache(maxsize=64)
def _clauses(text: str) -> tuple[_Clause, ...]:
    """The clauses of `text` that state anything about two content words or
    more. Kept, since one body is compared with every rule."""
    return tuple(_read_clauses(text))


def _read_clauses(text: str) -> Iterator[_Clause]:
    for sentence in _SENTENCE.split(text.replace("\u2019", "'")):
        for clause in _CLAUSE.split(sentence):
            clause = _WITHOUT_AGAIN.sub(r"\1", _NEUTRAL.sub(" ", clause))
            says = tuple(
                (words, denies)
                for words, denies in _statements(clause)
                if len(words) >= _SHARED_WORDS
            )
            if says:
                yield _Clause(says, clause, sentence.strip())


def _words(text: str) -> frozenset[str]:
    return frozenset(raw_content_tokens(text)) - _FORCE


def _denies(text: str) -> bool:
    return len(_NEGATES.findall(text)) % 2 == 1


def _statements(clause: str) -> Iterator[tuple[frozenset[str], bool]]:
    """What `clause` states: its words, and whether it denies them. A
    denial it goes on with ("do not commit without tests, and not on
    Fridays") is a statement of its own, about what the clause is about
    where it names nothing itself; one that only stresses it ("not even for
    hotfixes", "no exceptions") adds its words and no denial. "Push to main
    without a review" says to push to main besides."""
    head, *added = [clause] if _CONDITION.match(clause) else _ADDED.split(clause)
    words = about = _words(head)
    denies = _denies(head)
    if (limit := _UNLESS.search(head)) is not None:
        about = _words(head[: limit.start()])
    own: list[tuple[frozenset[str], bool]] = []
    if about != words and denies and _only_without(head):
        own.append((about, False))
    for text in added:
        said = _words(text)
        bare = len(said) < _SHARED_WORDS
        if _STRESS.match(text) or (bare and text[:3].lower() == "no "):
            own.append((words, denies))
            words |= said
        else:
            own.append((said, _denies(text)))
            if bare or _SHORT.match(text) or not _NEGATES.search(head):
                own.append((about | said, _denies(text)))
    yield words, denies
    yield from own


def _opposed(ours: _Clause, theirs: _Clause) -> bool | None:
    """Whether the two clauses cannot both hold: read off the two statements
    that share the most words, as "the port is 6543, not 5432" says one
    thing of each port. None when no two are about one thing."""
    best: tuple[int, int, bool] | None = None
    for words, denies in ours.says:
        for other, other_denies in theirs.says:
            shared = len(words & other)
            if shared < _SHARED_WORDS or shared < _SHARED * min(len(words), len(other)):
                continue
            if denies != other_denies:
                if _limits(ours.text, theirs.text):
                    continue
                opposed = True
            elif denies and _apart(ours.text, words, theirs.text, other):
                continue
            else:
                opposed = (
                    shared >= _VALUE_WORDS
                    and len(words - other) == 1
                    and len(other - words) == 1
                )
            found = (shared, -len(words | other), opposed)
            best = found if best is None else max(best, found)
    return None if best is None else best[2]


def opposing_clause(text: str, stored: str) -> str | None:
    """The sentence of `stored` with a clause that a clause of `text` cannot
    hold beside: it denies what the other affirms, or says the same with one
    other word. None when no two are opposed. A clause both texts hold with
    one polarity settles that subject: a text that repeats a rule and adds
    an exception is not its opposite."""
    theirs = _clauses(stored)
    for clause in _clauses(text):
        found: str | None = None
        for other in theirs:
            opposed = _opposed(clause, other)
            if opposed is False:
                found = None
                break
            if opposed and found is None:
                found = other.sentence
        if found is not None:
            return found
    return None
