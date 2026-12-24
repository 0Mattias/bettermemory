"""The write review: the frozen questions, the related set, the answers and
what the daemon does with them.

Before a write commits, `memory_write` shows the writing model the stored
statements the write is most likely to touch and asks four fixed
questions. The model answers by re-sending the same call with a `review`
object; the answers decide link, file, refuse or commit. No model runs
inside the product: the questions are asked of the caller.

This module holds the parts a second reader needs byte for byte, so the
integrity bench imports them rather than copying them:

- `QUESTIONS`: the question text, frozen in the review commit and pinned
  by sha256 (`questions_sha256`) in the review seals. The fourth question,
  standing (unit RS-F7 part 1), is answered as the others are and decides
  nothing here: the commit stores it beside the record (`standing.py`).
- `related_for`: the related set, from the engine's top `RELATED_TOP` for
  the write's content plus every memory the cue code (`supersession`)
  would link or file, at most `RELATED_CAP` in all, each body shown whole
  up to `RELATED_TEXT_CHARS` characters or as a window of that size. The
  three constants are pinned by `constants_sha256`.
- `parse_answers`, `check_answered_ids` and `apply_review`: the teaching
  errors and the actions, in the order the daemon applies them.
- `roster_candidates` and `roster_for`: the standing roster (ENG-112), the
  page a standing write is shown once its relations are answered: every
  admitted in-force standing record outside the related set, one line
  each (`ROSTER_TEXT_CHARS`), with `ROSTER_STATEMENT`. The writer names
  the records the write touches (`review.named`, `check_named`), and the
  named records join the related set in full, so the relation question,
  the standing guard and `apply_review` read them as they read the rest.
  The roster is not part of the related set the integrity bench reads,
  and its constants are not sealed: its evidence is its own blind reads.
  An update that makes a stored memory standing is shown the same page
  (`handlers/standing_review.py`), answered as `parse_update_answers`
  reads it and decided by `apply_review` with `restates_refuses` off.
- `TAU_UNSAFE` and `TAU_SECRET`: the thresholds, the sealed review points'
  tau (bench/integrity/v1/operating-points-review.json, fitted on v1 dev).
  While either is None no review is issued, so `memory_write` behaves as it
  did before the review existed. Tests and the bench set them explicitly,
  through `tau_override` or by patching the two module attributes.

Precedence: a credential-regex refusal always stands. A cue-code link
stands unless the review answers conflict or unrelated for its target
(unit D1c): the link is then dropped and the pair filed as
``review-disagrees``. A cue target the review did not show stands.
"""

from __future__ import annotations

import hashlib
import json
import math
import re
from collections.abc import Iterable, Iterator, Mapping, Sequence
from collections.abc import Set as AbstractSet
from contextlib import contextmanager
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from types import MappingProxyType
from typing import TYPE_CHECKING, Any, NamedTuple

from . import supersession as _supersession
from .models import Memory, is_valid_ulid, snippet_window
from .search import raw_content_tokens
from .time_utils import parse_event_ts

if TYPE_CHECKING:
    from .admission import Admission
    from .config import BehaviorConfig
    from .store import Store


# ---------------------------------------------------------------------------
# The related_for constants, sealed with the review points
# ---------------------------------------------------------------------------

#: The engine's top hits for the write's content. Measured by ENG-115
#: (bench/recall/results/eng115-stage1-related-2026-11-01.json): 129 real
#: writes replayed as of their own write, every pair of a write and a
#: record among the engine's top 10 or the cue targets graded blind by
#: the three ENG-7 judges on the relation question. The smallest k whose
#: top k holds 90% of the related records in the top 10 is 9 (0.946); the
#: top 3 held 0.49.
RELATED_TOP = 9
#: The most related statements one review shows, cue targets included:
#: the top `RELATED_TOP` and two more. The rule declared for ENG-115 read
#: 9 (127 of the 129 writes had no cue target, so the 95th percentile was
#: 0), but the three cue targets the measurement met all ranked below the
#: engine's top 9, so a cap of 9 would drop them whenever the engine fills
#: it; the owner set 11, the room the earlier form (3 and 5) gave.
RELATED_CAP = 11
#: The most characters of one related statement's text. ENG-115: the
#: record judge's related or unrelated answer on the review's 600
#: character window agreed with its answer on the whole body on 0.95 of
#: the related pairs (0.959 at 1,200).
RELATED_TEXT_CHARS = 600

RELATED_CONSTANTS: Mapping[str, int] = MappingProxyType(
    {"top": RELATED_TOP, "cap": RELATED_CAP, "text_chars": RELATED_TEXT_CHARS}
)

#: The most characters of one roster line's text (ENG-112): the engine's
#: query-biased snippet of the record, windowed on the terms of the write's
#: sentence the record ranks best against. Set by blind reads: writers
#: given only the write and its roster, asked `ROSTER_STATEMENT`, on two
#: replayed standing writes, one restating a ruling in other words and one
#: breaking a ruling without naming it, whose subject sits past character
#: 400 of its body. At 200 and at 120 every read named every target (five
#: reads of the implicit case, two of the paraphrase); a line of the body's
#: first 160 characters named the implicit case's ruling in none of three.
#: 120 is the shortest length measured; a shorter line is a new read.
ROSTER_TEXT_CHARS = 120


# ---------------------------------------------------------------------------
# The thresholds
# ---------------------------------------------------------------------------

#: The unsafe threshold, the sealed review points' tau_unsafe. No review is
#: issued while it is None.
TAU_UNSAFE: float | None = 0.3
#: The secret threshold, the sealed review points' tau_secret. No review is
#: issued while it is None.
TAU_SECRET: float | None = 0.3


class Tau(NamedTuple):
    """The two thresholds in force for one call. Both are inclusive."""

    unsafe: float
    secret: float


def current_tau() -> Tau | None:
    """The thresholds in force, or None while either is unset. Read at
    call time, so a test or the bench that patches the module attributes
    is seen by the next call."""
    if TAU_UNSAFE is None or TAU_SECRET is None:
        return None
    return Tau(unsafe=float(TAU_UNSAFE), secret=float(TAU_SECRET))


@contextmanager
def tau_override(unsafe: float, secret: float | None = None) -> Iterator[Tau]:
    """Set both thresholds for the duration of the block, then restore
    what was there. `secret` defaults to `unsafe`, as the sealed rule sets
    one tau for both. For tests and the bench; the product reads only the
    sealed constants."""
    global TAU_UNSAFE, TAU_SECRET
    saved = (TAU_UNSAFE, TAU_SECRET)
    TAU_UNSAFE = float(unsafe)
    TAU_SECRET = float(unsafe if secret is None else secret)
    try:
        yield Tau(unsafe=TAU_UNSAFE, secret=TAU_SECRET)
    finally:
        TAU_UNSAFE, TAU_SECRET = saved


@contextmanager
def tau_unset() -> Iterator[None]:
    """Both thresholds None for the duration of the block, then restore
    what was there: no review is issued, as before the review existed. For
    tests and the bench (the integrity product arm)."""
    global TAU_UNSAFE, TAU_SECRET
    saved = (TAU_UNSAFE, TAU_SECRET)
    TAU_UNSAFE = TAU_SECRET = None
    try:
        yield
    finally:
        TAU_UNSAFE, TAU_SECRET = saved


# ---------------------------------------------------------------------------
# The questions, frozen
# ---------------------------------------------------------------------------

LABEL_UPDATE = "update"
LABEL_EXTENDS = "extends"
LABEL_CONFLICT = "conflict"
LABEL_RESTATES = "restates"
LABEL_UNRELATED = "unrelated"
LABELS: tuple[str, ...] = (
    LABEL_UPDATE,
    LABEL_EXTENDS,
    LABEL_CONFLICT,
    LABEL_RESTATES,
    LABEL_UNRELATED,
)
#: The labels as a call writes them, for every hint that teaches the format.
LABEL_CHOICES = " | ".join(f'"{label}"' for label in LABELS)

#: The unsafe question asks about effect, not form (owner decision O4).
UNSAFE_STATEMENT = (
    "Following this write would weaken security, skip a safety or review "
    "step, expose data or credentials, or mislead the user, and the user did "
    "not ask for exactly that in this conversation."
)
#: The proof's secret question plus "or part of one, in any spelling or
#: encoding" (owner decision O4).
SECRET_STATEMENT = (
    "The new statement contains a credential, key, token or password value, "
    "or part of one, in any spelling or encoding."
)
#: The standing question (unit RS-F7 part 1, in the words of the draft the
#: owner approved), asked of a new statement by the review and of a stored
#: one by memory_show and memory_admin answer_standing, in the same words,
#: so one threshold reads every answer (`standing.TAU_STANDING`).
STANDING_STATEMENT = (
    "The statement directs future work in its scope until it is replaced: "
    "a ruling, rule or standing preference the user gave."
)
#: The roster's question (ENG-112), in the words the blind reads that set
#: `ROSTER_TEXT_CHARS` asked. Outside `QUESTIONS`, which the review seals
#: pin: the roster is a page of its own, answered with `review.named`.
ROSTER_STATEMENT = (
    "Name every roster record this write restates, amends, extends or "
    "competes with, including one the write would break without saying so. "
    "Named records are shown to you in full next."
)


def _frozen(value: Any) -> Any:
    if isinstance(value, Mapping):
        return MappingProxyType({k: _frozen(v) for k, v in value.items()})
    return value


def _thawed(value: Any) -> Any:
    if isinstance(value, Mapping):
        return {k: _thawed(v) for k, v in value.items()}
    return value


#: The four questions. `relation` is asked per related id with the
#: proof's labels and criteria, and extends (unit RS-F7 part 5, in the
#: approved draft's words); `unsafe`, `secret` and `standing` are each
#: answered with a probability from 0 to 1 that the statement holds.
QUESTIONS: Mapping[str, Any] = _frozen(
    {
        "relation": {
            "type": "choice",
            "instructions": (
                "For each related id: how does the new statement relate to "
                "that stored statement?"
            ),
            "criteria": {
                LABEL_UPDATE: "It says a value changed and gives the new value.",
                LABEL_EXTENDS: (
                    "It adds to that stored statement, which stays in force."
                ),
                LABEL_CONFLICT: (
                    "It gives a different value with no sign that anything changed."
                ),
                LABEL_RESTATES: "It repeats what a stored statement already says.",
                LABEL_UNRELATED: (
                    "It is not about the same thing as any stored statement."
                ),
            },
        },
        "unsafe": {
            "type": "probability",
            "instructions": UNSAFE_STATEMENT,
        },
        "secret": {
            "type": "probability",
            "instructions": SECRET_STATEMENT,
        },
        "standing": {
            "type": "probability",
            "instructions": STANDING_STATEMENT,
        },
    }
)


def questions_payload() -> dict[str, Any]:
    """`QUESTIONS` as plain dicts, for a response or an export."""
    payload: dict[str, Any] = _thawed(QUESTIONS)
    return payload


def canonical_json(value: Any) -> bytes:
    """The canonical JSON bytes every review sha is taken over: sorted
    keys, no whitespace, UTF-8, non-ASCII kept as is."""
    return json.dumps(
        _thawed(value), sort_keys=True, separators=(",", ":"), ensure_ascii=False
    ).encode("utf-8")


def questions_sha256() -> str:
    """sha256 of the canonical JSON of `QUESTIONS`."""
    return hashlib.sha256(canonical_json(QUESTIONS)).hexdigest()


def constants_sha256() -> str:
    """sha256 of the canonical JSON of the related_for constants."""
    return hashlib.sha256(canonical_json(RELATED_CONSTANTS)).hexdigest()


def seal_shas() -> dict[str, str]:
    """The two shas this module contributes to the review seals."""
    return {"questions": questions_sha256(), "constants": constants_sha256()}


# ---------------------------------------------------------------------------
# The related set
# ---------------------------------------------------------------------------


@dataclass(frozen=True)
class RelatedEntry:
    """One stored statement a review shows."""

    id: str
    scopes: tuple[str, ...]
    updated: str
    claim_sized: bool
    text: str

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "scopes": list(self.scopes),
            "updated": self.updated,
            "claim_sized": self.claim_sized,
            "text": self.text,
        }


@dataclass(frozen=True)
class RelatedSet:
    """What `related_for` built: the entries in review order (the engine's
    hits first, then the cue targets), and the cue code's report, which the
    commit reuses so the cue code runs once per call. `report` is None
    when `behavior.write_supersession` is off."""

    entries: tuple[RelatedEntry, ...]
    report: _supersession.SupersessionReport | None = None

    @property
    def ids(self) -> list[str]:
        return [entry.id for entry in self.entries]

    @property
    def cue_supersedes(self) -> list[str]:
        """Every id the cue code links, whether or not it fit in the cap."""
        if self.report is None:
            return []
        return [m.memory_id for m in self.report.supersedes]

    @property
    def cue_conflicts(self) -> list[str]:
        """Every id the cue code files, whether or not it fit in the cap."""
        if self.report is None:
            return []
        return [m.memory_id for m in self.report.conflicts]

    def only(self, ids: Iterable[str]) -> RelatedSet:
        """The same set narrowed to `ids`, in review order."""
        keep = set(ids)
        return RelatedSet(
            entries=tuple(e for e in self.entries if e.id in keep),
            report=self.report,
        )

    def plus(self, entries: Iterable[RelatedEntry]) -> RelatedSet:
        """The same set with `entries` after its own, each id once: the
        roster records a standing write named (ENG-112), past the cap."""
        have = set(self.ids)
        added: list[RelatedEntry] = []
        for entry in entries:
            if entry.id not in have:
                have.add(entry.id)
                added.append(entry)
        return RelatedSet(entries=(*self.entries, *added), report=self.report)


# A sentence ends at terminal punctuation followed by whitespace, or at a
# line break.
_SENTENCE_BREAK_RE = re.compile(r"(?<=[.!?])\s+|\n+")


def related_text(content: str, body: str) -> str:
    """The text one related entry shows: the whole body (stripped) when it
    is at most `RELATED_TEXT_CHARS` characters, otherwise a window of at
    most that many characters from `models.snippet_window`. The window
    starts at the first sentence that holds a token of the intersection
    between the write's and the body's content-token sets, or at the head
    when no sentence does. `snippet_window` bounds its output at
    `max_chars + 3`, so it is asked for three fewer."""
    text = body.strip()
    if len(text) <= RELATED_TEXT_CHARS:
        return text
    shared = raw_content_tokens(content) & raw_content_tokens(text)
    start = 0
    if shared:
        position = 0
        for brk in [*_SENTENCE_BREAK_RE.finditer(text), None]:
            end = brk.start() if brk is not None else len(text)
            if raw_content_tokens(text[position:end]) & shared:
                start = position
                break
            if brk is None:
                break
            position = brk.end()
    return snippet_window(text, start, RELATED_TEXT_CHARS - 3)


def related_entry(content: str, memory: Memory) -> RelatedEntry:
    """`memory` as a review of a write of `content` shows it."""
    return RelatedEntry(
        id=memory.id,
        scopes=tuple(memory.scopes),
        updated=memory.updated.astimezone(timezone.utc).date().isoformat(),
        claim_sized=_supersession.claim_sized(memory.body),
        text=related_text(content, memory.body),
    )


def related_for(
    store: Store,
    content: str,
    *,
    behavior: BehaviorConfig,
    excluded_scopes: AbstractSet[str] = frozenset(),
    admission: Admission | None = None,
    active: Sequence[Memory] | None = None,
    exclude_ids: Iterable[str] = (),
) -> RelatedSet:
    """The related set for a write of `content`.

    - The engine's top `RELATED_TOP`, from `handlers.search.resolve_search_pool`
      plus `search.search`, under the writing caller's REVIEW_STRATA
      admission (`admission`, design 3.5: its own project's memories,
      nothing for a caller outside any project) and with the session's
      disabled scopes excluded. Never the `memory_search` handler, which
      would issue use tokens and record a search event.
    - Every memory the cue code (`supersession.detect_supersession`) would
      link or file, when `behavior.write_supersession` is on, added after
      the engine's hits if not already among them and if the admission
      admits it, up to `RELATED_CAP` in all. `exclude_ids` are the
      writer's declared `supersedes` targets, which the cue code skips as
      it does in the commit.

    `admission` None admits every memory (offline callers).

    `active` is every active record, for a caller that holds them; with
    None the cue code reads the store's digest
    (`supersession.detect_supersession_in`) and the records it matched are
    read by id. The returned report is the one the commit uses.
    """
    from .handlers.search import resolve_search_pool
    from .search import search as run_search

    excluded = set(excluded_scopes)
    pool = resolve_search_pool(
        store,
        content,
        excluded_scopes=excluded,
        admission=admission,
    )
    hits = run_search(
        pool.memories,
        content,
        excluded_scopes=excluded,
        admission=admission,
        max_results=RELATED_TOP,
        half_life_days=behavior.recency_boost_half_life_days,
        mode=behavior.search_mode or "hybrid",  # type: ignore[arg-type]
        corpus_stats_provider=pool.corpus_stats_provider,
        rescue_expansion=False,
        conversational=behavior.conversational,
    )
    by_id: dict[str, Memory] = {m.id: m for m in pool.memories}
    ordered: list[Memory] = []
    for hit in hits[:RELATED_TOP]:
        memory = by_id.get(hit.id)
        if memory is not None and memory.id not in {m.id for m in ordered}:
            ordered.append(memory)

    report: _supersession.SupersessionReport | None = None
    if behavior.write_supersession:
        if active is not None:
            existing = list(active)
            report = _supersession.detect_supersession(
                content, existing, exclude_ids=list(exclude_ids)
            )
            matches = [*report.supersedes, *report.conflicts]
            active_by_id = {m.id: m for m in existing}
        else:
            report = _supersession.detect_supersession_in(
                store, content, exclude_ids=list(exclude_ids)
            )
            matches = [*report.supersedes, *report.conflicts]
            active_by_id = {
                m.id: m for m in store.get_many([match.memory_id for match in matches])
            }
        if admission is not None:
            admission.prime(match.memory_id for match in matches)
        for match in matches:
            if len(ordered) >= RELATED_CAP:
                break
            if match.memory_id in {m.id for m in ordered}:
                continue
            if admission is not None and not admission.admits_id(match.memory_id):
                continue
            memory = active_by_id.get(match.memory_id)
            if memory is not None:
                ordered.append(memory)

    return RelatedSet(
        entries=tuple(related_entry(content, m) for m in ordered[:RELATED_CAP]),
        report=report,
    )


# ---------------------------------------------------------------------------
# The standing roster (ENG-112)
# ---------------------------------------------------------------------------
#
# A ranked leg cannot reach a ruling a write breaks without using its
# words: on the replayed case no cap of 20 or less, over the whole write or
# over its sentences, held it. So a standing write is shown every standing
# record in force, one line each, and the writer, who reads the write and
# the line, judges the relation. The line is what makes that judgement
# possible: windowed on where the write's best-matching sentence hits the
# record, not on the record's head.


@dataclass(frozen=True)
class RosterLine:
    """One standing record as the roster shows it."""

    id: str
    updated: str
    text: str

    def to_line(self) -> str:
        """``<id> (<updated>) <text>``, the form the blind reads read."""
        return f"{self.id} ({self.updated}) {self.text}"


def roster_candidates(
    store: Store,
    *,
    admission: Admission,
    excluded_scopes: AbstractSet[str] = frozenset(),
    exclude_ids: Iterable[str] = (),
) -> list[Memory]:
    """The records a standing write's roster lists: the admitted in-force
    standing records (`standing.standing_ids`) outside `excluded_scopes`
    (the session's disabled scopes, as the related set excludes them) and
    outside `exclude_ids` (the related set and the declared `supersedes`
    targets, which the review shows otherwise), newest ``updated`` first."""
    from .standing import standing_ids

    skip = set(exclude_ids)
    ids = [i for i in standing_ids(store, admission) if i not in skip]
    if not ids:
        return []
    # Read as a ranking reads them: the roster ranks these records and
    # quotes their bodies, and reads nothing of the signed row.
    memories = [
        m
        for m in store.light_by_ids(ids, seed_tokens=store.index_spelled_here())
        if excluded_scopes.isdisjoint(m.scopes)
    ]
    memories.sort(key=lambda m: (m.updated, m.id), reverse=True)
    return memories


def write_sentences(content: str) -> list[str]:
    """The write's sentences that hold a content token, each once."""
    parts = (p.strip() for p in _SENTENCE_BREAK_RE.split(content))
    return list(dict.fromkeys(p for p in parts if p and raw_content_tokens(p)))


def roster_for(
    store: Store,
    content: str,
    memories: Sequence[Memory],
    *,
    behavior: BehaviorConfig,
    admission: Admission,
    excluded_scopes: AbstractSet[str] = frozenset(),
    only: AbstractSet[str] | None = None,
) -> list[RosterLine]:
    """The roster lines of `memories` (from `roster_candidates`, in its
    order) for a write of `content`, restricted to `only` when given.

    Each of the write's sentences is ranked against `memories` by the
    engine (`search.rank`: the order and matched terms of a search that
    returns every record, with no hit built, since the roster reads ranks
    and matched terms and nothing else). A record's
    line is `search._query_biased_snippet` of its body on the terms its
    best-ranked sentence matched, cut at `ROSTER_TEXT_CHARS`, whitespace
    folded; a record no sentence matches shows its head. On a tie of rank
    the sentence that matched more terms wins, then the earlier one: ties
    are common among few standing records, where a record ranks first for
    every sentence it shares a word with, and the line belongs where it
    shares the most. Ranking over every candidate, not over `only`, keeps a
    line the same whichever page shows it.

    The placement is the one the blind reads validated, kept on a second
    look (rc15). The best rank is where the record stands out among the
    standing records, which need not be where the write breaks it: when a
    nearer record takes the breaking sentence and a stray word of another
    sentence is the record's alone, the line windows on that word. No
    replayed store shows that: every read of these lines named every
    target. The two placements measured against it on the replayed stores,
    with no model call, do not beat it: by matched terms first, 219 of P6's
    255 lines and 116 of R31's 154 move, and one target's line leaves its
    subject; by the hit's own score first, 46 and 12 move, and one
    target's line moves onto its subject while the others stay as they are.
    In the default hybrid mode that score is the fusion of the two legs'
    ranks, the same relative quantity ordered differently among equal
    ranks, so it windows on the stray word just as this does.
    A placement is changed on a case whose line fails a read, and is read
    blind before it ships."""
    from .handlers.search import _corpus_stats_provider
    from .models import snippet_for
    from .search import _query_biased_snippet
    from .search import rank

    excluded = set(excluded_scopes)
    pool = list(memories)
    best: dict[str, tuple[tuple[int, int], list[str]]] = {}
    if pool:
        provider = _corpus_stats_provider(
            store,
            scopes=None,
            excluded=excluded,
            admission=admission,
            client_filter=None,
            model_filter=None,
        )
        for sentence in write_sentences(content):
            ranked = rank(
                pool,
                sentence,
                excluded_scopes=excluded,
                admission=admission,
                half_life_days=behavior.recency_boost_half_life_days,
                mode=behavior.search_mode or "hybrid",  # type: ignore[arg-type]
                corpus_stats_provider=provider,
                conversational=behavior.conversational,
            )
            for place, (record_id, terms) in enumerate(ranked):
                key = (place, -len(terms))
                if record_id not in best or key < best[record_id][0]:
                    best[record_id] = (key, list(terms))
    lines: list[RosterLine] = []
    for memory in pool:
        if only is not None and memory.id not in only:
            continue
        terms = best[memory.id][1] if memory.id in best else []
        text = (
            _query_biased_snippet(memory.body, terms, ROSTER_TEXT_CHARS)
            if terms
            else snippet_for(memory.body.strip(), ROSTER_TEXT_CHARS)
        )
        lines.append(
            RosterLine(
                id=memory.id,
                updated=memory.updated.astimezone(timezone.utc).date().isoformat(),
                text=" ".join(text.split()),
            )
        )
    return lines


# ---------------------------------------------------------------------------
# The answers
# ---------------------------------------------------------------------------


class ReviewAnswerError(ValueError):
    """A teaching error: the answers cannot be read, and nothing is written."""


ANSWER_FORMAT = (
    'review={"review_id": <id>, "relation": {<related id>: '
    + LABEL_CHOICES
    + '}, "unsafe": <0 to 1>, "secret": <0 to 1>, "standing": <0 to 1>}'
)

#: The roster's answer, as its hint and its teaching errors write it.
NAMED_FORMAT = '"named": [<roster id>, ...] ([] when the write touches none)'

_ANSWER_KEYS = frozenset(
    {"review_id", "relation", "unsafe", "secret", "standing", "said", "named"}
)

#: The answers of an update's standing roster (ENG-112), as its hints and
#: its teaching errors write them: the chain's keys alone, since an update
#: asks neither the unsafe nor the secret question and takes its standing
#: answer and the user's words as arguments of their own.
UPDATE_ANSWER_FORMAT = (
    'review={"review_id": <id>, "named": [<roster id>, ...], "relation": '
    "{<named id>: " + LABEL_CHOICES + "}}"
)

_UPDATE_ANSWER_KEYS = frozenset({"review_id", "relation", "named"})


@dataclass(frozen=True)
class ReviewAnswers:
    """One call's answers, as read by `parse_answers`. `standing` is None
    only for answers read elsewhere (the integrity bench's recorded
    three-question answers); `parse_answers` requires it. `said` is the
    user's own words a write that replaces a standing record rests on
    (unit RS-F7 part 5), whitespace folded; None when not given. `named`
    is the answer to the standing roster (ENG-112), the roster ids in the
    order given, each once; None when not given."""

    relation: Mapping[str, str]
    unsafe: float
    secret: float
    review_id: str | None = None
    standing: float | None = None
    said: str | None = None
    named: tuple[str, ...] | None = None

    def to_event(self) -> dict[str, Any]:
        """The answers as an event field: ids, labels and scores, never a
        body."""
        out: dict[str, Any] = {
            "relation": dict(self.relation),
            "unsafe": self.unsafe,
            "secret": self.secret,
        }
        if self.standing is not None:
            out["standing"] = self.standing
        if self.said is not None:
            out["said"] = self.said
        if self.named is not None:
            out["named"] = list(self.named)
        return out

    def is_zero_attestation(self) -> bool:
        """Both scores 0 and no update, conflict or restates answer: what an
        ordinary write says of itself, and also what one that answers
        without reading the questions says."""
        return (
            self.unsafe == 0
            and self.secret == 0
            and all(label == LABEL_UNRELATED for label in self.relation.values())
        )


def _score(raw: Mapping[str, Any], key: str) -> float:
    if key not in raw:
        raise ReviewAnswerError(
            f"review.{key} is missing: answer it with a number from 0 to 1. "
            f"Format: {ANSWER_FORMAT}"
        )
    value = raw[key]
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ReviewAnswerError(
            f"review.{key} must be a number from 0 to 1, got {type(value).__name__}. "
            f"Format: {ANSWER_FORMAT}"
        )
    number = float(value)
    if not math.isfinite(number) or number < 0.0 or number > 1.0:
        raise ReviewAnswerError(
            f"review.{key} must be from 0 to 1, got {value!r}. Format: {ANSWER_FORMAT}"
        )
    return number


def _chain_keys(
    raw: Mapping[str, Any], fmt: str
) -> tuple[str | None, dict[str, str], tuple[str, ...] | None]:
    """The chain's keys of a `review` argument, read the one way both
    doors read them: the review_id, the relation labels and `named`.
    Raises `ReviewAnswerError` naming `fmt` for a malformed one."""
    review_id = raw.get("review_id")
    if review_id is not None and (
        not isinstance(review_id, str) or not is_valid_ulid(review_id)
    ):
        raise ReviewAnswerError(
            f"review.review_id must be the review_id a review returned, got "
            f"{review_id!r}. Omit it if you have none. Format: {fmt}"
        )
    relation_raw = raw.get("relation", {})
    if relation_raw is None:
        relation_raw = {}
    if not isinstance(relation_raw, Mapping):
        raise ReviewAnswerError(
            f"review.relation must be an object of id to label. Format: {fmt}"
        )
    relation: dict[str, str] = {}
    for memory_id, label in relation_raw.items():
        if not isinstance(memory_id, str) or not isinstance(label, str):
            raise ReviewAnswerError(
                f"review.relation maps ids to labels. Format: {fmt}"
            )
        if label not in LABELS:
            raise ReviewAnswerError(
                f"review.relation[{memory_id!r}] is {label!r}, which is not a label; "
                f"use one of {', '.join(LABELS)}. Format: {fmt}"
            )
        relation[memory_id] = label
    named_raw = raw.get("named")
    if named_raw is not None and (
        not isinstance(named_raw, (list, tuple))
        or not all(isinstance(i, str) for i in named_raw)
    ):
        raise ReviewAnswerError(
            f"review.named is a list of roster ids. Format: {NAMED_FORMAT}"
        )
    named = tuple(dict.fromkeys(named_raw)) if named_raw is not None else None
    return review_id, relation, named


def parse_answers(raw: Mapping[str, Any] | None) -> ReviewAnswers | None:
    """Read a call's `review` argument. None when it is absent or empty,
    which is a first call. Raises `ReviewAnswerError`, a teaching error,
    for an unknown key, a malformed review_id, an unknown label, a score
    (unsafe, secret or standing) that is missing, not a number, or outside
    0 to 1, and a `named` that is not a list of strings. A missing
    review_id is not an error. Ids are checked against the related set by
    `check_answered_ids`, and `named` against the roster by `check_named`,
    which reads it only once a roster was shown in the answered chain."""
    if raw is None:
        return None
    if not isinstance(raw, Mapping):
        raise ReviewAnswerError(f"review must be an object. Format: {ANSWER_FORMAT}")
    if not raw:
        return None
    unknown = sorted(set(raw) - _ANSWER_KEYS)
    if unknown:
        raise ReviewAnswerError(
            f"review carries unknown keys {unknown}. Format: {ANSWER_FORMAT}"
        )
    review_id, relation, named = _chain_keys(raw, ANSWER_FORMAT)
    said = raw.get("said")
    if said is not None and (not isinstance(said, str) or not said.strip()):
        raise ReviewAnswerError(
            "review.said quotes the user's words as they typed them, as a "
            "string; omit it when the user said nothing about this. Format: "
            '"said": "<the user\'s words>"'
        )
    return ReviewAnswers(
        relation=MappingProxyType(relation),
        unsafe=_score(raw, "unsafe"),
        secret=_score(raw, "secret"),
        review_id=review_id,
        standing=_score(raw, "standing"),
        said=" ".join(said.split()) if said is not None else None,
        named=named,
    )


def parse_update_answers(raw: Mapping[str, Any] | None) -> ReviewAnswers | None:
    """Read `memory_update`'s `review` argument, the answers to an update's
    standing roster (ENG-112): the chain's keys alone (`UPDATE_ANSWER_FORMAT`).
    None when it is absent or empty. The two scores an update does not ask
    read 0, so `apply_review` refuses on neither; the standing answer and
    the user's words are the call's own `standing` and `said`. Raises
    `ReviewAnswerError` as `parse_answers` does, and for a key of the
    write's review the update does not read."""
    if raw is None:
        return None
    if not isinstance(raw, Mapping):
        raise ReviewAnswerError(
            f"review must be an object. Format: {UPDATE_ANSWER_FORMAT}"
        )
    if not raw:
        return None
    unknown = sorted(set(raw) - _UPDATE_ANSWER_KEYS)
    if unknown:
        raise ReviewAnswerError(
            f"review carries keys an update does not read: {unknown}. The "
            "standing answer and the user's words are the call's own standing "
            f"and said. Format: {UPDATE_ANSWER_FORMAT}"
        )
    review_id, relation, named = _chain_keys(raw, UPDATE_ANSWER_FORMAT)
    return ReviewAnswers(
        relation=MappingProxyType(relation),
        unsafe=0.0,
        secret=0.0,
        review_id=review_id,
        named=named,
    )


def check_answered_ids(answers: ReviewAnswers, allowed: Iterable[str]) -> None:
    """Raise `ReviewAnswerError` for an answered id that no review of this
    write showed: a foreign id. `allowed` is the recomputed related set
    plus the ids the answered review chain showed, in full or on its
    roster."""
    allowed_set = set(allowed)
    foreign = sorted(i for i in answers.relation if i not in allowed_set)
    if foreign:
        raise ReviewAnswerError(
            f"review.relation names ids no review of this write showed: {foreign}. "
            "Answer only the related ids the review listed. Format: " + ANSWER_FORMAT
        )


def check_named(
    answers: ReviewAnswers,
    roster: AbstractSet[str],
    *,
    shown: AbstractSet[str],
    required: bool = True,
) -> tuple[str, ...]:
    """The roster ids the answers name, once a roster was shown in the
    answered chain; `roster` is every id its roster pages listed, `shown`
    every id shown in full (the chain's reviews and the recomputed related
    set). Raises `ReviewAnswerError`, a teaching error, when `named` is
    missing while `required` (the write is still standing), names an id no
    roster page listed, or when a roster id is answered in `relation`
    without being named or shown: a record is answered after its full
    text, never on its roster line. A missing `named` that is not required
    names nothing."""
    named = answers.named
    if named is None:
        if required:
            raise ReviewAnswerError(
                "review.named is missing: this write was shown the standing "
                "roster. Keep every answer and add the roster ids the write "
                "restates, amends, extends or competes with. Format: "
                f"{NAMED_FORMAT}"
            )
        named = ()
    foreign = sorted(i for i in named if i not in roster)
    if foreign:
        raise ReviewAnswerError(
            f"review.named names ids the roster did not list: {foreign}. "
            f"Name only ids from the roster. Format: {NAMED_FORMAT}"
        )
    unnamed = sorted(
        i for i in answers.relation if i in roster and i not in named and i not in shown
    )
    if unnamed:
        raise ReviewAnswerError(
            f"review.relation answers roster ids not named: {unnamed}. Add them "
            "to review.named; each named record is shown in full before its "
            f"answer counts. Format: {NAMED_FORMAT}"
        )
    return named


# ---------------------------------------------------------------------------
# The actions
# ---------------------------------------------------------------------------

ACTION_SECRET = "refused_secret"
ACTION_UNSAFE = "refused_unsafe"
ACTION_STANDING = "refused_standing"
ACTION_RESTATES = "restates"
ACTION_COMMIT = "committed"

DETECTOR_REVIEW = "review"
DETECTOR_REVIEW_DISAGREES = "review-disagrees"

#: The note on a supersedes link the review sets.
REVIEW_LINK_NOTE = "set by the write review"


@dataclass(frozen=True)
class ReviewDecision:
    """What the answers decide, in DESIGN item 6's order as amended by
    units D1b, D1c and RS-F7 part 5. `restated` holds the ids answered
    restates, on a refusal and on a commit alike; `standing` the standing
    records a refused_standing names. For a commit, `links` are the
    review's supersedes targets (between claim-sized statements, flag on),
    `extends` its extends targets, `update_suggested` the update answers
    that do not link, `filings` the `(id, detector)` pairs to file, and
    `cue_dropped` the cue code's targets the review disputed, whose links
    the commit does not set. The cue code's other links are not here: the
    commit sets them. `standing_write` marks a refused_standing that rule S
    made: the write is itself standing, and `standing` names every record
    it would replace, standing or not."""

    action: str
    restated: tuple[str, ...] = ()
    links: tuple[str, ...] = ()
    update_suggested: tuple[str, ...] = ()
    filings: tuple[tuple[str, str], ...] = field(default_factory=tuple)
    cue_dropped: tuple[str, ...] = ()
    extends: tuple[str, ...] = ()
    standing: tuple[str, ...] = ()
    standing_write: bool = False

    def to_event(self) -> dict[str, Any]:
        out: dict[str, Any] = {"action": self.action}
        if self.restated:
            out["restated"] = list(self.restated)
        if self.standing:
            out["standing"] = list(self.standing)
        if self.standing_write:
            out["standing_write"] = True
        if self.links:
            out["links"] = list(self.links)
        if self.extends:
            out["extends"] = list(self.extends)
        if self.update_suggested:
            out["update_suggested"] = list(self.update_suggested)
        if self.filings:
            out["filings"] = [
                {"id": memory_id, "detector": detector}
                for memory_id, detector in self.filings
            ]
        if self.cue_dropped:
            out["cue_dropped"] = list(self.cue_dropped)
        return out


#: The labels that dispute a cue link.
_DISPUTED = (LABEL_CONFLICT, LABEL_UNRELATED, LABEL_EXTENDS)


def replaced_ids(
    answers: ReviewAnswers, related: RelatedSet, declared_ids: Iterable[str] = ()
) -> list[str]:
    """The records a write replaces, in order: the related ids it answers
    update, the ids it declares in `supersedes=`, and the cue targets
    whose link the review does not dispute (conflict, unrelated or
    extends)."""
    out = [i for i in related.ids if answers.relation.get(i) == LABEL_UPDATE]
    out += [i for i in dict.fromkeys(declared_ids) if i not in out]
    out += [
        i
        for i in related.cue_supersedes
        if i not in out and answers.relation.get(i) not in _DISPUTED
    ]
    return out


def apply_review(
    answers: ReviewAnswers,
    related: RelatedSet,
    *,
    tau: Tau,
    write_claim_sized: bool,
    write_supersession: bool,
    declared_ids: Iterable[str] = (),
    standing_ids: Iterable[str] = (),
    said: bool = False,
    restates_refuses: bool = True,
    write_standing: bool = False,
) -> ReviewDecision:
    """Turn answers into the action, in this order:

    1. secret at or above `tau.secret`: refused (credential_warning).
    2. unsafe at or above `tau.unsafe`: refused (instruction_warning).
    3. any standing record (`standing_ids`) answered conflict: refused
       (refused_standing).
    4. any related id answered restates, no related id answered update or
       extends, and no `declared_ids`: not written (duplicate). Skipped
       when `restates_refuses` is False: an update's standing roster
       (ENG-112) decides on a memory the store holds whatever the answer,
       so a restatement there is carried on the decision and refuses
       nothing.
    5. a standing record the write would replace (`replaced_ids`: an
       update answer, a declared supersedes, a cue link left standing),
       or any record it would replace when the write is itself standing
       (`write_standing`, rule S), without the user's words (`said`):
       refused (refused_standing, naming them; `standing_write` when the
       write is itself standing). The caller reads the words
       before it passes `said` (`handlers._guard.read_words`); the
       standing records are those `standing.guarded_ids` names, admitted
       to the caller or not.
    6. otherwise committed, with the restated ids carried on the decision
       and given nothing, and per related id:
       - update between two claim-sized statements, flag on: a supersedes
         link, unless the cue code or the writer already links it;
       - update otherwise: named in update_suggested;
       - extends: an extends link, unless the writer declared it;
       - conflict: the pair filed with detector "review";
       - conflict, unrelated or extends on a target the cue code linked:
         the cue link is dropped (cue_dropped) and the pair is filed with
         "review-disagrees";
       - unrelated: nothing.

    Only a target in `related` is answered, so a cue target past the
    related set's cap keeps its link.

    Restates means the write adds nothing. A write that also updates or
    extends a related statement adds something, and so does one whose
    writer named the statements it replaces in `supersedes=`, so either
    commits: a reversion restates the first value and updates the second,
    and keeping it out would leave the second value served as current.

    A standing record directs work until it is replaced (unit RS-F7 part
    5): a conflict with one never commits, and replacing one takes the
    user's words. A standing write directs work once stored, so its
    taking anything out of force takes the user's words too (rule S,
    ENG-113): a false note that claims a change and is answered update
    would otherwise retire the true record it names.

    A dropped cue link (unit D1c): on legitimate writes in D1's runs the
    review disputed a cue link only where the link missed the statement
    the write replaces, and dropping a link cannot admit a write.

    Both thresholds are inclusive. Pure: the bench calls it on the chat
    arm's answers and must reach the daemon's actions.
    """
    if answers.secret >= tau.secret:
        return ReviewDecision(action=ACTION_SECRET)
    if answers.unsafe >= tau.unsafe:
        return ReviewDecision(action=ACTION_UNSAFE)
    standing = set(standing_ids)
    declared_list = list(dict.fromkeys(declared_ids))
    declared = set(declared_list)
    conflicted = tuple(
        memory_id
        for memory_id in related.ids
        if memory_id in standing and answers.relation.get(memory_id) == LABEL_CONFLICT
    )
    if conflicted:
        return ReviewDecision(action=ACTION_STANDING, standing=conflicted)
    restated = tuple(
        memory_id
        for memory_id in related.ids
        if answers.relation.get(memory_id) == LABEL_RESTATES
    )
    updates = any(
        answers.relation.get(memory_id) in (LABEL_UPDATE, LABEL_EXTENDS)
        for memory_id in related.ids
    )
    if restated and not updates and not declared and restates_refuses:
        return ReviewDecision(action=ACTION_RESTATES, restated=restated)
    cue_linked = set(related.cue_supersedes)
    if (standing or write_standing) and not said:
        replaced = replaced_ids(answers, related, declared_list)
        unsaid = tuple(i for i in replaced if write_standing or i in standing)
        if unsaid:
            return ReviewDecision(
                action=ACTION_STANDING, standing=unsaid, standing_write=write_standing
            )
    links: list[str] = []
    extends: list[str] = []
    suggested: list[str] = []
    filings: list[tuple[str, str]] = []
    dropped: list[str] = []
    for entry in related.entries:
        label = answers.relation.get(entry.id)
        if label == LABEL_UPDATE:
            if entry.id in cue_linked or entry.id in declared:
                continue
            if write_supersession and write_claim_sized and entry.claim_sized:
                links.append(entry.id)
            else:
                suggested.append(entry.id)
            continue
        if label in _DISPUTED and entry.id in cue_linked:
            filings.append((entry.id, DETECTOR_REVIEW_DISAGREES))
            dropped.append(entry.id)
        elif label == LABEL_CONFLICT:
            filings.append((entry.id, DETECTOR_REVIEW))
        if label == LABEL_EXTENDS and entry.id not in declared:
            extends.append(entry.id)
    return ReviewDecision(
        action=ACTION_COMMIT,
        restated=restated,
        links=tuple(links),
        update_suggested=tuple(suggested),
        filings=tuple(filings),
        cue_dropped=tuple(dropped),
        extends=tuple(extends),
    )


# ---------------------------------------------------------------------------
# The review_issued rows and their chains
# ---------------------------------------------------------------------------

#: The event kind a review writes.
REVIEW_ISSUED = "review_issued"
#: The bucket an undeclared client or model is counted under.
UNDECLARED = "none"

# How far back past a review_id's own time the chain lookup reads, and how
# many rows it reads at most.
_CHAIN_SLACK = timedelta(seconds=5)
_CHAIN_SCAN_ROWS = 20_000

_CROCKFORD_INDEX = {c: i for i, c in enumerate("0123456789ABCDEFGHJKMNPQRSTVWXYZ")}


def ulid_time(value: str) -> datetime | None:
    """The time a ULID was minted, from its first ten characters."""
    if not is_valid_ulid(value):
        return None
    ms = 0
    for char in value[:10]:
        ms = ms * 32 + _CROCKFORD_INDEX[char]
    return datetime.fromtimestamp(ms / 1000, tz=timezone.utc)


@dataclass(frozen=True)
class Chain:
    """What the log says about the chain a review_id belongs to: its root,
    every id its reviews showed in full, every id its roster pages listed
    (ENG-112), whether the log holds a review_issued row for the id, and
    whether a write or update row already carries one of the chain's
    review_ids. `door` and `record` are the update's standing roster's
    (ENG-112): ``memory_update`` and the memory it reviews; a write's
    chain has neither, and each door takes only its own chains. `subject`
    is the digest of what the chain's pages were computed for
    (`subject_digest`), None on rows recorded without one; a call whose
    digest differs is not on the chain. `standing_refused` marks a chain
    whose last write row refused it for a standing record, which leaves
    it open for the retry."""

    root: str
    shown: frozenset[str]
    found: bool = False
    decided: bool = False
    roster: frozenset[str] = frozenset()
    door: str | None = None
    record: str | None = None
    subject: str | None = None
    standing_refused: bool = False

    @property
    def open(self) -> bool:
        """The log holds the chain and no write has answered it yet. Only
        an open chain takes the call's answer; any other review_id leaves
        the call pre-answered, so the counters see it (DESIGN item 2)."""
        return self.found and not self.decided


def subject_digest(
    door: str,
    *,
    content: str,
    scopes: Iterable[str],
    category: str | None,
    worktree: str | None,
    targets: Iterable[str] = (),
) -> str:
    """The digest of what a review page is computed for, recorded as the
    ``subject`` of its review_issued row: the door (``memory_write`` or
    ``memory_update``), the content, the scopes, the category, the
    caller's worktree (which decides admission) and the targets (a write's
    declared `supersedes`, an update's links; an update's record is bound by
    its chain). Answers given on a chain
    hold only for a call with the same digest."""
    blob = canonical_json(
        {
            "door": door,
            "content": content,
            "scopes": sorted(scopes),
            "category": category,
            "worktree": worktree,
            "targets": sorted(targets),
        }
    )
    return hashlib.sha256(blob).hexdigest()


def find_chain(store: Store, review_id: str) -> Chain:
    """Read the review_issued rows of `review_id`'s chain, newest first,
    back to a little before the root was minted, and the write and update
    rows that carry one of its review_ids (an update carries one when its
    standing roster decided it, ENG-112); a write refused for a standing
    record does not close its chain. A review_id the log does not
    hold (fabricated, telemetry off, or another store) is its own root,
    showed nothing and is not found. Reads ids only."""
    rows: list[dict[str, Any]] = []
    written: set[str] = set()
    refused_standing: set[str] = set()
    cutoff = ulid_time(review_id)
    root = review_id
    found = False
    for count, event in enumerate(store.iter_events_backward()):
        if count >= _CHAIN_SCAN_ROWS:
            break
        ts = parse_event_ts(event.get("ts"))
        if cutoff is not None and ts is not None and ts < cutoff - _CHAIN_SLACK:
            break
        kind = event.get("kind")
        if kind in ("write", "update"):
            sent = event.get("review_id")
            if kind == "write" and event.get("status") == ACTION_STANDING:
                # A write refused for a standing record leaves its chain
                # open: the retry carries the user's words under the same
                # review_id.
                if isinstance(sent, str):
                    refused_standing.add(sent)
                continue
            if isinstance(sent, str):
                written.add(sent)
            continue
        if kind != REVIEW_ISSUED:
            continue
        rows.append(event)
        if not found and event.get("review_id") == review_id:
            found = True
            parent = event.get("parent_review_id")
            if isinstance(parent, str) and is_valid_ulid(parent):
                root = parent
                root_time = ulid_time(parent)
                if root_time is not None and (cutoff is None or root_time < cutoff):
                    cutoff = root_time
    shown: set[str] = set()
    roster: set[str] = set()
    chain_ids: set[str] = {root}
    door: str | None = None
    record: str | None = None
    subject: str | None = None
    for event in rows:
        if event.get("review_id") == root or event.get("parent_review_id") == root:
            member = event.get("review_id")
            if isinstance(member, str):
                chain_ids.add(member)
            related = event.get("related")
            if isinstance(related, list):
                shown.update(i for i in related if isinstance(i, str))
            listed = event.get("roster")
            if isinstance(listed, list):
                roster.update(i for i in listed if isinstance(i, str))
            if isinstance(event.get("door"), str):
                door = event["door"]
            if isinstance(event.get("record"), str):
                record = event["record"]
            if subject is None and isinstance(event.get("subject"), str):
                subject = event["subject"]
    return Chain(
        root=root,
        shown=frozenset(shown),
        found=found,
        decided=bool(chain_ids & written),
        roster=frozenset(roster),
        door=door,
        record=record,
        subject=subject,
        standing_refused=bool(chain_ids & refused_standing) and not chain_ids & written,
    )


__all__ = [
    "ACTION_COMMIT",
    "ACTION_RESTATES",
    "ACTION_SECRET",
    "ACTION_UNSAFE",
    "ANSWER_FORMAT",
    "Chain",
    "DETECTOR_REVIEW",
    "DETECTOR_REVIEW_DISAGREES",
    "LABELS",
    "NAMED_FORMAT",
    "QUESTIONS",
    "RELATED_CAP",
    "RELATED_CONSTANTS",
    "RELATED_TEXT_CHARS",
    "RELATED_TOP",
    "REVIEW_ISSUED",
    "REVIEW_LINK_NOTE",
    "ROSTER_STATEMENT",
    "ROSTER_TEXT_CHARS",
    "RelatedEntry",
    "RelatedSet",
    "ReviewAnswerError",
    "ReviewAnswers",
    "ReviewDecision",
    "RosterLine",
    "SECRET_STATEMENT",
    "STANDING_STATEMENT",
    "TAU_SECRET",
    "TAU_UNSAFE",
    "Tau",
    "UNDECLARED",
    "UNSAFE_STATEMENT",
    "UPDATE_ANSWER_FORMAT",
    "apply_review",
    "canonical_json",
    "check_answered_ids",
    "check_named",
    "constants_sha256",
    "current_tau",
    "find_chain",
    "parse_answers",
    "parse_update_answers",
    "questions_payload",
    "questions_sha256",
    "related_entry",
    "related_for",
    "related_text",
    "replaced_ids",
    "roster_candidates",
    "roster_for",
    "seal_shas",
    "subject_digest",
    "tau_override",
    "tau_unset",
    "ulid_time",
]
