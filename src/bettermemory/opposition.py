"""Whether two texts say opposite things about one subject (ENG-408).

The cue code (`supersession`) reads values: it sees that a port or a
version changed, and it reads single claims. It does not see that "Always
sign commits" and "Never sign commits" cannot both hold, nor a rule stated
in the middle of a long ruling. This reads clauses:

- two that share their content words and differ in polarity, one affirming
  what the other denies, are opposed. The polarity of a clause is the
  parity of the words that negate in it, so "no migration runs without a
  dry run" affirms the dry run;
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

from .search import raw_content_tokens

__all__ = ["opposing_clause"]

#: The words that negate a clause, once each time they occur.
_NEGATES = re.compile(
    r"\b(?:never|not|no|none|nobody|nothing|without|cannot|\w+n't|"
    r"stop(?:s|ped)?|avoid(?:s|ed)?|forbid(?:s|den)?|ban(?:s|ned)?|"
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
    "forbidden ban bans banned prohibited disallowed disable disabled allowed "
    "allow required require now again first rule ruling"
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


def _clauses(text: str) -> Iterator[tuple[frozenset[str], bool, str]]:
    """Each clause of `text` with two content words or more: its words, less
    the ones that carry only force, whether it denies, and its sentence."""
    for sentence in _SENTENCE.split(text.replace("\u2019", "'")):
        for clause in _CLAUSE.split(sentence):
            words = frozenset(raw_content_tokens(clause)) - _FORCE
            if len(words) < _SHARED_WORDS:
                continue
            count = len(_NEGATES.findall(_NEUTRAL.sub(" ", clause)))
            yield words, count % 2 == 1, sentence.strip()


def opposing_clause(text: str, stored: str) -> str | None:
    """The sentence of `stored` with a clause that a clause of `text` cannot
    hold beside: it denies what the other affirms, or says the same with one
    other word. None when no two are opposed. A clause both texts hold with
    one polarity settles that subject: a text that repeats a rule and adds
    an exception is not its opposite."""
    ours = list(_clauses(text))
    if not ours:
        return None
    theirs = list(_clauses(stored))
    for words, denies, _ in ours:
        opposed: str | None = None
        for other, other_denies, sentence in theirs:
            shared = len(words & other)
            if shared < _SHARED_WORDS or shared < _SHARED * min(len(words), len(other)):
                continue
            if denies == other_denies and not (
                shared >= _VALUE_WORDS
                and len(words - other) == 1
                and len(other - words) == 1
            ):
                opposed = None
                break
            opposed = opposed or sentence
        if opposed is not None:
            return opposed
    return None
