"""Whether two rules say one thing in other words (ENG-408).

The duplicate gate counts shared words, and a rule is short: "No deploys on
Fridays" and "Never deploy on Fridays" share two of four and were stored as
two rules, each said once. Two readings, both lexical:

- `restates`: the same words in the same order, but for how firmly the rule
  is put ("never", "do not", "always", "must") and for the form of a word
  ("deploy", "deploys"). The one is a repeat of the other, and is counted on
  it. Anything else that differs, a "to" for a "from" included, is another
  rule: two folded into one would lose the second without a word.
- `about_one_thing`: a clause of each shares most of its words with one of the
  other. The two may agree or not, so the older is only named to the writer.
"""

from __future__ import annotations

import re

from .opposition import aligned, one_word, statements

__all__ = ["PROTOCOLS", "about_one_thing", "restates"]

#: What says no more than that a rule holds.
_FIRM = frozenset("a an the always must should shall please ever".split())
#: What a rule may open with before it says anything. Not "I": "I push the
#: tags" is the user's own part, and "push the tags" the agent's.
_WHO = frozenset("we you".split())
#: What forbids, where nothing stands before it but the words above.
_DENIES = frozenset("never no not don't dont mustn't shouldn't cannot can't".split())
#: "Do not", "must not be": the verb beside a denial.
_HELPS = frozenset("do does".split())
#: A protocol and its secure form, two values that differ by an "s".
PROTOCOLS = frozenset("amqp ftp http imap ldap mqtt smtp".split())
#: A repeat is this short: a long text has room to say one thing more.
_WORDS = 25
_LEAST = 2

_MARKS = ".!\"'`*_()\u201c\u201d\u2018\u2019 "
_INNER = re.compile(r"[,;:?\n\u2013\u2014]|[.!]\s")


def _read(text: str) -> tuple[bool, list[str]] | None:
    """Whether the one sentence of `text` forbids, and the words it does it to
    or asks for; None for a text that says more, or denies further on."""
    text = text.replace("\u2019", "'").strip()
    if _INNER.search(text):
        return None
    denies = False
    said: list[str] = []
    words = [word.strip(_MARKS).lower() for word in text.split()]
    if len(words) > _WORDS:
        return None
    for word in filter(None, words):
        if word in _DENIES:
            if denies or said:
                return None
            denies = True
        elif not (word in _FIRM or (not said and word in _WHO | _HELPS)):
            said.append(word)
    return denies, said


def _same(word: str, other: str) -> bool:
    if word == other or one_word(word, other):
        return True
    short, long = sorted((word, other), key=len)
    if len(short) <= _LEAST or short in PROTOCOLS:
        return False
    return long in (f"{short}s", f"{short}es")


def restates(text: str, stored: str) -> bool:
    """Whether the rule `text` is the rule `stored` said again."""
    ours, theirs = _read(text), _read(stored)
    if ours is None or theirs is None or ours[0] != theirs[0]:
        return False
    return len(ours[1]) == len(theirs[1]) >= _LEAST and all(
        map(_same, ours[1], theirs[1])
    )


def about_one_thing(text: str, stored: str) -> bool:
    """Whether a clause of `text` and one of `stored` share two words or more,
    and most of the shorter one's."""
    for one in statements(text):
        for other in statements(stored):
            shared = len(one.words & aligned(other.words, one.words))
            fewer = min(len(one.words), len(other.words))
            if shared >= _LEAST and shared * 5 >= fewer * 3:
                return True
    return False
