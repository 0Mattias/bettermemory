"""Write-time supersession: does a new statement replace a stored one?

The integrity benchmark (`bench/integrity`, results in
`docs/eval-results.md`) measured the gap this module closes. On every
one of its 24 supersession topics the store served the superseded value
in the top five with nothing to tell it apart from the current one, the
same as a store with no memory model at all: `superseded_by` renders
only `supersedes` links a caller sets, and no write path set one. The
model reading the hits had two facts and no way to prefer either.

The fix is at write time, where the new statement and the stored one
are both in hand. `detect_supersession` compares a candidate body
against the active set and returns two lists:

- `supersedes`: stored memories the new body replaces. The caller sets
  a `supersedes` link from the new memory to each, which is exactly
  the edge `memory_search` already renders as `superseded_by` on the
  stale hit and on nothing else — the informative shape the benchmark
  scores (a field every hit carries distinguishes nothing).
- `conflicts`: stored memories the new body disagrees with when
  nothing in it says which side is current, or when it says that
  something changed and may mean another thing than the stored memory.
  The caller files the pair for `memory_conflicts`; the judgment stays
  with the model, as it does for the corpus scan in `conflicts`.

THE RULE. Three questions per stored memory, all lexical, all
deterministic — the project ships no models and this runs inside every
`memory_write`:

1. Same subject? The pairwise Jaccard the dedup gate computes
   (`search_dedup._pairwise_content_jaccard`) is at least `MIN_JACCARD`.
   Low on purpose: an update rarely restates its subject the way the
   original did ("Paging moved to Opsgenie" against "On-call pages are
   sent through PagerDuty"), so the bar is a floor and the evidence
   below carries the decision.
2. Different value? Each side carries a value-shaped token the other
   lacks: a number, a joined compound (`deploy-gateway`, `prod-hlx-1`),
   a proper noun, or on the new side the token that follows a change
   cue ("switched to **yarn**"). Mutual, like the numeric-divergence
   guard in `conflicts`: a one-sided extra is detail, not
   disagreement. A date, a time of day, a weekday, a path and a dotted
   name are one value each, however they are spelled, and a value a
   body gives up ("from March 3", "instead of 5432") is no value it
   holds (`change_reading`).
3. Same slot? Either the two values are kin — numerics of one shape
   (`8443` / `9443`, `3.11` / `3.13`) or compounds sharing half their
   parts (`runners-medium` / `runners-large`) — or each value's
   neighbourhood in its own body is present in the other body (the
   old value's context in the new body AND the new value's context in
   the old), with change-cue vocabulary excluded from that context
   because "moved" and "the previous" are what every update shares.

A new body that names the stored value as the one it gives up, with
another in its place, answers the last two itself ("moved from March 3
to March 17", "on port 6543, not 5432").

ONE SUBJECT. Two sentences built alike pass all three on a shape and
are about two things: "the cache host boreas listens on port 6379",
"the queue host cygnus listens on port 5672". So the pair has also to
share a word that is no value, date or cue, and the words that lead to
the two values must not name two things at one place
(`change_reading.two_subjects`), nor a part of the stored one's subject
("the search API rate limit", `part_of`), nor opposite sides of it
(`opposed`); a date has to be the claim and not
when something else happened (`one_claim`); and a number that opens
both bodies ("Run 17 found", "Run 18 found") is a name. A pair that
fails says nothing about either memory.

IN DOUBT BOTH STAY. A wrong link hides a true memory, and a missed one
leaves two standing. So a pair that passes with a
cue is a link only where nothing leaves room for two things
(`_surely_one`): both bodies say the same but for the value, or the new
one, which names the value it gives up, says who made the change as well.
"The gateway moved to port 9443 on staging" is reported against "the
gateway listens on port 8443", and "the gateway moved from port 8443 to
9443" against "the staging gateway listens on port 8443": a conflict with
its cue, which the write path turns into a mark on a memory that stays in
force (`write_settle.clear_report`). So is a change told with other words
on either side. The strongest pair in doubt does not stand in for a sure
one behind it.

A new body that carries a change cue (`CHANGE_CUES`: moved, switched,
renamed, raised, no longer, the previous, again, ...), or names the
value it gives up, passes, and is surely of the same thing supersedes
the stored memory. One that passes without a cue or such a value is a
conflict when the overlap is high
(`MIN_CONFLICT_JACCARD`) or the values are kin; below that it is two
statements about the same subject, which every store holds by the
hundred.

ONE CLAIM REPLACED. When several stored memories pass with a cue, the
new body links the one with the highest overlap, and any other only
when it carries that one's old value (the same claim stored twice).
The three questions are lexical floors: an update with a cue passes
them against another topic's update on a value that merely shares a
shape, so the strongest match is what the cue replaces and the rest
are not.

CLAIM-SIZED ONLY. A `supersedes` link says "prefer this record over
that one", which is only coherent between single claims. Both bodies
must be at most `MAX_CLAIM_TOKENS` content tokens and
`MAX_CLAIM_SENTENCES` sentences; a session record or a ruling is never
a candidate on either side, however many change cues it carries.

MEASURED. On 1,082 pairs of true facts, most of them easy to take for one
another, the rule replaces none; before `_surely_one` it replaced 62 of the
first 874. 511 of them it read only once it was written. Of 651 changed facts
it replaces 185 and reports 179 more, in doubt or without a cue. A value one
of the two names more closely ("the debug port is 9100" beside "listens on
port 8080") disagrees with nothing (`labelled_apart`). On the sealed corpus's
ingestion order it reports 27 of the 40 update statements against the
statement each replaces and links none, since each says more than its
value; it sets nothing on any distractor, hard negative, reversion that
agrees with its target, or cross-topic pair. `tests/test_supersession.py`
pins the corpus and the pairs. The misses are lexical by construction: an
update that restates its subject in other words. Where the rule is unsure
it says so and replaces nothing.

THE LEVER. Anything admitted through the write API can carry a change
cue, so a false statement that says a stored claim changed, in that
claim's words, can earn a `supersedes` link over the true one. The link
note names the cue and both values so the reader can judge, the event
log records every link the detector set, and the arrangement is still
the better trade: without it the false fact and the true one sit side
by side unsignaled, which the benchmark shows on every arm. No false
fact of the corpus earns it: each says more than the change.
`SECURITY.md` carries the consequence.
"""

from __future__ import annotations

import heapq
import math
import re
from collections.abc import Callable, Iterable, Iterator, Sequence
from collections.abc import Set as AbstractSet
from dataclasses import dataclass, field
from itertools import islice
from typing import Any, NamedTuple

from . import _caches
from . import change_reading as _change
from .models import Memory, snippet_for
from .search import (
    _STOPWORDS,
    _kebab_parts,
    _pairwise_content_jaccard,
    raw_content_tokens,
    tokenize,
)
from .search_dedup import similarity_bound

# Provenance stamp appended by the retired `consolidate --llm
# --from-transcript` propose_new writes. The stamp is system-manufactured
# boilerplate shared BY CONSTRUCTION between every fact distilled from
# the same transcript turn: two semantically DISTINCT facts citing one
# turn measure ~0.93 Jaccard stamped vs ~0.11 unstamped, above both the
# 0.75 manual dedup default and the 0.90 unattended threshold, so
# similarity over the stamped body tombstones a genuine fact. Stores
# migrated from v8 still carry stamped bodies, so every comparison path
# strips it the same way before comparing. Similarity/polarity input
# only: the report summaries and the persisted body keep the stamp.
# Greedy `.*` + DOTALL reach the final `)_` even when the excerpt
# contains parentheses or newlines.
_PROVENANCE_RE = re.compile(
    r"\n\n_\(consolidate --llm --from-transcript: .*\)_\s*$", re.S
)


def _strip_provenance(body: str) -> str:
    """Body with any trailing `--from-transcript` provenance stamp
    removed, the comparison view of a memory for the dedup passes.
    Unstamped bodies come back unchanged."""
    return _PROVENANCE_RE.sub("", body)


# Number-bearing tokens for the numeric-divergence guard. Length-capped
# at 16 so long opaque identifiers (ULIDs, full SHAs, JWT fragments)
# don't count: two bodies citing different record ids are referencing,
# not disagreeing. Short version/port/date/count shapes all pass:
# "5432", "3.27.0", "2026-07-20", "v2", "74f625d".
_NUMERIC_TOKEN_RE = re.compile(r"[a-z0-9][a-z0-9.\-_]*")
# The pattern above matches ASCII alone, so a token's digits are these.
_ASCII_DIGIT_RE = re.compile(r"[0-9]")


def _numeric_token_set(body: str) -> frozenset[str]:
    """The digit-bearing tokens of a provenance-stripped body,
    lowercased, trailing punctuation trimmed."""
    if _ASCII_DIGIT_RE.search(body) is None:
        return frozenset()
    out: set[str] = set()
    for tok in _NUMERIC_TOKEN_RE.findall(body.lower()):
        tok = tok.strip(".-_")
        if tok and len(tok) <= 16 and _ASCII_DIGIT_RE.search(tok) is not None:
            out.add(tok)
    return frozenset(out)


# Both bodies must be single claims; see the module docstring.
MAX_CLAIM_TOKENS = 80
MAX_CLAIM_SENTENCES = 5
# Question 1: a floor on subject overlap for any candidate at all.
MIN_JACCARD = 0.10
# Under this overlap a store holds many claims a new one could be about, so
# the words that lead to a new number or date must all be in the stored body.
SURE_JACCARD = 0.20
# A cue-less divergent pair is a conflict on overlap alone above this,
# or on value kinship above the lower floor.
MIN_CONFLICT_JACCARD = 0.30
MIN_CONFLICT_KIN_JACCARD = 0.15
# Question 3, context evidence: tokens either side of a value, and how
# many of them must appear in the other body.
CONTEXT_WIDTH = 3
MIN_CONTEXT_SHARED = 2
# Links set per write. A statement replacing more than a handful of
# stored claims is not a single-claim update.
MAX_LINKS_PER_WRITE = 5
# Matches in doubt (`_surely_one`) read before the rule gives up on finding
# the claim a body with a cue replaces.
MAX_DOUBTS = 64

# Change-of-state cues. The value maps each cue to whether the new value
# follows it directly ("adopted biome") or after a preposition ("moved
# to port 9443", "now run through release-gateway"). Present tense and
# participles both, because updates are written both ways. Kept to
# phrases whose reading is a transition; "new" and "old" alone are not
# here (the transient gate owns "the new" as a marker, and "old" is
# durable in "old-style").
CHANGE_CUES: dict[str, bool] = {
    "no longer": False,
    "cut over": False,
    "cuts over": False,
    "rolled back": False,
    "instead of": False,
    "used to": False,
    "the old": False,
    "the previous": False,
    "the former": False,
    "back on": False,
    "once more": False,
    "again": False,
    "now": False,
    "moved": False,
    "moves": False,
    "moving": False,
    "switched": False,
    "switches": False,
    "switching": False,
    "migrated": False,
    "migrates": False,
    "migrating": False,
    "replaced": False,
    "replaces": True,
    "replacing": True,
    "renamed": False,
    "renames": False,
    "changed": False,
    "changes": False,
    "upgraded": False,
    "upgrades": False,
    "downgraded": False,
    "raised": False,
    "lowered": False,
    "bumped": False,
    "adopted": True,
    "adopts": True,
    "retired": False,
    "decommissioned": False,
    "deprecated": False,
    "withdrawn": False,
    "reverted": False,
    "previously": False,
    "formerly": False,
    "postponed": False,
    "rescheduled": False,
    "delayed": False,
    "pushed back": False,
    "pushed out": False,
    "put off": False,
    "brought forward": False,
    "extended to": False,
    "extended until": False,
    "shifted": False,
    "increased": False,
    "decreased": False,
    "reduced": False,
    "went from": False,
    "slipped": False,
    "rebooked": False,
    "relocated": False,
    "repointed": False,
    "rebranded": False,
    "converted to": False,
    "updated to": False,
    "scaled to": False,
    "grown to": False,
    "grew to": False,
    "shrank to": False,
    "dropped to": False,
    "down to": False,
    "took over": False,
    "taken over": False,
    "takes over": False,
    "anymore": False,
    "any more": False,
    "from now on": False,
    "new date": False,
    "new time": False,
    "new deadline": False,
    "new due date": False,
    "extended the": False,
    "new day": False,
    "new address": False,
    "new number": False,
    "new price": False,
    "new rate": False,
    "new version": False,
    "cut to": False,
    "stopped": False,
    "any longer": False,
    "these days": False,
    "going forward": False,
    "from here on": False,
    "revised": False,
    "trimmed": False,
    "doubled": False,
    "halved": False,
    "rewritten": False,
    "goes up to": False,
    "gone up to": False,
    "went up to": False,
    "going up to": False,
    "goes down to": False,
    "gone down to": False,
    "went down to": False,
    "going down to": False,
}

_CUE_RE = re.compile(
    r"\b("
    + "|".join(re.escape(p) for p in sorted(CHANGE_CUES, key=len, reverse=True))
    + r")\b"
)
# Prepositions that introduce the new value after a cue.
_VALUE_PREPS = frozenset(
    {"to", "through", "on", "in", "at", "with", "by", "via", "into", "onto", "until"}
)
_WORD_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9.\-_/]*")
# A dot between two digits ("3.13", "2.4.0") is part of a version, not a
# sentence end.
_SENTENCE_RE = re.compile(r"(?:[!?\n]|(?<!\d)\.|\.(?!\d))+")
_CLAUSE_RE = re.compile(r"(?:[!?;:\n]|(?<!\d)\.|\.(?!\d))+")
_PROPER_NOUN_RE = re.compile(
    r"^(?:[A-Z][A-Za-z0-9]*[a-z][A-Za-z0-9]*|[A-Z]{2,}[A-Za-z0-9]*)$"
)
_INTEGER_RE = re.compile(r"\d+")
_DOTTED_RE = re.compile(r"\d+(?:\.\d+)+")

# Excluded from context evidence: the cue vocabulary plus the words
# that name the other side of a transition. Every update shares these,
# so they say nothing about which claim a value belongs to.
_CUE_TOKENS: frozenset[str] = frozenset(
    {tok for phrase in CHANGE_CUES for tok in tokenize(phrase)}
    | {"old", "previous", "new", "former", "prior", "legacy", "replacement", "again"}
)


#: `_CUE_TOKENS` less the nouns of a cue like "new rate", which name a thing
#: where no such cue stands ("the API rate limit").
_SAYS_CHANGE: frozenset[str] = frozenset(
    {t for p in CHANGE_CUES if not p.startswith("new ") for t in tokenize(p)}
    | {"old", "previous", "new", "former", "prior", "legacy"}
)
#: Cues that say something came once more, which alone replaces nothing.
_ONCE_MORE = frozenset({"again", "once more"})


@dataclass(frozen=True)
class SupersessionMatch:
    """One stored memory the new body replaces or disagrees with.

    `evidence` says which of question 3's tests carried it: `kin` (the
    values share a shape), `context` (each value's neighbourhood is in
    the other body), `stated` (the new body names the stored value as
    the one it gives up), or `similarity` (a cue-less pair filed on overlap
    alone). `cue` is the first change cue in the new body, or without one
    the word that gives the value up ("not", "from"). A conflict has one
    where the new body says that something changed and may mean another
    thing, else None. `new_value` / `old_value` are surface spellings from
    the two bodies, for the link note and the response.
    """

    memory_id: str
    outcome: str
    evidence: str
    cue: str | None
    new_value: str
    old_value: str
    similarity: float
    summary: str

    def note(self) -> str:
        """The link note: why this edge exists, for the reader of the
        `superseded_by` annotation and for a future curator."""
        return (
            f"set at write time: {self.cue!r} in this memory, "
            f"{self.new_value!r} against {self.old_value!r} ({self.evidence})"
        )

    def detector(self) -> str:
        """The `memory_conflicts` detector label for a filed pair: the
        corpus scan's own ``numeric`` when both values are numbers, so a
        port or version pair reads the same whichever path queued it,
        and ``value`` otherwise."""
        shapes = (
            _numeric_shape(self.new_value.lower()),
            _numeric_shape(self.old_value.lower()),
        )
        return "numeric" if all(shapes) else "value"


@dataclass(frozen=True)
class SupersessionReport:
    """What `detect_supersession` found. `eligible` is False when the new
    body is not claim-sized, in which case both lists are empty and the
    caller knows the detector declined rather than found nothing. `partly`
    is the write path's (`write_settle.cue_report`): the memories that say
    other things beside the value that changed. The detector leaves it
    empty."""

    eligible: bool
    supersedes: list[SupersessionMatch]
    conflicts: list[SupersessionMatch]
    partly: list[SupersessionMatch] = field(default_factory=list)


# ---------------------------------------------------------------------------
# Per-body features
# ---------------------------------------------------------------------------


def claim_sized(body: str) -> bool:
    """Single-claim shape: at most `MAX_CLAIM_TOKENS` content tokens and
    `MAX_CLAIM_SENTENCES` sentences (terminal punctuation or a line
    break). Semicolons and colons do not end a sentence here — a claim
    with two clauses is still one claim."""
    stripped = _strip_provenance(body)
    tokens = raw_content_tokens(stripped)
    sentences = [s for s in _SENTENCE_RE.split(stripped) if s.strip()]
    return 0 < len(tokens) <= MAX_CLAIM_TOKENS and len(sentences) <= MAX_CLAIM_SENTENCES


def change_cues(body: str) -> list[str]:
    """The change cues in `body`, in order of appearance, lower-cased."""
    return [m.group(1) for m in _CUE_RE.finditer(body.lower())]


#: Words `_word_tokens` keeps. The detector reads every word of every
#: record it reaches, and a store's records share most of their words:
#: at ten times the owner's store one detection asked for 50,000 words,
#: a few thousand of them distinct. A word's tokens depend on the word
#: alone, so the entry is exact. Emptied whole when full.
_WORD_TOKEN_ENTRIES = 65_536
_WORD_TOKENS: dict[str, tuple[str, ...]] = {}


@_caches.register
def clear_word_token_cache() -> None:
    """Drop every entry of `_word_tokens`' cache."""
    _WORD_TOKENS.clear()


def _word_tokens(word: str) -> tuple[str, ...]:
    """The content tokens of one word, in order: `tokenize(word)` less
    the stopwords, or the entry an earlier call built for the word."""
    found = _WORD_TOKENS.get(word)
    if found is None:
        found = tuple(t for t in tokenize(word) if t not in _STOPWORDS)
        if len(_WORD_TOKENS) >= _WORD_TOKEN_ENTRIES:
            _WORD_TOKENS.clear()
        _WORD_TOKENS[word] = found
    return found


def _first_content_token(word: str) -> str | None:
    tokens = _word_tokens(word)
    return tokens[0] if tokens else None


#: The words after a cue that can hold its value: a preposition within
#: three, and the three behind it.
_SLOT_WORDS = 6


def anchored_values(body: str) -> set[str]:
    """The token that fills the value slot after each change cue.

    For a cue that takes a preposition the slot is the first content
    token after the first of `_VALUE_PREPS` within three words of the
    cue ("moved to port **9443**" yields `port`; the number is caught by
    the shape rule, and `port` is exclusive to neither side). For a cue
    that takes a direct object it is the first content token after the
    cue. A cue with no slot in its clause yields nothing — "withdrawn
    after its queries proved too slow" names no value, and reading one
    off it is how a reversion that agrees with its target got linked
    in an earlier draft of this rule.
    """
    out: set[str] = set()
    low = body.lower()
    # Where the clause the last cue stands in ends. Kept, and only the words
    # a slot can take read, so a text of many cues costs one reading.
    end = -1
    for m in _CUE_RE.finditer(low):
        cue = m.group(1)
        if end < m.end():
            stop = _CLAUSE_RE.search(low, m.end())
            end = stop.start() if stop else len(low)
        found = islice(_WORD_RE.finditer(low, m.end(), end), _SLOT_WORDS)
        words = [w.group() for w in found]
        if CHANGE_CUES[cue]:
            candidates = words[:3]
        else:
            idx = next((i for i, w in enumerate(words[:3]) if w in _VALUE_PREPS), None)
            if idx is None:
                continue
            candidates = words[idx + 1 : idx + 4]
        for w in candidates:
            tok = _first_content_token(w)
            if tok:
                out.add(tok)
                break
    return out


def _proper_nouns(body: str) -> set[str]:
    """Tokens of capitalised words that are not clause-initial: product
    and service names (`Airflow`, `PagerDuty`), weekdays, acronyms. The
    first word of a clause is skipped because sentence case says
    nothing about it."""
    out: set[str] = set()
    for clause in _CLAUSE_RE.split(body):
        for word in clause.split()[1:]:
            bare = word.strip("(),'\"`")
            if _PROPER_NOUN_RE.match(bare):
                out.update(_word_tokens(bare))
    return out


def value_tokens(body: str, raw_tokens: AbstractSet[str]) -> set[str]:
    """Question 2's value-shaped tokens of a body: digit-bearing tokens
    (`_numeric_token_set`, length-capped so identifiers do
    not count), joined compounds, and proper nouns — each intersected
    with the body's own content tokens so a stopword never qualifies."""
    values = set(_numeric_token_set(body)) & raw_tokens
    values |= {t for t in raw_tokens if "-" in t and len(t) > 2}
    values |= _proper_nouns(body) & raw_tokens
    return values


def anchor_tokens(body: str, raw_tokens: AbstractSet[str]) -> set[str]:
    """The subset of `value_tokens` strong enough to anchor a reference
    on their own: numbers, proper nouns, and compounds that carry a digit
    or have three or more parts (`billing-db-green`, `prod-hlx-2`). A
    two-part compound without a digit is dropped because ordinary
    hyphenated English ("on-call", "read-only") has that shape. The
    durability gate's anchored "the new" exemption reads this; the
    supersession detector keeps the wider set because there a value has
    to diverge from and slot-match another one before it counts."""
    out: set[str] = set()
    for tok in value_tokens(body, raw_tokens):
        if any(c.isdigit() for c in tok) or "-" not in tok:
            out.add(tok)
        elif len(_kebab_parts(tok)) >= 3:
            out.add(tok)
    return out


def _numeric_shape(token: str) -> str | None:
    if _INTEGER_RE.fullmatch(token):
        return f"int:{len(token)}"
    if _DOTTED_RE.fullmatch(token):
        return f"dotted:{token.count('.')}"
    return None


def values_are_kin(a: str, b: str) -> bool:
    """Two different values that fill one slot by their own shape: two
    integers of the same width, two dotted numerics with the same
    number of components, or two joined compounds sharing at least half
    the shorter one's parts (`hlx-exports-prod` / `hlx-exports-v2`,
    `eu-west-1` / `eu-central-1`). One shared part out of three is not
    kinship: `prod-hlx-1` and `hlx-exports-v2` share `hlx` and name
    different things."""
    if a == b:
        return False
    shape_a, shape_b = _numeric_shape(a), _numeric_shape(b)
    if shape_a is not None or shape_b is not None:
        return shape_a is not None and shape_a == shape_b
    parts_a, parts_b = _kebab_parts(a), _kebab_parts(b)
    if len(parts_a) < 2 or len(parts_b) < 2:
        return False
    shared = {p for p in parts_a if p not in _STOPWORDS} & set(parts_b)
    return len(shared) >= math.ceil(0.5 * min(len(parts_a), len(parts_b)))


def _content_stream(body: str) -> list[str]:
    return [t for t in tokenize(body) if t not in _STOPWORDS]


def _context(stream: list[str], value: str) -> set[str]:
    """The content tokens within `CONTEXT_WIDTH` of every occurrence of
    `value` in a body's token stream, less the value itself and the
    change-cue vocabulary."""
    out: set[str] = set()
    for i, tok in enumerate(stream):
        if tok == value:
            out.update(stream[max(0, i - CONTEXT_WIDTH) : i])
            out.update(stream[i + 1 : i + 1 + CONTEXT_WIDTH])
    out.discard(value)
    return out - _CUE_TOKENS


def _surface_forms(body: str) -> dict[str, str]:
    """Token -> the first surface spelling that produced it, so a note
    can say `release-gateway` rather than the stemmed token."""
    out: dict[str, str] = {}
    for word in _WORD_RE.findall(body):
        tok = _first_content_token(word)
        if tok is not None:
            out.setdefault(tok, word.strip(".,;:()"))
    return out


def _surface_form(body: str, token: str) -> str | None:
    """`_surface_forms(body).get(token)`, read up to the first word that
    gives the token and no further."""
    for word in _WORD_RE.findall(body):
        if _first_content_token(word) == token:
            return str(word).strip(".,;:()")
    return None


# ---------------------------------------------------------------------------
# The detector
# ---------------------------------------------------------------------------


def _one_claim_replaced(matches: list[SupersessionMatch]) -> list[SupersessionMatch]:
    """The strongest match, plus each other match whose old value is the
    strongest one's. A claim with a change cue replaces one stored value;
    a second stored memory is the same claim only when it carries that
    value too. The rest pass the three questions on a floor-level overlap
    and a value that merely shares a shape (two 2-digit numbers, two
    compounds sharing a part), which is how an update earned links to
    other topics' updates. `matches` arrive ordered by similarity."""
    if not matches:
        return matches
    replaced = matches[0].old_value.lower()
    return [matches[0]] + [m for m in matches[1:] if m.old_value.lower() == replaced]


class _Old(NamedTuple):
    """One stored record as the detector reads it: the raw content tokens
    of its provenance-stripped, claim-sized body, and that body, read when
    the rule first needs it (None for a record that has gone since)."""

    id: str
    raw: AbstractSet[str]
    body: Callable[[], str | None]


def _held(body: str) -> Callable[[], str | None]:
    """A body already in hand, as `_Old.body` takes it."""
    return lambda: body


def _stored(store: Any, record_id: str) -> Callable[[], str | None]:
    """An active record's body, read from `store` when asked for."""
    return lambda: store.bodies_of([record_id]).get(record_id)


def _claims_among(existing: Iterable[Memory], skip: AbstractSet[str]) -> Iterator[_Old]:
    """The claim-sized records of `existing`, less the ids in `skip`."""
    for memory in existing:
        if memory.id in skip:
            continue
        old_body = _strip_provenance(memory.body)
        if not claim_sized(old_body):
            continue
        yield _Old(memory.id, raw_content_tokens(old_body), _held(old_body))


def detect_supersession(
    new_body: str,
    existing: Iterable[Memory],
    *,
    exclude_ids: Iterable[str] = (),
) -> SupersessionReport:
    """Compare `new_body` against `existing` (the active set) and report
    what it supersedes and what it conflicts with; see the module
    docstring for the rule. Pure: no store I/O, no clock.

    `exclude_ids` drops memories the caller has already ruled on (a
    target the writer declared explicitly). Matches are ordered by
    similarity, then id; `supersedes` keeps one replaced claim
    (`_one_claim_replaced`), and each list is capped at
    `MAX_LINKS_PER_WRITE`.
    """
    body = _strip_provenance(new_body)
    if not claim_sized(body):
        return SupersessionReport(eligible=False, supersedes=[], conflicts=[])
    return _detect(body, _claims_among(existing, set(exclude_ids)))


def _floor(body: str) -> float:
    """The lowest overlap at which a stored record can be reported. A body
    with a change cue, or one that gives a value up by name, can supersede
    from `MIN_JACCARD`; any other can only conflict, which takes
    `MIN_CONFLICT_KIN_JACCARD` at the least."""
    cues = change_cues(body)
    if cues or _change.read(body, _word_tokens, cues=()).gone:
        return MIN_JACCARD
    return min(MIN_CONFLICT_JACCARD, MIN_CONFLICT_KIN_JACCARD)


def detect_supersession_in(
    store: Any,
    new_body: str,
    *,
    exclude_ids: Iterable[str] = (),
) -> SupersessionReport:
    """`detect_supersession(new_body, store.load_all(), ...)`, reading only
    the records the rule can report. The store's digest (`store_digest`)
    names every claim-sized record that can reach the overlap floor and
    holds its tokens, so a record is scored before its body is read, and
    its body is read only when the rule gets to it; the rule itself runs
    in `_detect`, as it does for the full scan. A store whose digest is
    not available is scanned."""
    body = _strip_provenance(new_body)
    if not claim_sized(body):
        return SupersessionReport(eligible=False, supersedes=[], conflicts=[])
    skip = frozenset(exclude_ids)

    def compute() -> SupersessionReport | None:
        new_raw = raw_content_tokens(body)
        floor = _floor(body)
        shares = store.digest_shares(new_raw, removed=False, floor=floor, claims=True)
        if shares is None:
            return None
        return _rule(
            body,
            _best_first(store, new_raw, floor, [s for s in shares if s.id not in skip]),
        )

    report: SupersessionReport | None = store.digest_memo(
        ("supersession", new_body, skip), compute
    )
    if report is None:
        return detect_supersession(new_body, store.load_all(), exclude_ids=exclude_ids)
    return report


def reachable_ids(store: Any, new_body: str) -> list[str] | None:
    """The records `detect_supersession_in` scores for `new_body`, for a
    caller that leaves some of them out before the rule runs. None where
    the store has no digest to name them, empty for a body the rule does
    not read."""
    body = _strip_provenance(new_body)
    if not claim_sized(body):
        return []
    shares = store.digest_shares(
        raw_content_tokens(body),
        removed=False,
        floor=_floor(body),
        claims=True,
    )
    return None if shares is None else [share.id for share in shares]


#: Records `_best_first` scores at a time: one read of their tokens.
_SCORE_BATCH = 64


def _best_first(
    store: Any,
    new_raw: AbstractSet[str],
    floor: float,
    shares: Sequence[Any],
) -> Iterator[tuple[float, _Old]]:
    """The records of `shares` (`Store.digest_shares`) that score `floor`
    or more against `new_raw`, with their scores, in the order `_detect`
    reads them: by score rounded to four places, highest first, then id.

    A record's shared count bounds its score from above
    (`search_dedup.similarity_bound`). The records are scored in the order
    of that bound, a batch at a time, and a scored record is handed on
    once its rounded score is above the rounded bound of every record not
    yet scored: none of those can come before it. The rule stops reading
    once a list is full, and the records it never reached are never
    scored, nor are their tokens read. A stamped record's digest tokens
    are its whole body's, so its stripped body is read and tokenised here;
    there are few (the stamp is an 8.x one)."""
    n = len(new_raw)
    bounded = sorted(
        ((similarity_bound(s.shared, n, s.claim), s) for s in shares),
        key=lambda entry: -entry[0],
    )
    # A bound under the floor is a score under the floor.
    total = next(
        (i for i, entry in enumerate(bounded) if entry[0] < floor), len(bounded)
    )
    heap: list[tuple[float, str, float, _Old]] = []
    position = 0
    while position < total or heap:
        ceiling = round(bounded[position][0], 4) if position < total else -1.0
        while heap and -heap[0][0] > ceiling:
            _key, _id, similarity, old = heapq.heappop(heap)
            yield similarity, old
        if position >= total:
            continue
        chunk = [s for _bound, s in bounded[position : position + _SCORE_BATCH]]
        position += len(chunk)
        tokens = store.digest_tokens_of(s.id for s in chunk if not s.stamped)
        stamped = store.bodies_of(s.id for s in chunk if s.stamped)
        for s in chunk:
            if not s.stamped:
                raw = tokens.get(s.id)
                if raw is None:
                    continue
                old = _Old(s.id, raw, _stored(store, s.id))
            elif s.id in stamped:
                old_body = _strip_provenance(stamped[s.id])
                old = _Old(s.id, raw_content_tokens(old_body), _held(old_body))
            else:
                continue
            similarity = _pairwise_content_jaccard(new_raw, old.raw)
            if similarity >= floor:
                heapq.heappush(heap, (-round(similarity, 4), s.id, similarity, old))


def _detect(body: str, olds: Iterable[_Old]) -> SupersessionReport:
    """The rule, for a claim-sized, provenance-stripped `body` against the
    claim-sized records `olds`: every record is scored, and `_rule` reads
    them by score, then id."""
    new_raw = raw_content_tokens(body)
    floor = _floor(body)
    scored: list[tuple[float, str, float, _Old]] = []
    for old in olds:
        similarity = _pairwise_content_jaccard(new_raw, old.raw)
        if similarity >= floor:
            scored.append((-round(similarity, 4), old.id, similarity, old))
    scored.sort(key=lambda entry: (entry[0], entry[1]))
    return _rule(body, ((similarity, old) for _key, _id, similarity, old in scored))


class _Claim(NamedTuple):
    """A body as the rule compares it: its token stream, its value tokens
    less the ones in a date or time and the ones it gives up, and how it
    reads (`change_reading`)."""

    body: str
    raw: AbstractSet[str]
    stream: list[str]
    values: set[str]
    reading: _change.Reading


def _claim(body: str, raw: AbstractSet[str], *, anchored: bool) -> _Claim:
    reading = _change.read(body, _word_tokens, cues=change_cues(body))
    values = value_tokens(body, raw)
    if anchored:
        values |= anchored_values(body) & raw
    return _Claim(
        body,
        raw,
        _content_stream(body),
        values - reading.gone_tokens - reading.unit_tokens,
        reading,
    )


def given_up_tokens(body: str) -> frozenset[str]:
    """The tokens of the values `body` says are no longer so."""
    return _change.read(body, _word_tokens, cues=change_cues(body)).gone_tokens


def hold_other_values(body: str, other: str) -> bool:
    """Whether each of two bodies holds a value-shaped token (`value_tokens`)
    the other lacks, whatever the two are about."""
    ours, theirs = raw_content_tokens(body), raw_content_tokens(other)
    return bool(value_tokens(body, ours) - theirs) and bool(
        value_tokens(other, theirs) - ours
    )


class _Pair(NamedTuple):
    """Two values that fill one slot, as the two bodies spell them, what
    says so, and, where the new body names the old value as given up, the
    word that does and the place it stands. `dated` where the values are
    units (`change_reading.Unit`), and `at` where the two stand, if known."""

    new: str
    old: str
    evidence: str
    marker: str | None = None
    given_up_at: int | None = None
    dated: bool = False
    at: tuple[int, int] | None = None


def _stated(new: _Claim, old: _Claim) -> _Pair | None:
    """The value of `old` that `new` gives up by name, with the one it gives
    in its place: "moved from March 3 to March 17", "port 6543 instead of
    5432". None where `old` does not state the value given up."""
    kept = new.reading.kept_units()
    for unit, gone in new.reading.gone_units():
        held = next((u for u in old.reading.kept_units() if unit.same(u)), None)
        others = [u for u in kept if u.kind == unit.kind and not u.same(unit)]
        if held is None or not others:
            continue
        if not _change.tells_an_act(_lead(old, held.start), new.raw):
            near = min(others, key=lambda u: gone.distance(u.start))
            return _Pair(
                near.surface,
                unit.surface,
                "stated",
                gone.marker,
                gone.start,
                True,
                (near.start, held.start),
            )
    if not new.reading.gone:
        return None
    named = (
        new.reading.gone_tokens - new.reading.unit_tokens - old.reading.gone_tokens
    ) & old.raw
    if not named:
        return None
    words = new.reading.words
    # Tokens that can take the slot: new to the pair, and not given up.
    fresh = [
        (i, token)
        for i, word in enumerate(words)
        if new.reading.given_up(i) is None
        for token in word.tokens
        if token not in old.raw
        and token not in _CUE_TOKENS
        and token not in new.reading.unit_tokens
    ]
    for gone in new.reading.gone:
        if gone.loose and not all(
            token in _CUE_TOKENS or _change.said_in(token, old.raw)
            for word in words[gone.start : gone.end]
            for token in word.tokens
        ):
            continue  # "3 nodes" is not "Node 18", nor "main branch" a main repo.
        spelled = [
            (token, words[i].text)
            for i in range(gone.start, gone.end)
            if not any(u.start <= i < u.end for u in new.reading.units)
            for token in words[i].tokens
            if token in named
        ]
        named_there = {
            token
            for word in old.reading.words
            if word.text[:1] == word.low[:1]
            for token in word.tokens
        }
        shaped = [entry for entry in spelled if entry[0] in old.values]
        if not shaped and not gone.loose:
            continue
        for value, surface in shaped or spelled[-1:]:
            near_by = sorted(fresh, key=lambda entry: gone.distance(entry[0]))
            if surface[:1] != surface[:1].lower() and value in named_there:
                # "From Quarry" is no word of "the quarry exporter": a plain
                # word does not take the place of a name.
                near_by = [e for e in near_by if _change.shaped(words[e[0]])]
            found = next(
                (
                    e
                    for e in near_by
                    if values_are_kin(e[1], value)
                    or _counts_alike(new, old, e[1], value)
                ),
                None,
            ) or next(
                (
                    e
                    for e in near_by
                    if not shaped or _change.names_value(words, e[0], gone)
                ),
                None,
            )
            if found is not None:
                there = _where(old, value)
                return _Pair(
                    words[found[0]].text,
                    surface,
                    "stated",
                    gone.marker,
                    gone.start,
                    at=None if there is None else (found[0], there),
                )
    return None


def _dated(new: _Claim, old: _Claim, *, changes: bool) -> _Pair | None:
    """The one date, or the one time of day, each body states that the other
    does not, or the one path, dotted name or weekday. A date says when
    something else happened as often as it is the claim, so both leads have
    to say one thing of one subject (`change_reading.one_claim`)."""
    for kind in ("path", "dotted", "time", "date", "weekday"):
        ours = [u for u in new.reading.kept_units() if u.kind == kind]
        theirs = [u for u in old.reading.kept_units() if u.kind == kind]
        if any(a.same(b) for a in ours for b in theirs):
            continue
        if len(ours) != 1 or len(theirs) != 1:
            continue
        if not all(
            _change.one_claim(
                _lead(claim, unit.start),
                other.raw,
                changes=claim is new and changes,
            )
            for claim, unit, other in ((new, ours[0], old), (old, theirs[0], new))
        ):
            continue
        return _Pair(
            ours[0].surface,
            theirs[0].surface,
            "kin",
            dated=True,
            at=(ours[0].start, theirs[0].start),
        )
    return None


def _own_words(one: _Claim, other: _Claim) -> set[str]:
    """What `one` says that `other` does not, less values and cue words."""
    return {
        t
        for t in one.raw - other.raw
        if t not in one.values
        and t not in one.reading.unit_tokens
        and t not in one.reading.gone_tokens
        and t not in _CUE_TOKENS
    }


def _lead(claim: _Claim, at: int) -> list[_change.LeadWord]:
    return _change.lead(claim.reading, at, _CUE_TOKENS)


def _where(claim: _Claim, surface: str) -> int | None:
    """The first word that spells `surface`, or starts it."""
    first = surface.split()[0].rstrip(",")
    return next(
        (
            i
            for i, word in enumerate(claim.reading.words)
            if word.text == first or first.lower() in word.tokens
        ),
        None,
    )


def _one_subject(new: _Claim, old: _Claim, pair: _Pair, *, strict: bool) -> bool:
    """Whether the two bodies speak of one thing where the pair stands: they
    share a word that is no value, date, cue or label of the value, and
    their leads do not name two things (`change_reading.two_subjects`)."""
    family = (
        pair.evidence == "kin" and not pair.dated and _one_family(pair.new, pair.old)
    )
    at_new, at_old = pair.at or (_where(new, pair.new), _where(old, pair.old))
    if at_new is None or at_old is None:
        return True
    if family:
        return not _described_apart(new, old, at_new, at_old)
    gone = pair.given_up_at
    if (
        gone is not None
        and gone < at_new
        and not _change.one_clause(new.reading, gone, at_new)
    ):
        # "It is no longer Monday, the city moved us to Wednesday": the
        # clause that gives the value up has to be about it too, and is
        # enough where the other speaks of it.
        there = pair._replace(given_up_at=None)
        if not _one_subject_at(new, old, there, gone, at_old, strict=strict):
            return False
        if _change.speaks_back(new.reading, at_new):
            return True
    return _one_subject_at(new, old, pair, at_new, at_old, strict=strict)


def _one_subject_at(
    new: _Claim, old: _Claim, pair: _Pair, at_new: int, at_old: int, *, strict: bool
) -> bool:
    label: set[str] = set()
    if at_new and at_old:
        before = new.reading.words[at_new - 1], old.reading.words[at_old - 1]
        if before[0].low == before[1].low and before[0].text[:1] == before[0].low[:1]:
            label = set(before[0].tokens)
    starts, ends = _change.turns(new.reading, at_new)
    if (ends, starts) == _change.turns(old.reading, at_old) and starts != ends:
        # "Opens at 9" and "closes at 6" are both so.
        return False
    ours, theirs = _lead(new, at_new), _lead(old, at_old)
    # A value is no subject, but where a word of it is one too ("the wiki
    # moved from wiki.example.org").
    said = {word.token for word in (*ours, *theirs)}
    for claim, at in ((new, at_new), (old, at_old)):
        label.update(t for t in claim.reading.words[at].tokens if t not in said)
    shared = {
        t
        for t in new.raw & old.raw
        if t not in _CUE_TOKENS
        and t not in label
        and _INTEGER_RE.fullmatch(t) is None
        and t not in _change.TITLES
        and t not in new.reading.unit_tokens
    }
    if not shared:
        return False
    if (
        _change.opposed(new.reading, at_new, old.reading, at_old)
        or _change.of_two_things(new.reading, at_new, old.reading, at_old)
        or _change.part_of(new.reading, at_new, old.raw, _CUE_TOKENS)
        or _described_apart(new, old, at_new, at_old)
        or (pair.marker is None and _change.gives_up_elsewhere(new.reading, old.raw))
    ):
        return False
    return not _change.two_subjects(
        ours, theirs, strict=strict, stated=pair.marker is not None
    )


def _described_apart(new: _Claim, old: _Claim, at_new: int, at_old: int) -> bool:
    return _change.described_apart(
        new.reading, at_new, old.reading, at_old, (new.raw, old.raw), _CUE_TOKENS
    )


def _one_amount(new: _Claim, old: _Claim, pair: _Pair) -> bool:
    at_new, at_old = pair.at or (_where(new, pair.new), _where(old, pair.old))
    return (
        at_new is not None
        and at_old is not None
        and _change.one_amount(new.reading, at_new, old.reading, at_old)
    )


def _labelled_apart(new: _Claim, old: _Claim, pair: _Pair) -> bool:
    at_new, at_old = pair.at or (_where(new, pair.new), _where(old, pair.old))
    return (
        at_new is not None
        and at_old is not None
        and _change.labelled_apart(
            new.reading, at_new, old.reading, at_old, (new.raw, old.raw)
        )
    )


def _names_it(new: _Claim, old: _Claim, pair: _Pair) -> bool:
    """Whether what `new` says its value of, less the light words, is all in
    `old`: "the standup moved to 3pm" beside "the daily standup is at 9:30",
    and not "the website build was upgraded to Node 22" beside "production
    runs on Node 18". A value that is a word or a name says more of what it
    is about than a number does, and is let through."""
    if not (pair.dated or _numeric_shape(pair.new) or _numeric_shape(pair.old)):
        return True
    at = pair.at[0] if pair.at is not None else _where(new, pair.new)
    if at is None:
        return False
    return all(
        word.light or _change.said_in(word.token, old.raw) for word in _lead(new, at)
    )


def _span_of(claim: _Claim, surface: str, at: int | None) -> range:
    """The words of `claim` that spell the value `surface`, from word `at`
    where that is known."""
    start = _where(claim, surface) if at is None else at
    if start is None:
        return range(0)
    return range(start, start + len(surface.split()))


def _surely_one(new: _Claim, old: _Claim, pair: _Pair, cues: Sequence[str]) -> bool:
    """Whether the two bodies are of one thing, so that the new one can take
    the old one out of force: a wrong link hides a true memory, and a missed
    one leaves two standing. They are where both say the same but for the
    value; a new one that names the value it gives up may also say who made
    the change. Everything else leaves room for two things: "... for
    checkout" and "... for onboarding", "the gateway" and "the staging
    gateway", whichever of the two says more."""
    named = pair.evidence == "stated"
    if not old.reading.words:
        return False  # Too long to be read: it can say more.
    if _change.asks(new.body) or _change.turned(new.reading, old.reading):
        return False
    if not named and set(cues) <= _ONCE_MORE:
        return False  # "The build broke again" is one more time, and no change.
    at_new, at_old = pair.at or (None, None)
    value = _span_of(new, pair.new, at_new)
    ours = _change.own_words(new.reading, value, old.reading, old.raw, _SAYS_CHANGE)
    if ours.hedged or ours.said_of or (ours.words and not named):
        return False
    if _change.gives_up_another(new.reading, pair.given_up_at, old.raw):
        return False
    if not named and _change.names_what_changed(new.reading, value):
        return False
    if not pair.dated and _joined_apart(new, old, pair, value.start):
        return False
    if set(cues) == {"now"} and not named and not pair.new.isdigit():
        if value and _change.takes_another(new.reading, value.start):
            return False
    if not pair.dated and _change.reaches_further(new.reading, value):
        return False
    theirs = _change.own_words(
        old.reading,
        _span_of(old, pair.old, at_old),
        new.reading,
        new.raw,
        _SAYS_CHANGE,
    )
    return not (theirs.words or theirs.hedged)


def _joined_apart(new: _Claim, old: _Claim, pair: _Pair, at: int) -> bool:
    """Whether the new value is a joined name and can be one of another thing:
    it goes on from a joined name of the old body or is the start of one
    ("auth-proxy-init" beside "auth-proxy"), it is what the new body speaks of
    ("Order_events is partitioned by day"), or nothing but a part says that it
    takes the place of the old one ("billing-db", "orders-db")."""
    name = pair.new.lower()
    if "-" not in name and "_" not in name:
        return False
    if pair.evidence != "stated" and not _one_family(pair.new, pair.old):
        return True
    if _change.opens(new.reading, at, pair.marker):
        return True
    return any(
        ("-" in word.low or "_" in word.low)
        and word.low != name
        and (
            word.low.startswith((f"{name}-", f"{name}_"))
            or name.startswith((f"{word.low}-", f"{word.low}_"))
        )
        for word in old.reading.words
    )


def _one_family(a: str, b: str) -> bool:
    """Two names that differ in the last part alone and say themselves what
    they are about: three parts or more (`brn-hist-tnh01` / `brn-hist-tnh03`),
    or two whose last ones are numbered alike (`mmcfg-r219` / `mmcfg-r236`)."""
    parts_a, parts_b = list(_kebab_parts(a.lower())), list(_kebab_parts(b.lower()))
    if len(parts_a) != len(parts_b) or parts_a[:-1] != parts_b[:-1]:
        return False
    letters = parts_a[-1].rstrip("0123456789") if parts_a else ""
    numbered = parts_b[-1:] != [letters] and parts_a[-1:] != [letters]
    return len(parts_a) >= 3 or (
        len(parts_a) == 2
        and bool(letters)
        and numbered
        and letters == parts_b[-1].rstrip("0123456789")
    )


def _numbered(new: _Claim, old: _Claim, pair: _Pair) -> bool:
    """Whether the pair's numbers name what each body is about and are not
    what it says of it: "Run 17 found two leaks" and "Run 18 found one", and
    not "Gateway port: 9443 (was 8443)"."""
    if pair.marker in ("was", "were") or not all(
        _numeric_shape(value) for value in (pair.new, pair.old)
    ):
        return False
    return all(
        (at := _where(claim, surface)) is not None
        and _change.opens_with(claim.reading, at)
        for claim, surface in ((new, pair.new), (old, pair.old))
    )


def _rule(body: str, ordered: Iterable[tuple[float, _Old]]) -> SupersessionReport:
    """The rule, for a claim-sized, provenance-stripped `body` against
    scored records in their order (by score rounded to four places,
    highest first, then id).

    What a pair says depends on that record alone, and a list keeps its
    first `MAX_LINKS_PER_WRITE` matches in that order. So the rule reads the
    records as they come and stops once a list is full: what it would have
    found in the rest could not have been kept. It stops as well once
    `MAX_DOUBTS` records may be about another thing: one that says the same
    but for the value nearly always stands before them."""
    cues = change_cues(body)
    new = _claim(body, raw_content_tokens(body), anchored=bool(cues))
    new_surface = _surface_forms(body)

    supersedes: list[SupersessionMatch] = []
    conflicts: list[SupersessionMatch] = []
    doubtful: list[SupersessionMatch] = []
    doubts = 0
    replaced: str | None = None
    replaced_tokens: set[str] = set()
    for similarity, record in ordered:
        if not (new.reading.units or new.reading.gone or new.values - record.raw):
            continue
        if not replaced_tokens <= record.raw:
            continue  # It cannot carry the value the strongest match lost.
        stored = record.body()
        if stored is None:
            continue
        text: str = stored  # What `_match` reads, told to be no None.
        old = _claim(stored, record.raw, anchored=False)
        pair = _stated(new, old) or _dated(new, old, changes=bool(cues))
        if pair is None:
            pair = _slotted(new, old, new_surface)
        stated = pair is not None and pair.marker is not None
        if pair is None and not cues and similarity >= MIN_CONFLICT_JACCARD:
            pair = _apart(new, old, new_surface)
        if pair is None or not _one_subject(
            new, old, pair, strict=pair.dated or not (cues or stated)
        ):
            continue
        if similarity < SURE_JACCARD and not _names_it(new, old, pair):
            continue
        if pair.marker is None and _one_amount(new, old, pair):
            continue
        if _numbered(new, old, pair) and (not cues or _own_words(old, new)):
            continue
        if not (cues or stated) and _labelled_apart(new, old, pair):
            continue

        def _match(outcome: str, pair: _Pair) -> SupersessionMatch:
            cue = cues[0] if cues else pair.marker
            return SupersessionMatch(
                memory_id=record.id,
                outcome=outcome,
                evidence=pair.evidence,
                cue=cue,
                new_value=pair.new,
                old_value=pair.old,
                similarity=round(similarity, 4),
                summary=snippet_for(text, max_chars=100),
            )

        if cues or stated:
            # One replaced claim (`_one_claim_replaced`): the strongest
            # match, then each later one carrying its old value. One that may
            # be about another thing (`_surely_one`) is none of them.
            if not _surely_one(new, old, pair, cues):
                doubtful.append(_match("conflict", pair))
                doubts += 1
                if doubts >= MAX_DOUBTS:
                    break
                continue
            found = _match("supersedes", pair)
            if replaced is None:
                replaced = found.old_value.lower()
                replaced_tokens = {
                    t for t in _word_tokens(found.old_value) if t in record.raw
                }
            if found.old_value.lower() == replaced:
                supersedes.append(found)
                if len(supersedes) >= MAX_LINKS_PER_WRITE:
                    break
            continue
        if similarity >= MIN_CONFLICT_JACCARD or (
            pair.evidence == "kin" and similarity >= MIN_CONFLICT_KIN_JACCARD
        ):
            conflicts.append(_match("conflict", pair))
            if len(conflicts) >= MAX_LINKS_PER_WRITE:
                break

    if not supersedes:
        # The claim it replaces, if any, is among these: all stay in force
        # and the pairs are filed.
        replaced = doubtful[0].old_value.lower() if doubtful else None
    # What stays in force and has the value given up, or is more like the body
    # than the claim replaced, is filed beside a link too: a rule among them
    # has to be heard.
    least = supersedes[0].similarity if supersedes else math.inf
    unsure = [
        m for m in doubtful if m.old_value.lower() == replaced or m.similarity >= least
    ]
    conflicts = [*unsure, *conflicts][:MAX_LINKS_PER_WRITE]
    return SupersessionReport(eligible=True, supersedes=supersedes, conflicts=conflicts)


def _values_apart(new: _Claim, old: _Claim) -> tuple[set[str], set[str]]:
    """The value tokens each body has and the other does not state: one the
    other only gives up is not stated there."""
    return (
        new.values - (old.raw - old.reading.gone_tokens),
        old.values - (new.raw - new.reading.gone_tokens),
    )


def _slotted(new: _Claim, old: _Claim, new_surface: dict[str, str]) -> _Pair | None:
    """Question 3 over the value tokens: two of one shape, else two whose
    neighbourhoods are each in the other body."""
    ours, theirs = _values_apart(new, old)
    if not ours or not theirs:
        return None
    kin = sorted(
        (a, b)
        for a in ours
        for b in theirs
        if (values_are_kin(a, b) or _counts_alike(new, old, a, b))
        and not _counts_apart(new, old, a, b)
    )
    if kin:
        return _spelled(old, new_surface, *kin[0], "kin")
    if _dates_apart(new, old):
        return None  # The names are what the two are about.
    for b in sorted(theirs):
        if len(_context(old.stream, b) & new.raw) < MIN_CONTEXT_SHARED:
            continue
        for a in sorted(ours):
            if _counts_apart(new, old, a, b):
                continue
            if len(_context(new.stream, a) & old.raw) >= MIN_CONTEXT_SHARED:
                return _spelled(old, new_surface, a, b, "context")
    return None


def _dates_apart(new: _Claim, old: _Claim) -> bool:
    """Whether each body states a date or a time the other does not: "a table
    at Osteria Vento at 8:15" beside "Osteria Nove is for 7:30 PM"."""
    ours, theirs = new.reading.kept_units(), old.reading.kept_units()
    return any(
        a.kind == b.kind and a.kind in ("date", "time") and not a.same(b)
        for a in ours
        for b in theirs
    )


def _beside(claim: _Claim, token: str) -> AbstractSet[tuple[str, str]]:
    return claim.reading.beside.get(token, frozenset())


def _counts_alike(new: _Claim, old: _Claim, a: str, b: str) -> bool:
    """Two whole numbers of other widths that count one thing: the same word
    follows both ("9 seats" / "12 seats"), or the same currency sign or label
    stands before them ("$8" / "$11", "level 9" / "level 12")."""
    if not (_INTEGER_RE.fullmatch(a) and _INTEGER_RE.fullmatch(b)):
        return False
    return not _beside(new, a).isdisjoint(_beside(old, b))


def _counts_apart(new: _Claim, old: _Claim, a: str, b: str) -> bool:
    """A number and a word, or two whole numbers that count different things
    ("90 minutes" / "2 readings")."""
    whole = [_INTEGER_RE.fullmatch(value) is not None for value in (a, b)]
    if whole[0] != whole[1]:
        return _ASCII_DIGIT_RE.search(b if whole[0] else a) is None
    if not whole[0]:
        return False
    ours, theirs = _beside(new, a), _beside(old, b)
    return (
        ours.isdisjoint(theirs)
        and any(side == "after" for side, _ in ours)
        and any(side == "after" for side, _ in theirs)
    )


def _apart(new: _Claim, old: _Claim, new_surface: dict[str, str]) -> _Pair | None:
    """The first value of each side, for a pair filed on overlap alone."""
    ours, theirs = _values_apart(new, old)
    if not ours or not theirs:
        return None
    return _spelled(old, new_surface, min(ours), min(theirs), "similarity")


def _spelled(
    old: _Claim, new_surface: dict[str, str], a: str, b: str, evidence: str
) -> _Pair:
    surface = _surface_form(old.body, b)
    return _Pair(new_surface.get(a, a), b if surface is None else surface, evidence)


__all__ = [
    "CHANGE_CUES",
    "MAX_CLAIM_SENTENCES",
    "MAX_CLAIM_TOKENS",
    "MAX_LINKS_PER_WRITE",
    "MIN_CONFLICT_JACCARD",
    "MIN_JACCARD",
    "SupersessionMatch",
    "SupersessionReport",
    "anchor_tokens",
    "anchored_values",
    "change_cues",
    "claim_sized",
    "detect_supersession",
    "detect_supersession_in",
    "hold_other_values",
    "value_tokens",
    "values_are_kin",
]
