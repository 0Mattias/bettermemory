"""The write-gate chain `memory_write` runs before the review.

`GateContext`, the `Continue` and `Reject` results, the `WriteGate` base,
its nine gates and `_WRITE_GATES`, the order they run in; the user-claim
detector (`_find_user_claims`, which `memory_update` shares) with its
sentence and list patterns; and the shared chain, `GateDeps`, `GateBundle`
and `apply_write_gates`. `handlers.write` re-exports every name here that
a caller imports from it, so no import path changes. The control-token
detector `ControlTokenGate` runs lives in `control_tokens.py`.

The gates live apart from `handlers.write` to keep each module under the
package's 2,000-line bound (ENG-96). `handlers.write` imports this module
and this module never imports it: beyond the standard library it imports
`control_tokens`, which imports nothing from the package, and modules
`handlers.write` imported before the split, none of which imports
`handlers.write`.
"""

from __future__ import annotations

import re
from dataclasses import dataclass
from collections.abc import Sequence
from typing import TYPE_CHECKING, Any, Protocol

from ..control_tokens import find_control_tokens
from ..credentials import find_credential_markers
from ..durability import (
    find_capture_rule_hits,
    find_transient_markers,
    in_quoted_span,
    quoted_spans,
)
from ..models import Category, Memory, SimilarHit, Source
from ..scope_match import (
    project_scopes_and_roots,
    detect_scope_mismatch,
)
from ..search_dedup import find_similar_in, find_similar_tombstones_in
from .. import capture as _capture
from .. import lifetimes as _lifetimes
from .. import standing as _standing
from ..store_ends import has_ended
from ..store_schema import MemoryNotFoundError, NotTombstonedError
from .write_matches import (
    ANOTHER_VALUE_HINT,
    REARRANGED_HINT,
    rearranges,
    spelled_alike,
)
from .write_settle import Alike

if TYPE_CHECKING:
    from collections.abc import Callable

    from .._response import ResponseBuilder
    from ..config import Config
    from ..store import Store
    from .everywhere import Named
    from .write_matches import Matches


# Sentence and list shaping for the user-claim gate below. These were the
# proposals extractor's patterns; the extractor left in 9.0 and the gate
# keeps the shapes it was pinned against.
_SENTENCE_SPLIT_RE = re.compile(r"(?<!\be\.g\.)(?<!\bi\.e\.)(?<=[.!?])\s+|\n+")
# Join a single newline into a space only when the prior char is not
# terminal punctuation, a colon or another newline, and the next line
# does not open with a list or quote marker.
_HARD_WRAP_RE = re.compile(r"(?<![.!?:\n])\n(?=\S)(?![-*+•>])(?!\d{1,3}[.)]\s)")
# Leading markdown list or quote markers, possibly stacked.
_LIST_PREFIX_RE = re.compile(r"^(?:[-*+•]\s+|\d{1,3}[.)]\s+|>\s+)+")
# Typographic single quotes to the ASCII apostrophe the patterns expect.
_SMART_APOSTROPHES = str.maketrans({"‘": "'", "’": "'"})
# One person speaking of themself. `we` and `our` are left out: in a memory
# they speak for a team ("We never deploy on Fridays", "Our staging database
# is ..."), and a team's rule or setup is no claim about a person.
_PREFERENCE_RE = re.compile(
    r"\b(i (?:prefer|like|love|hate|avoid|always|never|usually|use)\b"
    r"|i (?:want|need)\b(?!\s+you\b)"
    r"|i(?:'?m| am) using|i(?:'?ve| have) been using"
    r"|^my\s+(?:\w+\s+){0,4}?(?:is|are|was|were|prefers?|uses?|runs?|lives)\b)",
    re.IGNORECASE,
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
    `transient_hits`) is set by earlier gates so the commit can
    surface their findings: the committed response carries the related
    lists, and the commit event carries the acknowledged markers from
    `transient_hits` for the override-rate signal.
    """

    payload: dict[str, Any]
    force: bool
    acknowledge_transient: bool
    acknowledge_scope_mismatch: bool
    acknowledge_credential: bool
    acknowledge_user_claim: bool = False
    # The open batch a capture write's token named, or None for every other
    # write. Set, it turns on the capture gates; the orchestrator has
    # already cleared `force` and the acknowledge flags.
    capture: _capture.Batch | None = None
    # The memory whose slot this write takes, which it replaces and so
    # cannot repeat (`write_settle.slot_holder`).
    holder_id: str | None = None
    # What the memories the duplicate check found are to the body
    # (`write_settle.read_alike`). None for a caller that settles nothing.
    alike: Callable[[list[SimilarHit]], Alike] | None = None
    # Which removed memories the caller saw, and what replaced one
    # (`write_matches.Matches`). None for a caller that stands nowhere.
    matches: Matches | None = None
    # Whether the write is to hold in every project (`handlers.everywhere`).
    everywhere: bool = False
    # What of the caller's project the text of such a write names
    # (`everywhere.names_here`).
    here: Callable[[], Sequence[Named]] | None = None
    # Whether the duplicate gate's first match states another value: two
    # statements, and no recurrence of one.
    top_disputed: bool = False
    # Whether it holds the body's words but for their order or one small thing
    # (`write_matches.rearranges`): a repeat or a correction.
    top_rearranged: bool = False
    # The write's own standing score, None where the call gives none that can
    # be read yet: the review refuses a malformed one after the gates.
    standing: float | None = None
    # Outputs the gates accumulate as they pass — read by later gates
    # or the final commit step.
    credential_hits: list[Any] = None  # type: ignore[assignment]
    transient_hits: list[Any] = None  # type: ignore[assignment]
    user_claim_hits: list[Any] = None  # type: ignore[assignment]
    # The mismatches `acknowledge_scope_mismatch` waved through, for the
    # commit row's override evidence (ENG-108).
    scope_mismatch_hits: list[Any] = None  # type: ignore[assignment]
    related: list[SimilarHit] = None  # type: ignore[assignment]
    removed_related: list[SimilarHit] = None  # type: ignore[assignment]
    # Every active record, for a caller that already holds them and wants
    # the review and the persist step to read that list. The gates leave
    # it None: they and the steps after them read the store's digest.
    active_snapshot: list[Memory] | None = None

    def __post_init__(self) -> None:
        if self.credential_hits is None:
            self.credential_hits = []
        if self.transient_hits is None:
            self.transient_hits = []
        if self.user_claim_hits is None:
            self.user_claim_hits = []
        if self.scope_mismatch_hits is None:
            self.scope_mismatch_hits = []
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


GateResult = Continue | Reject


class WriteGate:
    """Common base; subclasses override ``evaluate``."""

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        raise NotImplementedError


class CredentialGate(WriteGate):
    """Secret-shaped-token check — reject bodies that embed a credential
    unless `acknowledge_credential`.

    Runs FIRST, before every other gate: the store is plain text whose
    signed log keeps every body, so persisting a live secret leaks it to
    disk, the audit log, and every copy — the highest-severity write to refuse,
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
                    "assignment). Describe the secret "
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


# ---------------------------------------------------------------------------
# Model-control tokens
# ---------------------------------------------------------------------------
#
# The detector, its token table and the source each family is read from
# live in `control_tokens.py`, which memory_update and the episode write
# import too. The gate below is memory_write's refusal and its hint.


#: The refusal's hint. No flag passes the gate, so the hint names the
#: remedies and no flag: the bare name for a delimited token, and for a
#: turn marker, which has no delimiters to drop, a quoted line.
_CONTROL_TOKEN_HINT = (
    "Not written: the body carries a chat-template control token, named "
    "in `markers` by its template family and its bare name. A stored body "
    "is read back into later sessions' context, where the token can forge "
    "a turn boundary, so no flag passes this refusal. Write the token's "
    "bare name without its delimiters (`im_start`, `INST`) or describe the "
    "format in words. A marker of kind `anthropic` is `Human:` or "
    "`Assistant:` opening the body or a line after a blank line: quote the "
    "line (`> Human: ...`) or name the speaker another way. Then write it "
    "again."
)


class ControlTokenGate(WriteGate):
    """Refuse a body that carries a model-control token, with no
    acknowledge flag (see `control_tokens._CONTROL_TOKENS` for the list
    and its sources).

    Second in the chain, right after `CredentialGate` and for the same
    reason: it refuses on the body alone, before any later gate records
    body-derived data (a transient marker, a claim phrase, a matched id)
    in the event log. Its own event names the families only. After the
    credential gate rather than before it, so a body carrying both a
    secret and a token hears about the secret, the graver of the two,
    first; an acknowledged secret does not carry a token past this gate.
    """

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        hits = find_control_tokens(gc.payload["content"])
        if not hits:
            return Continue()
        return Reject(
            response={
                "status": "control_token_warning",
                "markers": [h.to_dict() for h in hits],
                "hint": _CONTROL_TOKEN_HINT,
            },
            event_kwargs={
                "status": "control_token_warning",
                "scopes": gc.payload["scopes"],
                "forced": False,
                "control_token_kinds": list(dict.fromkeys(h.kind for h in hits)),
            },
        )


def slot_lifts(scopes: Sequence[str], category: Any, *, rule: bool = False) -> bool:
    """Whether a ``key:`` scope lets work in progress through the durability
    check. A hunch takes no slot (`write_settle`), and a `rule`, an ambient
    memory among them, holds until the user changes it, so the key lifts
    nothing for either."""
    return (
        _lifetimes.key_of(scopes) is not None
        and not rule
        and category not in (Category.HUNCH, Category.AMBIENT)
    )


def _makes_rule(gc: GateContext) -> bool:
    """Whether the call's own score makes the write a rule."""
    category = gc.payload["category"]
    named = category.value if isinstance(category, Category) else category
    return _standing.is_standing(named, gc.standing)


class TransientGate(WriteGate):
    """Durability check — reject bodies with transient-state markers
    unless `acknowledge_transient`.

    Runs FIRST: a transient body shouldn't become a duplicate of an
    existing transient memory, since the right move is to fix the
    body rather than route to memory_update on an unsalvageable
    parent. Catch transience before dedup so the rejection happens
    on the most actionable axis.

    A body filed under a ``key:<name>`` scope passes: a slot is where work
    in progress goes, and a stale value cannot stay beside the next one. Not
    for every category, nor for a rule (`slot_lifts`). One that says when it
    ends passes too, a rule among them.
    """

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        scopes, category = gc.payload["scopes"], gc.payload["category"]
        if gc.payload.get("valid_until") or slot_lifts(
            scopes, category, rule=_makes_rule(gc)
        ):
            return Continue()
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
                    "timestamp/state); file work in progress under a "
                    "key:<name> scope, which this check lets through and "
                    "the next write with the key replaces; or pass "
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
# words, so every one of its branches is first-person. Composed alongside
# it rather than folded into it.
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
# possessive branch mirrors `_PREFERENCE_RE`'s `^my` shape —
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
    that pattern's `^my` branch anchors to the start of whatever
    string it is handed, and a curly-apostrophe body ("I’m using zsh")
    misses every contraction branch without the translation.

    No length floor: "Mattias prefers tabs" (20 chars, 3 tokens) is
    precisely the write this gate exists to catch.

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
    Both are false positives; the first still blocks, and the second went
    with the `we` branch. The rule that would separate the first is clause
    position, and four fires is not enough evidence to tune one.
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
        # `ambient` is a rule by its category alone. The same text under the
        # other label is one by its score, without which `everywhere` refuses
        # it (`everywhere.check_scored_rule`).
        scored = ""
        if category_enum == Category.AMBIENT and gc.everywhere:
            scored = ' and "standing": 1 in `review`'
        return Reject(
            response={
                "status": "user_claim_warning",
                "markers": [
                    {"phrase": h.phrase, "sentence": h.sentence}
                    for h in gc.user_claim_hits
                ],
                "hint": (
                    "Not written. The body reads as a claim about a person, "
                    f"and `{category_enum.value}` would store it as an "
                    "established fact. If it is about the user, send this "
                    f"call again with category='user-inference'{scored}, which "
                    "keeps it as an inference about them. If it is about someone "
                    "or something else (a teammate, a tool that 'prefers' a "
                    "setting), send it again with "
                    "acknowledge_user_claim=True."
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
    the declared scope list (unless `acknowledge_scope_mismatch`). An
    acknowledged write is still checked, so the commit row names the
    mismatches the flag waved through (`scope_mismatch_hits`), as the
    other gates' acknowledged hits are named (ENG-108)."""

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        project_scopes, project_roots = project_scopes_and_roots(deps.store)
        mismatch = detect_scope_mismatch(
            body=gc.payload["content"],
            declared_scopes=gc.payload["scopes"],
            project_scopes=project_scopes,
            project_roots=project_roots,
        )
        # A write for every project is not to name the one it is made in,
        # whose name and paths no scope need tell.
        here = gc.here() if gc.everywhere and gc.here is not None else ()
        matches: list[Any] = [*here, *mismatch.matches]
        if not matches:
            return Continue()
        if gc.acknowledge_scope_mismatch:
            gc.scope_mismatch_hits = matches
            return Continue()
        return Reject(
            response={
                "status": "scope_mismatch",
                "matches": [m.to_dict() for m in matches],
                "suggested_scopes": list(mismatch.suggested_scopes),
                "hint": EVERYWHERE_NAMES_HINT
                if gc.everywhere
                else (
                    "Not written. The body has the name or a path of a "
                    "project that its scopes don't name. If it only "
                    "mentions that project, or the word means something "
                    "else here, send it again with "
                    "acknowledge_scope_mismatch=True. Add one of "
                    "`suggested_scopes` only when the memory is about "
                    "that project, be it the one you work in: written in "
                    "no project's folder, it is then shown in that "
                    "project's sessions."
                    + (
                        KEYED_MISMATCH_NOTE
                        if _lifetimes.key_of(gc.payload["scopes"]) is not None
                        else ""
                    )
                ),
            },
            event_kwargs={
                "status": "scope_mismatch",
                "scopes": gc.payload["scopes"],
                "forced": False,
                "suggested_scopes": list(mismatch.suggested_scopes),
                "mismatch_kinds": [m.kind for m in matches],
            },
        )


#: What that reply adds for a write with a ``key:``: a project scope makes it
#: another slot (`slots.place`), and the value the key holds stays beside it.
KEYED_MISMATCH_NOTE = (
    " With such a scope the text is that project's own value of the key, and "
    "what the key holds here stays as it is."
)
#: The reply to a write for every project whose text names one, or a path in
#: it: the scopes it would otherwise suggest are the ones `everywhere` does
#: not go with.
EVERYWHERE_NAMES_HINT = (
    "Not written. The text names a project or a path in it, and "
    "everywhere=True is for what holds in every one: say it without that, or "
    "leave `everywhere` out and save it in the project it is about. Pass "
    "acknowledge_scope_mismatch=True if it holds everywhere all the same."
)
#: The reply to a write for every project that repeats what the caller's
#: project keeps to itself.
WIDEN_HINT = (
    "Not written. The first memory under `matches` says this already, in this "
    "project only. To have it hold in every project: {call}."
)
#: The same for a rule every project but the caller's holds already.
EXCEPTED_HINT = (
    "Not written. The first memory under `matches` says this already and holds "
    "in every project but this one, which keeps {id} in its place. To have it "
    'hold here too: memory_remove(id="{id}", said=<the user\'s words>).'
)
#: The reply to a write of a text that is stored already.
SAME_WORDS_HINT = (
    "Not written. The first memory under `matches` says this already, in the same "
    "words."
)
#: What that reply adds where the write asked for nothing else.
NOTHING_LEFT_HINT = " There is nothing left to do."
#: The reply to a write that repeats, or nearly, a memory whose last day is
#: over: nothing brings that one up, and a rule that ended directs nothing.
ENDED_HINT = (
    "Not written. The first memory under `matches` says this or nearly this, and "
    "ended on {day}, so no session is shown it. If it holds again: "
    'memory_update(id="{id}", until="{until}"), with content=<this body> '
    "where yours says it better. If yours says something else, send this call "
    "again with force=True."
)
#: The same where the write gives as the user's own what is stored as inferred.
CONFIRMED_HINT = (
    "Not written. The first memory under `matches` says this already, in the same "
    "words, as inferred. If the user said it, send this same call again with "
    'supersedes=["{id}"]{said}.'
)
#: The reply to a write that reads like a stored memory.
NEARLY_THE_SAME_HINT = (
    "Not written. The first memory under `matches` says nearly this. If yours says "
    "it better, use memory_update on its id. If it says something else, send this "
    "call again with force=True."
)
#: The reply to the first write of a key whose value is stored without it.
KEY_HINT = (
    "Not written. The first memory under `matches` says this already without "
    "the key. To make it the key's value, use memory_update on that id with "
    "scopes=[its scopes and the key: scope]."
)


#: The reply to a statement stored as a hunch, which no session is shown
#: unasked: a duplicate in words, and not in what it says of them.
HUNCH_HINT = (
    "Not written. The first memory under `matches` says this as a hunch, "
    "which only a search shows. If it is established now, confirm it: "
    'memory_update(id="{id}", content=<this body>, category="{category}"{more}).'
)
#: The reply to a claim about the user stored as something else.
CLAIM_HINT = (
    "Not written. The first memory under `matches` says this already, as "
    "`{category}`. To keep it as a claim about the user instead, re-send this "
    'same call with supersedes=["{id}"].'
)
#: The reply to a rule stored as a plain memory, which binds no later write.
NO_RULE_HINT = (
    "Not written. The first memory under `matches` says this already, and is "
    "not kept as a rule. If later sessions must follow it, call "
    'memory_update(id="{id}", {change}).'
)


def _kind_hint(deps: GateDeps, gc: GateContext, top: str, alike: Alike) -> str | None:
    """What a duplicate's reply says where the match is not the kind of
    memory the write states: the call that makes it one. None where they are
    alike, or the write itself is a hunch."""
    category: Category = gc.payload["category"]
    if category == Category.HUNCH:
        return None
    rule = _standing.is_standing(category.value, gc.standing)
    if top in alike.hunches:
        more = ""
        if rule and category != Category.AMBIENT:
            more = f", standing={gc.standing:g}"
        if gc.everywhere:
            more += ", everywhere=True, said=<the user's words>"
        return HUNCH_HINT.format(id=top, category=category.value, more=more)
    if category == Category.USER_INFERENCE:
        stored = deps.store.load_one(top).category
        if stored is not None and stored != category:
            return CLAIM_HINT.format(id=top, category=stored.value)
    if rule and not _standing.guarded_ids(deps.store, [top]):
        change = (
            'category="ambient"'
            if category == Category.AMBIENT
            else f"standing={gc.standing:g}"
        )
        return NO_RULE_HINT.format(id=top, change=change)
    return None


def _duplicate_hint(
    deps: GateDeps, gc: GateContext, top: str, alike: Alike, *, keyed: bool
) -> str:
    """What a duplicate's reply says of its first match, `top`: the call
    that does what the write asked for on the memory that is there."""
    if gc.top_disputed:
        return ANOTHER_VALUE_HINT
    if gc.top_rearranged:
        return REARRANGED_HINT
    ends = deps.store.ends_of([top]).get(top)
    until = gc.payload.get("valid_until")
    if ends is not None and has_ended(ends):
        again = until or _lifetimes.NO_END
        return ENDED_HINT.format(id=top, day=ends, until=again)
    kind = _kind_hint(deps, gc, top, alike)
    # A guess is made a claim before it can hold in every project.
    if kind is not None and top in alike.hunches:
        return kind
    if top in alike.widens:
        return WIDEN_HINT.format(call=alike.widens[top])
    if top in alike.excepted:
        return EXCEPTED_HINT.format(id=alike.excepted[top])
    if kind is not None:
        return kind
    if keyed:
        return KEY_HINT
    held = deps.store.get_many([top])
    if held and _words(held[0].body) == _words(gc.payload["content"]):
        if (
            held[0].source == Source.INFERRED
            and gc.payload["source"] != Source.INFERRED
        ):
            # A rule is replaced on the user's words alone.
            rule = _standing.guarded_ids(deps.store, [top])
            said = " and the user's words in `review.said`" if rule else ""
            return CONFIRMED_HINT.format(id=top, said=said)
        nothing_left = "valid_until" not in gc.payload or until == ends
        return SAME_WORDS_HINT + (NOTHING_LEFT_HINT if nothing_left else "")
    return NEARLY_THE_SAME_HINT


def _words(body: str) -> str:
    """A text as `_duplicate_hint` compares two: without what case, line
    breaks and the last full stop change."""
    return " ".join(body.split()).rstrip(".").casefold()


def _rule_of_the_slot(deps: GateDeps, gc: GateContext) -> Reject | None:
    """The refusal of a rule sent again into the ``key:`` slot that holds it,
    word for word: a repeat changes nothing, so it needs no words of the
    user's, which a rule is replaced on. None for any other write."""
    if gc.holder_id is None or not _makes_rule(gc):
        return None
    content = gc.payload["content"]
    if deps.store.load_one(gc.holder_id).body.split() != content.split():
        return None
    if not _standing.guarded_ids(deps.store, [gc.holder_id]):
        return None
    hits = [h for h in find_similar_in(deps.store, content) if h.id == gc.holder_id]
    response: dict[str, Any] = {"status": "duplicate"}
    deps.responses.add_similar(response, "matches", hits)
    return Reject(
        response={**response, "hint": SAME_RULE_HINT},
        event_kwargs={
            "status": "duplicate",
            "scopes": gc.payload["scopes"],
            "forced": gc.force,
            "matches": [gc.holder_id],
        },
    )


#: The reply to a rule sent again into the slot that holds it.
SAME_RULE_HINT = (
    "Not written. The key holds this rule already. To change its scopes, use "
    "memory_update on its id."
)


class DedupActiveGate(WriteGate):
    """Content dedup against the active set. High overlap → reject as
    duplicate (the right move is memory_update on the matched id);
    medium overlap → record as `related` for the eventual response. The
    memory whose slot the write takes is no duplicate of it, nor is one
    another memory replaced, one held out of force or one of another project
    (`write_settle.read_alike`), and a match that states another value is
    refused in other words: overlap reads the words, so "deploys run on
    Friday" and "deploys run on Monday" look the same to it.

    Skipped when `force=True`.
    """

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        repeated = _rule_of_the_slot(deps, gc)
        if repeated is not None:
            return repeated
        if gc.force:
            return Continue()
        alike_spelled = spelled_alike(deps.store, gc.payload["content"])
        known = {hit.id for hit in alike_spelled}
        similar = [
            hit
            for hit in [
                *alike_spelled,
                *(
                    hit
                    for hit in find_similar_in(deps.store, gc.payload["content"])
                    if hit.id not in known
                ),
            ]
            if hit.id != gc.holder_id
        ]
        # Read for a match that would refuse the write; what the reply lists
        # as related is read as it commits (`write._commit_write`).
        reads = gc.alike is not None and any(h.relevance == "high" for h in similar)
        alike = gc.alike(similar) if gc.alike is not None and reads else Alike()
        # A rule that states another value is no repeat of the body. It is
        # listed as related all the same: the settlement refuses the write
        # for some of them, not for all.
        similar = [hit for hit in similar if hit.id not in alike.apart]
        high = [
            h
            for h in similar
            if h.relevance == "high"
            and h.id not in alike.rules
            and gc.holder_id is None
        ]
        read = deps.store.get_many([h.id for h in high]) if reads and high else []
        turned = {m.id for m in read if rearranges(gc.payload["content"], m)}
        # The memories that say the same lead the ones that differ, and a
        # write that changes a slot's value is no repeat, whatever else holds
        # the value. One that holds everywhere already comes before a
        # project's.
        high.sort(
            key=lambda h: (
                h.id in alike.disputed,
                h.id in turned,
                h.id in alike.widens,
            )
        )
        # A hunch takes no slot, so its key makes no value of it.
        keyed = (
            _lifetimes.key_of(gc.payload["scopes"]) is not None
            and gc.payload["category"] != Category.HUNCH
        )
        if keyed:
            # The first value of a slot says what holds now, so only a memory
            # that says the same, and can take the key, stands in for it.
            high = [
                h
                for h in high
                if h.id in alike.takes_key
                and h.id not in alike.disputed
                and h.id not in turned
            ]
        if high:
            top = high[0].id
            gc.top_disputed = top in alike.disputed
            gc.top_rearranged = top in turned and not gc.top_disputed
            response: dict[str, Any] = {"status": "duplicate"}
            deps.responses.add_similar(response, "matches", high)
            says_it = not gc.top_disputed and not gc.top_rearranged
            if (
                gc.everywhere
                and says_it
                and top not in alike.widens
                and _kind_hint(deps, gc, top, alike) is None
            ):
                response["holds_in"] = "every project"
            return Reject(
                response={
                    **response,
                    "hint": _duplicate_hint(deps, gc, top, alike, keyed=keyed),
                },
                event_kwargs={
                    "status": "duplicate",
                    "scopes": gc.payload["scopes"],
                    "forced": False,
                    "matches": [h.id for h in high],
                },
            )
        gc.related = [h for h in similar if h.relevance in ("medium", "high")]
        return Continue()


def _states_come_round(
    deps: GateDeps, gc: GateContext, hits: Sequence[SimilarHit]
) -> set[str]:
    """Those of the removed memories `hits` that held the write's own key: a
    state such as "waiting for QA" is cleared and true again the week after,
    so its removal rejects no later value. A rule's does."""
    key = _lifetimes.key_of(gc.payload["scopes"])
    if key is None or _makes_rule(gc):
        return set()
    out = set()
    for hit in hits:
        try:
            removed = deps.store.get_tombstone(hit.id)
        except (MemoryNotFoundError, NotTombstonedError):
            continue
        if _lifetimes.key_of(removed.scopes) == key:
            out.add(hit.id)
    return out


class DedupTombstoneGate(WriteGate):
    """Tombstone-aware dedup. High overlap with a removed memory →
    `previously_removed` (caller can memory_restore the tombstone
    rather than write a parallel entry); medium → `removed_related`
    for the response. A removed memory the caller did not see is no match,
    nor is an earlier value of the write's own key (`_states_come_round`).

    Skipped when `force=True`.
    """

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        if gc.force:
            return Continue()
        tombstone_similar = find_similar_tombstones_in(
            deps.store, gc.payload["content"]
        )
        if gc.matches is not None:
            tombstone_similar = gc.matches.seen(tombstone_similar)
        high_removed = [h for h in tombstone_similar if h.relevance == "high-removed"]
        came_round = _states_come_round(deps, gc, high_removed)
        high_removed = [h for h in high_removed if h.id not in came_round]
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
                        "fact is now correct, `bettermemory tombstones restore <id>` "
                        "brings the memory back instead of a parallel entry. Pass "
                        "force=True to bypass when the new memory is "
                        "meaningfully different from the removed one."
                    )
                    + (
                        gc.matches.removed_hint(high_removed[0])
                        if gc.matches is not None
                        else ""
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
            h
            for h in tombstone_similar
            if h.relevance == "medium-removed" or h.id in came_round
        ]
        return Continue()


class CaptureRulesGate(WriteGate):
    """The enforced half of the capture bar (`capture.CAPTURE_RULES`), on
    capture writes only, with no acknowledge flag: a plain subject, no
    to-dos, no counts that drift, absolute dates. Every rule a body breaks
    is named, with its number in the bar and the phrase, so the model can
    rephrase once for all of them."""

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        if gc.capture is None:
            return Continue()
        hits = find_capture_rule_hits(gc.payload["content"])
        if not hits:
            return Continue()
        return Reject(
            response={
                "status": "capture_rule",
                "rules": [hit.to_dict() for hit in hits],
                "hint": (
                    "Not written. The body breaks the capture rules named by "
                    "number above. Rephrase it to meet them, or skip it; no "
                    "flag passes a capture rule."
                ),
            },
            event_kwargs={
                "status": "capture_rule",
                "scopes": gc.payload["scopes"],
                "forced": False,
                "capture_batch": gc.capture.batch,
                "capture_rules": [hit.name for hit in hits],
            },
        )


class PreviouslyUndoneGate(WriteGate):
    """A capture write whose body a capture undo already reverted: the
    owner said no to that body once, so no capture writes it again. An
    exact match on the normalized body (`capture.body_hash`); near
    restatements are the dedup gates' to catch."""

    def evaluate(self, deps: GateDeps, gc: GateContext) -> GateResult:
        if gc.capture is None:
            return Continue()
        digest = _capture.body_hash(gc.payload["content"])
        if digest not in _capture.undone_hashes(deps.store):
            return Continue()
        return Reject(
            response={
                "status": "capture_refused",
                "rule": "previously_undone",
                "hint": (
                    "Not written. The owner undid a capture of this body "
                    "before; do not capture it again."
                ),
            },
            event_kwargs={
                "status": "capture_refused",
                "scopes": gc.payload["scopes"],
                "forced": False,
                "capture_batch": gc.capture.batch,
                "capture_rule": "previously_undone",
            },
        )


# Order matters: credential before everything so a secret is refused
# before any other gate records body-derived data in the event log;
# control-token second, for the same reason (it too refuses on the body
# alone, with no flag, and its event names the template families only),
# and after credential so a body carrying both hears about the secret
# first; transient before dedup so the writer isn't routed to
# memory_update on a transient parent; user-claim next to transient
# because both classify the BODY, and before dedup for the same reason
# transient is (a re-categorized re-issue must not be routed to
# memory_update on a mis-filed parent); scope-mismatch before dedup so
# the writer doesn't get a duplicate hit on a memory tagged for a
# different scope. The two capture gates pass every write but a
# capture's; on a capture they run right after credential and
# control-token, so the bar is what a capture hears about first once its
# body holds no secret and no control token.
_WRITE_GATES: tuple[WriteGate, ...] = (
    CredentialGate(),
    ControlTokenGate(),
    CaptureRulesGate(),
    PreviouslyUndoneGate(),
    TransientGate(),
    UserClaimGate(),
    ScopeMismatchGate(),
    DedupActiveGate(),
    DedupTombstoneGate(),
)


# ---------------------------------------------------------------------------
# The shared chain
# ---------------------------------------------------------------------------
#
# `apply_write_gates` is the write policy, and `memory_write` (write.py) is its
# caller. The function returns a DECISION and the caller owns the side
# effects (the recorder event, `_corroborate_duplicate`), so a caller that
# holds a store but no `ToolHandlers` can run the same chain through
# `GateBundle`. The chain sits strictly above `Store.write`.


class GateDeps(Protocol):
    """The three dependencies the gate chain actually reads.

    Narrower than `ToolHandlers` on purpose. `ToolHandlers` satisfies this
    structurally with no changes, and a caller without a server satisfies
    it with `GateBundle`.
    """

    store: Store
    config: Config
    responses: ResponseBuilder


class GateBundle:
    """`GateDeps` for callers that hold a `Store` but no `ToolHandlers`.

    `responses` is a real `ResponseBuilder` rather than a stub: the gates
    build their rejection payloads eagerly, so a caller that keeps only the
    reason still gets the shaping the MCP surface would have returned. One
    rejection shape, one place to change it.

    Declares `store` as `Store`, the type `GateDeps.store` names, because
    `GateDeps` is satisfied structurally and a protocol attribute is
    invariant: a bundle declaring any other type would not satisfy it.
    """

    def __init__(
        self,
        *,
        store: Store,
        config: Config,
        responses: ResponseBuilder,
    ) -> None:
        self.store = store
        self.config = config
        self.responses = responses

    @classmethod
    def for_store(cls, store: Store, config: Config) -> GateBundle:
        """Build a bundle from the two things every caller already has."""
        from .._response import ResponseBuilder

        return cls(
            store=store,
            config=config,
            responses=ResponseBuilder(
                stale_after_days=config.behavior.verification_stale_days
            ),
        )


def apply_write_gates(
    deps: GateDeps,
    gc: GateContext,
    *,
    gates: tuple[WriteGate, ...] = _WRITE_GATES,
) -> Reject | None:
    """Run a write-gate chain. Returns the first `Reject`, or `None` when
    every gate passed and the caller may commit. `.response` is the
    caller-facing dict and `.event_kwargs` the audit payload the caller
    should record.

    `gates` defaults to the full chain so the MCP path cannot silently lose
    a gate. The escape hatches (`acknowledge_credential` and friends) are
    `GateContext` fields, not gate behaviour: an unattended caller that
    leaves them False gets the hard refusal it wants without needing its
    own copy of the check.
    """
    for gate in gates:
        result = gate.evaluate(deps, gc)
        if isinstance(result, Reject):
            return result
    return None
