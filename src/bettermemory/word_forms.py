"""The other spellings a memory may hold a query's word under.

A search matches words by equality, and the index's spelling folds plurals
only (`search_lexicon._stem_segment`). So "commit" didn't find a note on
"committing", "deployment" none on "deploying", and "payment service" none
on ``PaymentService``. This module reads those spellings out of the *query*,
and the index stays as it is: a wrong pair costs one search a place, where a
stemmer in the index would respell every store, reach the duplicate and
replacement checks that compare the same tokens, and leave nothing to tell
the word asked for from its relatives.

`read_query` gives a query token three kinds of company:

- ``forms``: its inflections and the nouns made from it (`_english`).
- ``names``: the word it makes joined with its neighbours, as a name is
  written: "pager duty" is also "pagerduty" and "pager-duty".
- ``parts``: the words a name in the query is made of (``PaymentService``:
  payment, service). A memory that holds all of them holds the name.

Both the index's match (`search_lexicon.fts_match_query`) and the rankers
(`Reading.tally`) go by one reading, so the pool stays a superset of what is
scored.

The rules are a short closed list, not a stemmer. A spelling they make that
is no word is found nowhere, and the pairs that would join two different
things ("production" and "product", "reaction" and "react") are named and
kept apart. English for every query; German endings only for a query that is
in German, since "-en" and "-er" mean something else in English words.

On `bench/retrieval/short.py` (143 short memories among 1,080 others) this
moved the questions it was tuned on from 71 to 89 right at first place and
from 99 to 115 in the first five, of 152; and those kept unseen until it was
done from 30 to 38 and from 45 to 55, of 77. On the 120 questions of
`run.py`, written for another purpose, it moved them from 28 to 36 and from
58 to 65.
"""

from __future__ import annotations

import re
from collections.abc import Callable, Iterator, Mapping, Sequence
from functools import lru_cache
from typing import NamedTuple

__all__ = ["FORM_WEIGHT", "NOTHING", "Reading", "read_query"]

#: What an occurrence of another form counts for beside one of the word
#: itself, so that of two memories the one in the asker's words leads. A
#: name counts in full, as nothing but the asker's words written together.
#: Three quarters, since a sum of them is exact on every machine.
FORM_WEIGHT = 0.75

#: A query of more content words than this is a pasted text or a long
#: message: it has words enough to be found by, and a dozen spellings for
#: each would make the index's match long.
_MAX_WORDS = 24

#: The most neighbours that are read as one name: "get user by id".
_MAX_JOINED = 4

#: Words whose ending is no suffix, or which mean something else without it:
#: "production" is not about a "product", nor a "setting" about a "set". The
#: words of time are here since a question's "last time" asks for no "timing".
#: In the index's spelling: "tim" is "time".
_WHOLE = frozenset(
    """
    apartment basement comment commitment compartment department direction
    during evening exception fraction heading last long morning past position
    procession production question reaction setting statement succession tim united
    """.split()
)

#: Forms no rule reaches, by the word they belong to.
_IRREGULAR = {
    "appendix": "appendices",
    "approve": "approval",
    "arrive": "arrival",
    "begin": "began begun",
    "break": "broke broken",
    "bring": "brought",
    "build": "built",
    "buy": "bought",
    "choose": "chose chosen",
    "decide": "decision",
    "deliver": "delivery",
    "deny": "denial",
    "draw": "drawn drew",
    "drive": "driven drove",
    "freeze": "froze frozen",
    "give": "gave given",
    "grow": "grew grown",
    "hide": "hid hidden",
    "hold": "held",
    "index": "indices",
    "keep": "kept",
    "license": "licence",
    "lose": "lost",
    "matrix": "matrices",
    "meet": "met",
    "pay": "paid",
    "propose": "proposal",
    "recover": "recovery",
    "refuse": "refusal",
    "remove": "removal",
    "renew": "renewal",
    "retrieve": "retrieval",
    "run": "ran",
    "sell": "sold",
    "send": "sent",
    "spend": "spent",
    "take": "taken took",
    "teach": "taught",
    "throw": "threw thrown",
    "try": "tried",
    "vertex": "vertices",
    "withdraw": "withdrawal withdrew",
    "write": "written wrote",
}

_VOWELS = "aeiou"
_VOWEL = re.compile(r"[aeiouy]")
_ENDS_SHORT = re.compile(r"(?:^|[^aeiou])[aeiouy][bdgklmnprt]$")

#: The words of a name written in one: PaymentService, getUserById, HTTPServer.
_NAME = re.compile(r"\b[A-Za-z][A-Za-z0-9]*[A-Z][A-Za-z0-9]*\b")
#: "APIs" is one word.
_NAME_PART = re.compile(r"[A-Z]{2,}s(?![a-z])|[A-Z]+(?![a-z])|[A-Z]?[a-z]+|\d+")

#: Function words that mark a query as German, spelled as `tokenize` folds
#: them. None is an English word or a name of the trade.
_GERMAN = frozenset(
    """
    beim das dem der ein eine einen einem einer fur gibt haben ich kein keine
    nicht oder und unser unsere vom von wann warum welche welchen welcher
    welches wenn wer werden wie wieso wird wir wo zum zur
    """.split()
)
_UMLAUT = re.compile("[äöüß]", re.IGNORECASE)
_GERMAN_ENDINGS = ("ungen", "ung", "en", "em", "er", "es", "n", "t")


class Reading(NamedTuple):
    """The spellings a query's tokens are looked for under, beside their
    own. A token with none of a kind is not in that map."""

    forms: Mapping[str, tuple[str, ...]]
    names: Mapping[str, tuple[str, ...]]
    parts: Mapping[str, tuple[str, ...]]

    def others(self, token: str) -> tuple[str, ...]:
        """Every other single word that counts as `token`."""
        return self.forms.get(token, ()) + self.names.get(token, ())

    def owners(self) -> dict[str, list[str]]:
        """Each other spelling with the tokens it counts as."""
        owners: dict[str, list[str]] = {}
        for token in {**self.forms, **self.names}:
            for word in self.others(token):
                owners.setdefault(word, []).append(token)
        return owners

    def shown_by(self, tokens: Sequence[str]) -> list[str]:
        """`tokens` and all that counts as one of them, for a snippet to open
        where a memory holds any."""
        shown = dict.fromkeys(tokens)
        for token in tokens:
            shown.update(dict.fromkeys(self.others(token)))
            shown.update(dict.fromkeys(self.parts.get(token, ())))
        return list(shown)

    def tally(self, token: str, counts: Mapping[str, float]) -> float:
        """How often a text with `counts` holds `token`. A name it spells
        apart counts as a form does, as often as its rarest word."""
        found = counts.get(token, 0)
        for form in self.forms.get(token, ()):
            found += FORM_WEIGHT * counts.get(form, 0)
        for name in self.names.get(token, ()):
            found += counts.get(name, 0)
        if not found and token in self.parts:
            found = FORM_WEIGHT * min(counts.get(p, 0) for p in self.parts[token])
        return found

    def within(self, token: str, words: set[str]) -> bool:
        """Whether `words` holds `token` in any spelling."""
        return (
            token in words
            or not words.isdisjoint(self.others(token))
            or (token in self.parts and words.issuperset(self.parts[token]))
        )


#: The reading of a query that has no other spellings.
NOTHING = Reading({}, {}, {})


def read_query(
    query: str,
    words: Sequence[str],
    tokens: Sequence[str],
    *,
    stem: Callable[[str], str],
    stopwords: frozenset[str],
) -> Reading:
    """The other spellings of `tokens`, a query's content tokens. `words` is
    the whole query in order as it was typed, folded but not stemmed, and
    `stem` the index's spelling of one word (`search_lexicon`)."""
    asked = dict.fromkeys(tokens)
    if len(asked) > _MAX_WORDS:
        return NOTHING
    forms: dict[str, tuple[str, ...]] = {}
    german = _is_german(query, words, stopwords)
    for token in asked:
        kin = _english(token, stem) + (_german(token, stem) if german else ())
        others = (form for form in kin if form != token and form not in stopwords)
        if found := tuple(dict.fromkeys(others)):
            forms[token] = found
    names: dict[str, dict[str, None]] = {}
    for name, members in _joined(words, stem, stopwords):
        for member in members:
            if member in asked and name != member:
                names.setdefault(member, {})[name] = None
    parts: dict[str, tuple[str, ...]] = {}
    for match in _NAME.finditer(query):
        pieces = _NAME_PART.findall(match.group())
        token = stem(match.group().lower())
        if token in asked and len(pieces) > 1 and min(map(len, pieces)) > 1:
            parts[token] = tuple(stem(piece.lower()) for piece in pieces)
    return Reading(forms, {token: tuple(n) for token, n in names.items()}, parts)


def _joined(
    words: Sequence[str], stem: Callable[[str], str], stopwords: frozenset[str]
) -> Iterator[tuple[str, tuple[str, ...]]]:
    """Each run of two to `_MAX_JOINED` neighbours of a query written as one
    name, with the tokens it stands for; and a hyphened name without its
    hyphens. A run neither begins nor ends in a stopword: "log in to" is no
    name, and "get user by id" is one."""
    spelled = [
        "-".join(stem(piece) for piece in word.split("-"))
        if "-" in word
        else stem(word)
        for word in words
    ]
    for start, first in enumerate(words):
        if "-" in first:
            yield stem(first.replace("-", "")), (spelled[start],)
            continue
        if not (first.isascii() and first[0].isalpha()) or first in stopwords:
            continue
        for end in range(start + 2, min(start + _MAX_JOINED, len(words)) + 1):
            last = words[end - 1]
            if not (last.isascii() and last.isalnum()):
                break
            name = "".join(words[start:end])
            if last not in stopwords and len(name) >= 5:
                members = tuple(spelled[start:end])
                yield stem(name), members
                yield "-".join(members), members


@lru_cache(maxsize=2048)
def _english(token: str, stem: Callable[[str], str]) -> tuple[str, ...]:
    """The inflections of `token` and the nouns made from its verb, as the
    index spells them. A rule may make a spelling that is no word: it is then
    found nowhere."""
    if len(token) < 2 or token in _WHOLE or not (token.isascii() and token.isalpha()):
        return ()
    out: dict[str, None] = {}
    irregular, _ = _kin(stem)
    for base in _bases(token, stem):
        for form in (*_inflected(base), *irregular.get(base, ())):
            if form not in _WHOLE:
                out[form] = None
    return tuple(out)


@lru_cache(maxsize=4)
def _kin(
    stem: Callable[[str], str],
) -> tuple[dict[str, tuple[str, ...]], dict[str, str]]:
    """`_IRREGULAR` in `stem`'s spelling: a word's forms by the word, and
    the word by each of them."""
    forms = {
        stem(word): tuple(stem(other) for other in others.split())
        for word, others in _IRREGULAR.items()
    }
    return forms, {form: word for word, others in forms.items() for form in others}


def _bases(token: str, stem: Callable[[str], str]) -> list[str]:
    """What `token`'s endings stand on, in `stem`'s spelling: several where
    the ending can be cut in two places ("installation" is "install", and
    "migration" is "migrat"). A noun in "-ion" or "-ment" may be a verb
    itself ("partition", "implement"), so it stands for itself as well."""
    _, words = _kin(stem)
    if token in words:
        return [words[token]]
    cut: list[str] = []
    if token.endswith("ing"):
        cut = _undoubled(token[:-3])
    elif token.endswith("eed"):
        cut = [token[:-1]] if len(token) > 5 else []
    elif token.endswith("ed") and token != "embed":
        cut = _undoubled(token[:-2])
    elif token.endswith("ion") and len(token) >= 8:
        cut = [token[:-3]]
        if token.endswith("ification"):
            cut.append(token[:-6])
        elif token.endswith("ation"):
            cut.append(token[:-5])
    elif token.endswith("ment") and len(token) >= 7:
        cut = [token[:-4]]
    # As the index spells a word whose last "e" the ending took: "releas" is
    # "release", and not the plural of a "relea".
    bases = [
        stem(rest if rest.endswith("e") else rest + "e")
        for rest in cut
        if len(rest) >= 3 and _VOWEL.search(rest)
    ]
    if not bases or token.endswith(("ion", "ment")):
        bases.append(token)
    for base in tuple(bases):
        # British and American: "organise", "organize".
        if len(base) > 5 and base.endswith(("is", "iz")):
            bases.append(base[:-1] + ("z" if base[-1] == "s" else "s"))
    return bases


def _undoubled(rest: str) -> list[str]:
    """`rest` without the second of a doubled last letter: "committing" is
    "commit" and "adding" is "add". Of "ll" and "ff" either may be meant:
    "cancelled" and "installed"."""
    if len(rest) < 4 or rest[-1] != rest[-2] or rest[-1] not in "bdfgklmnprt":
        return [rest]
    return [rest[:-1], rest] if rest[-1] in "fl" else [rest[:-1]]


def _inflected(base: str) -> Iterator[str]:
    """The spellings made from `base`. The index folds a last "y" to "i" and
    drops a last "e", so a base in "i" stands for one in "y"."""
    yield base
    if base.endswith("i") and base[-2:-1] not in _VOWELS:
        yield base + "ed"
        yield base[:-1] + "ying"
        if base.endswith("ifi"):
            yield base[:-1] + "ication"
        return
    if base.endswith("i"):
        base = base[:-1] + "y"
    elif base.endswith("e") and not base.endswith("ee"):
        # Kept only where the word without it is a stopword: "note".
        base = base[:-1]
    yield base + ("d" if base.endswith("e") else "ed")
    yield base + "ing"
    if _ENDS_SHORT.search(base):
        yield base + base[-1] + "ed"
        yield base + base[-1] + "ing"
    yield base + "ment"
    if base[-1] in "cglrsv":
        yield base + "ement"
    if base[-1] in "st" and len(base) >= 5:
        yield base + "ion"
    if base[-1] in "lmnrtz" and not base.endswith("at"):
        yield base + "ation"


def _is_german(query: str, words: Sequence[str], stopwords: frozenset[str]) -> bool:
    return not _GERMAN.isdisjoint(words) or (
        _UMLAUT.search(query) is not None and stopwords.isdisjoint(words)
    )


@lru_cache(maxsize=2048)
def _german(token: str, stem: Callable[[str], str]) -> tuple[str, ...]:
    """The endings of a German noun, adjective or verb put on what is left
    of `token` without its own: Schulung, Schulungen; kündigen, Kündigung."""
    if not (token.isascii() and token.isalpha()):
        return ()
    rest = next(
        (
            token[: -len(ending)]
            for ending in _GERMAN_ENDINGS
            if token.endswith(ending) and len(token) - len(ending) >= 4
        ),
        token,
    )
    if len(rest) < 4:
        return ()
    return tuple(dict.fromkeys(stem(rest + end) for end in ("", *_GERMAN_ENDINGS)))
