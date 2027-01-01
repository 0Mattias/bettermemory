"""Whether two texts say opposite things about one subject (ENG-408).

The cue code (`supersession`) reads values: it sees that a port or a
version changed, and it reads single claims. It does not see that "Always
sign commits" and "Never sign commits" cannot both hold, nor a rule stated
in the middle of a long ruling. This reads clauses:

- two that share their content words and differ in polarity, one affirming
  what the other denies, are opposed. The polarity of a clause is the
  parity of the words that negate in it, so "no migration runs without a
  dry run" affirms the dry run. A denial in a further piece of the clause
  is not counted with the first one: "never push to main, not even for a
  hotfix" and "no deploys on Fridays, nobody is around to fix them" each
  deny once (`_read_clause`);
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
from dataclasses import dataclass
from functools import lru_cache

from .search import raw_content_tokens

__all__ = [
    "aligned",
    "denies_several",
    "one_word",
    "opposing_clause",
    "own_words",
    "statements",
]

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
#: An auxiliary with its "not", whose letters are no content word.
_CONTRACTED = re.compile(r"\b\w+n't\b", re.IGNORECASE)
#: Content words that say how strongly or when a clause holds, not what
#: about: sharing them is no shared subject.
_FORCE = raw_content_tokens(
    "never always not no none nobody nothing without cannot must should shall "
    "may will only ever longer stop stops stopped avoid avoids avoided forbid forbids "
    "forbidden ban bans banned blocked refuse refuses refused "
    "reject rejects rejected prohibited disallowed disable disabled allowed "
    "allow required require now again first rule ruling"
)
#: The two ways to say one exception: "only when Dana approves" and "never
#: unless Dana approves" agree, though one affirms and the other denies.
_ONLY = re.compile(r"\bonly\b", re.IGNORECASE)
_UNLESS = re.compile(r"\b(?:unless|until|except|without)\b", re.IGNORECASE)
#: An exception and what it holds: the denial in "unless nobody needs it" is
#: not one of the clause.
_EXCEPTION = re.compile(r"\b(?:unless|until|except)\b[^,]*", re.IGNORECASE)
#: Where a further piece of a clause can begin, and the openings of a clause
#: whose first comma ends none ("if the build is red, do not merge").
_PIECE = re.compile(
    r", | (?=(?:because|since|not even)\b|without exceptions?$"
    r"|(?:and|but|or) (?:never|not?|nobody|do not|don't)\b)",
    re.IGNORECASE,
)
_LEAD = re.compile(
    r"(?:if|when|while|once|unless|until|before|after|in|on|at|for|with|"
    r"without|during|from)\b",
    re.IGNORECASE,
)
#: A piece that only says the denial before it again.
_AGAIN = re.compile(
    r"not even\b|(?:(?:with )?no|without) exceptions?$|"
    r"(?:under|in) no (?:circumstances?|case)$",
    re.IGNORECASE,
)
#: How a piece opens that denies something further, and one that gives a
#: reason whatever stands before it.
_FURTHER = re.compile(
    r"(?:and|but|or|nor|never|not|no(?! one)|do not|don't)\b", re.IGNORECASE
)
#: A further piece that is a whole statement, and one that only names the other
#: of two ("tabs, not spaces, in Python files").
_ALONE = re.compile(
    r"(?:(?:and|but|or) )?(?:never|nobody|do not|don't) (?!(?:on|in|at|for|to|from|"
    r"with|by|via|over|when|while|if|during|before|after)\b)",
    re.IGNORECASE,
)
_ASIDE = re.compile(r"not\b", re.IGNORECASE)
_REASON = re.compile(r"(?:because|since)\b", re.IGNORECASE)
_WITHOUT = re.compile(r"\bwithout\b", re.IGNORECASE)
#: "without tests or without a review" lacks one or the other, once. Bounded,
#: since each "without" would read on to the end of the clause.
_WITHOUT_AGAIN = re.compile(
    r"(\bwithout\b[^,]{0,200}?(?:,|\band|\bor)(?:\s+(?:and|or))?\s+)without\b",
    re.IGNORECASE,
)
_CLAUSE = re.compile(r"(?:[!?;:\n]|(?<!\d)\.|\.(?!\d))+")
_SENTENCE = re.compile(r"(?<=[.!?])\s+|\n+")

_MONTHS: tuple[str, ...] = tuple(
    "jan feb mar apr may jun jul aug sep oct nov dec".split()
)
_DATE = (
    r"(?:\b(?P<month>jan(?:uary)?|feb(?:ruary)?|mar(?:ch)?|apr(?:il)?|may|june?|july?|"
    r"aug(?:ust)?|sept?(?:ember)?|oct(?:ober)?|nov(?:ember)?|dec(?:ember)?)\.? "
    r"(?P<day>\d{1,2})(?:st|nd|rd|th)?(?:,? \d{4})?\b"
    r"|\b\d{4}-(?P<number>\d{2}-\d{2})\b)"
    r"(?:(?:,| at|T)? ?\d{1,2}:\d{2}(?::\d{2})?(?: ?[ap]m\b)?)?"
)
_DATED = re.compile(rf"(?P<mark>[(\[,] ?)?(?P<since>\bsince )?{_DATE}", re.IGNORECASE)
#: How `_as_one_word` writes a date the sentence is about, and one it is not.
_DAY = re.compile(r"\bday\d{4}\b")
_SAID_ON = re.compile(r"\bsaidon\d{4}\b")
_WRITTEN = re.compile(rf"{_DAY.pattern}|{_SAID_ON.pattern}")
#: Words given as somebody's: three or more in quotes. A shorter quote is a
#: name for a thing, and so is one that the sentence goes on around.
_THREE_WORDS = r"[^\s\"\u201d]{1,40}\s{1,4}[^\s\"\u201d]{1,40}\s{1,4}[^\s\"\u201d]"
_QUOTE = re.compile(
    rf"[\"\u201c](?={_THREE_WORDS})[^\"\u201c\u201d\n]*[\"\u201d](?= *(?:[^\w ]|\Z))"
)
_LEADS = re.compile(
    r"(?:^|[.!?:;,(\[\"\u201d]|\b(?:said|wrote|asked|answered|replied|typed))\s*\Z",
    re.IGNORECASE | re.MULTILINE,
)
#: Who said them, where a colon or a comma leads to the quote: "Dana, on the
#: release:".
_WHEN_SAID = re.compile(
    rf"(?:\b(?:on|at|of|since|from|about) )?{_DATE}"
    rf"(?=[,:]? ?[\"\u201c]{_THREE_WORDS})",
    re.IGNORECASE,
)
_SAID_BY = re.compile(r"(?<![^.!?;\n])[^.!?;\n]*[:,] ?\x00")
_LEFTOVER = re.compile(r"(?<![\x00,;: ])[\x00,;: ]*\x00[\x00,;: ]*")

#: The share of the shorter clause's content words the other one holds, and
#: how many at least, for the two to be about one thing.
_SHARED = 0.75
_SHARED_WORDS = 2
#: How many words two clauses share before one other word in each reads as
#: two values of one thing.
_VALUE_WORDS = 3
#: How far before a quote the word that gives it as somebody's is looked for.
_SAID_WORD = 40
#: How long the first piece of a clause may be for its further ones to carry
#: its words: a body is up to a megabyte, and each would hold a copy.
_LEANS_ON = 500


def _limits(clause: str, other: str) -> bool:
    """Whether the two clauses state one exception, in the two ways or both
    with "unless" or its like, which "without" is ("never without a review",
    "not unless reviewed"). The one with "unless" has to deny besides:
    "without a review" alone is what "only after a review" rules out. Two
    that share an exception still have to agree on the rest: "never disable
    a test without an issue" and "disable a test without an issue" do not."""

    def denied(text: str) -> bool:
        words = [word.lower() for word in _NEGATES.findall(_NEUTRAL.sub(" ", text))]
        return _UNLESS.search(text) is not None and words != ["without"] * len(words)

    def rest(text: str) -> int:
        return (_denials(text) - len(_WITHOUT.findall(_EXCEPTION.sub(" ", text)))) % 2

    return bool(
        (_ONLY.search(clause) and denied(other))
        or (_ONLY.search(other) and denied(clause))
        or (denied(clause) and denied(other) and rest(clause) == rest(other))
    )


@dataclass(frozen=True)
class _Statement:
    """One statement of a text: its content words, less the ones that carry
    only force; those of them a statement about the same thing shares one of;
    whether it denies; its own text, and the sentence it stands in; and what
    it goes "without", so that a statement about that is not compared."""

    words: frozenset[str]
    key: frozenset[str]
    denies: bool
    text: str
    sentence: str
    lacks: frozenset[str] = frozenset()


def own_words(text: str) -> str:
    """`text` less the quotes that say who said it. A rule kept with the
    user's words for it states itself once and proves it with them, and two
    rules of one day, by one person, share both without being about one thing.
    A text that is nothing but a quote is what the quote says."""
    text = _WHEN_SAID.sub("", text)
    left = _LEFTOVER.sub(". ", _SAID_BY.sub("\x00", _QUOTE.sub(_unquoted, text)))
    said = any(len(_words(clause)) >= _SHARED_WORDS for clause in _CLAUSE.split(left))
    return left if said else text


def _unquoted(quote: re.Match[str]) -> str:
    """The mark of a quote that stands for itself: one a sentence is made
    with ("never write "all rights reserved" on the site") is what it says."""
    before = quote.string[max(quote.start() - _SAID_WORD, 0) : quote.start()]
    return "\x00" if _LEADS.search(before) else quote[0]


def _as_one_word(text: str) -> tuple[str, dict[str, str]]:
    """`text` with each date as one word, the same for one day however it is
    written, and what each stood for. "Never deploy on Dec 24" is about that
    day. One that stands beside the sentence, in brackets, behind a comma or a
    "since" or as the head of a line, says when the rule was given (`_SAID_ON`)."""
    days: dict[str, str] = {}

    def word(date: re.Match[str]) -> str:
        ends = text[date.end() : date.end() + 1]
        before = text[max(date.start() - 1, 0) : date.start()]
        heads = before in ("", "\n") and ends == ":"
        mark = date["mark"] or ""
        if date["month"]:
            month = _MONTHS.index(date["month"][:3].lower()) + 1
            day = f"{month:02}{int(date['day']):02}"
        else:
            day = date["number"].replace("-", "")
        aside = mark or date["since"] or heads or ends in (")", "]")
        day = f"saidon{day}" if aside else f"day{day}"
        days.setdefault(day, date[0][len(mark) :])
        return mark + day

    return _DATED.sub(word, text), days


@lru_cache(maxsize=64)
def statements(text: str) -> tuple[_Statement, ...]:
    """Each statement of `text` with two content words or more. Kept, since
    one body is compared with every rule."""
    text, days = _as_one_word(own_words(text.replace("\u2019", "'")))
    out: list[_Statement] = []
    for sentence in _SENTENCE.split(text):
        whole = _WRITTEN.sub(lambda day: days.get(day[0], day[0]), sentence.strip())
        for clause in _CLAUSE.split(sentence):
            said = _read_clause(clause, whole)
            out += [one for one in said if len(one.words) >= _SHARED_WORDS]
    return tuple(out)


def _words(text: str) -> frozenset[str]:
    text = _SAID_ON.sub(" ", _CONTRACTED.sub(" ", text))
    return frozenset(raw_content_tokens(text)) - _FORCE


def _denials(text: str) -> int:
    """How many words of `text` negate, those of an exception aside."""
    return len(_NEGATES.findall(_NEUTRAL.sub(" ", _EXCEPTION.sub(" ", text))))


def _read_clause(clause: str, sentence: str) -> Iterator[_Statement]:
    """The statements of one clause: the first, and one for each further
    piece that denies something besides it ("and never to a release
    branch"), which may lean on the first for its verb and so carries its
    words. After a denial, a piece that denies in any other way gives the
    reason, and says nothing here."""
    clause = _WITHOUT_AGAIN.sub(r"\1", " ".join(clause.split()))
    first, *rest = _PIECE.split(clause)
    if rest and _LEAD.match(first):
        first = f"{first}, {rest.pop(0)}"
    words, count = _words(first), _denials(first)
    further: list[str] = []
    reason = False
    for piece in rest:
        denials = _denials(piece)
        opens = _FURTHER.match(piece) is not None
        # "without a review" ends a list the first denial began.
        goes_on = denials == len(_WITHOUT.findall(piece))
        if len(words) < _SHARED_WORDS:
            # "No npm, no yarn in CI": the first says too little alone.
            count += 0 if opens and count % 2 else denials
            words |= _words(piece)
            first = f"{first}, {piece}"
        elif count and _AGAIN.match(piece):
            continue
        elif denials and _REASON.match(piece):
            reason = True
        elif goes_on or not (count or opens):
            aside = further and _ASIDE.match(further[-1]) and _LEAD.match(piece)
            if further and not reason and not aside:
                further[-1] = f"{further[-1]}, {piece}"
            elif not reason:
                count += denials
                words |= _words(piece)
                first = f"{first}, {piece}"
        elif opens:
            further.append(piece)
            reason = False
        else:
            reason = True
    if (at := _WITHOUT.search(first)) and not _denials(_WITHOUT.sub(" ", first)):
        # "Push to main without a review" says to push to main besides.
        does, lacks = _words(first[: at.start()]), _words(first[at.start() :])
        yield _Statement(does, does, False, first[: at.start()], sentence, lacks)
    yield _Statement(words, words, count % 2 == 1, first, sentence)
    if len(first) > _LEANS_ON:
        words, first = frozenset(), ""
    for piece in further:
        own = _words(piece)
        text = f"{first}, {piece}"
        denies = _denials(piece) % 2 == 1
        yield _Statement(words | own, own - words, denies, text, sentence)
        if len(own) >= _SHARED_WORDS and _ALONE.match(piece):
            # "Sign commits and never push to main" leans on nothing.
            yield _Statement(own, own, denies, piece, sentence)


def denies_several(text: str) -> bool:
    """Whether one clause of `text` denies something besides what it says
    first: "never commit secrets, never commit build output", "CI builds with
    Node 20, and never publish packages from a laptop". One that says what
    holds and what does not ("the infra folder, not the tools folder") says
    one: its denial has a single word of its own."""
    denied = False
    for statement in statements(text):
        if statement.key == statement.words:
            denied = statement.denies
        elif statement.denies and len(statement.key) >= (1 if denied else 2):
            return True
    return False


#: What a verb ends in, less a last "e" or "i" of its stem.
_FORMS = frozenset("ed ied en ten ing ying".split())
_STEM = 2


def one_word(word: str, other: str) -> bool:
    """Whether the two are one word in two forms that the stemmer leaves
    apart: "use" and "using", "skip" and "skipped". "Six" and "ten" are two."""
    short, long = sorted((word, other), key=len)
    stem = short[:-1] if short.endswith(("e", "i")) else short
    if len(stem) < _STEM or not long.startswith(stem):
        return False
    ending = long[len(stem) :]
    return ending in _FORMS or (ending[:1] == stem[-1] and ending[1:] in _FORMS)


def aligned(words: frozenset[str], other: frozenset[str]) -> frozenset[str]:
    """`words`, each that `other` holds in another form in that one."""
    return frozenset(
        next((held for held in other if one_word(word, held)), word)
        if word not in other
        else word
        for word in words
    )


def _opposed(one: _Statement, other: _Statement) -> bool | None:
    """Whether the two cannot both hold; None where they are not about one
    thing, or state one exception in the two ways."""
    theirs = aligned(other.words, one.words)
    both = one.words & theirs
    if one.key.isdisjoint(both) or aligned(other.key, one.words).isdisjoint(both):
        return None
    if one.lacks & other.key or other.lacks & one.key:
        return None
    shared = len(both)
    fewer = min(len(one.words), len(theirs))
    if shared < _SHARED_WORDS or shared < _SHARED * fewer:
        return None
    if one.denies == other.denies:
        # The same said on another day is no other value.
        return sum(not _DAY.match(word) for word in both) >= _VALUE_WORDS and all(
            sum(not _DAY.match(word) for word in words - both) == 1
            for words in (one.words, theirs)
        )
    return None if _limits(one.text, other.text) else True


def opposing_clause(text: str, stored: str) -> str | None:
    """The sentence of `stored` with a clause that a clause of `text` cannot
    hold beside: it denies what the other affirms, or says the same with one
    other word. None when no two are opposed. A clause both texts hold with
    one polarity settles that subject: a text that repeats a rule and adds
    an exception is not its opposite, nor is one that repeats what the rule
    says of a second value."""
    ours = statements(text)
    theirs = statements(stored) if ours else ()
    for one in ours:
        read = [(other, _opposed(one, other)) for other in theirs]
        if any(opposed is False for _other, opposed in read):
            continue
        for other, opposed in read:
            if opposed and not (
                one.denies == other.denies
                and any(_opposed(also, other) is False for also in ours)
            ):
                return other.sentence
    return None
