"""How a sentence states a change: the dates and times it names, the
values it gives up, and what it is about.

`supersession` compares two claims by their tokens. Three things are lost
in a bag of tokens, and each let a wrong answer through:

- A date is several tokens. "March 3" and "March 17" are `march`, `3` and
  `march`, `17`, whose numbers differ in width, so nothing said that one
  stands where the other stood. A `Unit` is a date, a time of day, a
  weekday, a path or a dotted name read as one value, however it is
  spelled.
- "Moved from March 3 to March 17" holds both values. Read as a set the new
  sentence agrees with the old one. A `Gone` reads which of its values a
  sentence gives up ("from", "instead of", "not", "was"), so the old value
  is compared with the memory that still states it.
- Two sentences built alike name two things: "the cache host boreas listens
  on port 6379" and "the queue host cygnus listens on port 5672" differ in
  a number, and no value of either replaces the other's. `two_subjects`
  compares the words that lead to the value.

Everything here is lexical and reads English word order; a sentence it does
not read gives no unit, gives nothing up, and is compared as before.
"""

from __future__ import annotations

import os.path
from collections.abc import Callable, Sequence
from collections.abc import Set as AbstractSet
from dataclasses import dataclass, field, replace
from functools import cached_property
from typing import NamedTuple

#: A body of more words is not read. A claim holds at most 80 distinct words
#: that count, but may repeat them without end, and `given_up` and the leads
#: read a clause again for each value in it.
MAX_WORDS = 400

#: The clause marks a word can end with: a comma or a colon, and the rest.
_COMMA = 1
_CLAUSE_END = 2

_OPENERS = "([{\"'`*_<“‘"
_CLOSERS = ")]}\"'`*_>”’"
_MARKS = ".,;:!?"
_NUMERALS = "0123456789"
#: What marks a word as a value wherever it stands in it.
_FIGURES = _NUMERALS + "-"

_MONTHS: dict[str, int] = {
    name: number
    for number, names in enumerate(
        (
            "january jan",
            "february feb",
            "march mar",
            "april apr",
            "may",
            "june jun",
            "july jul",
            "august aug",
            "september sep sept",
            "october oct",
            "november nov",
            "december dec",
        ),
        1,
    )
    for name in names.split()
}
#: The months as short as a shortened one.
_WHOLE = frozenset("may june july".split())
_ORDINALS = ("st", "nd", "rd", "th")
_HALVES = {"am": 0, "a.m": 0, "pm": 720, "p.m": 720}

#: Words that stand between a marker and the value it speaks of.
_SMALL = frozenset(
    (
        "a an the its our their his her my your this that on at in by to until till "
        "for of be been being is are was were had have has it as using use via "
        "through with called named should will would must may might could can"
    ).split()
)
#: Words that end a value given up.
_STOPS = frozenset(
    (
        "to into onto and but or because so when while after before since with for "
        "as by in on at until till now anymore which that who -> if where due"
    ).split()
)
#: What follows an ordinal that stands for a day ("the 17th because ...").
_AFTER_DAY = _STOPS | {"instead", "rather", "not", "from", "at", "of", "this", "next"}
#: How many of a time ("by two weeks") is as light as the time.
_COUNTS = frozenset("one two three four five six seven eight nine ten twelve".split())
_SPANS = frozenset(
    "minute minutes hour hours day days week weeks month months year years".split()
)
#: Pasts that say, before "from X to Y", that X was so and no longer is.
#: Most verbs say something else: what is copied, synced or translated from X
#: is still in X, and a desk staffed from X to Y holds both.
_WENT = frozenset(
    (
        "went grew grown shrank shrunk rose risen fell fallen dropped cut took "
        "taken brought put rewrote rewritten sank sunk moved switched migrated "
        "changed renamed swapped shifted relocated raised lowered bumped trimmed "
        "increased decreased reduced upgraded downgraded updated extended shortened "
        "postponed rescheduled rebooked delayed pushed slipped slid jumped "
        "climbed rebranded renumbered repointed converted transferred ported "
        "transitioned adjusted revised corrected amended doubled halved tripled "
        "expanded promoted reassigned"
    ).split()
)
#: Cue words that can stand beside a "from" that says where something is or
#: runs ("traffic from Frankfurt now goes to Dublin").
_NO_MOVE = frozenset(
    "now from as of instead rather than no longer not any more anymore".split()
)
#: Pasts of what someone did, which no ending shows.
_DID = frozenset(
    (
        "sent met paid bought sold wrote spoke told gave found saw heard came began "
        "won lost made did had ran built left"
    ).split()
)
_PERSONS = frozenset("i we they he she you it".split())
_STARTS = frozenset("start starts started begin begins began open opens opened".split())
_ENDS = frozenset(
    (
        "end ends ended finish finishes finished close closes closed expire expires "
        "expired stop stops"
    ).split()
)
_MODALS = frozenset("will would should must may might could can to".split())
#: A clause that holds one of these speaks of the clause before.
_BACK = frozenset("it they them".split())
#: Titles whose full stop ends no clause.
TITLES = frozenset("mr mrs ms dr prof st".split())
#: Before what a clause goes on to say of something else.
_JOINS = frozenset("and but while".split())
_WEEKDAYS: dict[str, int] = {
    name + end: number
    for number, names in enumerate(
        (
            "monday mon",
            "tuesday tue tues",
            "wednesday wed",
            "thursday thu thurs",
            "friday fri",
            "saturday sat",
            "sunday sun",
        )
    )
    for name in names.split()
    for end in (("", "s") if name.endswith("day") else ("",))
}
#: Before a weekday that says when, and is no part of a name.
_ON = frozenset("on to until till by every each next this from last but".split())
#: Before a noun or what describes one, and never before a verb.
_THE = frozenset("the a an our my your his her their its this that".split())
_HAS = frozenset("has have had".split())
_BE = frozenset("is are was were been be being got gets".split())
#: Verbs whose object is what goes.
_DROPS = frozenset(
    (
        "replaces replaced replacing renamed renames renaming swapped swaps "
        "swapping superseded supersedes"
    ).split()
)
#: Markers that follow the new value.
_AFTER_THE_NEW = frozenset({"instead of", "rather than", "not"})
#: And what becomes of what goes: "src/index.js was deleted".
_DROPPED = frozenset("deleted removed retired decommissioned dropped".split())
#: "not until March 17" gives nothing up.
_NOT_YET = frozenset("until till before only just yet later".split())

#: Words that say when, where or how a subject is what the rest says, and not
#: what the subject is: two sentences that differ in these alone are about
#: one thing. As they are written, so "reads" is a verb and "read timeout" is
#: not.
LIGHT_WORDS = frozenset(
    (
        "happen happens happening happened takes taking took place start starts "
        "starting started begin begins beginning began end ends ending ended open "
        "opens opened close closes closing closed hold holds held schedule "
        "scheduled plans planned set due booked fixed finish finishes finished "
        "runs running ran go goes going went gone get gets come comes stay stays "
        "remain remains lands leaves arrive arrives ships falls sit sits listen "
        "listens listening use uses using used accept accepts allow allows reads "
        "writes lives needs require requires serve serves served keep keeps kept "
        "stores stored sends sent have make makes expect expected slated currently "
        "current still officially tentatively confirmed latest date dates day days "
        "time times deadline today tomorrow yesterday week weeks month months year "
        "years actually morning afternoon evening night also only just early earlier "
        "later back cuts fails calls job event slot out up down off over through "
        "want wants there expire expires expiry expiration depart departs departure "
        "lasts pay pays paid name names called named version address number length "
        "required file folder directory location every each different another"
    ).split()
)


#: Light words that say different things of one subject: the group, and the
#: side they are on.
_OPPOSITES: dict[str, tuple[int, int]] = {
    word: (group, side)
    for group, sides in enumerate(
        (
            ("read reads", "write writes wrote written"),
            ("send sends sent", "store stores stored receives received", "due"),
            ("file", "directory folder"),
            ("depart departs departure leaves", "arrive arrives arrival"),
            ("morning", "afternoon", "evening", "night"),
        )
    )
    for side, words in enumerate(sides)
    for word in words.split()
}


@dataclass(frozen=True)
class Word:
    """One word of a body: as written less the marks around it, the same
    lower-cased, its content tokens, the clause mark it ends with, and
    whether it opens a bracket ("9443 (was 8443)")."""

    text: str
    low: str
    tokens: tuple[str, ...]
    closes: int
    aside: bool = False


@dataclass(frozen=True)
class Unit:
    """A date, a time of day, a weekday, a path or a dotted name over the
    words `start` up to `end`. `key` is ``(year, month, day)`` with 0 for a part not given,
    ``(minute of the day, 1 where the half of the day is known)``, the
    weekday's number, or empty for the two that are their spelling."""

    kind: str
    key: tuple[int, ...]
    start: int
    end: int
    surface: str

    def same(self, other: Unit) -> bool:
        """The same day or time, as far as both say it."""
        if self.kind != other.kind:
            return False
        if not self.key:
            return self.surface.lower() == other.surface.lower()
        if self.kind == "date":
            return self.key[2] == other.key[2] and all(
                a == b or not a or not b
                for a, b in zip(self.key[:2], other.key[:2], strict=True)
            )
        if self.kind == "weekday":
            return self.key == other.key
        a, b = self.key[0], other.key[0]
        if self.key[1] and other.key[1]:
            return a == b
        return a == b or (a % 720 == b % 720 and (a < 780 or b < 780))


@dataclass(frozen=True)
class Gone:
    """The words `start` up to `end`, which the sentence gives up. `loose`
    where the marker takes any word ("from pnpm to yarn") and not only one
    shaped like a value, and `before` where what takes its place stands before
    the marker ("port 6543 instead of 5432", "Adyen replaced Stripe")."""

    marker: str
    start: int
    end: int
    loose: bool
    before: bool = False

    def distance(self, at: int) -> tuple[int, int]:
        """How far word `at` stands from this one, the side the new value is
        expected on first."""
        after = at >= self.end
        return (int(after == self.before), at - self.end if after else self.start - at)


@dataclass(frozen=True)
class Reading:
    """A body read once: its words, its dates and times, what it gives up,
    and the token sets the rule compares."""

    words: tuple[Word, ...]
    units: tuple[Unit, ...]
    gone: tuple[Gone, ...]
    #: Tokens of the words given up that stand nowhere else in the body.
    gone_tokens: frozenset[str] = field(default_factory=frozenset)
    #: Tokens of the dates and times.
    unit_tokens: frozenset[str] = field(default_factory=frozenset)

    def given_up(self, index: int) -> Gone | None:
        """The span of `gone` that holds the word at `index`."""
        return next((g for g in self.gone if g.start <= index < g.end), None)

    def kept_units(self) -> list[Unit]:
        return [u for u in self.units if self.given_up(u.start) is None]

    def gone_units(self) -> list[tuple[Unit, Gone]]:
        """The units given up, less the ones the body states as well: "moved
        from 9:30 to 10:00 on Mondays; on other days it is still at 9:30"."""
        kept = self.kept_units()
        return [
            (u, g)
            for u in self.units
            if (g := self.given_up(u.start)) is not None
            and not any(u.same(k) for k in kept)
        ]

    @cached_property
    def beside(self) -> dict[str, set[tuple[str, str]]]:
        """What each word with a figure in it counts, by its tokens, wherever
        it stands: the word after it, the one before it, and the sign it is
        written with ("$8")."""
        out: dict[str, set[tuple[str, str]]] = {}
        words = self.words
        for i, word in enumerate(words):
            if not any(c in _NUMERALS for c in word.text):
                continue
            near: set[tuple[str, str]] = set()
            sign = word.text.strip(_NUMERALS + ".,")
            if sign:
                near.add(("sign", sign))
            for side, at, open_ in (
                ("after", i + 1, not word.closes),
                ("before", i - 1, i > 0 and not words[i - 1].closes),
            ):
                if open_ and at < len(words) and words[at].low not in _SMALL | _STOPS:
                    near.update((side, t) for t in words[at].tokens)
            for token in word.tokens:
                out.setdefault(token, set()).update(near)
        return out


# ---------------------------------------------------------------------------
# Words, dates and times
# ---------------------------------------------------------------------------


def words_of(body: str, tokens: Callable[[str], tuple[str, ...]]) -> tuple[Word, ...]:
    """The words of `body` in order. `tokens` gives a word's content tokens.
    A line end and a dash that stands alone end a clause; an arrow is a word."""
    out: list[Word] = []
    for line in body.replace("\u2192", " -> ").replace("->", " -> ").split("\n"):
        for raw in line.split():
            if raw == "->":
                out.append(Word("->", "->", (), 0))
                continue
            text = raw.lstrip(_OPENERS)
            kept = text.rstrip(_CLOSERS + _MARKS)
            closes = 0
            for mark in text[len(kept) :]:
                if mark in ",:":
                    closes = max(closes, _COMMA)
                elif mark in _MARKS:
                    closes = _CLAUSE_END
            if not kept.strip("-\u2013\u2014"):
                _close(out)
                continue
            low = kept.lower()
            if closes == _CLAUSE_END and (
                low in TITLES
                or (low in _MONTHS and len(low) <= 4 and low not in _WHOLE)
            ):
                closes = 0  # "Jan. 12", "Mr. Vance", and not "in May. 12 stores"
            out.append(Word(kept, low, tokens(kept), closes, raw[0] in "(["))
        _close(out)
    return tuple(out)


def _close(out: list[Word]) -> None:
    if out and out[-1].closes != _CLAUSE_END:
        out[-1] = replace(out[-1], closes=_CLAUSE_END)


def _digits(text: str) -> bool:
    return text.isascii() and text.isdigit()


def _day(low: str) -> tuple[int, bool] | None:
    """A day of the month, and whether it is written as an ordinal."""
    ordinal = low.endswith(_ORDINALS)
    number = low[:-2] if ordinal else low
    if len(number) > 2 or not _digits(number) or not 1 <= int(number) <= 31:
        return None
    return int(number), ordinal


def _year(low: str) -> int:
    return int(low) if len(low) == 4 and _digits(low) and low[:2] in ("19", "20") else 0


def _iso(low: str) -> tuple[int, int, int] | None:
    parts = low.split("-")
    if len(parts) != 3 or [len(p) for p in parts] != [4, 2, 2]:
        return None
    if not all(_digits(p) for p in parts):
        return None
    year, month, day = (int(p) for p in parts)
    return (year, month, day) if 1 <= month <= 12 and 1 <= day <= 31 else None


def _clock(low: str, after: str) -> tuple[int, int, int] | None:
    """The minute of the day, whether its half is known, and how many words
    it took: "9:30", "9:30am", "3 pm", "3pm", and "t0930", which
    `write_matches._one_spelling` writes for each of them."""
    if low in ("noon", "midnight"):
        return (720 if low == "noon" else 0), 1, 1
    if len(low) == 5 and low[0] == "t" and _digits(low[1:]):
        hour, minute = int(low[1:3]), int(low[3:])
        return (hour * 60 + minute, 1, 1) if hour < 24 and minute < 60 else None
    half = next((h for h in ("am", "pm") if low.endswith(h)), None)
    digits = low[:-2] if half else low
    used = 1
    if half is None and after in _HALVES:
        half, used = after, 2
    parts = digits.split(":")
    if not all(_digits(p) and len(p) <= 2 for p in parts) or len(parts) > 3:
        return None
    if len(parts) == 1 and half is None:
        return None
    hour, minute = int(parts[0]), int(parts[1]) if len(parts) > 1 else 0
    if minute > 59 or hour > 23 or len(parts) > 1 and len(parts[1]) != 2:
        return None
    if half is None:
        return hour * 60 + minute, int(hour > 12 or hour == 0), used
    if not 1 <= hour <= 12:
        return None
    return hour % 12 * 60 + _HALVES[half] + minute, 1, used


def _written(low: str) -> str | None:
    """Whether a word is a path ("/var/log/app", "src/main.py") or a dotted
    name, a host or a file ("db.internal", "config.toml")."""
    if "/" in low and len(low) > 2 and (low[0] in "/~" or "." in low):
        return "path"
    parts = low.split(".")
    if len(parts) > 1 and all(
        len(p) > 1 and not _digits(p) and p.replace("-", "").replace("_", "").isalnum()
        for p in parts
    ):
        return "dotted"
    return None


def _unit_at(words: Sequence[Word], i: int) -> Unit | None:
    """The date or time that starts at word `i`."""

    def low(at: int) -> str:
        """The word at `at` where nothing but a comma stands before it."""
        if at >= len(words) or any(w.closes == _CLAUSE_END for w in words[i:at]):
            return ""
        return words[at].low

    def unit(kind: str, key: tuple[int, ...], end: int) -> Unit:
        surface = " ".join(
            w.text + ("," if w.closes == _COMMA and at + 1 < end else "")
            for at, w in enumerate(words[i:end], i)
        )
        return Unit(kind, key, i, end, surface)

    first = words[i].low
    kind = _written(first)
    if kind is not None:
        return Unit(kind, (), i, i + 1, words[i].text)
    iso = _iso(first)
    if iso is not None:
        return unit("date", iso, i + 1)
    month = _MONTHS.get(first)
    if month is not None:
        day = _day(low(i + 1))
        if day is None or words[i].closes:
            return None
        year = _year(low(i + 2))
        return unit("date", (year, month, day[0]), i + 2 + bool(year))
    clock = _clock(first, low(i + 1))
    if clock is not None:
        return unit("time", clock[:2], i + clock[2])
    if first in _WEEKDAYS:
        before = words[i - 1].low if i else ""
        if before in _ON or before in _BE or words[i].closes:
            return unit("weekday", (_WEEKDAYS[first],), i + 1)
        return None
    day = _day(first)
    if day is None:
        return None
    at = i + 1 + (low(i + 1) == "of")
    month = _MONTHS.get(low(at)) if not words[i].closes else None
    if month is not None and (day[1] or low(at) != "may" or low(at + 1) != "be"):
        year = _year(low(at + 1)) if not words[at].closes else 0
        return unit("date", (year, month, day[0]), at + 1 + bool(year))
    if day[1] and i and words[i - 1].low == "the" and not words[i - 1].closes:
        if words[i].closes or low(i + 1) in _AFTER_DAY:
            return unit("date", (0, 0, day[0]), i + 1)
    return None


def _units(words: Sequence[Word]) -> tuple[Unit, ...]:
    out: list[Unit] = []
    i = 0
    while i < len(words):
        found = _unit_at(words, i)
        if found is None:
            i += 1
        else:
            out.append(found)
            i = found.end
    return tuple(out)


# ---------------------------------------------------------------------------
# What a sentence gives up
# ---------------------------------------------------------------------------


def _capital(text: str) -> bool:
    """Whether `text` starts with a capital."""
    return text[:1] != text[:1].lower()


def _name_goes_on(words: Sequence[Word], at: int) -> bool:
    return _capital(words[at - 1].text) and _capital(words[at].text)


def shaped(word: Word) -> bool:
    """Written like a value: a digit, a joined name, or a capital."""
    return any(c in _FIGURES for c in word.text) or _capital(word.text)


def names_value(words: Sequence[Word], at: int, gone: Gone) -> bool:
    """Whether word `at` can be the name or number that takes the place of
    `gone`. A capital that opens a clause is one beside a word like
    "replaced" alone: any sentence starts with one."""
    if not shaped(words[at]):
        return False
    opens = at == 0 or bool(words[at - 1].closes)
    marked = gone.marker in _DROPS or gone.marker == "no longer"
    return marked or not opens or any(c in _NUMERALS for c in words[at].text)


def _span(
    words: Sequence[Word], units: Sequence[Unit], i: int, loose: bool
) -> tuple[int, int] | None:
    """The value that starts at word `i` or after the small words there: a
    whole date or time, one word shaped like a value and the number behind a
    name, or, where `loose`, up to four words before the clause, or a word
    that ends it, stops."""

    def stopped(at: int) -> bool:
        return at >= len(words) or (at > 0 and words[at - 1].closes == _CLAUSE_END)

    while not stopped(i) and words[i].low in _SMALL:
        if words[i].closes:
            return None
        i += 1
    if stopped(i):
        return None
    unit = next((u for u in units if u.start == i), None)
    if unit is not None:
        return unit.start, unit.end
    if not loose:
        end = i + 1
        if not words[i].closes and not _figured(words[i]) and end < len(words):
            end += _figured(words[end])  # "Node 20"
        return (i, end) if shaped(words[i]) else None
    end = i
    while end < len(words) and end - i < 4:
        if words[end].low in _STOPS or (end > i and words[end].low in _BE):
            break
        end += 1
        if words[end - 1].closes:
            break
    return (i, end) if end > i else None


def _denied(words: Sequence[Word], units: Sequence[Unit], at: int) -> tuple[int, bool]:
    """Where the value a "not" denies starts, and whether any word can be it:
    the first date, time or number of the clause ("doesn't leave at 7:42"),
    else the word right after, any one before "anymore"."""
    end = at
    while end < len(words) and not words[end].closes:
        end += 1
    for i in range(at, min(end + 1, len(words), at + 7)):
        if any(u.start == i for u in units) or any(
            c in _NUMERALS for c in words[i].low
        ):
            return i, False
    loose = end < len(words) and end - at <= 3 and words[end].low == "anymore"
    return at, loose


def _went(words: Sequence[Word], at: int) -> bool:
    """Whether the "from" at `at` follows, in its clause, a verb that says
    something went elsewhere, and a "to" follows it."""
    start = at
    while start and at - start < 6 and not words[start - 1].closes:
        start -= 1
    if all(w.low not in _WENT for w in words[start:at]):
        return False
    for word in words[at + 1 : at + 6]:
        if word.low in ("to", "into", "->"):
            return True
        if word.closes == _CLAUSE_END:
            return False
    return False


def _moves(words: Sequence[Word], at: int, cues: AbstractSet[str]) -> bool:
    """Whether the clause of the "from" at `at`, or the one before where it
    opens its own, holds a word of `cues` that says something moved, or the
    "from" follows an "up" or a "down"."""
    if at and words[at - 1].low in ("up", "down") and not words[at - 1].closes:
        return bool(cues)
    start = _clause_start(words, at)
    if start == at and at and words[at - 1].closes == _COMMA:
        start = _clause_start(words, at - 1)
    for i in range(start, len(words)):
        if words[i].low in cues and words[i].low not in _NO_MOVE:
            return True
        if words[i].closes and i >= at:
            break
    return False


def _gone(
    words: Sequence[Word], units: Sequence[Unit], cues: AbstractSet[str]
) -> list[Gone]:
    """The values the sentence gives up. `cues` holds the words of the body's
    change cues: "from X" alone is where something starts, comes from or
    runs, and gives X up only beside a word that says it moved."""
    changed = bool(cues)
    out: list[Gone] = []
    for i, word in enumerate(words):
        if word.closes:
            continue
        low = word.low
        after = words[i + 1].low if i + 1 < len(words) else ""
        to = words[i + 2].low if i + 2 < len(words) else ""
        if low in _BE and (
            after in _DROPS or after in _DROPPED or (after, to) == ("no", "longer")
        ):
            # "Stripe was replaced by Adyen", "Ana Ruiz is no longer ...": the
            # name right before it goes.
            start = i
            while start and words[start - 1].low in ("has", "have", "had"):
                start -= 1
            end = start
            while start and shaped(words[start - 1]) and not words[start - 1].closes:
                if words[start - 1].low in _SMALL:
                    break
                start -= 1
            if start < end and to != "from":
                marker = "no longer" if after == "no" else after
                out.append(Gone(marker, start, end, False))
            if after != "no":
                continue
        found: tuple[str, int, bool] | None = None
        if (low, after) in (("instead", "of"), ("rather", "than")):
            found = (f"{low} {after}", i + 2, True)
        elif (low, after) in (("no", "more"), ("stopped", "using")):
            found = (f"{low} {after}", i + 2, True)
        elif (low, after) == ("no", "longer"):
            found = ("no longer", *_denied(words, units, i + 2))
        elif (low, after) == ("used", "to"):
            found = ("used to", i + 2, False)
        elif low == "off" and changed and after not in _SMALL:
            found = (low, i + 1, False)
        elif low == "from" and (_moves(words, i, cues) or _went(words, i)):
            found = ("from", i + 1, True)
        elif (
            low == "not"
            or low.endswith("n't")
            or (low == "stopped" and after.endswith("ing"))
        ) and after not in _NOT_YET:
            found = ("not", *_denied(words, units, i + 1))
        elif low in ("previously", "formerly", "originally") or (
            low in ("was", "were") and (changed or word.aside)
        ):
            found = (low, i + 1, False)
        elif low in _DROPS and after not in _STOPS:
            found = (low, i + 1, True)
        if found is not None:
            marker, at, loose = found
            span = _span(words, units, at, loose)
            if span is not None:
                end = span[1]
                to = words[end].low if end < len(words) else ""
                if low == "from" and to in _BE and not words[end - 1].closes:
                    continue  # "The flight from Oslo was moved."
                before = marker in _AFTER_THE_NEW or (
                    marker in _DROPS
                    and to not in ("with", "to", "->")
                    and not (to == "for" and marker.startswith("swap"))
                )
                out.append(Gone(marker, *span, loose, before))
    return out


def read(
    body: str, tokens: Callable[[str], tuple[str, ...]], *, cues: Sequence[str]
) -> Reading:
    """`body` as a `Reading`, an empty one for a body of more than
    `MAX_WORDS` words. `tokens` gives a word's content tokens and `cues` are
    the change cues the body holds."""
    words = words_of(body, tokens)
    if len(words) > MAX_WORDS:
        return Reading((), (), ())
    units = _units(words)
    said = frozenset(word for cue in cues for word in cue.split())
    gone = tuple(_gone(words, units, said))
    inside: set[str] = set()
    outside: set[str] = set()
    for i, word in enumerate(words):
        held = any(g.start <= i < g.end for g in gone)
        (inside if held else outside).update(word.tokens)
    dated: set[str] = set()
    for unit in units:
        if unit.kind not in ("date", "time"):
            continue
        for word in words[unit.start : unit.end]:
            dated.update(word.tokens)
    return Reading(words, units, gone, frozenset(inside - outside), frozenset(dated))


def opens_with(reading: Reading, at: int) -> bool:
    """Whether word `at` numbers what the body opens with: "Run 17 found",
    "Pull request 88 fixes"."""
    return at <= 2 and all(
        word.low not in _SMALL and word.low not in LIGHT_WORDS
        for word in reading.words[:at]
    )


# ---------------------------------------------------------------------------
# One subject or two
# ---------------------------------------------------------------------------


def _verb_formed(words: Sequence[Word], i: int) -> bool:
    """A word in ``-ed``, or one in ``-ing`` that no noun follows ("session
    caching moved", and not "walking partner")."""
    low = words[i].low
    if len(low) < 5 or not low.endswith(("ed", "ing")):
        return False
    before = words[i - 1].low if i else ""
    if before in (_HAS if low.endswith("ing") else _THE):
        return False  # "The kids have swimming on Tuesday", "the advanced class"
    if low.endswith("ed") or words[i].closes or i + 1 >= len(words):
        return True
    after = words[i + 1].low
    return (
        after.endswith("ed")
        or after in _SMALL
        or after in _STOPS
        or after in _BE
        or after in LIGHT_WORDS
    )


def _unowned(low: str) -> str:
    """A word less its "'s"."""
    return low[:-2] if low.endswith(("'s", "\u2019s")) else low


#: Two words that share their first letters, this many, are one word here.
_STEM = 3


def said_in(token: str, other: AbstractSet[str]) -> bool:
    """Whether `other` holds `token`, its parts, or a word that starts as it
    does ("merges" beside "merged", "dev" beside "development")."""
    return (
        token in other
        or _parts_in(token, other)
        or any(
            min(len(token), len(o)) >= _STEM
            and (token.startswith(o) or o.startswith(token))
            for o in other
        )
    )


def part_of(
    reading: Reading, at: int, other: AbstractSet[str], skip: AbstractSet[str]
) -> bool:
    """Whether the clause of word `at` speaks of a part or a kind of what the
    other body speaks of, whose tokens are `other`: a word the other lacks
    stands right before the first one they share ("search API rate limit"),
    after its "'s" ("Ana's sister") or after a "for" ("limit for partners").
    `skip` holds the tokens of the change cues, and a word that starts as one
    of the other body does says the same ("dev" beside "development")."""
    words = reading.words

    def own(i: int) -> bool:
        word = words[i]
        plain = _unowned(word.low)
        return (
            bool(word.tokens)
            and skip.isdisjoint(word.tokens)
            and not any(c in _NUMERALS for c in word.text)
            and plain not in _SMALL | _STOPS | _PERSONS | _BE | _WENT
            and plain not in LIGHT_WORDS
            and reading.given_up(i) is None
            and not _verb_formed(words, i)
            and not any(said_in(t, other) for t in word.tokens)
        )

    def ours(i: int) -> bool:
        word = words[i]
        return (
            not other.isdisjoint(word.tokens)
            and word.low not in LIGHT_WORDS
            and reading.given_up(i) is None
        )

    start = _clause_start(words, at)
    if start and not any(ours(i) for i in range(start, at)):
        # "Pepper, the neighbours' cat, was switched ..."
        start = _clause_start(words, start - 1)
    begun = False
    for i in range(start, at):
        word = words[i]
        before = words[i - 1] if i and not words[i - 1].closes else None
        if not begun and ours(i):
            begun = True
            owned = _unowned(word.low) != word.low
            again = any(
                not own(k - 1)
                for k in range(i + 1, at)
                if not set(words[k].tokens).isdisjoint(word.tokens)
            )  # "The staging API and the production API"
            if before is not None and not owned and not again and own(i - 1):
                return True  # And not "Coach says Noor's practice".
        if begun and before is not None and own(i):
            if before.low == "for" or _unowned(before.low) != before.low:
                return True
    return False


def _clause_start(words: Sequence[Word], at: int) -> int:
    """The first word of the clause that holds word `at`."""
    while at and not words[at - 1].closes:
        at -= 1
    return at


def speaks_back(reading: Reading, at: int) -> bool:
    """Whether the clause of word `at` speaks of the clause before: "the
    city moved us to Wednesday", "the committee put it off to June"."""
    words = reading.words
    for i in range(_clause_start(words, at), len(words)):
        if words[i].low in _BACK or words[i].low == "us":
            return True
        if i >= at and words[i].closes:
            break
    return False


def one_clause(reading: Reading, a: int, b: int) -> bool:
    """Whether words `a` and `b` stand in one clause."""
    return _clause_start(reading.words, a) == _clause_start(reading.words, b)


def turns(reading: Reading, at: int) -> tuple[bool, bool]:
    """Whether the clause of word `at` says that something starts, and that
    something ends."""
    words = reading.words
    lows = set()
    for i in range(_clause_start(words, at), len(words)):
        lows.add(words[i].low)
        if i >= at and words[i].closes:
            break
    return not lows.isdisjoint(_STARTS), not lows.isdisjoint(_ENDS)


class LeadWord(NamedTuple):
    """A content token of a lead. `light` where it says nothing of what the
    subject is, by `LIGHT_WORDS` (`listed`) or as a verb; `verb` where its
    form says it is one; `name` where it is written with a capital inside its
    clause."""

    token: str
    light: bool
    verb: bool
    name: bool
    listed: bool


def lead(reading: Reading, at: int, skip: AbstractSet[str]) -> list[LeadWord]:
    """The content tokens of the clause that leads to word `at`, less the
    ones in `skip`, the dates and what is given up. A word in ``-ed`` or
    ``-ing`` after the subject has begun, and the one after a form of "be"
    ("is built on"), is a verb and so a light one. A clause that starts with
    its value is read past it; one with no word of its own ("...: March 17"),
    or that speaks of "it", takes in the clause before."""
    words = reading.words

    def tokens_in(start: int, end: int) -> list[LeadWord]:
        out: list[LeadWord] = []
        be = False
        for i in range(start, end):
            word = words[i]
            if word.low in _BE:
                be = True
                continue
            if reading.given_up(i) is not None:
                continue
            if i > start and len(word.text) == 1 and _capital(word.text):
                out.append(LeadWord(word.low, False, False, True, False))
                continue  # "Freezer A"
            if word.low in _SMALL:
                continue
            if word.low in ("rather", "instead") or word.low.endswith("n't"):
                continue
            if out and out[-1].light and word.low.endswith("ly"):
                continue  # "runs nightly"
            if word.low in _WEEKDAYS and (
                i + 1 == at or (i and words[i - 1].low in _ON)
            ):
                continue  # "moved to Fri 11:20"
            formed = _verb_formed(words, i)
            told = i > start and words[i - 1].low.split("'")[0] in _PERSONS
            verb = (be and word.text == word.low) or (
                (formed or word.low in _DID) and (told or says(out))
            )
            asked = i > start and words[i - 1].low in _MODALS
            listed = (word.low in LIGHT_WORDS or asked and word.text == word.low) or (
                word.low in _COUNTS and i + 1 < end and words[i + 1].low in _SPANS
            )
            found = [
                LeadWord(
                    t,
                    # "We run Node 18": what a person does is a verb too.
                    verb or listed or (told and word.text == word.low),
                    verb or word.low in _WENT,
                    i > start and _capital(word.text),
                    listed,
                )
                for t in word.tokens
                if t not in skip and t not in reading.unit_tokens
            ]
            be = be and not found
            out += found
        return out

    def says(found: Sequence[LeadWord]) -> bool:
        return any(not word.light for word in found)

    start = _clause_start(words, at)
    for i in range(at - 1, start, -1):
        # "The archive is on floor 3 and the cafeteria is on floor 1."
        if words[i].low in _JOINS:
            own = tokens_in(i + 1, at)
            if says(own) and any(w.low in _BE for w in words[i + 1 : at]):
                return own
            break
    out = tokens_in(start, at)
    if says(out):
        if start and any(w.low.split("'")[0] in _BACK for w in words[start:at]):
            # "..., the new timetable has it at 7:36"
            return [*tokens_in(_clause_start(words, start - 1), start), *out]
        if start and {w.token for w in out if not w.light} <= set(words[at - 1].tokens):
            # "Physics midterm: 11/03, room 204", "Billing port: blocked on
            # review, moved to week 8"
            first = _clause_start(words, start - 1)
            while first and words[first - 1].closes == _COMMA:
                first = _clause_start(words, first - 1)
            return [*tokens_in(first, start), *out]
        return out
    if not out and start and words[start - 1].closes == _COMMA:
        # "Club demo: May 9 in the gym."
        out = tokens_in(_clause_start(words, start - 1), start)
    if not out:
        end = at
        while end < len(words) and not words[end].closes:
            end += 1
        past = at + 1
        while past <= end < len(words) and _name_goes_on(words, past):
            past += 1  # The rest of the name that is the value.
        out = tokens_in(past, min(end + 1, len(words)))
    while not says(out) and start:
        start, end = _clause_start(words, start - 1), start
        out = tokens_in(start, end)
        while start and says(out) and words[start - 1].closes == _COMMA:
            start = _clause_start(words, start - 1)
            out = tokens_in(start, end)
    return out


#: Two names stand in one place with at most this many words each.
_NAME_WORDS = 2


class _Gap(NamedTuple):
    """The words of a lead before one it shares (`token`, None for the ones
    after the last): how many are not light, and whether one is a name."""

    token: str | None
    words: int
    name: bool


def two_subjects(
    new: Sequence[LeadWord], old: Sequence[LeadWord], *, strict: bool, stated: bool
) -> bool:
    """Whether two leads (`lead`) name two things: they share no word, or at
    one place between the words they share each has a name the other lacks,
    as many words long ("cache host boreas" and "queue host cygnus") or
    written as one ("client Ferro Tiles" and "client Ashby"). Two sentences
    that say one thing in other words differ by more than that. With
    `strict`, wherever the two names stand. Unless the new body names the old
    value (`stated`), they are two as well where each opens with words of its
    own, however many ("the batch jobs" and "production")."""
    shared = {w.token for w in new} & {w.token for w in old}
    new_gaps, old_gaps = _gaps(new, shared), _gaps(old, shared)
    if not shared:
        return bool(new_gaps[0].words and old_gaps[0].words)
    if not stated and new_gaps[0].words and old_gaps[0].words:
        return True
    if strict and all(
        1 <= sum(gap.words for gap in gaps) <= _NAME_WORDS
        for gaps in (new_gaps, old_gaps)
    ):
        return True
    if [g.token for g in new_gaps] != [g.token for g in old_gaps]:
        # Another order: the places cannot be compared, but for what stands
        # before a first word they share.
        if new_gaps[0].token != old_gaps[0].token:
            return False
        new_gaps, old_gaps = new_gaps[:1], old_gaps[:1]
    return any(
        (a.words == b.words and 1 <= a.words <= _NAME_WORDS) or (a.name and b.name)
        for a, b in zip(new_gaps, old_gaps, strict=True)
    )


#: Words of `own_words` that say nothing of what a claim is about, besides
#: `LIGHT_WORDS`.
_PLAIN = frozenset(
    "been being came did far got land live made our rebuilt run sets".split()
)
#: Words that say a claim holds beside another, in part or for a while, or
#: that nothing has changed yet, wherever they stand in the new body.
_HEDGES = frozenset(
    (
        "additionally already also another asked besides both can considered could "
        "different either else except if may maybe mean might once only other own perhaps "
        "plan planned plans proposal proposed rejected reverted rolled should "
        "temporarily today tomorrow tonight too tried unchanged unless until want "
        "wanted wants when while would yet"
    ).split()
)
#: What a phrase that says why opens with, and the verbs a "to" does so with.
_WHY = frozenset("because since so".split())
_AIMS = frozenset(
    (
        "allow avoid cut ease enable fit fix free get give handle help improve "
        "increase keep let make match meet prevent reduce save simplify stop suit "
        "support"
    ).split()
)
#: What ends a "with the ..." that says when a change came, and a "for ..."
#: that says why.
_EVENTS = frozenset(
    (
        "change migration move redesign refactor release rewrite rollout switch "
        "update upgrade"
    ).split()
)
_REASONS = frozenset("good reason reasons".split())
#: Before the words that say where a claim holds, and for whom or what.
_PLACES = frozenset(
    "at behind by during for from in inside of on per under via with within".split()
)
_OWNERS = frozenset("her his its their".split())
#: Names that are small words where they are not written in capitals.
_NAMES = frozenset("IT US WHO".split())
#: Whose a thing is, or who does it.
_WHOSE = {
    "i": "we",
    "we": "we",
    "you": "you",
    "he": "he",
    "she": "she",
    "they": "they",
    "my": "we",
    "our": "we",
    "your": "you",
    "his": "he",
    "her": "she",
    "their": "they",
}
#: Words that turn what a claim says round.
_TURNED = (
    ("from", "to"),
    ("with", "without"),
    ("in", "out"),
    ("on", "off"),
    ("before", "after"),
    ("above", "below"),
)
#: The ones that follow a noun as well, by their place in `_TURNED`.
_SIDES = {"in": (2, 0), "out": (2, 1), "on": (3, 0), "off": (3, 1)}
#: What takes another thing beside the one it has: "now supports PayPal".
_TAKES = frozenset(
    (
        "accept accepts allow allows available can check checks contain contains filter filters "
        "has have include includes may need needs open opens post posts read reads require "
        "requires return returns send sends speak speaks support supports take takes "
        "translated work works write writes"
    ).split()
)
#: What reaches a thing beside the ones it had: "extended to read Parquet".
_REACHES = frozenset("broadened expanded extended widened".split())
#: Light words that say what is counted or named (`_measures`).
_MEASURED = frozenset(
    (
        "address addresses calls current day days directory event events file files "
        "folder job jobs length month months name names next number slot slots week "
        "weeks year years"
    ).split()
)
#: Words of a change that before a noun say which one (`_which_ones`), and the
#: nouns a "new" before them says the value of.
_AGED = frozenset(
    (
        "delayed deprecated extended former legacy migrated new old postponed "
        "previous prior reduced renamed replaced rescheduled retired revised "
        "stopped upgraded"
    ).split()
)
_NEW_VALUES = frozenset(
    "address date day deadline number price rate time version".split()
)
#: What a subject stands before (`names_what_changed`), besides `_WENT`.
_VERBS = _BE | _HAS | {"no", "now", "stopped"}
_ARTICLES = frozenset("a an her his its my our the their".split())
#: Words for a while, light behind one of `_WHEN`: "this sprint", and not
#: "the evening backup".
_WHILES = _SPANS | frozenset(
    "afternoon autumn evening fall morning night spring sprint summer term winter".split()
)
_WHEN = frozenset("by in last next over that this".split())
#: The ends that make two spellings of one word of the longer.
_ENDINGS = frozenset("al ation d ed er es ing ion ly ment or r s".split())
#: The ones a verb and the noun made of it differ in.
_VERB_ENDINGS = frozenset("ed ing ion".split())


def _small_name(words: Sequence[Word], i: int) -> bool:
    """Whether word `i`, which has no content token, is a name all the same:
    "in the US", "the IT helpdesk", "plan A"."""
    text = words[i].text
    return text in _NAMES or (text == "A" and i > 0 and not words[i - 1].closes)


class Own(NamedTuple):
    """What a body says that another does not (`own_words`): the words that
    can name another thing, whether one of them says which thing the value is
    of (it stands behind the value, in the name of the thing, in a phrase
    behind a preposition, or in a label that opens the body) and not only who
    or what made the change, and whether the body holds a word of `_HEDGES`,
    or its like, that the other lacks."""

    words: frozenset[str]
    said_of: bool
    hedged: bool


def _spelled_in(token: str, other: AbstractSet[str]) -> bool:
    """Whether `other` holds `token`, its parts, or the same word with
    another ending ("deploy" and "deployment", "caching" and "cached", and not
    "check" and "checkout")."""
    if token in other or _parts_in(token, other):
        return True
    if not token.isalpha():
        return False
    for word in other:
        short, long = sorted((token, word), key=len)
        if len(short) >= _STEM and long.isalpha() and long.startswith(short):
            if long[len(short) :] in _ENDINGS:
                return True
        cut = len(os.path.commonprefix((token, word)))
        if cut > _STEM and {token[cut:], word[cut:]} <= _VERB_ENDINGS:
            return True
    return False


def _says_why(words: Sequence[Word], i: int, past: bool) -> int:
    """The clause mark that ends the phrase word `i` opens where that phrase
    only says why a change came, else 0. `past`
    where the word stands behind the value or opens its clause: "the limit
    after a failed login" is another limit."""
    low = words[i].low
    if not past or words[i].closes or i + 1 == len(words):
        return 0
    opens = i == 0 or bool(words[i - 1].closes)
    after = words[i + 1].low
    if low in _WHY or (low, after) == ("as", "part"):
        return _CLAUSE_END
    if after == "the" and low in ("after", "with"):
        return _COMMA if _phrase_end(words, i) in _EVENTS else 0
    if low == "for":
        return _COMMA if _phrase_end(words, i) in _REASONS else 0
    if low == "to" and after in _AIMS:
        return _COMMA if opens else _CLAUSE_END
    return 0


def _phrase_end(words: Sequence[Word], i: int) -> str:
    """The last word of the clause that word `i` stands in, or the last one
    before a small word."""
    end = i + 1
    while end < len(words) and words[end].low in _ARTICLES:
        end += 1
    while end + 1 < len(words) and not words[end].closes:
        if words[end + 1].low in _SMALL | _STOPS | _BE:
            break
        end += 1
    return words[end].low if end < len(words) else ""


def _timed(reading: Reading, value: range, other: Reading, *, moved: bool) -> set[int]:
    """The words of the dates, times and weekdays that say nothing of what
    the value is of: the ones the other body has too, when something came
    ("since Monday"), and, where the body says that something `moved`, the
    ones that moved along ("from Tuesday 15:00 to Thursday 16:00"). "Now
    closes at 1pm on Fridays" says which closing it speaks of."""
    out: set[int] = set()
    for unit in reading.units:
        if unit.kind not in ("date", "time", "weekday"):
            continue
        before = reading.words[unit.start - 1].low if unit.start else ""
        if (
            unit.start == value.start
            or before in ("of", "since")
            or any(unit.same(held) for held in other.units)
            or (moved and any(unit.kind == held.kind for held in other.units))
        ):
            out.update(range(unit.start, unit.end))
    return out


def own_words(
    reading: Reading,
    value: range,
    other: Reading,
    tokens: AbstractSet[str],
    skip: AbstractSet[str],
) -> Own:
    """What `reading` says that `other` does not of the thing it gives a
    `value`, outside the words of that value, the ones given up,
    the dates and times that say nothing of it (`_timed`), and the phrases
    that say why. `tokens` holds the content tokens of `other`, and `skip` the
    ones of the change cues. A body too long to be read (`MAX_WORDS`) is
    hedged."""
    words = reading.words
    theirs = tokens | {t for word in other.words for t in word.tokens}
    lows = {word.low for word in other.words}
    moved = any(word.low in _WENT for word in words)
    timed = _timed(reading, value, other, moved=moved)
    label = _label(words, value, theirs)
    ours = {word.low for word in words}
    measured = any(
        _measures(other.words, i) and word.low not in ours
        for i, word in enumerate(other.words)
    )
    owned: set[str] = set()
    said_of = False
    hedged = not words
    ends = 0  # The clause mark that ends the phrase being passed over.
    for i, word in enumerate(words):
        opens = i == 0 or bool(words[i - 1].closes)
        before = "" if opens else words[i - 1].low
        ends = _says_why(words, i, opens or i >= value.stop) or ends
        if not (i in value or i in timed or reading.given_up(i) is not None):
            named = _opens_the_name(words, i, theirs)
            if word.low not in lows and (
                word.low in _HEDGES
                or _which_ones(words, i, theirs)
                or (_measures(words, i) and measured)
                # "Will be raised to 16"
                or (word.low in _WENT and before == "be")
                # "This week", "in summer", and not "moved in summer"
                or (word.low in _WHILES and before in ("next", "this"))
                or (word.low in _WHILES and before == "in" and not moved)
                # "The flight back from Oslo", and not "moved back"
                or (
                    word.low == "back"
                    and before not in _WENT
                    and not opens
                    and not theirs.isdisjoint(words[i - 1].tokens)
                )
                or (word.low == "back" and named)
            ):
                hedged = True
            fresh = [
                t for t in word.tokens if t not in skip and not _spelled_in(t, theirs)
            ]
            if _small_name(words, i) and all(
                word.text != held.text for held in other.words
            ):
                fresh.append(word.low)
            if fresh and not ends and (named or not _says_nothing(words, i)):
                owned.update(fresh)
                said_of = (
                    said_of
                    or named
                    or i >= value.stop
                    or i in label
                    or _in_the_name(words, i, theirs)
                    or _behind(words, i)
                )
        if ends and word.closes >= ends:
            ends = 0
    return Own(frozenset(owned), said_of, hedged)


def _measures(words: Sequence[Word], i: int) -> bool:
    """Whether word `i` is a light one that says what is counted or named, and
    so tells two claims apart where each has another: "calls per day" and
    "calls per month", "the name" and "the address"."""
    if words[i].low not in _MEASURED:
        return False
    if i == 0 or words[i - 1].closes:
        return True
    before = words[i - 1].low
    return before not in _WHEN | _COUNTS and not before.isdigit()


def _which_ones(words: Sequence[Word], i: int, other: AbstractSet[str]) -> bool:
    """Whether word `i`, which reads as a verb or a change, says which ones:
    "the failed jobs", "images generated are", and, before a word both bodies
    have, "new users", "the old dashboard"."""
    word = words[i]
    if word.closes or i + 1 == len(words):
        return False
    before = "" if i == 0 or words[i - 1].closes else words[i - 1].low
    after = words[i + 1]
    leads = not before or before in _ARTICLES or before in _PLACES
    if word.low in _AGED:
        named = word.low == "new" and after.low in _NEW_VALUES
        return leads and not named and not other.isdisjoint(after.tokens)
    if not word.low.endswith("ed") or word.low in _WENT or _spelled_in(word.low, other):
        return False
    if after.low in _BE or after.low == "now":
        return before not in _BE | _HAS | _PERSONS | {"now", "longer", "not"}
    return leads and after.low not in _SMALL | _STOPS


def names_what_changed(reading: Reading, value: range) -> bool:
    """Whether the value at `value` stands before the verb of its clause, and
    so is what the clause speaks of: "the Lisbon office is no longer open",
    "server 2 now needs a reboot"."""
    words = reading.words
    if not value:
        return False
    i = value.stop - 1
    while not words[i].closes and i + 1 < len(words):
        i += 1
        if words[i].closes:
            return False
        if words[i].low in _VERBS or words[i].low in _WENT:
            return words[i - 1].low != "from"
    return False


def _label(words: Sequence[Word], value: range, other: AbstractSet[str]) -> range:
    """The clause that opens the body, where it stands before the value and
    shares no word with the other body: "Staging: the API uses port 9443"."""
    end = 0
    while end < len(words) and not words[end].closes:
        end += 1
    if end + 1 > value.start or any(
        not other.isdisjoint(word.tokens) for word in words[: end + 1]
    ):
        return range(0)
    return range(end + 1)


def opens(reading: Reading, at: int, marker: str | None) -> bool:
    """Whether word `at` opens its clause, and so names what the clause speaks
    of, but for what `marker` says took a place ("Adyen replaced Stripe")."""
    return marker not in _DROPS and (at == 0 or bool(reading.words[at - 1].closes))


def asks(body: str) -> bool:
    """Whether `body` only asks."""
    return body.rstrip().endswith("?")


def turned(new: Reading, old: Reading) -> bool:
    """Whether the two speak of opposite ways or sides of one thing: "calls
    from billing" and "calls to billing", "traffic in" and "traffic out", or
    of what two people have: "my flight" and "her flight"."""
    sides: list[set[tuple[str, int, int]]] = []
    owners: list[set[str]] = []
    for reading in (new, old):
        found: set[tuple[str, int, int]] = set()
        words = reading.words
        for i in range(1, len(words)):
            before = words[i - 1]
            if before.closes or reading.given_up(i) is not None:
                continue
            if before.low in _ARTICLES and i > 1 and not words[i - 2].closes:
                before = words[i - 2]
            if words[i].low in _SIDES and before.low not in _WENT:
                pair, way = _SIDES[words[i].low]
                found.update((token, pair, way) for token in before.tokens)
            for pair, ways in enumerate(_TURNED):
                if before.low in ways:
                    way = ways.index(before.low)
                    found.update((token, pair, way) for token in words[i].tokens)
        sides.append(found)
        owners.append({_WHOSE[w.low] for w in words if w.low in _WHOSE})
    if owners[0] and owners[1] and owners[0].isdisjoint(owners[1]):
        return True
    return any((token, pair, 1 - way) in sides[1] for token, pair, way in sides[0])


def takes_another(reading: Reading, at: int) -> bool:
    """Whether the clause of word `at` says what something takes, which can
    be one more: "the app now supports PayPal"."""
    words = reading.words
    clause = words[_clause_start(words, at) : at]
    return any(word.low in _TAKES for word in clause)


def reaches_further(reading: Reading, value: range) -> bool:
    """Whether the clause of the value at `value`, which is no date, says that
    something now reaches it as well: "the importer was extended to read
    Parquet", "extended to Node 22". A number behind no name is how far it
    goes: "extended to 60 seconds"."""
    words = reading.words
    if not value:
        return False
    start = _clause_start(words, value.start)
    if all(word.low not in _REACHES for word in words[start : value.start]):
        return False
    named = value.start > start and _capital(words[value.start - 1].text)
    return named or _amount(reading, value.start) is None


def gives_up_another(reading: Reading, at: int | None, other: AbstractSet[str]) -> bool:
    """Whether the span given up from word `at` holds a word that the other
    body, whose tokens are `other`, lacks: "the error code E_NOFILE" beside a
    memory of error messages, "instead of 8443 (staging)"."""
    gone = reading.given_up(at) if at is not None else None
    if gone is None or any(unit.start == gone.start for unit in reading.units):
        return False
    return any(
        word.tokens and not any(_spelled_in(t, other) for t in word.tokens)
        for word in reading.words[gone.start : gone.end]
    )


def _says_nothing(words: Sequence[Word], i: int) -> bool:
    """Whether word `i` says nothing of what the claim is about: a light
    word, a verb, or how long ago."""
    low = _unowned(words[i].low)
    before = words[i - 1] if i and not words[i - 1].closes else None
    after = words[i + 1].low if i + 1 < len(words) else ""
    if low in _PLAIN or low in _WENT or low.endswith("n't"):
        return True
    if low in LIGHT_WORDS and low not in _OPPOSITES:
        return True
    if low in _COUNTS and after in _SPANS:
        return True
    if low in ("last", "next") and after in _WHILES:
        return True
    if _WEEKDAYS.get(low) is not None:
        return False
    if low.endswith("ed") and _verb_formed(words, i):
        return True
    if before is None:
        return False
    if low in _WHILES and before.low in _WHEN:
        return True
    return low.endswith("ing") and before.low in _BE and _verb_formed(words, i)


def _opens_the_name(words: Sequence[Word], i: int, other: AbstractSet[str]) -> bool:
    """Whether word `i` opens the name of what a sentence speaks of, and so
    says which one it is even where the word is a light one or a verb:
    "archived logs", "the job queue"."""
    word = words[i]
    if word.closes or i + 1 == len(words):
        return False
    if word.low in _ARTICLES or word.low in ("current", "latest"):
        return False
    after = words[i + 1]
    if after.low in LIGHT_WORDS or other.isdisjoint(after.tokens):
        return False
    start = _clause_start(words, i)
    if any(w.low not in _ARTICLES for w in words[start:i]):
        return False
    return start < i or word.low not in _WENT


def _in_the_name(words: Sequence[Word], i: int, other: AbstractSet[str]) -> bool:
    """Whether word `i`, which the other body lacks, is a part of what the
    sentence calls its subject: it stands right before a word both have ("the
    search API"), between one and the verb ("the office kitchen moved"), or
    before an "its" ("the sister shop switched its newsletter")."""
    if words[i].closes or i + 1 == len(words):
        return False
    after = words[i + 1]
    if after.low not in LIGHT_WORDS and not other.isdisjoint(after.tokens):
        return True
    before = words[i - 1] if i and not words[i - 1].closes else None
    # "Log retention changed: 90 days" gives what changed a name of its own.
    if before is not None and not after.closes and after.low in _WENT | _VERBS:
        if before.low not in LIGHT_WORDS and not other.isdisjoint(before.tokens):
            return True
    for word in words[i + 1 :]:
        if word.low in _OWNERS:
            return True
        if word.closes:
            break
    return False


def _behind(words: Sequence[Word], i: int) -> bool:
    """Whether word `i` stands in a phrase behind a preposition that says
    where, for whom or of what a claim holds ("on staging")."""

    def goes_on(at: int) -> bool:
        return at > 0 and not words[at - 1].closes

    start = i
    while goes_on(start) and words[start - 1].low not in _SMALL | _STOPS | _BE:
        start -= 1
    if goes_on(start) and words[start - 1].low in _ARTICLES:
        start -= 1
    return goes_on(start) and words[start - 1].low in _PLACES


def opposed(new: Reading, at_new: int, old: Reading, at_old: int) -> bool:
    """Whether what leads to the two words says opposite things of one
    subject: what it reads and what it writes (`_OPPOSITES`)."""
    sides = [
        {
            _OPPOSITES[w.low]
            for w in reading.words[_clause_start(reading.words, at) : at]
            if w.low in _OPPOSITES
        }
        for reading, at in ((new, at_new), (old, at_old))
    ]
    return any(a[0] == b[0] and a != b for a in sides[0] for b in sides[1])


def _of_what(reading: Reading, at: int) -> set[str]:
    """The tokens after the "of" that follows word `at` ("20 mg of the blue
    pill"), up to three words of them."""
    words = reading.words
    for i in range(at + 1, min(at + 3, len(words))):
        if words[i - 1].closes:
            break
        if words[i].low == "of":
            out: set[str] = set()
            for word in words[i + 1 : i + 5]:
                if word.low in _STOPS:
                    break
                out.update(word.tokens)
                if word.closes:
                    break
            return out
    return set()


def of_two_things(new: Reading, at_new: int, old: Reading, at_old: int) -> bool:
    """Whether the two values are amounts of two things: "20 mg of the blue
    pill" and "10 mg of the white pill"."""
    ours, theirs = _of_what(new, at_new), _of_what(old, at_old)
    return bool(ours - theirs and theirs - ours)


_ALIKE = frozenset("such same other".split())


def _described(
    reading: Reading, at: int, skip: AbstractSet[str]
) -> dict[str, set[tuple[str, ...]]]:
    """What stands before each word in the clauses around word `at`, by the
    word: "scripts" of "folder" in "the scripts folder"."""
    words, skip = reading.words, skip | reading.unit_tokens
    start = _clause_start(words, at)
    end = at
    while end < len(words) and not words[end].closes:
        end += 1
    out: dict[str, set[tuple[str, ...]]] = {}
    for i in range(start + 1, min(end + 1, len(words))):
        before, word = words[i - 1], words[i]
        if i in (at, at + 1) or not before.tokens or not word.tokens:
            continue
        if before.low in LIGHT_WORDS or before.low in _DID or _figured(before):
            continue
        if word.low in _ALIKE:
            continue  # "staff such as"
        if _verb_formed(words, i - 1) or not skip.isdisjoint(before.tokens):
            continue
        for token in word.tokens:
            if token not in skip:
                out.setdefault(token, set()).add(before.tokens)
    return out


def described_apart(
    new: Reading,
    at_new: int,
    old: Reading,
    at_old: int,
    raw: tuple[AbstractSet[str], AbstractSet[str]],
    skip: AbstractSet[str],
) -> bool:
    """Whether a word both clauses hold is two things by the word before it,
    each of which the other body (`raw`, the new one's tokens first) lacks:
    "in the api folder" and "in the scripts folder"."""
    ours, theirs = _described(new, at_new, skip), _described(old, at_old, skip)

    def own(said: set[tuple[str, ...]], other: AbstractSet[str]) -> bool:
        return not any(said_in(token, other) for tokens in said for token in tokens)

    if any(
        own(ours[word], raw[1]) and own(theirs[word], raw[0])
        for word in ours.keys() & theirs.keys()
    ):
        return True
    # "Rent for the flat", "rent for the parking space".
    whose = _whose(new, at_new), _whose(old, at_old)
    return all(
        said and own({said}, other)
        for said, other in zip(whose, raw[::-1], strict=True)
    )


def _label_at(words: Sequence[Word], at: int) -> int:
    """The word that says what the value at word `at` is: "port" in "the debug
    port is 9100" and in "listens on port 8080"; below 0 where none does."""
    i = at - 1
    while i > 0 and (
        not words[i].tokens or words[i].low in LIGHT_WORDS or words[i].low in _ALIKE
    ):
        i -= 1
    return i


def _closer(reading: Reading, at: int) -> tuple[Word, Word] | None:
    """That word behind the one that says which: "debug", "port"."""
    words = reading.words
    i = _label_at(words, at)
    if i < 1 or words[i - 1].closes:
        return None
    if i > 1 and words[i - 2].low in _MODALS | _PERSONS:
        return None  # "You can reach staging at"
    before = words[i - 1]
    if not before.tokens or before.low in LIGHT_WORDS or _figured(before):
        return None
    return None if _verb_formed(words, i - 1) else (before, words[i])


def labelled_apart(
    new: Reading,
    at_new: int,
    old: Reading,
    at_old: int,
    raw: tuple[AbstractSet[str], AbstractSet[str]],
) -> bool:
    """Whether one body names its value more closely than the other, with a
    word the other (`raw`, the new one's tokens first) lacks: "the debug port
    is 9100" beside "listens on port 8080" is a second port."""
    for reading, at, there, there_at, other in (
        (new, at_new, old, at_old, raw[1]),
        (old, at_old, new, at_new, raw[0]),
    ):
        named = _closer(reading, at)
        if named is None or any(said_in(t, other) for t in named[0].tokens):
            continue
        i = _label_at(there.words, there_at)
        if i >= 0 and set(named[1].tokens) & set(there.words[i].tokens):
            return True
    return False


def _whose(reading: Reading, at: int) -> tuple[str, ...]:
    """The tokens after a "for" or an "of" that leads to word `at`."""
    words = reading.words
    out: list[str] = []
    held = False
    for word in words[_clause_start(words, at) : at]:
        if word.low in ("for", "of"):
            held = True
        elif word.low in _SMALL and word.low not in _THE:
            held = False
        elif word.low in _BE or word.low in _WENT or word.low in LIGHT_WORDS:
            held = False
        elif held:
            out += [t for t in word.tokens if t not in reading.unit_tokens]
    return tuple(out)


def gives_up_elsewhere(new: Reading, other: AbstractSet[str]) -> bool:
    """Whether `new` names a value it gives up that a body of the tokens
    `other` does not hold: "in Dallas instead of Austin" says nothing of a
    region in Paris. "From" alone names a sender as often as a value."""
    return any(
        gone.marker != "from"
        and (said := [w for w in new.words[gone.start : gone.end] if _valued(w)])
        and other.isdisjoint(token for word in said for token in word.tokens)
        for gone in new.gone
    )


def _figured(word: Word) -> bool:
    return any(c in _NUMERALS for c in word.text)


def _valued(word: Word) -> bool:
    return bool(word.tokens) and (_figured(word) or _capital(word.text))


def one_amount(new: Reading, at_new: int, old: Reading, at_old: int) -> bool:
    """Whether the two values are one, spelled two ways: "30s" and "30
    seconds", "10,000" and "10000"."""
    ours, theirs = _amount(new, at_new), _amount(old, at_old)
    return ours is not None and ours == theirs


def _amount(reading: Reading, at: int) -> tuple[str, str] | None:
    """The figure at word `at`, and the first letter of its unit."""
    low = reading.words[at].low.replace(",", "").replace("_", "")
    figure = low.rstrip("abcdefghijklmnopqrstuvwxyz")
    if not figure or not all(c in _NUMERALS or c == "." for c in figure):
        return None
    unit = low[len(figure) :]
    if not unit and not reading.words[at].closes and at + 1 < len(reading.words):
        unit = reading.words[at + 1].low
    return figure, unit[:1]


def _gaps(tokens: Sequence[LeadWord], shared: AbstractSet[str]) -> list[_Gap]:
    """`tokens` cut at the first of each of `shared`."""
    out: list[_Gap] = []
    held, name = 0, False
    seen: set[str] = set()
    for word in tokens:
        if word.token not in shared:
            held += not word.light
            name = name or (word.name and not word.light)
        elif word.token not in seen:
            seen.add(word.token)
            out.append(_Gap(word.token, held, name))
            held, name = 0, False
    out.append(_Gap(None, held, name))
    return out


def _shared_at(tokens: Sequence[LeadWord], other: AbstractSet[str]) -> list[int]:
    return [
        i
        for i, word in enumerate(tokens)
        if word.token in other or _parts_in(word.token, other)
    ]


def tells_an_act(tokens: Sequence[LeadWord], other: AbstractSet[str]) -> bool:
    """Whether the lead of a date tells what someone did, and the subject it
    shares with `other` is what they did it to: a verb of its own stands
    before the last word they share ("we signed up for the fair on May 4")."""
    shared = _shared_at(tokens, other)
    return bool(shared) and any(
        word.verb for i, word in enumerate(tokens[: shared[-1]]) if i not in shared
    )


def one_claim(
    tokens: Sequence[LeadWord], other: AbstractSet[str], *, changes: bool
) -> bool:
    """Whether the lead of a date says no more than when its subject is: it
    shares a word with `other`, it tells no act (`tells_an_act`), and after
    the last word they share none follows that is not in `LIGHT_WORDS`
    ("launch checklist approved" beside "launch"). `changes` where the body
    holds a change cue, which its verbs then speak of."""
    shared = _shared_at(tokens, other)
    if not shared or (not changes and tells_an_act(tokens, other)):
        return False
    return all(
        word.listed or (changes and word.verb) for word in tokens[shared[-1] + 1 :]
    )


def _parts_in(token: str, other: AbstractSet[str]) -> bool:
    """Whether a joined word is written apart in the other body."""
    parts = token.split("-")
    return len(parts) > 1 and all(part in other for part in parts)
