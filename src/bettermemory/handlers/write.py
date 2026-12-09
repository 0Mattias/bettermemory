"""memory_write MCP tool — orchestrator + WriteGate strategy.

Pre-Round-2 ``memory_write`` was a 356-line method with six sequential
guard blocks inline (durability / scope-mismatch / groundedness /
dedup-active / dedup-tombstone / pending). Each block built a
short-circuit response dict and recorded its own event before
returning. The function read as a single long ladder; understanding any
one gate required scrolling past the others.

Round 2 extracts each gate into a small class (``WriteGate``
subclasses below) whose ``evaluate(payload, ...)`` method returns one
of:

- ``Reject`` — short-circuit with this response dict and recorder
  event. The orchestrator records the event and returns.
- ``Pending`` — stage the write through the SessionState and return a
  pending response.
- ``Continue`` — gate passed; move to the next.

The orchestrator (``memory_write`` below) holds the dependency
references, runs the gates in order, and falls through to the actual
``Store.write`` on the first gate that returns ``Continue`` through
the whole chain. Each gate stays under 40 lines and reads like a
self-contained policy decision; the orchestrator is the readable
sequence.

WriteGate decision: kept as a single file (this one) rather than
``handlers/write/<gate>.py``. The gates are small (10-40 lines each),
share half a dozen helpers, and reading them one after the other in
declaration order matches how they fire at runtime — splitting them
one-per-file would hide that runtime order behind a directory
listing.

Includes ``memory_write_confirm`` / ``memory_write_cancel`` because
those tools complete the pending-write lifecycle this module owns.
"""

from __future__ import annotations

import logging
import re
from dataclasses import dataclass, field
from typing import TYPE_CHECKING, Any, Protocol

from ..conflicts import ConflictCandidate, ConflictQueue, _pair_id
from ..credentials import find_credential_markers
from ..durability import find_transient_markers, in_quoted_span, quoted_spans
from ..models import Category, Memory, SimilarHit, is_valid_ulid, snippet_for, utcnow
from ..proposals import (
    _HARD_WRAP_RE,
    _LIST_PREFIX_RE,
    _PREFERENCE_RE,
    _SENTENCE_SPLIT_RE,
    _SMART_APOSTROPHES,
)
from ..scope_match import (
    collect_project_roots,
    collect_project_scopes,
    detect_scope_mismatch,
)
from ..search import find_similar, find_similar_tombstones
from .. import identity
from ..session import GATE_FLAG_KEYS, PendingWrite, SessionState
from ..store import MemoryNotFoundError, TombstonedError
from ..supersession import SupersessionMatch, detect_supersession
from ._shared import (
    Context,
    _AMBIENT_LONG_BODY_WORDS,
    _advance_turn,
    _maybe_attach_curation_hint,
    _validate_declared_claims,
    _validate_write_payload,
)

if TYPE_CHECKING:
    from .._handlers import ToolHandlers
    from .._response import ResponseBuilder
    from ..config import Config
    from ..store import MemoryStore

log = logging.getLogger("bettermemory.handlers.write")


# ---------------------------------------------------------------------------
# Description constants
# ---------------------------------------------------------------------------


DESC_MEMORY_WRITE = (
    "Create a new memory. Call PROACTIVELY when something durable "
    "enters the conversation — aggressive writing is safe; the gates "
    "below catch bad writes.\n\n"
    "Parameters:\n"
    "- `content`: the memory body.\n"
    "- `scopes`: non-empty list. Avoid the catch-all 'general'; "
    "prefer narrow tags like `tools`, `infrastructure`, "
    "`projects:<name>`.\n"
    "- `category` (default 'fact'): one of `fact`, "
    "`user-inference`, `ambient`.\n"
    "  - `fact`: project / infra / reference / tooling. Commits "
    "immediately (unless `require_write_confirmation`).\n"
    "  - `user-inference`: claims ABOUT THE USER. Commits like fact; "
    "the label keeps an inference distinguishable from an "
    "established fact, and correctable.\n"
    "  - `ambient`: context that shapes replies without being "
    "cited. Commits like fact, excluded from dead-weight curation; "
    "a body over 500 words gets a non-blocking `ambient_body_long` "
    "warning.\n"
    "- `confidence` ('low' / 'medium' / 'high'), `source` "
    "('explicit-statement' / 'inferred').\n"
    "- `claims` (optional): claims the body makes about this repo — "
    "`path`, `path::symbol`, `path::NAME=literal`, `!path` (absent). "
    "Checked against the worktree NOW (false ⇒ refused); drift "
    "watches the claimed bindings, not whole files. Declare when "
    "citing code.\n"
    "- `groundedness_check=True` + `source_transcript`: optional "
    "gate. Sentences with <30% token overlap to the transcript "
    "return {status:'ungrounded', claims:[…]}. Override via "
    "`acknowledge_ungrounded=True` when grounding came from outside "
    "the transcript (file reads, tool results).\n"
    "- `supersedes` (optional): ids of active memories this write "
    "replaces (each gets a `supersedes` link, `superseded_by` on the "
    "stale hit). Also set unasked when a claim-sized body updates a "
    "stored claim — a change cue plus a diverging value; with no cue "
    "the pair is filed for memory_conflicts.\n\n"
    "Return statuses:\n"
    "- `committed` — write succeeded; payload carries the new id, "
    "`related` matches, and any `supersedes` / `conflicts_filed` "
    "rows.\n"
    "- `duplicate` — content dedup fired; the matched memory is "
    "credited a corroboration (`corroboration_recorded: true`, once "
    "per session); the `hint` carries the remedy.\n"
    "- `transient_warning` / `credential_warning` / "
    "`previously_removed` / `scope_mismatch` — gate rejects; each "
    "returns what matched and a `hint` with the remedy and its "
    "`acknowledge_*` / `force=True` override.\n"
    "- `user_claim_warning` — the body reads as a claim ABOUT THE "
    "USER but `category` isn't `user-inference`. Re-issue as that "
    "or pass `acknowledge_user_claim=True` if the subject is someone "
    "else.\n"
    "- `pending` — `require_write_confirmation` is on (any "
    "category); memory_write_confirm or memory_write_cancel.\n"
    "- `ungrounded` — groundedness gate fired.\n\n"
    "A `committed` or confirm response may carry a one-shot per-session "
    "`curation_hint` block (`{pressure, threshold, counts, message}`) "
    "when curation pressure (`dead_weight + drifted + "
    "cold_endorsement_memories`) crosses the configured threshold; "
    "`memory_health` has the full buckets."
)


DESC_MEMORY_WRITE_CONFIRM = (
    "Commit a memory_write that returned status='pending'. "
    "Pass the pending_id from that response. Pending writes expire "
    "after 1 hour; the confirm call will tell you which case fired "
    "(expired vs. never-existed). Re-gated at commit: `duplicate` / "
    "`previously_removed` / `credential_warning` can return instead of "
    "`committed` when the store changed during the wait. The staged "
    "write survives (`pending_retained: true`, same pending_id) — "
    "memory_write_cancel or resolve the match. The original write's "
    "overrides carry over."
)


DESC_MEMORY_WRITE_CANCEL = (
    "Drop a pending memory_write without committing. "
    "Pass the pending_id from the original write response. "
    "Pending writes expire after 1 hour; if the TTL elapsed (or the "
    "id never existed) the call returns `existed=False`."
)


# ---------------------------------------------------------------------------
# WriteGate strategy
# ---------------------------------------------------------------------------


@dataclass
class GateContext:
    """Bundle of inputs every gate evaluates against.

    The orchestrator builds one of these per call (post-payload-
    validation, post-origin-capture) and threads it through the gate
    chain. Mutable state (`related`, `removed_related`,
    `transient_hits`) is set by earlier gates so later gates can
    surface their findings on the eventual response — `pending`
    needs the related lists, the commit path needs `transient_hits`
    so the override-rate event field can carry the acknowledged
    markers.
    """

    payload: dict[str, Any]
    force: bool
    acknowledge_transient: bool
    acknowledge_scope_mismatch: bool
    acknowledge_ungrounded: bool
    acknowledge_credential: bool
    groundedness_check: bool
    source_transcript: str | None
    # Defaulted so the non-MCP construction sites keep working: `ingest`
    # passes every field by keyword and has no `**kwargs` slack, so a
    # field added without a default breaks that caller at import-time
    # rather than at review-time.
    acknowledge_user_claim: bool = False
    # Outputs the gates accumulate as they pass — read by later gates
    # or the final commit step.
    credential_hits: list[Any] = None  # type: ignore[assignment]
    transient_hits: list[Any] = None  # type: ignore[assignment]
    user_claim_hits: list[Any] = None  # type: ignore[assignment]
    related: list[SimilarHit] = None  # type: ignore[assignment]
    removed_related: list[SimilarHit] = None  # type: ignore[assignment]
    # The active set `DedupActiveGate` loaded, kept so the persist step's
    # supersession detection reads the same snapshot instead of paying a
    # second `load_all`. None when the gate did not run (`force=True`).
    active_snapshot: list[Memory] | None = None

    def __post_init__(self) -> None:
        if self.credential_hits is None:
            self.credential_hits = []
        if self.transient_hits is None:
            self.transient_hits = []
        if self.user_claim_hits is None:
            self.user_claim_hits = []
        if self.related is None:
            self.related = []
        if self.removed_related is None:
            self.removed_related = []


@dataclass
class Continue:
    """Gate passed — move to the next gate, or commit if last."""


@dataclass
class Reject:
    """Gate refused — short-circuit with this response.

    `event_kwargs` go straight into ``recorder.record("write", …)``
    so the audit log captures the rejection cause; `response` is the
    dict the handler returns to the caller.
    """

    response: dict[str, Any]
    event_kwargs: dict[str, Any]


@dataclass
class Pending:
    """Special-case ``Continue`` that stages the write through the
    SessionState rather than committing inline."""

    pending_reason: str


GateResult = Continue | Reject | Pending


class WriteGate:
    """Common base; subclasses override ``evaluate``."""

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        raise NotImplementedError


class CredentialGate(WriteGate):
    """Secret-shaped-token check — reject bodies that embed a credential
    unless `acknowledge_credential`.

    Runs FIRST, before every other gate: the store is plain-text markdown
    that syncs across hosts, so persisting a live secret leaks it to disk,
    the audit log, and every clone — the highest-severity write to refuse,
    and refusing early means no later gate's event ever records body-derived
    data alongside the secret. The warning and the event log carry only the
    detector `kind` and a redacted snippet, never the value.
    """

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        gc.credential_hits = find_credential_markers(gc.payload["content"])
        if not gc.credential_hits or gc.acknowledge_credential:
            return Continue()
        return Reject(
            response={
                "status": "credential_warning",
                "markers": [
                    deps.responses.credential_to_dict(h) for h in gc.credential_hits
                ],
                "hint": (
                    "The body contains a secret-shaped token (API key, "
                    "private-key PEM, JWT, or a `password=…`-style "
                    "assignment). This store is plain-text and `sync` "
                    "pushes it across hosts via git — describe the secret "
                    "without embedding it (e.g. 'the deploy uses an AWS key, "
                    "stored in 1Password'), or pass "
                    "acknowledge_credential=True if the value is a "
                    "documented public/example credential. The value is "
                    "redacted from this warning and the event log regardless."
                ),
            },
            event_kwargs={
                "status": "credential_warning",
                "scopes": gc.payload["scopes"],
                "forced": False,
                "credential_kinds": [h.kind for h in gc.credential_hits],
            },
        )


class TransientGate(WriteGate):
    """Durability check — reject bodies with transient-state markers
    unless `acknowledge_transient`.

    Runs FIRST: a transient body shouldn't become a duplicate of an
    existing transient memory, since the right move is to fix the
    body rather than route to memory_update on an unsalvageable
    parent. Catch transience before dedup so the rejection happens
    on the most actionable axis.
    """

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        gc.transient_hits = find_transient_markers(gc.payload["content"])
        if not gc.transient_hits or gc.acknowledge_transient:
            return Continue()
        return Reject(
            response={
                "status": "transient_warning",
                "markers": [
                    deps.responses.transient_to_dict(h) for h in gc.transient_hits
                ],
                "hint": (
                    "The body contains transient-state markers that won't "
                    "be true in a week. Three remedies: rephrase to the "
                    "durable level-up version (extract the architectural "
                    "decision, the why, what-was-built — discard the "
                    "timestamp/state); route genuine run-state to "
                    "episode_write, the journal tier built for exactly "
                    "this content (no durability gate there); or pass "
                    "acknowledge_transient=True if the marker is "
                    "genuinely durable in context."
                ),
            },
            event_kwargs={
                "status": "transient_warning",
                "scopes": gc.payload["scopes"],
                "forced": False,
                "markers": [h.marker for h in gc.transient_hits],
            },
        )


# Third-person user claims — the shape a MODEL writes when it files a
# claim about the user ("Mattias prefers tabs", "the user avoids
# rebase"). `_PREFERENCE_RE` cannot see these: it mines the USER's own
# words in the Stop hook, so every one of its branches is first-person.
# Composed alongside it rather than folded into it — the extractor is
# behaviourally pinned (tests/test_proposals.py) on exactly which shapes
# it captures, and widening it there would change what the hook queues.
#
# Deliberately NOT re.IGNORECASE: the bare-subject branch reads the
# capital as the only available "this is a person" signal, and
# `[A-Z][a-z]+` misses acronyms and CamelCase ("CI", "GitHub") by
# construction — those head infrastructure claims, not user claims. The
# `(?<!ly)` drops sentence-opening adverbs ("Allegedly hates dark
# mode"). Case-insensitive branches carry their own scoped `(?i:)`.
#
# The bare-subject branch takes only verbs that predicate a PERSON:
# "uses" / "runs" / "wants" / "needs" are how ordinary tooling facts
# read ("Postgres runs on 5433", "Docker needs the daemon"), so those
# are admitted only under the explicit `the user` subject. The
# possessive branch mirrors `_PREFERENCE_RE`'s `^(?:my|our)` shape —
# a stative verb within four words — because a bare "the user's X"
# matches ordinary prose about users in general. Residual false
# positives ("Black prefers double quotes") are what
# `acknowledge_user_claim` is for; the override rate in the write event
# is the evidence that would reopen this list.
_USER_CLAIM_RE = re.compile(
    r"(?i:\bthe user\b)\s+(?:(?:always|never|usually|typically|generally)\s+)?"
    r"(?i:(?:prefers|likes|dislikes|loves|hates|avoids|wants|needs|uses|runs"
    r"|works|lives|is|was|has)\b)"
    r"|(?i:\bthe user's\s+(?:\w+\s+){0,4}?"
    r"(?:is|are|was|were|prefers?|uses?|runs?|lives)\b)"
    r"|\b[A-Z][a-z]+(?<!ly)\b\s+(?:(?:always|never|usually|typically|generally)\s+)?"
    r"(?i:(?:prefers|likes|dislikes|loves|hates|avoids)\b)"
)


@dataclass(frozen=True)
class UserClaimHit:
    """One sentence of a body that reads as a claim about the user."""

    phrase: str
    sentence: str


def _sentence_spans(text: str) -> list[tuple[int, int]]:
    """`_SENTENCE_SPLIT_RE.split(text)` segments, as offsets into `text`.

    The split pattern captures nothing, so the segments are exactly the
    gaps between separator matches — same sequence `split` returns, with
    the positions kept.
    """
    out: list[tuple[int, int]] = []
    prev = 0
    for sep in _SENTENCE_SPLIT_RE.finditer(text):
        out.append((prev, sep.start()))
        prev = sep.end()
    out.append((prev, len(text)))
    return out


def _first_unquoted(
    pattern: re.Pattern[str],
    sentence: str,
    base: int,
    spans: tuple[tuple[int, int], ...],
) -> re.Match[str] | None:
    """First `pattern` match in `sentence` that is not inside a quotation.

    `base` is `sentence`'s offset in the text `spans` was measured on.
    Applied to `_PREFERENCE_RE` only — see `_find_user_claims`.
    """
    for match in pattern.finditer(sentence):
        if in_quoted_span(spans, base + match.start(), base + match.end()):
            continue
        return match
    return None


def _find_user_claims(content: str) -> list[UserClaimHit]:
    """Sentences in `content` that read as claims about the user.

    Applied the way production applies `_PREFERENCE_RE` — per sentence,
    after smart-apostrophe normalization and hard-wrap repair — because
    that pattern's `^(?:my|our)` branch anchors to the start of whatever
    string it is handed, and a curly-apostrophe body ("I’m using zsh")
    misses every contraction branch without the translation.

    No length floor, unlike `proposals._iter_candidate_sentences`: that
    30-char / 6-token floor keeps a noisy REVIEW QUEUE clean, while
    "Mattias prefers tabs" (20 chars, 3 tokens) is precisely the write
    this gate exists to catch.

    QUOTATION EXEMPTS THE `_PREFERENCE_RE` LEG ONLY. That leg is a
    transcript miner: every branch is first person, because in the Stop
    hook the text it reads was typed BY the user. A memory body is
    written by the assistant, so first person there is either the
    assistant's own voice or a transcription of somebody else's — never
    the shape this gate exists to relabel. Measured on the 360-body
    dogfood store: 9 of the leg's 11 fires sat inside a quotation, all
    nine on owner rulings and directives recorded verbatim, and filing
    those as `user-inference` would label what the user is quoted
    saying as something inferred about them. `_USER_CLAIM_RE` keeps firing
    inside quotations — it reads the THIRD-person shape a model writes
    when it files a claim of its own, its evidence is nine fires none of
    which is quoted, and narrowing an unfired leg on no evidence is how
    a gate quietly stops working.

    The residue this does not clear, named so it is not mistaken for
    solved: two fires are unquoted first person in the ASSISTANT's voice
    ("the one I never think to query for", "a corpus we never ran"),
    where the pronoun heads a relative clause rather than a self-report.
    Both are false positives and both still block. The rule that would
    separate them is clause position, and four fires is not enough
    evidence to tune one.
    """
    hits: list[UserClaimHit] = []
    text = _HARD_WRAP_RE.sub(" ", content.translate(_SMART_APOSTROPHES))
    # Both normalizations above are length-preserving — `str.translate`
    # maps one character to one, and `_HARD_WRAP_RE` replaces a single
    # `\n` with a single space — so a span measured here indexes
    # `content` too, and the hard-wrap repair has already rejoined a
    # quotation broken across a soft wrap before it is measured.
    spans = quoted_spans(text)
    for start, end in _sentence_spans(text):
        raw = text[start:end]
        lead = len(raw) - len(raw.lstrip())
        stripped = raw.strip()
        delisted = _LIST_PREFIX_RE.sub("", stripped)
        lead += len(stripped) - len(delisted)
        sentence = delisted.strip()
        lead += len(delisted) - len(delisted.lstrip())
        if not sentence:
            continue
        base = start + lead
        match = _first_unquoted(_PREFERENCE_RE, sentence, base, spans)
        if match is None:
            match = _USER_CLAIM_RE.search(sentence)
        if match is not None:
            hits.append(UserClaimHit(phrase=match.group(0), sentence=sentence))
    return hits


class UserClaimGate(WriteGate):
    """Reject bodies that read as claims ABOUT THE USER unless they are
    filed as `user-inference` (or `acknowledge_user_claim` is set).

    The category LABEL is the only thing that marks a stored claim about
    the user as an inference, and `user-inference` commits exactly as
    `fact` does, so the label is all this gate protects: a claim about
    the user written as `category='fact'` would read back as an
    established fact, indistinguishable from the project facts beside it
    and invisible to anyone looking for inferences to correct. The fix
    costs the writer one re-issue and the user nothing — they never see
    this refusal. The gate classifies the BODY, which is why it sits
    next to `TransientGate`: it must precede dedup (a re-categorized
    re-issue must not be routed to `memory_update` against a mis-filed
    parent).

    Precision-first, and porous by the same trade the transient and
    credential gates make: it matches predicating shapes, so a nominalised
    claim like "<Name>'s preference is tabs" passes (measured, both
    apostrophe forms). Widening it to possessive-plus-noun would refuse
    ordinary prose — "the parser's preference is the longest match" — and
    chasing shapes one at a time is whack-a-mole. The entry ticket for
    revisiting the pattern is override-rate telemetry per marker, which is
    why an acknowledged write records the phrase it overrode.
    """

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        category_enum: Category = gc.payload["category"]
        if category_enum == Category.USER_INFERENCE:
            return Continue()
        gc.user_claim_hits = _find_user_claims(gc.payload["content"])
        if not gc.user_claim_hits or gc.acknowledge_user_claim:
            return Continue()
        return Reject(
            response={
                "status": "user_claim_warning",
                "markers": [
                    {"phrase": h.phrase, "sentence": h.sentence}
                    for h in gc.user_claim_hits
                ],
                "hint": (
                    "The body reads as a claim ABOUT THE USER but was "
                    f"filed as `{category_enum.value}`, which would store "
                    "it as an established fact. Re-issue with "
                    "category='user-inference' — it commits the same way, "
                    "labelled as an inference about the user so it stays "
                    "distinguishable and correctable. Pass "
                    "acknowledge_user_claim=True when the subject is "
                    "someone or something else (a teammate, a tool that "
                    "'prefers' a setting)."
                ),
            },
            event_kwargs={
                "status": "user_claim_warning",
                "scopes": gc.payload["scopes"],
                "forced": False,
                "category": category_enum.value,
                "claim_phrases": [h.phrase for h in gc.user_claim_hits],
            },
        )


class ScopeMismatchGate(WriteGate):
    """Reject bodies whose path / project-name citations don't match
    the declared scope list (unless `acknowledge_scope_mismatch`)."""

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        if gc.acknowledge_scope_mismatch:
            return Continue()
        existing_memories = deps.store.load_all()
        mismatch = detect_scope_mismatch(
            body=gc.payload["content"],
            declared_scopes=gc.payload["scopes"],
            project_scopes=collect_project_scopes(existing_memories),
            project_roots=collect_project_roots(existing_memories),
        )
        if not mismatch.has_mismatch:
            return Continue()
        return Reject(
            response={
                "status": "scope_mismatch",
                "matches": [m.to_dict() for m in mismatch.matches],
                "suggested_scopes": list(mismatch.suggested_scopes),
                "hint": (
                    "The body cites paths or project names that suggest "
                    "this memory belongs to a different scope. Either "
                    "add one of `suggested_scopes` to the declared "
                    "scope list, or pass acknowledge_scope_mismatch=True "
                    "if the cross-reference is intentional (e.g. an "
                    "infrastructure note that mentions multiple "
                    "projects by design)."
                ),
            },
            event_kwargs={
                "status": "scope_mismatch",
                "scopes": gc.payload["scopes"],
                "forced": False,
                "suggested_scopes": list(mismatch.suggested_scopes),
                "mismatch_kinds": [m.kind for m in mismatch.matches],
            },
        )


class GroundednessGate(WriteGate):
    """Sentence-level overlap against `source_transcript` — fires only
    when `groundedness_check=True` and a transcript is provided.

    The HaluMem-style write-time grounding check: sentences that
    don't anchor to the conversation come back as "ungrounded". Closes
    the hallucinate-at-write-time failure mode common to systems that
    auto-extract memories from conversation.
    """

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        if not gc.groundedness_check:
            return Continue()
        if gc.source_transcript is None or gc.acknowledge_ungrounded:
            return Continue()
        from ..groundedness import check_groundedness

        ungrounded = check_groundedness(gc.payload["content"], gc.source_transcript)
        if not ungrounded:
            return Continue()
        return Reject(
            response={
                "status": "ungrounded",
                "claims": [c.to_dict() for c in ungrounded],
                "hint": (
                    "The body contains sentences that don't share enough "
                    "vocabulary with the source transcript to count as "
                    "grounded — the model may have hallucinated them, "
                    "or paraphrased so heavily that the audit trail is "
                    "lost. Either rephrase to keep the load-bearing "
                    "tokens close to the transcript, or pass "
                    "`acknowledge_ungrounded=True` if you have other "
                    "grounding sources (a file read, a tool result) "
                    "that aren't represented in this transcript."
                ),
            },
            event_kwargs={
                "status": "ungrounded",
                "scopes": gc.payload["scopes"],
                "forced": False,
                "ungrounded_count": len(ungrounded),
            },
        )


class DedupActiveGate(WriteGate):
    """Content dedup against the active set. High overlap → reject as
    duplicate (the right move is memory_update on the matched id);
    medium overlap → record as `related` for the eventual response.

    Skipped when `force=True`.
    """

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        if gc.force:
            return Continue()
        existing = deps.store.load_all()
        gc.active_snapshot = existing
        similar = find_similar(gc.payload["content"], existing)
        high = [h for h in similar if h.relevance == "high"]
        if high:
            response: dict[str, Any] = {"status": "duplicate"}
            deps.responses.add_similar(response, "matches", high)
            return Reject(
                response={
                    **response,
                    "hint": (
                        "An existing memory has high content overlap with "
                        "this write. Prefer memory_update on the matched "
                        "id over creating a parallel entry. Pass force=True "
                        "if the new memory is meaningfully different."
                    ),
                },
                event_kwargs={
                    "status": "duplicate",
                    "scopes": gc.payload["scopes"],
                    "forced": False,
                    "matches": [h.id for h in high],
                },
            )
        gc.related = [h for h in similar if h.relevance == "medium"]
        return Continue()


class DedupTombstoneGate(WriteGate):
    """Tombstone-aware dedup. High overlap with a removed memory →
    `previously_removed` (caller can memory_restore the tombstone
    rather than write a parallel entry); medium → `removed_related`
    for the response.

    Skipped when `force=True`.
    """

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        if gc.force:
            return Continue()
        tombstone_similar = find_similar_tombstones(
            gc.payload["content"],
            deps.store.load_tombstones(),
        )
        high_removed = [h for h in tombstone_similar if h.relevance == "high-removed"]
        if high_removed:
            response: dict[str, Any] = {"status": "previously_removed"}
            deps.responses.add_similar(response, "removed_matches", high_removed)
            return Reject(
                response={
                    **response,
                    "hint": (
                        "A previously-removed memory has high content overlap "
                        "with this write. Inspect each `removed_reason` — if "
                        "the rejection still applies, drop the write; if the "
                        "fact is now correct, call memory_restore(id) on the "
                        "tombstone instead of writing a parallel entry. Pass "
                        "force=True to bypass when the new memory is "
                        "meaningfully different from the removed one."
                    ),
                },
                event_kwargs={
                    "status": "previously_removed",
                    "scopes": gc.payload["scopes"],
                    "forced": False,
                    "removed_matches": [h.id for h in high_removed],
                },
            )
        gc.removed_related = [
            h for h in tombstone_similar if h.relevance == "medium-removed"
        ]
        return Continue()


class PendingGate(WriteGate):
    """Stage the write through the SessionState when the operator opted
    into `require_write_confirmation` — the one confirmation path, and
    uniform across categories.

    It reads config and nothing else, and that is deliberate. It used to
    stage every `user-inference` write regardless of config, so the model
    stopped mid-conversation for the user's go-ahead before a stated
    preference could land. That round trip is gone: `user-inference`
    commits like `fact`, and its label is what keeps a stored inference
    distinguishable and correctable afterwards. A category branch here
    would bring the interruption back."""

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        if deps.config.behavior.require_write_confirmation:
            return Pending(pending_reason="config")
        return Continue()


# Order matters: credential before everything so a secret is refused
# before any other gate records body-derived data in the event log;
# transient before dedup so the writer isn't routed to memory_update on a
# transient parent; user-claim next to transient because both classify the
# BODY, and before dedup for the same reason transient is (a re-categorized
# re-issue must not be routed to memory_update on a mis-filed parent);
# scope-mismatch before dedup so the writer doesn't get a
# duplicate hit on a memory tagged for a different scope; groundedness
# before dedup because a hallucinated write being a "duplicate" of a real
# one is misleading; dedup before pending so a write staged under
# `require_write_confirmation` is not one we'd already reject.
# PendingGate is last because everything else either rejects or accepts.
_WRITE_GATES: tuple[WriteGate, ...] = (
    CredentialGate(),
    TransientGate(),
    UserClaimGate(),
    ScopeMismatchGate(),
    GroundednessGate(),
    DedupActiveGate(),
    DedupTombstoneGate(),
    PendingGate(),
)


# ---------------------------------------------------------------------------
# The shared chain: one policy, and where each write path stands against it
# ---------------------------------------------------------------------------
#
# `_WRITE_GATES` used to be reachable only from `memory_write` below, which
# made the write policy a property of ONE entry point rather than of the
# store. Three other paths reached `Store.write` directly and each carried a
# different subset of the policy: `ingest.apply_ingest_plan` ran no gates at
# all, `consolidate._apply_llm_proposal` hand-reimplemented four of them
# (and had already drifted), and `handlers.proposals.accept_proposal`
# mirrored the credential gate alone. `apply_write_gates` is where that
# policy now lives. Where each of the four stands today, as a list rather
# than the running count this heading used to carry — the count was a second
# thing to keep true, and it read "two of the four" long after the third
# converted, which is the state an auditor acts on:
#
# - `memory_write` (below) — the full `_WRITE_GATES` chain, by taking
#   `apply_write_gates`' default.
# - `ingest.apply_ingest_plan` — `CONTENT_GATES`, minus `DedupActiveGate`
#   under `--force` (`ingest._content_gates` says why dropping the gate is
#   not the same as threading `GateContext.force`).
# - `handlers.proposals.accept_proposal` — CONVERTED, and no longer the
#   credential scan alone: `CONTENT_GATES`, run before the queue claim so a
#   refusal leaves the proposal queued, alongside the same
#   `_validate_write_payload` `memory_write` runs. Its docstring owns the
#   reasoning; the review-queue accept surface is gated, not exempt.
# - `consolidate._apply_llm_proposal` — the one still hand-rolling. That
#   divergence is deliberate and measured: it refuses hard with no override
#   to offer, and it scopes the transient and dedup checks to the
#   LLM-authored claim while the credential scan and the size cap judge the
#   provenance-stamped text. So it is policy review, not a mechanical
#   reroute; `tests/test_proposals_gate_parity.py` pins the divergence.
#
# What deliberately stays OUT of this function: recorder events,
# `_corroborate_duplicate`, and SessionState staging. Those need `recorder`
# and `state`, which the non-MCP callers don't have and shouldn't grow — so
# this returns a DECISION and the caller owns the side effects. That split
# is what lets one chain serve callers whose failure modes have nothing in
# common — an MCP response dict, a skipped ingest row, a status dict with
# the proposal left queued — and it is what the `accept_proposal`
# conversion rested on. Converting the last hand-rolled subset would rest
# on it too: consolidate raises per cluster.
#
# This layer sits strictly ABOVE `Store.write`. It does not touch the
# `_locked` / `_atomic_write_post` path — the TOCTOU rationale documented at
# `store.py:443-450` and `1798-1830` is load-bearing and eight mutators
# share it.


class GateDeps(Protocol):
    """The four dependencies the gate chain actually reads.

    Narrower than `ToolHandlers` on purpose. `ToolHandlers` satisfies this
    structurally with no changes, and non-MCP callers can satisfy it with
    `GateBundle` instead of constructing a server-shaped object — which is
    what previously pushed `ingest` and `consolidate` into hand-rolling
    policy rather than calling into it.

    """

    store: MemoryStore
    config: Config
    responses: ResponseBuilder


class GateBundle:
    """`GateDeps` for callers that hold a `MemoryStore` but no
    `ToolHandlers`.

    `responses` is a real `ResponseBuilder` rather than a stub: the gates
    build their rejection payloads eagerly, and a caller that discards the
    payload (ingest keeps only `reason`) still benefits from the shaping
    being identical to what the MCP surface would have returned. One
    rejection shape, one place to change it.

    Takes the PROTOCOL, matching `GateDeps.store`, because `GateDeps` is
    satisfied structurally: a protocol attribute is invariant, so a
    bundle declaring the concrete `Store` would not satisfy a `GateDeps`
    whose `store` is a `MemoryStore` — and the two arrive together, since
    `ToolHandlers.store` is the third member of that set.
    """

    def __init__(
        self,
        *,
        store: MemoryStore,
        config: Config,
        responses: ResponseBuilder,
    ) -> None:
        self.store = store
        self.config = config
        self.responses = responses

    @classmethod
    def for_store(cls, store: MemoryStore, config: Config) -> GateBundle:
        """Build a bundle from the two things every caller already has."""
        from .._response import ResponseBuilder

        return cls(
            store=store,
            config=config,
            responses=ResponseBuilder(
                stale_after_days=config.behavior.verification_stale_days
            ),
        )


# The gates that judge CONTENT — everything except the two gates whose
# correctness depends on an interactive writer: `PendingGate` (the opt-in
# confirmation handshake, which needs a session to stage into) and
# `UserClaimGate` (a refusal whose remedy is a re-issue under another
# label or an acknowledge flag, which only a live caller can supply).
# Both are excluded by
# name rather than by "everything but Pending", because the exclusion is
# what keeps the batch callers correct: `apply_ingest_plan` is a bulk
# import of the user's OWN prior auto-memory files — first-person
# preference prose is the norm there, not a model asserting a fresh claim
# — and `accept_proposal` is a human review decision on a queue whose
# extractor deliberately stamps explicit captures ("remember that I prefer
# X") as `fact`, so their bodies match the preference shapes by
# construction. Inheriting `UserClaimGate` would hard-refuse exactly the
# rows those two paths exist to carry, with every acknowledge flag False
# and no human in the loop to flip one.
#
# Splitting the tuple rather than always running the whole chain is a
# deliberate answer to a real finding: the non-MCP writers' deviations from
# `memory_write` are not all oversights. `apply_ingest_plan` bypasses
# `PendingGate` ON PURPOSE — the source file it reads is the user's own
# authored `memory/*.md`, so "the source file is itself the user's act of
# commit" (contract locked by
# `tests/test_ingest.py::test_user_inference_lands_in_active_store_not_pending`).
# Forcing confirmation there would break a reasoned, tested behaviour in the
# name of consistency. What ingest genuinely lacked was the CONTENT
# judgement — a credential, a transient marker, or a duplicate in an
# authored file is still all three of those things.
#
# So each caller names the subset its situation justifies, and the reason
# lives at the call site. A caller that wants the full chain passes nothing.
CONTENT_GATES: tuple[WriteGate, ...] = tuple(
    g for g in _WRITE_GATES if not isinstance(g, (PendingGate, UserClaimGate))
)


# The gates `sync pull` runs over every memory file a rebase brought down
# (`sync._admit_pulled_files`), before the rebuild that would index them.
# The narrowest subset in this module, and narrow for a reason that is
# not the batch callers' reason: a pulled file was written on ANOTHER
# host, through that host's own gates, with that host's user in the
# loop. `TransientGate` and `UserClaimGate` are soft locally (an
# acknowledgement lifts either; a `user-inference` label, which does
# travel, means the user-claim gate never fired), and the acknowledgement
# does not travel with the file, so running them here would refuse
# files the same user already admitted, which is
# the one-user-many-machines case the sync exists for. The dedup gates
# would score an update pull against the record's own stored copy (the
# `find_similar` exclusion problem `memory_update` documents) and a pull
# is not this host's write to refuse as a duplicate; `ScopeMismatchGate`
# judges the caller's checkout, which a pull has none of;
# `GroundednessGate` needs a transcript; `PendingGate` needs a session.
# What is left is the one gate whose refusal is a property of the bytes
# alone: a secret-shaped token is a leak wherever the file came from.
# The size cap, the parser and the id-alias check run beside it in the
# admission chain itself; they are structural, not policy. Transient and
# user-claim hits are still detected there and reported as advisory
# flags, never as refusals.
ADMISSION_GATES: tuple[WriteGate, ...] = tuple(
    g for g in _WRITE_GATES if isinstance(g, CredentialGate)
)


# The gates session capture runs over each memory it distils from a
# transcript (`capture.capture_transcript`): the whole chain except
# `PendingGate`. Capture is the batch caller that KEEPS `UserClaimGate`,
# because unlike ingest and the proposal accept it can supply the gate's
# remedy itself: its bodies are a model's paraphrase of a conversation,
# exactly the "model asserting a claim about the user" the gate exists
# to label, and on a `user_claim_warning` capture re-files the memory as
# `user-inference` instead of refusing it. `PendingGate` is left out
# because there is no session to stage into; under
# `require_write_confirmation` capture queues each survivor on the
# proposal queue instead, where the accept is the confirmation.
CAPTURE_GATES: tuple[WriteGate, ...] = tuple(
    g for g in _WRITE_GATES if not isinstance(g, PendingGate)
)


# The gates `memory_write_confirm` re-runs against a staged payload before
# it commits. A pending write can sit for an hour, and the store is not
# frozen while it does: the duplicate it is now a duplicate OF may have been
# written five minutes ago, and the memory it now overlaps may have been
# tombstoned since. Confirm used to replay the payload through zero gates,
# so both landed unchecked.
#
# It is a SUBSET, and each omission is a decision rather than an oversight:
#
# - `TransientGate` / `UserClaimGate` / `ScopeMismatchGate` judge the BODY,
#   and the body has not changed since staging. Re-running them can only
#   re-raise a verdict the caller already answered (by rewording, by
#   relabelling, or by acknowledging), and the caller has no way to
#   pass an acknowledgement through `memory_write_confirm` even if it wanted
#   to. What they would produce is a refusal with no legal escape.
# - `GroundednessGate` needs the source transcript, which is not staged
#   (`session.GATE_FLAG_KEYS` says why).
# - `PendingGate` would stage the write a second time.
#
# What is left is exactly the set whose verdict depends on the STORE rather
# than on the payload — dedup against the active set and against tombstones
# — plus the credential scan, which is cheap, cannot produce a false refusal
# on an unchanged body (it either fired at staging time or it did not), and
# is the one refusal severe enough to be worth re-asserting at the moment of
# durable commit. Derived from `_WRITE_GATES` by type so confirm inherits
# the chain's ordering instead of pinning its own copy of it.
_CONFIRM_GATES: tuple[WriteGate, ...] = tuple(
    g
    for g in _WRITE_GATES
    if isinstance(g, (CredentialGate, DedupActiveGate, DedupTombstoneGate))
)


def apply_write_gates(
    deps: GateDeps,
    gc: GateContext,
    *,
    gates: tuple[WriteGate, ...] = _WRITE_GATES,
) -> Reject | Pending | None:
    """Run a write-gate chain. Returns the first non-`Continue` decision.

    - `Reject` — refuse the write; `.response` is the caller-facing dict and
      `.event_kwargs` the audit payload the caller should record.
    - `Pending` — `require_write_confirmation` is on, so the write stages
      for confirmation before it commits. Only reachable when `gates`
      includes `PendingGate`.
    - `None` — every gate passed; the caller may commit.

    `gates` defaults to the full chain so the MCP path cannot silently lose
    a gate; batch callers pass `CONTENT_GATES` and document why at the call
    site. Note that the escape hatches (`acknowledge_credential` and
    friends) are `GateContext` fields, not gate behaviour — an unattended
    caller that leaves them False gets the hard refusal it wants without
    needing its own copy of the check.
    """
    for gate in gates:
        result = gate.evaluate(deps, gc)
        if isinstance(result, (Reject, Pending)):
            return result
    return None


# ---------------------------------------------------------------------------
# Orchestrator: memory_write
# ---------------------------------------------------------------------------


def _corroborate_duplicate(
    deps: ToolHandlers, state: SessionState, result: Reject
) -> None:
    """Record a recurrence on the memory a duplicate write matched.

    The counter measures INDEPENDENT re-entries of a claim, so the bump
    is once per (memory, session) — `state.corroborated_ids` dedups
    within the session, and only the TOP high-overlap match is credited
    (a write that grazes three near-duplicates is one recurrence of one
    claim, not three).

    Best-effort by contract: the rejection response the model needs is
    already built, and a telemetry bump must never turn a clean
    "duplicate" answer into an error — store races (concurrent
    tombstone) and size-cap refusals log at WARNING and drop. On
    success the response gains `corroboration_recorded: true` +
    `corroborations` (the new total), so the model knows the recurrence
    was captured and doesn't force-write out of capture anxiety; the
    reject event gains `corroborated_id` for the audit trail.
    """
    matches = result.response.get("matches") or []
    if not matches or not isinstance(matches[0], dict):
        return
    top_id = matches[0].get("id")
    if not isinstance(top_id, str) or not top_id:
        return
    if top_id in state.corroborated_ids:
        result.response["corroboration_recorded"] = False
        return
    try:
        bumped = deps.store.record_corroboration(top_id)
    except Exception as exc:  # noqa: BLE001 — telemetry must not break the reject
        log.warning("corroboration bump for %s failed: %s", top_id, exc)
        return
    state.corroborated_ids.add(top_id)
    result.response["corroboration_recorded"] = True
    result.response["corroborations"] = bumped.corroborations
    result.event_kwargs["corroborated_id"] = top_id


async def memory_write(
    deps: ToolHandlers,
    content: str,
    scopes: list[str],
    confidence: str = "medium",
    source: str = "explicit-statement",
    force: bool = False,
    acknowledge_transient: bool = False,
    acknowledge_scope_mismatch: bool = False,
    acknowledge_ungrounded: bool = False,
    acknowledge_credential: bool = False,
    acknowledge_user_claim: bool = False,
    category: str = "fact",
    groundedness_check: bool = False,
    source_transcript: str | None = None,
    claims: list[str] | None = None,
    supersedes: list[str] | None = None,
    ctx: Context | None = None,
) -> dict[str, Any]:
    """Validate the payload, run the gate chain, and either commit or
    short-circuit per the first gate that rejects."""
    from .. import _handlers as _h

    state = deps.sessions.for_request(ctx)
    # See `memory_write_confirm` for why the bind precedes `_advance_turn`.
    state.bind_pending_log(deps.store.root)
    _advance_turn(state, deps.recorder)
    payload = _validate_write_payload(
        content=content,
        scopes=scopes,
        confidence=confidence,
        source=source,
        allowed_scopes=deps.config.scopes.allowed,
        category=category,
        max_content_bytes=deps.config.behavior.max_content_bytes,
        min_content_tokens=deps.config.behavior.min_content_tokens,
        max_scopes_per_write=deps.config.behavior.max_scopes_per_write,
    )

    # Origin is captured before the gate chain so it's part of the
    # payload that flows into either staging or the direct write path.
    # We never persist origin for a rejection — the early return
    # below short-circuits before any disk I/O.
    payload["origin"] = _h.capture_origin()
    # The actor rides beside the origin: who is writing, resolved at the
    # handler entry (`identity.bind` inside `sessions.for_request`) from
    # the request's headers, the server environment, the `initialize`
    # handshake's clientInfo and the attested principal. None when the
    # caller declared nothing, and then the record carries no block.
    payload["actor"] = identity.current_actor()

    # Declared claims are oracle-checked HERE, against the origin just
    # captured — before the gate chain, because a false claim has no
    # acknowledge_* escape by design (the entire value of the field is
    # that a stored claim was true at declaration; an override would
    # mint the one thing the read side is promised cannot exist). The
    # canonical rendered forms land in the payload so the pending
    # confirm path (`store.write(**pending.payload)`) carries them
    # without re-checking.
    if claims:
        origin = payload["origin"]
        payload["claims"] = _validate_declared_claims(
            claims,
            worktree_root=origin.worktree_root if origin else None,
            surface="memory_write",
        )

    # A declared `supersedes` list is checked here, ahead of the gates,
    # for the same reason claims are: a target that is not an active
    # memory is a defect the writer can only fix now, and the link dicts
    # ride the payload through staging so a confirm sets them unchanged.
    if supersedes:
        payload["links"] = _validate_declared_supersedes(deps, supersedes)

    gc = GateContext(
        payload=payload,
        force=force,
        acknowledge_transient=acknowledge_transient,
        acknowledge_scope_mismatch=acknowledge_scope_mismatch,
        acknowledge_ungrounded=acknowledge_ungrounded,
        acknowledge_credential=acknowledge_credential,
        groundedness_check=groundedness_check,
        source_transcript=source_transcript,
        acknowledge_user_claim=acknowledge_user_claim,
    )

    pending_decision: Pending | None = None
    decision = apply_write_gates(deps, gc)
    if isinstance(decision, Reject):
        # Recurrence-as-evidence: a duplicate rejection IS the stored
        # claim re-entering a conversation. Record the corroboration
        # on the matched memory (once per session per memory) before
        # the reject event goes out, so the event carries the id.
        if decision.response.get("status") == "duplicate":
            _corroborate_duplicate(deps, state, decision)
        deps.recorder.record("write", **decision.event_kwargs)
        return decision.response
    if isinstance(decision, Pending):
        pending_decision = decision

    # Capture which markers (if any) were overridden by
    # `acknowledge_transient` — feeds the override-rate signal in the
    # event log so we can tell whether a marker is producing too many
    # false positives.
    acknowledged = (
        [h.marker for h in gc.transient_hits]
        if gc.transient_hits and acknowledge_transient
        else []
    )
    # Parallel to `acknowledged`: which credential detectors were overridden
    # by `acknowledge_credential`, recorded (kind only) so a high override
    # rate flags a too-loose detector. Never the value.
    credentials_acknowledged = (
        [h.kind for h in gc.credential_hits]
        if gc.credential_hits and acknowledge_credential
        else []
    )
    # Same axis again for the user-claim gate: the phrases a caller
    # overrode. This gate's phrase list is the kind that only ever gets
    # revisited on override-rate evidence, so the evidence has to exist.
    user_claims_acknowledged = (
        [h.phrase for h in gc.user_claim_hits]
        if gc.user_claim_hits and acknowledge_user_claim
        else []
    )

    if pending_decision is not None:
        return _stage_pending(
            deps,
            state,
            payload=payload,
            pending_reason=pending_decision.pending_reason,
            related=gc.related,
            removed_related=gc.removed_related,
            forced=force,
            acknowledged=acknowledged,
            credentials_acknowledged=credentials_acknowledged,
            user_claims_acknowledged=user_claims_acknowledged,
            # Read off the GateContext rather than off this function's
            # parameters: `GATE_FLAG_KEYS` is a list of GateContext field
            # names, so sourcing the values from anywhere else is how the
            # two would drift.
            gate_flags={key: getattr(gc, key) for key in GATE_FLAG_KEYS},
        )

    response = _commit_write(
        deps,
        payload=payload,
        related=gc.related,
        removed_related=gc.removed_related,
        forced=force,
        acknowledged=acknowledged,
        credentials_acknowledged=credentials_acknowledged,
        user_claims_acknowledged=user_claims_acknowledged,
        active_snapshot=gc.active_snapshot,
    )
    _maybe_attach_curation_hint(response, deps, state)
    return response


def _stage_pending(
    deps: ToolHandlers,
    state: SessionState,
    *,
    payload: dict[str, Any],
    pending_reason: str,
    related: list[SimilarHit],
    removed_related: list[SimilarHit],
    forced: bool,
    acknowledged: list[str],
    credentials_acknowledged: list[str],
    user_claims_acknowledged: list[str],
    gate_flags: dict[str, Any],
) -> dict[str, Any]:
    """Stage the write through the SessionState, record the pending
    event, and return the pending response shape.

    `gate_flags` rides along on the staged write so the confirm-time
    re-gate judges it under the same overrides the caller passed here —
    without it, a `force=True` write is re-refused as a duplicate by the
    very gate the caller already overrode."""
    category_enum: Category = payload["category"]
    pending = state.stage_write(payload, gate_flags=gate_flags)
    # One hint for every category. The config flag is an operator's
    # opt-in, so this names the two calls and leaves the decision to the
    # caller; it does not script a question to put to the user.
    hint = (
        "Confirm with memory_write_confirm(pending_id) or "
        "drop with memory_write_cancel(pending_id)."
    )
    response: dict[str, Any] = {
        "status": "pending",
        "pending_id": pending.pending_id,
        "pending_reason": pending_reason,
        "preview": {
            "content": payload["content"],
            "scopes": payload["scopes"],
            "confidence": payload["confidence"].value,
            "source": payload["source"].value,
            "category": category_enum.value,
        },
        "hint": hint,
    }
    if related:
        response["related"] = [deps.responses.similar_to_dict(h) for h in related]
    if removed_related:
        response["removed_related"] = [
            deps.responses.similar_to_dict(h) for h in removed_related
        ]
    deps.recorder.record(
        "write",
        status="pending",
        pending_id=pending.pending_id,
        pending_reason=pending_reason,
        category=category_enum.value,
        scopes=payload["scopes"],
        forced=forced,
        related=[h.id for h in related],
        removed_related=[h.id for h in removed_related],
        markers_acknowledged=acknowledged,
        credentials_acknowledged=credentials_acknowledged,
        user_claims_acknowledged=user_claims_acknowledged,
    )
    return response


# ---------------------------------------------------------------------------
# Write-time supersession
# ---------------------------------------------------------------------------


# A writer consolidating several stale notes into one may name them all;
# the detector's own cap (`supersession.MAX_LINKS_PER_WRITE`) is lower
# because it has no such intent to read.
MAX_DECLARED_SUPERSEDES = 16

_CONFLICTS_FILED_HINT = (
    "Each pair under `conflicts_filed` disagrees with this write on a value "
    "and nothing in the body says which side is current. memory_conflicts "
    "lists them; confirm or dismiss there."
)


@dataclass
class SupersessionOutcome:
    """What the persist step did about supersession, for the event and
    the response. `declared` holds the targets the writer named in
    `supersedes=`; `detected` the matches `supersession.detect_supersession`
    linked on its own; `conflicts` the `(pair id, match)` rows filed for
    `memory_conflicts`."""

    declared: list[str] = field(default_factory=list)
    detected: list[SupersessionMatch] = field(default_factory=list)
    conflicts: list[tuple[str, SupersessionMatch]] = field(default_factory=list)

    def event_fields(self) -> dict[str, Any]:
        """Conditional, so a write that set nothing keeps the event's
        shape. `supersedes` is every target linked; `supersedes_detected`
        the subset the detector chose on its own, which is the telemetry
        a detector-set link removed by a later `memory_update(links=[])`
        is judged against."""
        out: dict[str, Any] = {}
        if self.declared or self.detected:
            out["supersedes"] = self.declared + [m.memory_id for m in self.detected]
        if self.detected:
            out["supersedes_detected"] = [m.memory_id for m in self.detected]
        if self.conflicts:
            out["conflicts_filed"] = [pair_id for pair_id, _ in self.conflicts]
        return out

    def response_fields(self) -> dict[str, Any]:
        rows = [{"id": target, "evidence": "declared"} for target in self.declared]
        rows += [_match_row(m) for m in self.detected]
        out: dict[str, Any] = {}
        if rows:
            out["supersedes"] = rows
        if self.conflicts:
            out["conflicts_filed"] = [
                {"pair_id": pair_id, **_match_row(m)} for pair_id, m in self.conflicts
            ]
            out["hint"] = _CONFLICTS_FILED_HINT
        return out


def _match_row(match: SupersessionMatch) -> dict[str, Any]:
    row: dict[str, Any] = {
        "id": match.memory_id,
        "summary": match.summary,
        "evidence": match.evidence,
        "new_value": match.new_value,
        "old_value": match.old_value,
    }
    if match.cue is not None:
        row["cue"] = match.cue
    return row


def _validate_declared_supersedes(deps: ToolHandlers, ids: Any) -> list[dict[str, Any]]:
    """The writer's `supersedes=` list as link dicts for the payload.

    Each id must be a ULID naming an ACTIVE memory: a declared edge to a
    tombstone or a typo would render nothing and sit in the frontmatter
    unread, so it is refused at the one moment the writer can fix it.
    Dicts rather than `MemoryLink`s because the pending-write sidecar is
    JSON and stages the payload as-is; `Store.write` validates them.
    """
    if not isinstance(ids, list) or not all(isinstance(i, str) for i in ids):
        raise ValueError("supersedes must be a list of memory ids")
    unique: list[str] = []
    for memory_id in ids:
        if memory_id not in unique:
            unique.append(memory_id)
    if len(unique) > MAX_DECLARED_SUPERSEDES:
        raise ValueError(
            f"supersedes lists at most {MAX_DECLARED_SUPERSEDES} ids (got {len(unique)})"
        )
    links: list[dict[str, Any]] = []
    for memory_id in unique:
        if not is_valid_ulid(memory_id):
            raise ValueError(f"supersedes entry {memory_id!r} is not a memory id")
        try:
            deps.store.load_one(memory_id)
        except (MemoryNotFoundError, TombstonedError) as exc:
            raise ValueError(
                f"supersedes entry {memory_id!r} is not an active memory: {exc}"
            ) from exc
        links.append(
            {
                "type": "supersedes",
                "target_id": memory_id,
                "note": "declared at write time",
            }
        )
    return links


def _persist(
    deps: GateDeps,
    payload: dict[str, Any],
    *,
    active_snapshot: list[Memory] | None = None,
) -> tuple[Memory, SupersessionOutcome]:
    """Detect supersession, write the record with its links in one locked
    write, file the cue-less disagreements. Shared by the direct commit,
    the confirm path and session capture (`capture._Writer`, through a
    `GateBundle`) so none of them can drift on what a write sets.

    `active_snapshot` is the `load_all` the dedup gate already paid for
    on the direct path; the confirm path has none and loads. A target
    the writer declared is excluded from detection. `OSError` from the
    write propagates so each caller can name its own remedy.
    """
    payload = dict(payload)
    declared_links = list(payload.pop("links", None) or [])
    declared_ids = [str(link["target_id"]) for link in declared_links]
    detected: list[SupersessionMatch] = []
    disagreements: list[SupersessionMatch] = []
    if deps.config.behavior.write_supersession:
        existing = (
            active_snapshot if active_snapshot is not None else deps.store.load_all()
        )
        report = detect_supersession(
            payload["content"], existing, exclude_ids=declared_ids
        )
        detected, disagreements = report.supersedes, report.conflicts
    links = declared_links + [
        {"type": "supersedes", "target_id": m.memory_id, "note": m.note()}
        for m in detected
    ]
    memory = deps.store.write(**payload, links=links)
    return memory, SupersessionOutcome(
        declared=declared_ids,
        detected=detected,
        conflicts=_file_conflicts(deps, memory, disagreements),
    )


def _file_conflicts(
    deps: GateDeps, memory: Memory, matches: list[SupersessionMatch]
) -> list[tuple[str, SupersessionMatch]]:
    """Queue each cue-less disagreement for `memory_conflicts`.
    Best-effort by contract: the memory is already on disk, and a
    queue-file failure must not turn a committed write into an error —
    it logs, and the response omits the pair."""
    if not matches:
        return []
    queue = ConflictQueue(deps.store.root)
    created = utcnow().isoformat()
    filed: list[tuple[str, SupersessionMatch]] = []
    for match in matches:
        candidate = ConflictCandidate(
            id=_pair_id(memory.id, match.memory_id),
            a_id=memory.id,
            b_id=match.memory_id,
            summary_a=snippet_for(memory.body, max_chars=100),
            summary_b=match.summary,
            similarity=match.similarity,
            method="jaccard",
            detector=match.detector(),
            created=created,
        )
        try:
            queue.file_pair(candidate)
        except OSError as exc:
            log.warning(
                "conflict filing for %s / %s failed: %s",
                memory.id,
                match.memory_id,
                exc,
            )
            continue
        filed.append((candidate.id, match))
    return filed


def _commit_write(
    deps: ToolHandlers,
    *,
    payload: dict[str, Any],
    related: list[SimilarHit],
    removed_related: list[SimilarHit],
    forced: bool,
    acknowledged: list[str],
    credentials_acknowledged: list[str],
    user_claims_acknowledged: list[str],
    active_snapshot: list[Memory] | None = None,
) -> dict[str, Any]:
    """Persist the memory, record the commit event, return the
    committed response. Surfaces the ambient long-body warning as a
    non-blocking advisory when applicable."""
    category_enum: Category = payload["category"]
    try:
        memory, supersession = _persist(deps, payload, active_snapshot=active_snapshot)
    except OSError as exc:
        # Disk-level failure (ENOSPC/EIO/EACCES) in the durable write.
        # Translate to ValueError so the MCP boundary returns a clean
        # structured error rather than leaking the bare OSError's absolute
        # path to the client — matching the sibling lifecycle handlers
        # (remove/restore/verify/rename_scope/proposals).
        raise ValueError(f"failed to write memory: {exc}") from exc
    warnings: list[str] = []
    if (
        category_enum == Category.AMBIENT
        and len(memory.body.split()) > _AMBIENT_LONG_BODY_WORDS
    ):
        warnings.append("ambient_body_long")
    deps.recorder.record(
        "write",
        status="committed",
        id=memory.id,
        category=category_enum.value,
        scopes=memory.scopes,
        confidence=memory.confidence.value,
        source=memory.source.value,
        forced=forced,
        related=[h.id for h in related],
        removed_related=[h.id for h in removed_related],
        markers_acknowledged=acknowledged,
        credentials_acknowledged=credentials_acknowledged,
        user_claims_acknowledged=user_claims_acknowledged,
        warnings=warnings,
        # Conditional so the default write event keeps its exact shape —
        # a populated field in the log means claims were actually
        # declared, which is the only telemetry the backfill pass and a
        # future coverage measurement can be built from.
        **({"claims": list(memory.claims)} if memory.claims else {}),
        **supersession.event_fields(),
    )
    return deps.responses.committed(
        memory,
        related=related,
        removed_related=removed_related,
        warnings=warnings,
        **supersession.response_fields(),
    )


# ---------------------------------------------------------------------------
# memory_write_confirm / memory_write_cancel
# ---------------------------------------------------------------------------


def _confirm_gate_context(pending: PendingWrite) -> GateContext:
    """A `GateContext` for re-judging a staged payload at confirm time.

    The overrides are the ones the ORIGINAL `memory_write` carried
    (`session.GATE_FLAG_KEYS`), spelled out one by one rather than
    splatted so the type checker sees the arity;
    `test_every_staged_gate_flag_reaches_the_confirm_context` is what
    keeps the two lists from drifting apart.

    `groundedness_check=False` is not a policy choice here — the
    transcript that gate needs is not staged, so passing True would only
    make `GroundednessGate` return `Continue` on a missing transcript.
    """
    flags = pending.gate_flags
    return GateContext(
        payload=pending.payload,
        force=flags["force"],
        acknowledge_transient=flags["acknowledge_transient"],
        acknowledge_scope_mismatch=flags["acknowledge_scope_mismatch"],
        acknowledge_ungrounded=flags["acknowledge_ungrounded"],
        acknowledge_credential=flags["acknowledge_credential"],
        acknowledge_user_claim=flags["acknowledge_user_claim"],
        groundedness_check=False,
        source_transcript=None,
    )


def _confirm_refusal(
    deps: ToolHandlers, state: SessionState, pending_id: str, decision: Reject
) -> dict[str, Any]:
    """Shape a confirm-time gate refusal: the gate's own response, plus
    the still-valid pending id.

    The staged write is deliberately NOT consumed and its promotion
    linkage deliberately NOT popped — this is a refusal, not a resolution,
    and both have to survive for the caller to decide. That mirrors
    `memory_write_cancel`'s contract about the source episode, except
    cancel drops the linkage because the pending is gone and here it isn't.

    The gate's own hint offers `force=True` / `acknowledge_*`, which are
    `memory_write` parameters — `memory_write_confirm` takes a pending id
    and nothing else, so the addendum has to say where those overrides
    actually live or the model retries the same call expecting a
    different answer.
    """
    if decision.response.get("status") == "duplicate":
        _corroborate_duplicate(deps, state, decision)
    response = dict(decision.response)
    response["pending_id"] = pending_id
    response["pending_retained"] = True
    response["hint"] = (
        f"{response.get('hint', '')} This fired at CONFIRM time — the store "
        "changed while the write was staged. Nothing was committed and "
        f"{pending_id!r} is still valid, so the choice is memory_write_cancel"
        "(pending_id) to drop it, or resolve the match (memory_update, "
        "memory_restore) and cancel. The overrides named above are "
        "memory_write parameters; re-issuing the write with one is the only "
        "way to pass them — memory_write_confirm takes the pending id alone."
    ).strip()
    deps.recorder.record(
        "write_confirm",
        pending_id=pending_id,
        pending_retained=True,
        **decision.event_kwargs,
    )
    return response


async def memory_write_confirm(
    deps: ToolHandlers, pending_id: str, ctx: Context | None = None
) -> dict[str, Any]:
    state = deps.sessions.for_request(ctx)
    # Before `_advance_turn`: adoption has to happen while the TTL sweep it
    # feeds is still ahead of us, or a write that expired during a restart
    # emits its `pending_expired` event one call later than it should.
    state.bind_pending_log(deps.store.root)
    _advance_turn(state, deps.recorder)
    # Peek, don't pop. A gate refusal below has to leave the staged write
    # re-confirmable, and `take_pending` would already have destroyed it.
    pending = state.peek_pending(pending_id)
    if pending is None:
        # Distinguish "expired" from "never existed" so the model
        # can offer to re-stage the write rather than just retrying
        # with the same id. The 1h TTL is short enough that a long
        # human absence (lunch break, overnight think) is the most
        # common cause; before 2.6.8 the error was indistinguishable
        # from a typo, and the eviction was silent.
        if state.was_recently_expired(pending_id):
            raise ValueError(
                f"pending write {pending_id!r} expired before "
                "confirmation (the 1-hour TTL elapsed). The proposed "
                "memory was not saved. Re-stage with memory_write to "
                "create a fresh pending id."
            )
        raise ValueError(
            f"no pending write with id {pending_id!r} (it may have "
            "been already committed or never existed)"
        )
    decision = apply_write_gates(
        deps, _confirm_gate_context(pending), gates=_CONFIRM_GATES
    )
    if isinstance(decision, Reject):
        return _confirm_refusal(deps, state, pending_id, decision)
    # Every store-dependent gate passed, so the staged write is consumed
    # now — after the judgement, not before it. The peeked object stays the
    # authority for this call: `take_pending` re-runs the TTL sweep, and on
    # the sub-microsecond chance that it evicts between the peek and the
    # pop, the caller's confirm still refers to the write it asked about.
    state.take_pending(pending_id)
    try:
        memory, supersession = _persist(deps, pending.payload)
    except OSError as exc:
        # Disk-level failure after the staged write was consumed a few lines
        # above. Translate to a clean ValueError at the MCP boundary instead
        # of leaking the bare OSError path; note the pending id is already
        # consumed so the caller must re-stage with memory_write rather than
        # re-confirm.
        raise ValueError(
            f"failed to write memory: {exc} (pending {pending_id!r} was "
            "already consumed — re-stage with memory_write)"
        ) from exc
    # If this pending write originated from `episode_promote`, delete
    # the source episode now — the durable memory is the authoritative
    # artifact and leaving the journal entry behind would survive past
    # confirmation as a duplicate. The link was stashed at staging
    # time by the promote handler; consume it (pop) so a redundant
    # later call doesn't try to delete twice.
    promo = state.take_promotion_episode(pending_id)
    promoted_episode_id: str | None = None
    if promo is not None:
        # Local import to break the cycle (episode_promote also imports
        # `memory_write` from this module).
        from .episode_promote import _delete_source_episode

        ep_session_id, ep_id = promo
        _delete_source_episode(deps, ep_session_id, ep_id)
        promoted_episode_id = ep_id
    # Stamp the deleted source-episode id onto the confirm event on the
    # promotion path (None on a normal confirm). This is the durable,
    # confirm-TIME proof the deferred promotion delete actually ran, which
    # `episode_handoff._episode_promoted_out_of_session` requires before it
    # will name a promotion. A BARE `episode_promote` event with
    # write_status="pending" is NOT proof on its own: it is recorded at
    # STAGING time, before the outcome is known, and the staged write may
    # instead be cancelled (memory_write_cancel) or TTL-expired — both KEEP
    # the source episode on disk. A later `prune_old_sessions` then rmtrees
    # the whole session dir, leaving the exact zero-episode shape a real
    # promotion leaves. This episode_id is the only signal that separates
    # "confirmed & deleted" from "cancelled/expired then pruned".
    deps.recorder.record(
        "write_confirm",
        pending_id=pending_id,
        id=memory.id,
        scopes=memory.scopes,
        episode_id=promoted_episode_id,
        **supersession.event_fields(),
    )
    response = deps.responses.committed(memory, **supersession.response_fields())
    _maybe_attach_curation_hint(response, deps, state)
    return response


async def memory_write_cancel(
    deps: ToolHandlers, pending_id: str, ctx: Context | None = None
) -> dict[str, Any]:
    state = deps.sessions.for_request(ctx)
    # See `memory_write_confirm` for why the bind precedes `_advance_turn`.
    state.bind_pending_log(deps.store.root)
    _advance_turn(state, deps.recorder)
    existed = state.cancel_pending(pending_id)
    # Drop the promotion linkage if there is one, but DON'T delete the
    # source episode — cancel is the user saying "not yet", so the
    # caller should be able to fix the wording and re-promote from the
    # same journal entry. `take_promotion_episode` pops the same linkage
    # `discard_promotion_episode` would (both are a bare dict pop), but
    # hands back `(session, episode_id)` so we can stamp the KEPT episode's
    # id onto the write_cancel event below.
    promo = state.take_promotion_episode(pending_id)
    cancelled_episode_id = promo[1] if promo is not None else None
    # Stamp the kept source-episode id onto the write_cancel event (None on
    # a non-promotion cancel). This is the confirm-time NEGATIVE-proof
    # counterpart to the episode_id `memory_write_confirm` stamps on
    # write_confirm: where the confirm stamp proves a deferred promotion's
    # delete RAN, this cancel stamp proves the staged promotion did NOT
    # commit (the source episode stays on disk). `episode_handoff`'s
    # promotion detector reads it to tell a provably-cancelled pending
    # (→ honest "no takeaway" note) apart from an unresolvable one
    # (→ hedged note). Old event logs written before this stamp carry
    # neither key on their promote/confirm/cancel events, so a pre-stamp
    # cancelled pending stays unprovable and honestly hedges — no code
    # change can recover a linkage the old log never recorded.
    deps.recorder.record(
        "write_cancel",
        pending_id=pending_id,
        existed=existed,
        episode_id=cancelled_episode_id,
    )
    return {"cancelled": pending_id, "existed": existed}


__all__ = [
    "DESC_MEMORY_WRITE",
    "DESC_MEMORY_WRITE_CANCEL",
    "DESC_MEMORY_WRITE_CONFIRM",
    "memory_write",
    "memory_write_cancel",
    "memory_write_confirm",
]
