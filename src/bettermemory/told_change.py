"""Which stored memory a change told in free words may be about.

The cue code (`supersession`) replaces a memory only where the two say one
thing of two values. "We stopped using Sentry" names no value, and "Tom handed
the parser to Ana" says it in other words, so nothing was said of "We use
Sentry for error tracking" and "Tom owns the parser", and both sides stood as
current. This reads the first change a sentence tells: what it speaks of, what
it gives up, and where or for whom. It decides nothing. A memory it finds is
named to the writer, who sees whether the two are about one thing."""

from __future__ import annotations

import re
from collections.abc import Set as AbstractSet
from dataclasses import dataclass

from .change_reading import said_in
from .opposition import one_word
from .search import raw_content_tokens

__all__ = ["Told", "may_be_about", "read_change"]

#: What is given up stands right behind these. "Any more" is looked for as far
#: as a sentence goes: to the end of the text, each "don't use" of a long one
#: would read all that is left.
_GIVES_UP = (
    r"stopped (?:using |(?=\w+ing\b))|dropped (?:support for )?|no longer (?:\w+ (?:on |by |in |for )?)?|"
    r"gave up (?:on )?|got rid of |abandoned |removed |retired |replaced |left (?!of )|"
    r"(?:do|does|did)(?:n't| not) \w+ (?=[^.;]{0,300}\bany ?more\b)|"
    r"(?:moved|migrated|switched|changed|went)(?P<what>(?: [\w'-]+){0,4}?)"
    r" (?:away )?from "
)
#: What it speaks of is another one, or elsewhere, from here on.
_CHANGES = (
    r"(?:was |were |has been |have been |is |are |got )?(?:moved|renamed|rewritten|"
    r"ported|migrated|replaced|rebuilt|handed(?: over)?|transferred|relocated)"
    r"(?: over| back)? (?:to|by|in|with|as|into)\b|moved\b|switched to\b|"
    r"handed(?: over)?(?P<passed>(?: [\w'-]+){1,4}?)(?: over)? to\b|"
    r"(?P<over>(?:is|are) gone)\b"
)
#: "We have not dropped Loki" tells none.
_DENIED = re.compile(
    r"(?:\b(?:not|never|nobody|cannot)|n't)(?: \w+)? \Z", re.IGNORECASE
)
_TOLD = re.compile(rf"\b(?:(?P<gone>{_GIVES_UP})|(?P<turn>{_CHANGES}))", re.IGNORECASE)
_CLAUSE = re.compile(r"[,;:!?\n\u2013\u2014]|\.(?=\s|$)")
#: How far before a change the word that denies it is looked for.
_BEHIND = 40
#: Where the words for the thing given up end.
_ENDS = re.compile(
    r"\b(?:to|with|in|on|at|for|by|from|and|but|so|since|because|as|instead|now|"
    r"any ?more|when|while|after|before|until)\b",
    re.IGNORECASE,
)
#: Behind these stands which one it is, and not the new value.
_WHICH = re.compile(
    r"\b(?:in|on|for|at|of)\s+(?:the |our |my |all )?"
    r"((?:(?!\b(?:and|but|so|since|because)\b)[^,;:.!?])*)",
    re.IGNORECASE,
)
#: "Left HubSpot for Brevo": the "for" is the new value's.
_FOR_ANOTHER = ("left ", "replaced ")
#: Words of a change that say nothing of what changed.
_EMPTY = raw_content_tokens(
    "stopped using use uses used dropped support longer gave up got rid abandoned "
    "removed retired replaced left moved migrated switched changed went away renamed "
    "rewritten ported rebuilt handed over transferred relocated gone back now again "
    "here altogether entirely completely anymore more week month today yesterday "
    "since last year company team everything "
    "monday tuesday wednesday thursday friday saturday sunday"
)


@dataclass(frozen=True)
class Told:
    """The first change a text tells: what it says changed (`of`), the first
    `opens` words of it before the change, what is given up (`gone`), and the
    words that say which thing is meant (`which`), as content tokens."""

    of: frozenset[str]
    opens: int
    gone: frozenset[str]
    which: frozenset[str]


def _tokens(text: str) -> frozenset[str]:
    return frozenset(raw_content_tokens(text)) - _EMPTY


def read_change(body: str) -> Told | None:
    """The change `body` tells, or None. The clause it stands in is read, and
    one of its own words."""
    body = body.replace("\u2019", "'")
    told_at = (
        change
        for change in _TOLD.finditer(body)
        if not _DENIED.search(body[max(change.start() - _BEHIND, 0) : change.start()])
    )
    found = next(told_at, None)
    if found is None or body.rstrip().endswith("?"):
        return None
    before = _CLAUSE.split(body[: found.start()])[-1]
    behind = _CLAUSE.split(body[found.end() :], maxsplit=1)[0]
    gone, rest = "", behind
    if found["gone"] is not None:
        end = _ENDS.search(behind)
        gone = behind[: end.start()] if end else behind
        rest = behind[len(gone) :]
        if found["gone"].lower() in _FOR_ANOTHER:
            rest = ""
    elif found["over"] is not None:
        before, gone, rest = "", before, ""
    which = " ".join(_WHICH.findall(rest)) if gone else ""
    middle = found["what"] or found["passed"] or ""
    told = Told(
        _tokens(before) | _tokens(middle),
        len(_tokens(before)),
        _tokens(gone),
        _tokens(which),
    )
    return told if told.of or told.gone else None


def _held(tokens: AbstractSet[str], other: AbstractSet[str]) -> bool:
    return all(
        said_in(token, other) or any(one_word(token, o.rstrip("s")) for o in other)
        for token in tokens
    )


def may_be_about(told: Told, stored: str) -> bool:
    """Whether the change may be one of what `stored` says: it holds every
    word that says what changed. Where nothing is given up, what `stored`
    opens with has to be what changed."""
    raw = raw_content_tokens(stored)
    if not _held(told.of | told.which, raw):
        return False
    earlier = read_change(stored)
    if earlier is not None and earlier.gone & told.gone:
        return False  # It tells the same change.
    if told.gone:
        return _held(told.gone, raw)
    opening: list[str] = []
    for word in stored.split():
        opening += [t for t in raw_content_tokens(word) if t not in opening]
        if len(opening) >= told.opens:
            break
    return told.opens > 0 and _held(frozenset(opening[: told.opens]), told.of)
