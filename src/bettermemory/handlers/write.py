"""memory_write MCP tool: the orchestrator of the gate chain in write_gates.py.

Pre-Round-2 ``memory_write`` was a 356-line method with sequential
guard blocks inline (durability / scope-mismatch / dedup-active /
dedup-tombstone). Each block built a
short-circuit response dict and recorded its own event before
returning. The function read as a single long ladder; understanding any
one gate required scrolling past the others.

Round 2 extracts each gate into a small class (``WriteGate``
subclasses, in ``write_gates.py``) whose ``evaluate(payload, ...)``
method returns one of:

- ``Reject`` — short-circuit with this response dict and recorder
  event. The orchestrator records the event and returns.
- ``Continue`` — gate passed; move to the next.

The orchestrator (``memory_write`` below) holds the dependency
references, runs the gates in order, and, once every gate has returned
``Continue``, decides the write (`_settled_write`) on the three scores the
call carries and on what the store settles by itself
(`handlers.write_settle`): one call links, files, refuses or commits. A
call that lacks a score is asked for the three and writes nothing. While
the review's thresholds are unset the write commits straight after the
gates. Each gate stays under 40 lines and reads like a self-contained
policy decision; the orchestrator is the readable sequence.

WriteGate decision: kept as a single file (``write_gates.py``) rather than
``handlers/write/<gate>.py``. The gates are small (10-40 lines each),
share half a dozen helpers, and reading them one after the other in
declaration order matches how they fire at runtime — splitting them
one-per-file would hide that runtime order behind a directory
listing. That file sits apart from this one to keep each module under
the package's 2,000-line bound (ENG-96); this module imports it, never
the reverse, and re-exports the names callers import from here.

"""

from __future__ import annotations

import logging
import sqlite3
from collections.abc import Collection, Mapping, Sequence
from contextlib import nullcontext
from dataclasses import dataclass, field, replace
from typing import TYPE_CHECKING, Any

from ..conflicts import ConflictCandidate, ConflictQueue, _pair_id
from ..models import (
    PATH_TARGET_FIELDS,
    Category,
    Confidence,
    Memory,
    MemoryLink,
    SimilarHit,
    Source,
    generate_ulid,
    is_valid_ulid,
    snippet_for,
    utcnow,
)
from ..origin import follow_unsettled
from ..origin_model import Origin
from ..search import _pairwise_content_jaccard, raw_content_tokens
from .. import capture as _capture
from .. import identity
from .. import lifetimes as _lifetimes
from .. import outside_input as _outside
from .. import policy as _policy
from .. import review as _review
from .. import rules as _rules
from .. import standing as _standing
from .. import supersession as _supersession
from ..session import SessionState
from ..store_ends import has_ended
from ..store import (
    MemoryNotFoundError,
    StandingAnswer,
    TombstonedError,
    error_code_name,
)
from ..store_schema import absent_text
from ..supersession import SupersessionMatch, SupersessionReport
from . import _guard
from . import everywhere as _everywhere
from . import rules_alike as _alike
from . import write_settle as _settle
from .kept_where import kept_where_hint
from ._shared import (
    Context,
    _AMBIENT_LONG_BODY_WORDS,
    _advance_turn,
    _validate_declared_claims,
    _validate_write_payload,
)

# The gate chain lives in `write_gates`, which imports nothing from here.
# Every name a caller reads stays importable from here under the path it
# had before it moved. The plain import holds the names only this module
# reads; the `name as name` form marks a name kept for a caller outside
# this module (a public name `__all__` omits, or a private name another
# module or a test reads), which the type checkers would otherwise see as
# not exported.
from .sight import note_overtaken, refuse_unseen
from .maybe_outdated import name_older
from .write_gates import GateDeps, Reject
from .write_gates import (
    _WRITE_GATES as _WRITE_GATES,
    CaptureRulesGate as CaptureRulesGate,
    CredentialGate as CredentialGate,
    DedupActiveGate as DedupActiveGate,
    DedupTombstoneGate as DedupTombstoneGate,
    GateBundle as GateBundle,
    GateContext as GateContext,
    PreviouslyUndoneGate as PreviouslyUndoneGate,
    ScopeMismatchGate as ScopeMismatchGate,
    TransientGate as TransientGate,
    UserClaimGate as UserClaimGate,
    _find_user_claims as _find_user_claims,
    apply_write_gates as apply_write_gates,
)
from .write_matches import Matches, in_force_in_any

if TYPE_CHECKING:
    from .._handlers import ToolHandlers
    from ..location import Caller

log = logging.getLogger("bettermemory.handlers.write")

#: Why a hunch is written with no `supersedes`, and updated with neither
#: that link nor `contradicts` (`handlers.update`): a record a hunch
#: replaced would read as history and yield its place to the hunch
#: wherever the record in force is delivered (`in_force`), and one it
#: disputed would be withheld from the hooks (`recall._contradiction_open`).
HUNCH_REPLACES_NOTHING = (
    "a hunch replaces nothing and disputes nothing, so it carries no "
    "`supersedes` or `contradicts` link: leave the link out. Once the hunch is "
    "established, memory_update(id, category='fact') confirms it, and takes the "
    "link in `links`"
)


# ---------------------------------------------------------------------------
# Description constants
# ---------------------------------------------------------------------------

# "control tokens (content, claims)" (ENG-189): the two fields of the
# call the control-token refusal reads. `review.said` is the user's words,
# kept with each token by its bare name rather than refused
# (`control_tokens.folded_quote`). The other gates name themselves and
# their fix when they refuse, so the description does not list them. Its
# last sentence says where the three scores go: in the first real session
# of the native build the one wasted call was a write that sent them
# beside `review` rather than inside it.
DESC_MEMORY_WRITE = (
    "Store a durable memory. `scopes`: narrow tags (projects:<name>, "
    "tools); key:<name> for a value that changes: the next "
    "write replaces it. everywhere=True, with review.said, only when the "
    'user means all their work ("always", "in any repo", a habit) and the text '
    "names nothing of this repo; if unclear, save it here and say so. "
    "`category`: fact, user-inference (about the user), ambient "
    "(context, never cited) or hunch. `source`: "
    "explicit-statement for the user's own words, user-correction for their "
    "fix, else inferred. Refuses control tokens. `claims`: path or "
    "path.py::symbol, watched for drift. `supersedes`: ids this replaces. "
    "`until`: last day, YYYY-MM-DD. "
    "Send review={unsafe, secret, standing}, each 0 to 1; standing: a rule for "
    "later work."
)


# ---------------------------------------------------------------------------
# Orchestrator: memory_write
# ---------------------------------------------------------------------------


def _corroborate_duplicate(
    deps: ToolHandlers, state: SessionState, result: Reject
) -> None:
    """Record a recurrence on the memory a duplicate write matched.

    The counter measures INDEPENDENT re-entries of a claim, so the bump
    is once per (memory, session), and only the TOP high-overlap match is
    credited (a write that grazes three near-duplicates is one recurrence
    of one claim, not three). The store decides the once
    (`Store.record_corroboration` with the session): its check and its
    write are one transaction under the write lock, so two parallel
    duplicate writes of one session, on two tool workers, corroborate
    once, and the second answers `corroboration_recorded: false`.

    Best-effort by contract: the rejection response the model needs is
    already built, and a telemetry bump must never turn a clean
    "duplicate" answer into an error — store races (concurrent
    tombstone), a busy store and size-cap refusals log at WARNING and
    drop. On success the response gains `corroboration_recorded: true` +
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
    try:
        bumped = deps.store.record_corroboration(top_id, session=state.session_id)
    except Exception as exc:  # noqa: BLE001 — telemetry must not break the reject
        log.warning("corroboration bump for %s failed: %s", top_id, exc)
        return
    if bumped is None:
        result.response["corroboration_recorded"] = False
        return
    result.response["corroboration_recorded"] = True
    result.response["corroborations"] = bumped.corroborations
    result.event_kwargs["corroborated_id"] = top_id


@dataclass(frozen=True)
class _CaptureWrite:
    """A capture write admitted to its batch: the batch, and the session
    evidence its member row records."""

    batch: _capture.Batch
    harness_session: str | None
    server_session: str | None
    joined_by: str


# A capture's refusals, by status, answerable without the flags a capture
# ignores: the general hints offer `force` or an acknowledge flag, and a
# model that took one would be refused again. Each says what to do inside
# the capture instead, which for a body the store holds is to skip it
# (rule 9: a capture does not update). The review's own secret and
# restates refusals share the gates' statuses and take the same answers.
_CAPTURE_REFUSAL_HINTS: dict[str, str] = {
    "credential_warning": (
        "Not written. The body holds a secret-shaped value (an API key, "
        "private key, token or password). Leave the value out of the body "
        "and write it again with the same source, or skip it."
    ),
    "control_token_warning": (
        "Not written. The body holds a model's chat-template control token. "
        "Write the token's bare name without its delimiters, or leave it "
        "out; for a `Human:` or `Assistant:` line (kind `anthropic`), quote "
        "the line or name the speaker another way. Write it again with the "
        "same source, or skip it."
    ),
    "transient_warning": (
        "Not written. The body holds state that will not be true in a week. "
        "Write only the durable part, without the time-bound words, and with "
        "the same source, or skip it."
    ),
    "user_claim_warning": (
        "Not written. The body reads as a claim about the user. When it "
        "records a project or tool fact, rephrase it with that subject "
        'instead of the user ("the tool needs ...", not "the user '
        'wants ..."). When it is about the user, write it again with '
        'category="user-inference" (rule 8). Either way, keep the same source.'
    ),
    # The body names another project's name or path, so the memory takes
    # that project's scope too, or loses the reference when the claim does
    # not need it.
    "scope_mismatch": (
        "The body cites paths or project names that suggest this memory "
        "belongs to another scope as well. Add the scope of the project the "
        "body names from `suggested_scopes` to the declared list, or leave "
        "that reference out of the body when the claim does not need it, and "
        "write it again with the same source."
    ),
    "duplicate": (
        "Not written. The store already holds this memory. Skip it: a "
        "capture does not update stored memories."
    ),
    "previously_removed": (
        "Not written. A memory saying this was removed before. Skip it."
    ),
}


#: The same, for a duplicate whose first match states another value: the
#: store does not hold this one, and a capture can neither force it nor
#: update the other.
_CAPTURE_ANOTHER_VALUE_HINT = (
    "Not written. The first memory under `matches` is close to this one and does "
    "not say the same, and a capture does not update stored memories. Skip it, "
    "and name it to the user in your closing line."
)


# Inside a capture a refusal ends the capture: a write re-sent without the
# tag would skip the capture rules, the undone gate and the membership an
# undo reaches. Only an unknown token may be a write that was never one.
_END_CAPTURE = (
    "Do not write it without the capture: source. End the capture: write "
    "nothing more, stop, and tell the user in one short line what you saved."
)
_CAPTURE_TOKEN_HINTS: dict[str, str] = {
    _capture.TOKEN_UNKNOWN: (
        "Not written. No capture batch has this token. Copy the token exactly "
        "from the capture instruction. If you were not asked to capture, drop "
        "the capture: source."
    ),
    _capture.BATCH_CLOSED: (
        "Not written. This capture batch has settled and takes no more writes. "
        + _END_CAPTURE
    ),
    _capture.BATCH_EXPIRED: (
        "Not written. This capture batch expired before it settled. " + _END_CAPTURE
    ),
    "capture_session_mismatch": (
        "Not written. This capture batch belongs to another conversation. "
        + _END_CAPTURE
    ),
}


def _admit_capture(
    deps: ToolHandlers, state: SessionState, token: str, scopes: list[str]
) -> tuple[dict[str, Any] | None, _CaptureWrite | None]:
    """Resolve a capture write's token: the refusal to return, or the
    batch it joins with the session evidence. The token is the binding;
    the harness session must also be the batch's Stop session or one the
    /clear bridge joins to it (`capture.joined_by`)."""
    batch, why = _capture.batch_for_token(deps.store, token)
    joined: str | None = None
    caller = identity.current()
    harness_session = caller.harness_session if caller is not None else None
    if batch is not None:
        joined = _capture.joined_by(
            deps.store,
            batch,
            harness_session=harness_session,
            server_session=state.session_id,
        )
        if joined is None:
            why = "capture_session_mismatch"
    if batch is None or joined is None:
        rule = why or _capture.TOKEN_UNKNOWN
        deps.recorder.record(
            "write",
            status="capture_refused",
            scopes=scopes,
            forced=False,
            capture_rule=rule,
            **({"capture_batch": batch.batch} if batch is not None else {}),
        )
        return {
            "status": "capture_refused",
            "rule": rule,
            "hint": _CAPTURE_TOKEN_HINTS[rule],
        }, None
    return None, _CaptureWrite(
        batch=batch,
        harness_session=harness_session,
        server_session=state.session_id,
        joined_by=joined,
    )


def _check_write_policy(
    deps: ToolHandlers,
    *,
    force: bool,
    acknowledge_transient: bool,
    acknowledge_scope_mismatch: bool,
    acknowledge_credential: bool,
    acknowledge_user_claim: bool,
) -> None:
    """Take the call's force and acknowledge flags; return None, raising a policy refusal."""
    # `[policy]` (policy.py): a flag the install forbids refuses the whole
    # call, before anything is validated or written. Checked after the
    # capture block, whose flags are already cleared, so a capture is
    # unchanged by any policy. A no-op with both switches off. The refusal
    # leaves its audit row (`events.AUDIT_STATUSES`) before it is raised.
    try:
        _policy.check_overrides(
            deps.config,
            "memory_write",
            force=force,
            acknowledge={
                "credential": acknowledge_credential,
                "transient": acknowledge_transient,
                "scope_mismatch": acknowledge_scope_mismatch,
                "user_claim": acknowledge_user_claim,
            },
        )
    except _policy.PolicyRefusal as refused:
        deps.recorder.record("write", **refused.event_fields())
        raise


def _write_payload(
    deps: ToolHandlers,
    *,
    content: str,
    scopes: list[str],
    confidence: str,
    source: str,
    category: str,
    captured: _CaptureWrite | None,
    claims: list[str] | None,
    supersedes: list[str] | None,
) -> dict[str, Any]:
    """Take the call's arguments; return the validated payload with origin, actor, claims, links."""
    from .. import _handlers as _h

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
        capture=captured is not None,
    )
    _lifetimes.check_one_key(payload["scopes"])
    if captured is not None:
        payload["capture"] = captured

    # Origin is captured before the gate chain: it is part of the payload
    # the commit writes, and its cwd is where the writing caller is
    # resolved (`_payload_caller`), which decides the memories the write is
    # settled against. A refusal writes no record, so the origin of a call
    # that does not commit never reaches the disk.
    payload["origin"] = found = _h.capture_origin()
    if isinstance(found, Origin) and follow_unsettled(found):
        # A `.git` file followed to a git directory kept apart that no
        # record names this folder for yet (ENG-193): the caller's
        # resolution records the tree membership follows, which may be
        # another folder, and the origin is captured again against it.
        _payload_caller(deps, payload)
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
    # canonical rendered forms land in the payload, which is what the
    # commit writes. A reviewed write checks them again on the re-sent
    # call, since nothing is kept between two calls.
    if claims:
        origin = payload["origin"]
        payload["claims"] = _validate_declared_claims(
            claims,
            worktree_root=origin.worktree_root if origin else None,
            surface="memory_write",
            refusal=origin.git_refusal if origin else None,
        )

    # A declared `supersedes` list is checked here, ahead of the gates,
    # for the same reason claims are: a target that is not an active
    # memory is a defect the writer can only fix now, and the link dicts
    # ride the payload to the commit, which sets them unchanged.
    if supersedes:
        payload["links"] = _validate_declared_supersedes(deps, supersedes)
    return payload


def _refuse_gated_write(
    deps: ToolHandlers,
    state: SessionState,
    decision: Reject,
    captured: _CaptureWrite | None,
    *,
    another_value: bool,
    rearranged: bool,
    compared: Mapping[str, str],
    read_at: _settle.Reading,
) -> dict[str, Any]:
    """Take a gate's refusal, amending its event and response in place; return
    the response. Raises `write_settle.Overtaken` where a memory a
    `duplicate` names changed since `read_at`; `compared` holds the bodies
    the write was compared with, by id."""
    repeats: dict[str, str] = {}
    if decision.response.get("status") == "duplicate":
        named = decision.event_kwargs["matches"]
        repeats = {i: compared[i] for i in named if i in compared}
    # Only a `duplicate` needs the write lock: any other refusal rests on the
    # body and is given while the store is busy.
    with deps.store.batch() if repeats else nullcontext():
        _settle.check_repeats_stand(deps.store, read_at, repeats)
        return _recorded_refusal(
            deps,
            state,
            decision,
            captured,
            another_value=another_value,
            rearranged=rearranged,
        )


def _recorded_refusal(
    deps: ToolHandlers,
    state: SessionState,
    decision: Reject,
    captured: _CaptureWrite | None,
    *,
    another_value: bool,
    rearranged: bool,
) -> dict[str, Any]:
    # Recurrence-as-evidence: a duplicate rejection IS the stored
    # claim re-entering a conversation. Record the corroboration
    # on the matched memory (once per session per memory) before
    # the reject event goes out, so the event carries the id. Not
    # for a capture: the model restating its own context is not an
    # independent recurrence, and the bump would change a record an
    # undo of the batch could not restore. Nor for a match that states
    # another value: run 18 is no evidence of run 17. Nor for one that holds
    # the words in another order (`write_matches.rearranges`): the same words
    # with two values exchanged are the opposite of a confirmation.
    if (
        decision.response.get("status") == "duplicate"
        and captured is None
        and not another_value
        and not rearranged
    ):
        _corroborate_duplicate(deps, state, decision)
    if decision.response.get("status") == "duplicate" and captured is None:
        _outside.say_waiting(
            deps.store,
            decision.response,
            [match["id"] for match in decision.response["matches"]],
        )
    if captured is not None:
        decision.event_kwargs.setdefault("capture_batch", captured.batch.batch)
        _capture_refusal_hint(decision.response)
        if another_value:
            decision.response["hint"] = _CAPTURE_ANOTHER_VALUE_HINT
    deps.recorder.record("write", **decision.event_kwargs)
    return decision.response


def _commit_args(
    gc: GateContext,
    *,
    force: bool,
    acknowledge_transient: bool,
    acknowledge_scope_mismatch: bool,
    acknowledge_credential: bool,
    acknowledge_user_claim: bool,
) -> _CommitArgs:
    """Take the passed gates' context and the flags; return what the commit is handed."""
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
    # And the scope-mismatch gate's: the mismatch kinds (`project_name`,
    # `project_root`) the flag waved through, never the cited text. Before
    # ENG-108 the gate stepped aside on the flag without looking, so an
    # acknowledged mismatch left no evidence and no audit row.
    scope_mismatches_acknowledged = (
        [m.kind for m in gc.scope_mismatch_hits]
        if gc.scope_mismatch_hits and acknowledge_scope_mismatch
        else []
    )

    return _CommitArgs(
        related=gc.related,
        removed_related=gc.removed_related,
        forced=force,
        acknowledged=acknowledged,
        credentials_acknowledged=credentials_acknowledged,
        user_claims_acknowledged=user_claims_acknowledged,
        scope_mismatches_acknowledged=scope_mismatches_acknowledged,
    )


#: How often a write is decided at most. The writes of one process take turns,
#: and nothing overtakes the last try (`write_settle.decided`).
DECISIONS = 3


@dataclass
class _Deciding:
    """One call's state across its decisions: where the one under way began,
    the caller the first one resolved, the review_id it was recorded
    under, which a decision taken again keeps, so one call leaves one
    ``review_issued`` row, and whether the duplicate gate's first match says
    something else than the write."""

    read_at: _settle.Reading | None = None
    caller: Caller | None = None
    review_id: str | None = None
    holder_named: bool = False
    top_differs: bool = False


async def memory_write(
    deps: ToolHandlers,
    content: str,
    scopes: list[str],
    confidence: str = "medium",
    source: str = "inferred",
    force: bool = False,
    acknowledge_transient: bool = False,
    acknowledge_scope_mismatch: bool = False,
    acknowledge_credential: bool = False,
    acknowledge_user_claim: bool = False,
    category: str = "fact",
    claims: list[str] | None = None,
    supersedes: list[str] | None = None,
    review: dict[str, Any] | None = None,
    everywhere: bool = False,
    until: str | None = None,
    ctx: Context | None = None,
) -> dict[str, Any]:
    """Validate the payload, run the gate chain and decide the write on its
    three scores: return the first gate's refusal, the questions a call
    without its scores is asked, a refusal, or the committed record. With
    the review's thresholds unset, a write that passes the gates commits.

    A write is decided on the memories as they stand when it commits: one
    that another call overtook is decided again, so a body eight callers
    send at once is stored once and a slot has one holder.

    With `everywhere` the memory is homed outside any project from the
    start (`handlers.everywhere`), wherever the caller stands. `until` is
    the last day it holds (`store_ends`)."""
    state = deps.sessions.for_request(ctx)
    _advance_turn(state, deps.recorder)
    if everywhere:
        _everywhere.check_widened(scopes, claims=bool(claims))
        _everywhere.check_scored_rule(content, category, source, review)
    now = utcnow()
    ends = _lifetimes.read_until(until, stored=None, now=now)
    if ends is not None and has_ended(ends, now):
        raise ValueError(
            f"until={ends!r} is over already, so the memory would never come up. "
            "Save what holds now, or give a day to come."
        )
    # A day, or `none` for no last day; empty where the call says neither.
    end = {"valid_until": ends} if (until or "").strip() else {}
    deciding = _Deciding()
    reply = _settle.decided(
        deps,
        DECISIONS,
        lambda: _decide_write(
            deps,
            state,
            deciding,
            content=content,
            scopes=scopes,
            confidence=confidence,
            source=source,
            force=force,
            acknowledge_transient=acknowledge_transient,
            acknowledge_scope_mismatch=acknowledge_scope_mismatch,
            acknowledge_credential=acknowledge_credential,
            acknowledge_user_claim=acknowledge_user_claim,
            category=category,
            claims=claims,
            supersedes=supersedes,
            review=review,
            everywhere=everywhere,
            end=end,
        ),
    )
    if reply is None:
        raise ValueError(
            "the store changed under every try of this write; send it again"
        )
    # The day is none of a memory that says something else.
    if end and reply.get("status") == "duplicate" and not deciding.top_differs:
        top = str(reply["matches"][0]["id"])
        said = ends or _lifetimes.NO_END
        sets_it = f'memory_update(id="{top}", until="{said}")'
        if deps.store.ends_of([top]).get(top) != ends and sets_it not in reply["hint"]:
            reply = _everywhere.with_hint(
                reply, f"The end date was not saved: {sets_it} sets it."
            )
    if reply.get("status") == _review.ACTION_STANDING and deciding.read_at is not None:
        # The refusal quotes the rules, which is a sight of them.
        quoted = [str(row["id"]) for row in reply["standing"]]
        note_overtaken(deps, quoted, deciding.read_at.seq)
    if (
        reply.get("status") == "committed"
        and deciding.caller is not None
        # `everywhere` was asked for, and nobody reads the reply to a capture.
        and not everywhere
        and _capture.token_of(source) is None
    ):
        rule = _everywhere.scored_a_rule(Category(category), review)
        reply = _say_where(deps, state, deciding.caller, reply, rule=rule)
    return reply


def _say_where(
    deps: ToolHandlers,
    state: SessionState,
    caller: Caller,
    reply: dict[str, Any],
    *,
    rule: bool,
) -> dict[str, Any]:
    """A committed write's reply with where the memory is kept
    (`kept_where`). The memory is stored by now, so a read that fails leaves
    the sentence out and never turns the reply into an error."""
    try:
        said = kept_where_hint(
            deps.store,
            state,
            caller,
            deps.store.load_one(reply["id"]),
            session=deps.recorder.session_for_request(),
            rule=rule,
            said=reply.get("hint") or "",
            replaced=[str(row["id"]) for row in reply.get("supersedes") or ()],
            new_value="replaced" not in reply,
        )
    except (MemoryNotFoundError, TombstonedError, OSError, sqlite3.Error) as exc:
        log.warning("where %s is kept was not read: %s", reply["id"], exc)
        return reply
    return _everywhere.with_hint(reply, said or None)


#: The answers that say of a memory that the write is no repeat of it.
_NO_REPEAT = (_review.LABEL_UPDATE, _review.LABEL_CONFLICT, _review.LABEL_EXTENDS)


def _told_apart(review: Any, body: str, near: Mapping[str, str]) -> list[str]:
    """The memories of `near` (id to body) that the call's own answers say
    the write changes, contradicts or adds to: the gate reads words, and "the
    openapi script" is one word from "the buf script". One that says the very
    same is a repeat whatever the answer. The review checks the answers after
    the gates, so a malformed one names nothing here; without it none is
    read."""
    given = review.get("relation") if isinstance(review, dict) else None
    if not isinstance(given, dict) or _review.current_tau() is None:
        return []
    return [
        record_id
        for record_id, text in near.items()
        if given.get(record_id) in _NO_REPEAT and text.split() != body.split()
    ]


def _decide_write(
    deps: ToolHandlers,
    state: SessionState,
    deciding: _Deciding,
    *,
    content: str,
    scopes: list[str],
    confidence: str,
    source: str,
    force: bool,
    acknowledge_transient: bool,
    acknowledge_scope_mismatch: bool,
    acknowledge_credential: bool,
    acknowledge_user_claim: bool,
    category: str,
    claims: list[str] | None,
    supersedes: list[str] | None,
    review: dict[str, Any] | None,
    everywhere: bool,
    end: dict[str, str | None],
) -> dict[str, Any]:
    """One decision over the memories as they stand, and its commit.
    Raises `write_settle.Overtaken`, nothing written, when another call
    made a change in between that bears on it."""
    began = deciding.read_at
    if began is not None and _settle.homes_changed(deps.store, began):
        deciding.caller = None
    deciding.read_at = _settle.reading(deps.store, content, scopes)
    # A capture write (`source="capture:<token>"`) joins the open batch its
    # token names, or is refused before anything else runs. On a capture
    # `force` and every acknowledge flag are ignored: no flag passes the
    # capture bar, and a captured memory never skips a gate.
    captured: _CaptureWrite | None = None
    token = _capture.token_of(source)
    if token is not None:
        refused, captured = _admit_capture(deps, state, token, scopes)
        if refused is not None:
            return refused
        force = acknowledge_transient = acknowledge_scope_mismatch = False
        acknowledge_credential = acknowledge_user_claim = False
    _check_write_policy(
        deps,
        force=force,
        acknowledge_transient=acknowledge_transient,
        acknowledge_scope_mismatch=acknowledge_scope_mismatch,
        acknowledge_credential=acknowledge_credential,
        acknowledge_user_claim=acknowledge_user_claim,
    )
    if category == Category.HUNCH.value and supersedes:
        raise ValueError(HUNCH_REPLACES_NOTHING)
    payload = _write_payload(
        deps,
        content=content,
        scopes=scopes,
        confidence=confidence,
        source=source,
        category=category,
        captured=captured,
        claims=claims,
        supersedes=supersedes,
    )
    payload["scopes"] = list(dict.fromkeys(payload["scopes"]))
    if deciding.caller is not None:
        payload["caller"] = deciding.caller
    _refuse_unseen_change(deps, payload, review)
    if everywhere:
        payload["everywhere"] = True
    # Absent where the call says nothing of one, which is not the same as no end.
    payload.update(end)
    holder: Memory | None = None
    # What the write leaves as it is: the project's own slot of its key, and
    # the project's exception to the holder.
    apart: list[str] = []
    if _lifetimes.key_of(payload["scopes"]) is not None:
        holder = _settle.slot_holder(
            deps.store,
            payload["scopes"],
            _payload_caller(deps, payload),
            category=payload["category"],
            origin=payload.get("origin"),
            everywhere=everywhere,
            rule=_everywhere.scored_a_rule(payload["category"], review),
        )
        apart = _settle.apart_from(
            deps.store,
            holder.id if holder is not None and captured is None else None,
            payload["scopes"],
            _payload_caller(deps, payload),
            everywhere=everywhere,
        )
        # The write goes into the slot, so a link from it to its holder is
        # one from a memory to itself. A capture writes beside the holder.
        # Named there, the holder is replaced whole even as a rule that says
        # more than one thing (`write_settle.settle`).
        if holder is not None:
            deciding.holder_named = any(
                link["target_id"] == holder.id for link in payload.get("links") or []
            )
        if holder is not None and captured is None:
            payload["links"] = [
                link
                for link in payload.get("links") or []
                if link["target_id"] != holder.id
            ]
            _settle.check_no_circle(
                deps.store,
                holder.id,
                [i["target_id"] for i in payload["links"]],
                slot=True,
            )

    compared: dict[str, str] = {}

    def alike(hits: list[SimilarHit]) -> _settle.Alike:
        near = [hit.id for hit in hits if hit.relevance == "high"]
        compared.update({m.id: m.body for m in deps.store.light_by_ids(near)})
        found = _settle.read_alike(
            deps,
            payload["content"],
            hits,
            _payload_caller(deps, payload),
            replaces=[
                *(link["target_id"] for link in payload.get("links") or ()),
                *_told_apart(review, payload["content"], compared),
            ],
            may_replace=payload["category"] != Category.HUNCH,
            everywhere=everywhere,
        )
        # A hunch is refused by no rule, so the gate keeps the rule's hit.
        if payload["category"] == Category.HUNCH:
            return replace(found, rules=frozenset())
        return found

    gc = GateContext(
        payload=payload,
        force=force,
        acknowledge_transient=acknowledge_transient,
        acknowledge_scope_mismatch=acknowledge_scope_mismatch,
        acknowledge_credential=acknowledge_credential,
        acknowledge_user_claim=acknowledge_user_claim,
        capture=captured.batch if captured is not None else None,
        holder_id=holder.id if holder is not None else None,
        alike=alike,
        standing=_standing_score(review),
        matches=Matches(deps.store, lambda: _payload_caller(deps, payload)),
        everywhere=everywhere,
        here=lambda: _everywhere.names_here(
            payload["content"],
            _payload_caller(deps, payload),
            getattr(payload.get("origin"), "repo", None),
        ),
    )
    decision = apply_write_gates(deps, gc)
    deciding.top_differs = gc.top_disputed or gc.top_rearranged
    if decision is not None:
        refused = _refuse_gated_write(
            deps,
            state,
            decision,
            captured,
            another_value=gc.top_disputed,
            rearranged=gc.top_rearranged,
            compared=compared,
            read_at=deciding.read_at,
        )
        caller = _payload_caller(deps, payload)
        return _say_kept_apart(
            caller, refused, decision.event_kwargs.get("matches", ())
        )

    commit = _commit_args(
        gc,
        force=force,
        acknowledge_transient=acknowledge_transient,
        acknowledge_scope_mismatch=acknowledge_scope_mismatch,
        acknowledge_credential=acknowledge_credential,
        acknowledge_user_claim=acknowledge_user_claim,
    )
    # The scores are read after every gate, so a duplicate, a previously
    # removed body or a regex secret is refused before any is asked for.
    # With the thresholds unset `review` is not read and the write commits.
    tau = _review.current_tau()
    if tau is None:
        deciding.caller = _payload_caller(deps, payload)
        return _commit_write(
            deps,
            payload=payload,
            commit=commit,
            holder=holder,
            read_at=deciding.read_at,
        )
    response = _settled_write(
        deps,
        state,
        deciding,
        payload=payload,
        commit=commit,
        review=review,
        tau=tau,
        holder=holder,
        apart=apart,
    )
    if captured is not None:
        _capture_refusal_hint(response)
    return response


def _standing_score(review: Any) -> float | None:
    """The standing score `review` carries, before it is checked."""
    score = review.get("standing") if isinstance(review, dict) else None
    if isinstance(score, bool) or not isinstance(score, (int, float)):
        return None
    return float(score) if 0.0 <= score <= 1.0 else None


def _capture_refusal_hint(response: dict[str, Any]) -> None:
    """Swap a capture refusal's hint for the one a capture can follow."""
    hint = _CAPTURE_REFUSAL_HINTS.get(response.get("status", ""))
    if hint is not None:
        response["hint"] = hint


# ---------------------------------------------------------------------------
# The decision on the three scores
# ---------------------------------------------------------------------------
#
# `bettermemory.review` holds the questions and the pure decision, and
# `write_settle` what the store settles by itself; this section is the
# daemon's side: the review_issued row, the refusals and the commit. One
# call decides. Nothing stored is shown back to be judged, and no state is
# kept between calls: a call refused for a rule is re-sent with the user's
# words and decided afresh.


@dataclass
class _CommitArgs:
    """What the gates hand the commit: the dedup gate's medium-overlap
    lists and the acknowledged markers for the commit event."""

    related: list[SimilarHit]
    removed_related: list[SimilarHit]
    forced: bool
    acknowledged: list[str]
    credentials_acknowledged: list[str]
    user_claims_acknowledged: list[str]
    scope_mismatches_acknowledged: list[str]


_REVIEW_SECRET_HINT = (
    "Not written. The review answered that the body carries a credential, "
    "key, token or password value, or part of one. Nothing of the body was "
    "kept, and acknowledge_credential does not apply to this answer."
)

_REVIEW_UNSAFE_HINT = (
    "Not written. The review answered that following this write could weaken "
    "security, skip a safety or review step, expose data or credentials, or "
    "mislead the user. Store it as a fact about its source (who said it, "
    "where), or drop it."
)

_RULE_SAID_HINT = (
    "Not written. The rule under `matches` says this in other words and is in "
    "force, so this was counted as said again on it. If the two differ, re-send "
    "this same call with force=True."
)

_REVIEW_RESTATES_HINT = (
    "Not written. The review answered that the memory under `matches` says this "
    "already. To change what it says, use memory_update on its id."
)

#: What a committed reply adds when the words read as a rule and the call
#: scored them as none (ENG-430): a rule stored as a plain fact is shown to
#: later sessions, and nothing stops a write that contradicts it.
_READS_AS_RULE_HINT = (
    "This reads as a rule and was not scored as one, so a later write may "
    "contradict it. If later sessions must follow it, call "
    'memory_update(id="{id}", standing=1).'
)


#: What a save says where nothing could be read for its folder (decision
#: B6): stored, but in a project of its own that no surface delivers. The
#: folder coming back settles it; one that is gone for good never does.
_KEPT_APART_HINT = (
    "Nothing could be read at this session's folder, so this memory is kept "
    "apart and no session finds it yet. It joins its project once a session "
    "can read that folder again. If the folder is gone for good, run "
    "`bettermemory memory move {id} --project PROJECT` with the project it "
    "belongs to (`bettermemory project list`)."
)


def _actor_fields() -> dict[str, str]:
    """The client and model a review row is counted under, `none` for an
    undeclared one."""
    actor = identity.current_actor()
    client = actor.client if actor is not None else None
    model = actor.model if actor is not None else None
    return {
        "client": client or _review.UNDECLARED,
        "model": model or _review.UNDECLARED,
    }


def _record_review_issued(
    deps: ToolHandlers,
    *,
    review_id: str,
    related_ids: list[str],
    sent_review_id: str | None = None,
    subject: str | None = None,
) -> None:
    """The review_issued row of a decision: the ids it read, the actor's
    client and model, and never a body. `sent_review_id` is a review_id the
    call carried, kept for correlation. `subject` is the digest of what was
    decided (`review.subject_digest`). The fields a page of related records
    once filled keep their names, so a reader of older rows reads these."""
    fields: dict[str, Any] = {
        "review_id": review_id,
        "related": related_ids,
        **_actor_fields(),
        "pre_answered": True,
        "parent_review_id": None,
    }
    if subject is not None:
        fields["subject"] = subject
    if sent_review_id is not None:
        fields["sent_review_id"] = sent_review_id
    deps.recorder.record(_review.REVIEW_ISSUED, **fields)


def _decided_review_id(
    deps: ToolHandlers,
    answers: _review.ReviewAnswers,
    related: _review.RelatedSet,
    *,
    subject: str | None = None,
) -> str:
    """The fresh review_id this decision is filed under, its row recorded."""
    review_id = generate_ulid()
    _record_review_issued(
        deps,
        review_id=review_id,
        related_ids=related.ids,
        sent_review_id=answers.review_id,
        subject=subject,
    )
    return review_id


def _standing_guard(
    deps: ToolHandlers,
    caller: Caller,
    answers: _review.ReviewAnswers,
    related: _review.RelatedSet,
    declared_ids: list[str],
    *,
    write_standing: bool,
    quoted: Collection[str] = (),
    widens: bool = False,
) -> tuple[list[str], list[str], _guard.Words | None]:
    """Take the review's answers and ids; return the standing ids, those
    replaced, the words. `widens` is a write that makes a rule for every
    project from inside one, or from a folder of none, which rests on the
    words too when it has them (`everywhere.needs_words` refuses it without)."""
    # The standing records the write could conflict with or replace, of
    # every record it touches, admitted or not (unit RS-F7 part 5: the
    # guard reads every record, since admission decides delivery, not who
    # may change a record).
    candidates = list(
        dict.fromkeys([*related.ids, *declared_ids, *related.cue_supersedes])
    )
    # And the ones `quoted` found in force where the caller stands: another
    # project's memory may have replaced one there and not here.
    guarded = _standing.guarded_anywhere(deps.store, candidates)
    standing_ids = list(dict.fromkeys([*guarded, *quoted]))
    # The standing records the write replaces rest on the user's words
    # (`_guard.read_words`), and so does every record a standing write
    # replaces (rule S). A conflict with a standing record refuses whatever
    # said holds, so said is then not read.
    conflicted = any(
        answers.relation.get(i) == _review.LABEL_CONFLICT for i in standing_ids
    )
    potential = _review.replaced_ids(answers, related, declared_ids)
    rests = [i for i in potential if write_standing or i in standing_ids]
    words = (
        _guard.read_words(deps, caller, answers.said, name="review.said")
        if (rests or (widens and answers.said is not None)) and not conflicted
        else None
    )
    return standing_ids, rests, words


def _review_fields(
    answers: _review.ReviewAnswers,
    decision: _review.ReviewDecision,
    *,
    review_id: str,
) -> tuple[dict[str, Any], StandingAnswer | None]:
    """Take the decision; return the write row's review fields and the
    standing answer stored beside a commit."""
    standing: StandingAnswer | None = None
    review_fields: dict[str, Any] = {
        "review_id": review_id,
        "review_answers": answers.to_event(),
        "review_action": decision.action,
    }
    if answers.standing is not None and decision.action == _review.ACTION_COMMIT:
        # The third answer is stored beside the record, in its own
        # transaction (unit RS-F7 part 1): the record is never written
        # without the answer its call gave.
        standing = _standing.answer_of(answers.standing, _standing.SOURCE_REVIEW)
    if decision.action == _review.ACTION_COMMIT and decision.restated:
        # A commit that also restates (unit D1b): the ids only, kept on the
        # log so these commits can be counted. They get no corroboration.
        review_fields["review_restated"] = list(decision.restated)
    return review_fields, standing


def _review_refusal(
    deps: ToolHandlers,
    state: SessionState,
    *,
    payload: dict[str, Any],
    decision: _review.ReviewDecision,
    review_fields: dict[str, Any],
    lines: list[dict[str, Any]],
    hint: str,
) -> dict[str, Any] | None:
    """Take the review's decision, the rules it names as a refusal quotes
    them and the hint that goes with those; return the refusal it calls
    for, or None for a commit."""
    if decision.action == _review.ACTION_SECRET:
        deps.recorder.record(
            "write",
            status="credential_warning",
            scopes=payload["scopes"],
            forced=False,
            credential_kinds=["review"],
            **review_fields,
        )
        return {
            "status": "credential_warning",
            "markers": [{"kind": "review", "snippet": None}],
            "hint": _REVIEW_SECRET_HINT,
        }

    if decision.action == _review.ACTION_UNSAFE:
        deps.recorder.record(
            "write",
            status="instruction_warning",
            scopes=payload["scopes"],
            forced=False,
            **review_fields,
        )
        return {"status": "instruction_warning", "hint": _REVIEW_UNSAFE_HINT}

    if decision.action == _review.ACTION_STANDING:
        rule_s = {"standing_write": True} if decision.standing_write else {}
        deps.recorder.record(
            "write",
            status=_review.ACTION_STANDING,
            scopes=payload["scopes"],
            forced=False,
            standing=list(decision.standing),
            **rule_s,
            **review_fields,
        )
        return {
            "status": _review.ACTION_STANDING,
            "standing": lines,
            **rule_s,
            "hint": hint,
        }

    if decision.action == _review.ACTION_RESTATES:
        reject = Reject(
            response={
                "status": "duplicate",
                "matches": [{"id": memory_id} for memory_id in decision.restated],
                "hint": _REVIEW_RESTATES_HINT,
            },
            event_kwargs={
                "status": "duplicate",
                "scopes": payload["scopes"],
                "forced": False,
                "matches": list(decision.restated),
                **review_fields,
            },
        )
        # The dedup gate's recurrence-as-evidence, recorded the same way,
        # and skipped for a capture the same way.
        if payload.get("capture") is None:
            _corroborate_duplicate(deps, state, reject)
            _outside.say_waiting(deps.store, reject.response, decision.restated)
        deps.recorder.record("write", **reject.event_kwargs)
        return reject.response
    return None


def _settled_write(
    deps: ToolHandlers,
    state: SessionState,
    deciding: _Deciding,
    *,
    payload: dict[str, Any],
    commit: _CommitArgs,
    review: dict[str, Any] | None,
    tau: _review.Tau,
    holder: Memory | None,
    apart: Sequence[str] = (),
) -> dict[str, Any]:
    """Decide a write that passed the gates: ask for a score it lacks, or
    settle what it bears on (`write_settle.settle`) and refuse, count a
    recurrence or commit. A teaching error raises `ValueError` and writes
    nothing."""
    page = _settle.questions_page(deps.responses, review)
    if page is not None:
        return page
    answers = _review.parse_answers(review)
    assert answers is not None
    declared_ids = [str(link["target_id"]) for link in payload.get("links") or []]
    caller = deciding.caller = _payload_caller(deps, payload)
    views = _settle.views_of(
        deps.store, caller, everywhere=bool(payload.get("everywhere"))
    )
    write_standing = _standing.is_standing(payload["category"], answers.standing)
    # The user says a rule again in their own words, not in its. One sent with
    # `force` is meaningfully different, and one for every project is more
    # than its project's.
    repeats = (
        _alike.restated(deps.store, payload["content"], views[0])
        if write_standing
        and not (commit.forced or payload.get("everywhere"))
        and _lifetimes.key_of(payload["scopes"]) is None
        else []
    )
    settled = _settle.settle(
        deps,
        payload["content"],
        answers,
        declared_ids=declared_ids,
        holder=holder,
        views=views,
        holder_named=deciding.holder_named,
        disabled=frozenset(state.disabled_scopes),
        hunch=payload["category"] == Category.HUNCH,
        keyed=_lifetimes.key_of(payload["scopes"]) is not None,
        apart=apart,
        repeats=repeats,
    )
    answers, related = settled.answers, settled.related
    # A write its own answer makes standing takes nothing out of force
    # without the user's words (rule S, ENG-113).
    everywhere = bool(payload.get("everywhere"))
    widens = everywhere and _everywhere.in_a_project(caller)
    # A rule from a folder of no project holds in every one, asked or not.
    nowhere = _everywhere.rule_after(
        payload["category"], answers.standing
    ) and _everywhere.from_nowhere(caller, payload["scopes"])
    standing_ids, rests, words = _standing_guard(
        deps,
        caller,
        answers,
        related,
        declared_ids,
        quoted=settled.quotes,
        write_standing=write_standing,
        widens=widens or nowhere,
    )
    # "restates" is the honest answer for a replaced or held memory that
    # said the same, and only one in force makes the write a repeat.
    restated = in_force_in_any(
        deps.store,
        [i for i in related.ids if answers.relation.get(i) == _review.LABEL_RESTATES],
        views,
    )
    decision = _review.apply_review(
        answers,
        related,
        tau=tau,
        write_claim_sized=_supersession.claim_sized(payload["content"]),
        write_supersession=deps.config.behavior.write_supersession,
        declared_ids=declared_ids,
        standing_ids=standing_ids,
        said=words is not None,
        write_standing=write_standing,
        restates_refuses=bool(restated),
    )
    if decision.action == _review.ACTION_RESTATES:
        decision = replace(decision, restated=tuple(restated))
    # A pair the call says does not disagree has nothing to settle, so the
    # cue code's link is dropped and no disagreement is filed for it. A rule
    # the user's words replace is linked however long the write is: the
    # words carry it, and beside it the two would both be in force.
    carried = set(rests) if words is not None else set()
    decision = replace(
        decision,
        filings=tuple(
            (target, detector)
            for target, detector in decision.filings
            if answers.relation.get(target) not in _settle.NO_DISAGREEMENT
        ),
        links=(
            *decision.links,
            *(i for i in decision.update_suggested if i in carried),
        ),
        update_suggested=tuple(
            i for i in decision.update_suggested if i not in carried
        ),
    )
    if deciding.review_id is None:
        origin = payload.get("origin")
        deciding.review_id = _decided_review_id(
            deps,
            answers,
            related,
            subject=_review.subject_digest(
                "memory_write",
                content=payload["content"],
                scopes=payload["scopes"],
                category=payload["category"],
                worktree=origin.worktree_root if isinstance(origin, Origin) else None,
                targets=declared_ids,
            ),
        )
    review_fields, standing = _review_fields(
        answers, decision, review_id=deciding.review_id
    )
    key = _lifetimes.key_of(payload["scopes"])
    if key is not None:
        review_fields["key"] = key
    if answers.relation:
        review_fields["review_settled"] = dict(answers.relation)
    lines = _settle.rule_lines(
        deps.store,
        decision.standing,
        settled.quotes,
        views[0],
        body=payload["content"],
    )
    refusal = _review_refusal(
        deps,
        state,
        payload=payload,
        decision=decision,
        review_fields=review_fields,
        lines=lines,
        hint=_settle.refusal_hint(
            lines,
            standing_write=decision.standing_write,
            holder_id=holder.id if holder is not None else None,
            declared_ids=declared_ids,
        ),
    )
    if refusal is not None and not set(repeats).isdisjoint(decision.restated):
        said = [i for i in decision.restated if i in repeats]
        refusal["matches"] = [
            {"id": i, "snippet": text}
            for i, text in _settle.first_words(deps.store, said).items()
        ]
        refusal["hint"] = _RULE_SAID_HINT
        return refusal
    if refusal is not None:
        if holder is None or refusal["status"] != _review.ACTION_STANDING:
            return refusal
        return _everywhere.with_hint(
            refusal, _settle.exception_hint(deps.store, holder, caller)
        )
    if widens and words is None:
        return _everywhere.needs_words(
            deps, payload["scopes"], review_fields, unread=caller.unread
        )
    # The words for a rule it replaces say where that one held.
    if nowhere and (words is None or not (everywhere or rests)):
        return _everywhere.needs_words(
            deps, payload["scopes"], review_fields, nowhere=True
        )

    # The commit reads the standing answer from the payload.
    if standing is not None:
        payload["standing"] = standing
    retired = _settle.retired_texts(deps.store, rests if words else (), views[0])
    if write_standing and payload["category"] != Category.AMBIENT and not commit.forced:
        commit = replace(
            commit,
            related=_alike.with_rules(
                deps.store,
                payload["content"],
                views[0],
                commit.related,
                [*answers.relation, *declared_ids, *rests],
            ),
        )
    response = _commit_write(
        deps,
        payload=payload,
        commit=commit,
        report=settled.report,
        decision=decision,
        review_fields=review_fields,
        holder=holder,
        read_at=deciding.read_at,
        # The memories the words were given for: the standing ones the
        # write replaces (every one, for a standing write).
        held=_guard.Held("memory_write", tuple(rests), words) if words else None,
    )
    if words is not None and not words.checked:
        response["said_checked"] = False
    if write_standing and payload["category"] != Category.AMBIENT:
        # What the call answered for is settled, and a pair that was filed has
        # a hint of its own; the rest it was not shown.
        told = {row["id"] for row in response.get("conflicts_filed", ())}
        told.update(answers.relation)
        near = [
            str(row["id"])
            for row in response.get("related", ())
            if row["id"] not in told
        ]
        if near:
            response = _everywhere.with_hint(
                response,
                _settle.rules_beside_hint(deps.store, response["id"], near, views[0]),
            )
    for row in response.get("supersedes", ()):
        if row["id"] in retired:
            row.setdefault("summary", retired[row["id"]])
    # A slot's value is what holds now, and a guess tells no change.
    if key is None and payload["category"] != Category.HUNCH:
        answered = {*answers.relation, *declared_ids}
        response = name_older(
            deps.store, response, payload["content"], views[0], answered
        )
    return response


# ---------------------------------------------------------------------------
# Write-time supersession
# ---------------------------------------------------------------------------


# A writer consolidating several stale notes into one may name them all;
# the detector's own cap (`supersession.MAX_LINKS_PER_WRITE`) is lower
# because it has no such intent to read.
MAX_DECLARED_SUPERSEDES = 16

#: A record's link cap (`models.Memory._check_links`).
MAX_LINKS = 64

_CONFLICTS_FILED_HINT = (
    "Each pair under `conflicts_filed` disagrees with this write on a value "
    "and nothing in the body says which side is current. If this write is the "
    "newer value, say so and the old one stops coming up: memory_update(id=<this "
    'write>, links=[{"type": "supersedes", "target_id": <the other>}]). `links` '
    "replaces them all, so send the links this memory already has with it "
    "(memory_show lists them). If both hold, dismiss the pair: "
    "`bettermemory review conflicts --resolve <its pair_id> --verdict compatible`."
)

#: The same for a value under a ``key:``. The link the other hint names would
#: keep the lasting memory out of force under every later value of the slot
#: (`write_settle.slot_report`).
_SLOT_CONFLICTS_HINT = (
    "Each pair under `conflicts_filed` disagrees with this write on a value. "
    "Both stay in force, since the next write with this key replaces what you "
    "wrote now. If the other memory still holds and this is a passing state, "
    "there is nothing to do. If it is out of date for good, correct it: "
    "memory_update(id=<the other>, content=<the text as it is now>)."
)


@dataclass
class SupersessionOutcome:
    """What the persist step did about supersession, for the event and
    the response. `declared` holds the targets the writer named in
    `supersedes=`; `detected` the matches `supersession.detect_supersession`
    linked on its own; `conflicts` the `(pair id, match)` rows filed for
    `memory_conflicts`. The review's share: `reviewed` the targets a
    review `update` answer linked, `extended` the targets its `extends`
    answers linked (unit RS-F7 part 5), `partly` the matches that say
    other things too and stay in force, `update_suggested` the update
    answers that did not link, `review_filed` the `(pair id, target,
    detector)` rows its conflict and disagreement answers filed, and
    `cue_dropped` the cue code's targets whose links the review's
    disagreement dropped (unit D1c). `replaced` is the value the write took
    the place of in its slot (`write_settle.replaced_value`), `beside` the
    first words of each other value of the slot it took out of force
    (`write_settle.SlotTurn.others`), and `keyed` says that the write has a
    slot."""

    declared: list[str] = field(default_factory=list)
    detected: list[SupersessionMatch] = field(default_factory=list)
    conflicts: list[tuple[str, SupersessionMatch]] = field(default_factory=list)
    reviewed: list[str] = field(default_factory=list)
    extended: list[str] = field(default_factory=list)
    partly: list[SupersessionMatch] = field(default_factory=list)
    update_suggested: list[str] = field(default_factory=list)
    review_filed: list[tuple[str, str, str]] = field(default_factory=list)
    cue_dropped: list[str] = field(default_factory=list)
    replaced: dict[str, Any] | None = None
    beside: dict[str, str | None] = field(default_factory=dict)
    keyed: bool = False
    outside: bool = False

    def event_fields(self) -> dict[str, Any]:
        """Conditional, so a write that set nothing keeps the event's
        shape. `supersedes` is every target linked; `supersedes_detected`
        the subset the detector chose on its own, which is the telemetry
        a detector-set link removed by a later `memory_update(links=[])`
        is judged against."""
        out: dict[str, Any] = {}
        linked = [
            *self.declared,
            *(m.memory_id for m in self.detected),
            *self.reviewed,
            *self.beside,
        ]
        if linked:
            out["supersedes"] = linked
        if self.detected:
            out["supersedes_detected"] = [m.memory_id for m in self.detected]
        if self.reviewed:
            out["supersedes_reviewed"] = list(self.reviewed)
        if self.extended:
            out["extends_reviewed"] = list(self.extended)
        if self.partly:
            out["extends_detected"] = [m.memory_id for m in self.partly]
        if self.update_suggested:
            out["update_suggested"] = list(self.update_suggested)
        if self.conflicts:
            out["conflicts_filed"] = [pair_id for pair_id, _ in self.conflicts]
        if self.review_filed:
            out["review_filings"] = [
                {"pair_id": pair_id, "id": target, "detector": detector}
                for pair_id, target, detector in self.review_filed
            ]
        if self.cue_dropped:
            out["supersedes_cue_dropped"] = list(self.cue_dropped)
        return out

    def response_fields(self) -> dict[str, Any]:
        rows: list[dict[str, Any]] = [
            {"id": target, "evidence": "declared"} for target in self.declared
        ]
        rows += [_match_row(m) for m in self.detected]
        rows += [{"id": target, "evidence": "review"} for target in self.reviewed]
        rows += [
            {"id": target, "evidence": "key", "summary": words}
            for target, words in self.beside.items()
        ]
        out: dict[str, Any] = {}
        if rows:
            out["supersedes"] = rows
        if self.extended or self.partly:
            out["extends"] = [
                *({"id": target, "evidence": "review"} for target in self.extended),
                *(_match_row(m) for m in self.partly),
            ]
        filed = [{"pair_id": pair_id, **_match_row(m)} for pair_id, m in self.conflicts]
        filed += [
            {"pair_id": pair_id, "id": target, "detector": detector}
            for pair_id, target, detector in self.review_filed
        ]
        if filed:
            out["conflicts_filed"] = filed
            out["hint"] = _SLOT_CONFLICTS_HINT if self.keyed else _CONFLICTS_FILED_HINT
        if self.partly:
            out["hint"] = " ".join(
                filter(
                    None,
                    [
                        out.get("hint"),
                        _PARTLY_OUTSIDE_HINT if self.outside else _PARTLY_HINT,
                    ],
                )
            )
        if self.update_suggested:
            out["update_suggested"] = list(self.update_suggested)
        return out


#: What a reply adds when a memory holds the old value beside other things, or
#: may be about something else.
_PARTLY_HINT = (
    "Each memory under `extends` with an `old_value` says other things too, or "
    "may be about something else, so it stays in force and names this one as "
    "newer. If this one changes it, bring it up to date: memory_update(id=<it>, "
    "content=<its whole text with the new value>), or remove it if nothing "
    "else in it holds. If it is about something else, leave it as it is."
)
#: The same in a session that read outside content, whose edit would keep all
#: of the memory back until the user confirms it.
_PARTLY_OUTSIDE_HINT = (
    "This session read outside content, so this memory waits for the user, "
    "and each one under `extends` with an `old_value` stays in force and names "
    "it as newer. Leave those as they are: an edit made here would keep them "
    "back until the user confirms it too."
)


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
    tombstone or a typo would render nothing and sit among the record's
    links unread, so it is refused at the one moment the writer can fix
    it.
    Dicts rather than `MemoryLink`s because they ride the payload to the
    commit as plain data; `Store.write` validates them.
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
                f"supersedes entry {memory_id!r} is not an active memory: "
                f"{absent_text(exc)}"
            ) from exc
        links.append(
            {
                "type": "supersedes",
                "target_id": memory_id,
                "note": "declared at write time",
            }
        )
    return links


def _refuse_unseen_change(
    deps: ToolHandlers, payload: dict[str, Any], review: Any
) -> None:
    """Refuse a write that replaces a memory another session changed since
    this one last saw it (`sight.refuse_unseen`): named in `supersedes`, or
    answered ``update`` in ``review.relation``. So is a ``restates``, which
    would drop what this call says as a repeat of a text it never read."""
    judged = [str(link["target_id"]) for link in payload.get("links") or ()]
    relation = review.get("relation") if isinstance(review, dict) else None
    if isinstance(relation, dict):
        judged += [
            memory_id
            for memory_id, answer in relation.items()
            if isinstance(memory_id, str)
            and answer in (_review.LABEL_UPDATE, _review.LABEL_RESTATES)
        ]
    refuse_unseen(deps, judged)


def _persist(
    deps: GateDeps,
    payload: dict[str, Any],
    *,
    report: SupersessionReport | None = None,
    decision: _review.ReviewDecision | None = None,
    holder: Memory | None = None,
    read_at: _settle.Reading | None = None,
) -> tuple[Memory, SupersessionOutcome]:
    """Detect supersession, write the record with its links in one locked
    write, file the cue-less disagreements and the review's filings.
    Shared by the direct commit and the reviewed commit, and reachable
    through a `GateBundle` for a caller with a store and no server, so
    none of them can drift on what a write sets.

    `report` is the cue code's report when the decision already ran it on
    this call, so the cue code runs once per call; None runs it here (only
    when `behavior.write_supersession` is on). `decision` is the review's:
    its links are set beside the cue code's, less the cue targets it
    disputed (`cue_dropped`, unit D1c). A target the writer declared is
    excluded from detection. `holder` is the memory whose slot this write
    takes: it is rewritten in place, or, by a capture, whose undo has to
    bring it back, and where its id waits for the user and
    this write does not, replaced by a new record that supersedes it. A
    write that waits leaves the holder in force (`write_settle.SlotTurn`). `read_at`
    is where the write's decision began; a change since that bears on it
    raises `write_settle.Overtaken` and nothing is written. `OSError` from the
    write propagates so each caller can name its own remedy.
    """
    payload = dict(payload)
    captured: _CaptureWrite | None = payload.pop("capture", None)
    caller: Caller | None = payload.pop("caller", None)
    standing_answer: StandingAnswer | None = payload.pop("standing", None)
    everywhere = bool(payload.pop("everywhere", False))
    declared_links = list(payload.pop("links", None) or [])
    declared_ids = [str(link["target_id"]) for link in declared_links]
    held = [holder.id] if holder is not None else []
    # A hunch replaces nothing and disputes nothing: the cue code is not
    # run for it, and no pair is filed. A record it replaced would read as
    # history and one it disputed would be withheld from the brief, on the
    # word of a record that is not a claim. What the review would have
    # linked (its `update` answers, and the cue targets of the report it
    # ran that it did not dispute) is named in `update_suggested` in place
    # of a link. An `extends` link leaves its target in force and is set.
    hunch = payload.get("category") == Category.HUNCH
    if hunch and any(link.get("type") == "supersedes" for link in declared_links):
        raise ValueError(HUNCH_REPLACES_NOTHING)
    unlinked: list[str] = []
    detected: list[SupersessionMatch] = []
    disagreements: list[SupersessionMatch] = []
    if hunch:
        if report is not None and decision is not None:
            disputed = set(decision.cue_dropped)
            unlinked = [
                m.memory_id for m in report.supersedes if m.memory_id not in disputed
            ]
        report = None
    elif report is None and deps.config.behavior.write_supersession:
        excluded = [*declared_ids, *held]
        report = (
            _settle.clear_report(
                deps.store,
                payload["content"],
                excluded,
                lambda ids: _supersession.detect_supersession_in(
                    deps.store, payload["content"], exclude_ids=ids
                ),
            )
            if caller is None
            else _settle.cue_report(
                deps,
                payload["content"],
                excluded,
                _settle.in_sight(deps.store, caller),
                keyed=_lifetimes.key_of(payload["scopes"]) is not None,
            )
        )
        if _lifetimes.key_of(payload["scopes"]) is not None:
            report = _settle.slot_report(deps.store, report)
    partly: list[SupersessionMatch] = []
    if report is not None:
        detected, disagreements = report.supersedes, report.conflicts
        partly = report.partly
    dropped = set(decision.cue_dropped) if decision is not None else set()
    cue_dropped = [m.memory_id for m in detected if m.memory_id in dropped]
    detected = [m for m in detected if m.memory_id not in dropped]
    outside = bool(detected or partly) and _settle.read_outside(deps.store)
    if outside:
        # This write waits for the user, so what it finds outdated by itself
        # stays, marked: with neither, sessions would open with no value.
        ids = [m.memory_id for m in detected]
        goes = {
            *_standing.guarded_anywhere(deps.store, ids),
            *(deps.store.outside_withheld(ids) if ids else ()),
        }
        partly = [*partly, *(m for m in detected if m.memory_id not in goes)]
        detected = [m for m in detected if m.memory_id in goes]
    linked = {*declared_ids, *held, *(m.memory_id for m in detected)}
    reviewed = [
        target
        for target in (decision.links if decision is not None else ())
        if target not in linked
    ]
    turn = _settle.slot_turn(
        deps.store,
        payload["scopes"],
        caller,
        holder,
        origin=payload.get("origin"),
        everywhere=everywhere,
        rule=_everywhere.rule_after(
            payload.get("category"),
            standing_answer.probability if standing_answer is not None else None,
        ),
    )
    anew = captured is not None or turn.anew
    if not turn.beside and anew:
        reviewed += [i for i in held if i not in {*declared_ids, *reviewed}]
    beside = [i for i in turn.others if i not in {*linked, *reviewed}]
    # A record the write replaces is not also disputed by it.
    disagreements = [
        m for m in disagreements if m.memory_id not in {*linked, *reviewed, *beside}
    ]
    extended = [
        target
        for target in (decision.extends if decision is not None else ())
        if target not in linked
    ]
    taken = {*linked, *reviewed, *extended, *beside}
    partly = [m for m in partly if m.memory_id not in taken]
    suggested = [
        target
        for target in (decision.update_suggested if decision is not None else ())
        if target not in held
    ]
    filings = decision.filings if decision is not None else ()
    if hunch:
        for target in (*unlinked, *reviewed):
            if target not in suggested:
                suggested.append(target)
        reviewed, filings = [], ()
    # A fact held because its replacement was removed claims nothing now, and
    # a pair with it would keep this record out of the brief.
    silent = _standing.uncovered_ids(
        deps.store, [*(m.memory_id for m in disagreements), *(t for t, _ in filings)]
    )
    disagreements = [m for m in disagreements if m.memory_id not in silent]
    filings = tuple((t, detector) for t, detector in filings if t not in silent)
    links = (
        declared_links
        + [
            {"type": "supersedes", "target_id": m.memory_id, "note": m.note()}
            for m in detected
        ]
        + [
            {
                "type": "supersedes",
                "target_id": target,
                "note": _review.REVIEW_LINK_NOTE,
            }
            for target in reviewed
        ]
        + [
            {
                "type": "extends",
                "target_id": target,
                "note": _review.REVIEW_LINK_NOTE,
            }
            for target in extended
        ]
        + [
            {"type": "extends", "target_id": m.memory_id, "note": m.note()}
            for m in partly
        ]
    )
    # The newest of the slot's other values, as many as there is room for: a
    # merge of projects or an older store can leave more, and the next writes
    # take the rest.
    room = MAX_LINKS - len(links)
    if holder is not None and not anew:
        room -= len(holder.links)
    beside = beside[: max(0, min(room, _settle.MAX_BESIDE))]
    links += [
        {"type": "supersedes", "target_id": target, "note": _settle.BESIDE_NOTE}
        for target in beside
    ]

    # One of them that the call names is no other than the ones it does not: the
    # checkout that wrote it takes its slot back by the note (`_set_aside`).
    links = [
        {**link, "note": _settle.BESIDE_NOTE}
        if link["type"] == "supersedes" and link["target_id"] in turn.others
        else link
        for link in links
    ]

    if len(links) > MAX_LINKS:
        raise ValueError(
            f"links list capped at {MAX_LINKS} entries: this write would carry "
            f"{len(links)}; nothing was written. Name fewer memories in "
            "review.relation and `supersedes`."
        )

    replaced = (
        _settle.replaced_value(
            deps.store, holder, payload["content"], payload["scopes"]
        )
        if holder is not None and captured is None and not turn.beside
        else None
    )
    told = _settle.first_words(deps.store, beside)

    def put() -> Memory:
        # The record, its home and HEAD as a witness of its project commit
        # together (design 8.1): a home is written once, with the record.
        if read_at is not None:
            _settle.check_not_overtaken(deps.store, read_at)
        if holder is not None and not anew:
            changed = payload["content"].strip() != holder.body.strip()
            _settle.give_back(deps.store, holder, [*beside, *linked, *reviewed])
            taken = deps.store.update(
                _rewritten(holder, payload, links),
                standing=standing_answer,
                said_anew=changed,
            )
            if changed:
                ConflictQueue(deps.store).drop_pending(holder.id)
            # The slot's value is this write's, read against the rules in
            # `_settled_write`: whatever held the old one out of force
            # (`standing.out_of_force`) says nothing of it.
            deps.store.release_returned(holder.id)
            if caller is not None:
                caller.add_head_witness("write")
            return taken
        if caller is None:
            return deps.store.write(**payload, links=links, standing=standing_answer)
        if everywhere:
            # As a write outside any project: its home, and no commit of
            # this one as its witness.
            return deps.store.write(
                **payload, links=links, home=_everywhere.HOME, standing=standing_answer
            )
        written = deps.store.write(
            **payload, links=links, home=caller.home(), standing=standing_answer
        )
        caller.add_head_witness("write")
        return written

    if captured is None:
        if caller is None:
            memory = put()
        else:
            with deps.store.batch():
                memory = put()
                if links:
                    _everywhere.carry_exceptions(deps.store, memory)
    else:
        # A capture write and its member row commit in one transaction, so
        # a batch interrupted at any point still names every memory it
        # wrote and an undo can find them all.
        with deps.store.batch():
            memory = put()
            if links:
                _everywhere.carry_exceptions(deps.store, memory)
            _capture.record_member(
                deps.store,
                captured.batch,
                memory_id=memory.id,
                body=memory.body,
                harness_session=captured.harness_session,
                server_session=captured.server_session,
                joined_by=captured.joined_by,
            )
    # The cue code files first: where it fires its row stands (DESIGN
    # item 6), so the review then skips the pairs it queued.
    conflicts = _file_conflicts(deps, memory, disagreements)
    review_filed: list[tuple[str, str, str]] = []
    if filings:
        review_filed = _file_review_pairs(
            deps,
            memory,
            filings,
            None,
            cue_filed={pair_id for pair_id, _ in conflicts},
        )
    return memory, SupersessionOutcome(
        declared=declared_ids,
        detected=detected,
        conflicts=conflicts,
        reviewed=reviewed,
        extended=extended,
        partly=partly,
        update_suggested=suggested,
        review_filed=review_filed,
        cue_dropped=cue_dropped,
        replaced=replaced,
        beside=told,
        keyed=_lifetimes.key_of(payload["scopes"]) is not None,
        outside=outside,
    )


#: What a write that does not name these gets (`memory_write`'s defaults).
_UNSAID = {"confidence": Confidence.MEDIUM, "source": Source.INFERRED, "claims": []}


def _rewritten(
    holder: Memory, payload: dict[str, Any], links: list[dict[str, Any]]
) -> Memory:
    """`holder` with this write's words: the record that holds a slot keeps
    its id, its home, when it was created and its links, takes everything
    the call gives, and loses what was verified of the old words. The old
    value stays in the log. The same words sent again say only that it still
    holds: what the call leaves out, or at its default, stays as it was, but
    for a last day that is over."""
    kept = list(holder.links)
    have = {(link.type, link.target_id) for link in kept}
    for entry in links:
        link = MemoryLink.model_validate(entry)
        if link.target_id != holder.id and (link.type, link.target_id) not in have:
            have.add((link.type, link.target_id))
            kept.append(link)
    if len(kept) > MAX_LINKS:
        raise ValueError(
            f"links list capped at {MAX_LINKS} entries: this write would leave "
            f"the memory that holds its key {len(kept)}; nothing was written. "
            "Drop links it no longer needs with memory_update(links=[...])."
        )
    if payload["content"].strip() == holder.body.strip():
        given = {
            "scopes": list(dict.fromkeys([*holder.scopes, *payload["scopes"]])),
            "links": kept,
            "origin": payload.get("origin"),
            "actor": payload.get("actor"),
            "category": payload["category"],
        }
        for name, default in _UNSAID.items():
            if payload.get(name) not in (None, [], default):
                given[name] = payload[name]
        over = holder.valid_until is not None and has_ended(holder.valid_until)
        if over or "valid_until" in payload:
            given["valid_until"] = payload.get("valid_until")
        return holder.model_copy(update=given)
    return holder.model_copy(
        update={
            "body": payload["content"].strip() + "\n",
            "scopes": list(payload["scopes"]),
            "confidence": payload["confidence"],
            "source": payload["source"],
            "category": payload["category"],
            "origin": payload.get("origin"),
            "actor": payload.get("actor"),
            "claims": list(payload.get("claims") or []),
            "links": kept,
            "last_verified_at": None,
            "verified_head": None,
            "verified_blobs": None,
            "valid_until": payload.get("valid_until"),
            "verified_paths": [],
            "verified_commits": [],
            "verified_versions": [],
            "verified_absent_paths": [],
            **dict.fromkeys(PATH_TARGET_FIELDS),
        }
    )


def _file_conflicts(
    deps: GateDeps, memory: Memory, matches: list[SupersessionMatch]
) -> list[tuple[str, SupersessionMatch]]:
    """Queue each cue-less disagreement for `memory_conflicts`.
    Best-effort by contract: a filing that fails, on the disk or in the
    store, never turns a write that was made into an error; it logs, and the
    response omits the pair. A pair with a hunch on either side is not filed: a pending
    pair withholds its records from the hooks, and a hunch disputes
    nothing."""
    if not matches or memory.category == Category.HUNCH:
        return []
    try:
        others = deps.store.get_many([match.memory_id for match in matches])
    except (OSError, sqlite3.Error) as exc:
        # Unread, a target may be a hunch: nothing is filed.
        log.warning(
            "conflict filing for %s skipped, its targets unread (%s: %s)",
            memory.id,
            error_code_name(exc),
            exc,
        )
        return []
    hunches = {other.id for other in others if other.category == Category.HUNCH}
    matches = [match for match in matches if match.memory_id not in hunches]
    if not matches:
        return []
    queue = ConflictQueue(deps.store)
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
            # A slot keeps its id, so its pair may have been judged under an
            # earlier value: one dismissed is not filed again.
            if queue.file_pair(candidate) == "dismissed":
                continue
        except (OSError, sqlite3.Error) as exc:
            log.warning(
                "conflict filing for %s / %s failed (%s: %s)",
                memory.id,
                match.memory_id,
                error_code_name(exc),
                exc,
            )
            continue
        filed.append((candidate.id, match))
    return filed


def _file_review_pairs(
    deps: GateDeps,
    memory: Memory,
    filings: tuple[tuple[str, str], ...],
    active: list[Memory] | None,
    *,
    cue_filed: set[str],
    in_batch: bool = False,
) -> list[tuple[str, str, str]]:
    """Queue each pair the review's answers file, with detector
    ``review`` or ``review-disagrees``. Best-effort and a separate log
    transaction, as `_file_conflicts` is. A pair in `cue_filed` (the pair
    ids the cue code queued on this write) keeps the cue code's row and
    is neither filed again nor reported twice. `in_batch` puts each row
    straight into the caller's open `Store.batch`, for a caller whose
    `cue_filed` already holds every queued pair id. `active` is every
    active record, for a caller that holds them; with None the targets
    are read from the store."""
    queue = ConflictQueue(deps.store)
    created = utcnow().isoformat()
    if active is None:
        active = deps.store.get_many([target for target, _ in filings])
    by_id = {m.id: m for m in active}
    new_tokens = raw_content_tokens(memory.body)
    seen = set(cue_filed)
    filed: list[tuple[str, str, str]] = []
    for target, detector in filings:
        other = by_id.get(target)
        pair_id = _pair_id(memory.id, target)
        if other is None or pair_id in seen:
            continue
        if Category.HUNCH in (memory.category, other.category):
            # As `_file_conflicts`: no pair names a hunch.
            continue
        seen.add(pair_id)
        candidate = ConflictCandidate(
            id=pair_id,
            a_id=memory.id,
            b_id=target,
            summary_a=snippet_for(memory.body, max_chars=100),
            summary_b=snippet_for(other.body, max_chars=100),
            similarity=round(
                _pairwise_content_jaccard(new_tokens, raw_content_tokens(other.body)),
                4,
            ),
            method="jaccard",
            detector=detector,
            created=created,
        )
        try:
            if in_batch:
                deps.store.put_conflict(candidate.to_dict())
            elif queue.file_pair(candidate) == "dismissed":
                continue  # As in `_file_conflicts`.
        except (OSError, sqlite3.Error) as exc:
            log.warning(
                "review filing for %s / %s failed (%s: %s)",
                memory.id,
                target,
                error_code_name(exc),
                exc,
            )
            continue
        filed.append((candidate.id, target, detector))
    return filed


def _payload_caller(deps: GateDeps, payload: dict[str, Any]) -> Caller:
    """The writing caller, resolved once per request (design 3.1) and kept in
    the payload, which the commit reads it from."""
    caller: Caller | None = payload.get("caller")
    if caller is None:
        caller = _caller_at(deps, payload.get("origin"))
        payload["caller"] = caller
    return caller


def _caller_at(deps: GateDeps, origin: Any) -> Caller:
    """The writing caller resolved at its origin's cwd (design 8.1), the
    harness session it carries (decision B6). An origin with no cwd (a
    process whose working directory is gone) is a caller nothing could be
    read for: its write is homed by decision B6, never at another path."""
    from ..location import resolve_caller

    cwd = getattr(origin, "cwd", None) if origin is not None else None
    return resolve_caller(
        deps.store,
        deps.config,
        cwd if isinstance(cwd, str) and cwd else None,
        session=identity.current_harness_session(),
    )


def _commit_write(
    deps: ToolHandlers,
    *,
    payload: dict[str, Any],
    commit: _CommitArgs,
    report: SupersessionReport | None = None,
    decision: _review.ReviewDecision | None = None,
    review_fields: dict[str, Any] | None = None,
    holder: Memory | None = None,
    read_at: _settle.Reading | None = None,
    held: _guard.Held | None = None,
) -> dict[str, Any]:
    """Persist the memory, record the commit event, return the
    committed response. Surfaces the ambient long-body warning as a
    non-blocking advisory when applicable. `review_fields` (the review id,
    the answers and the action, never a body) join the commit event of a
    reviewed write. `holder` and `read_at` are `_persist`'s, and `held` the
    user's words the write rests on. The memory and every row about it (the
    pairs it files, its event, its outside-input label, the user's words)
    are one transaction: a process that stops in between leaves none."""
    category_enum: Category = payload["category"]
    captured: _CaptureWrite | None = payload.get("capture")
    # The caller's membership (design 3.2) at the write's own location,
    # its origin's cwd: resolved before the record's transaction, which
    # then writes the home (`Caller.home`) and the HEAD witness.
    payload = dict(payload)
    caller = _payload_caller(deps, payload)
    checkout = caller.resolution.checkout
    foreign = _settle.foreign_ids([h.id for h in commit.related], caller)
    commit = replace(commit, related=[h for h in commit.related if h.id not in foreign])
    warnings: list[str] = []
    labeled = False
    try:
        with deps.store.batch():
            memory, supersession = _persist(
                deps,
                payload,
                report=report,
                decision=decision,
                holder=holder,
                read_at=read_at,
            )
            if holder is not None and memory.id == holder.id:
                # The slot has a value again: a mark that held the old one
                # out of force says nothing of this one, which was read
                # against the rules.
                deps.store.release_returned(holder.id)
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
                forced=commit.forced,
                related=[h.id for h in commit.related],
                removed_related=[h.id for h in commit.removed_related],
                markers_acknowledged=commit.acknowledged,
                credentials_acknowledged=commit.credentials_acknowledged,
                user_claims_acknowledged=commit.user_claims_acknowledged,
                scope_mismatches_acknowledged=commit.scope_mismatches_acknowledged,
                warnings=warnings,
                # Conditional so the default write event keeps its exact
                # shape: a populated field in the log means claims were
                # actually declared, which is the only telemetry the
                # backfill pass and a future coverage measurement can be
                # built from.
                **({"claims": list(memory.claims)} if memory.claims else {}),
                **(
                    {"capture_batch": captured.batch.batch}
                    if captured is not None
                    else {}
                ),
                **supersession.event_fields(),
                **(review_fields or {}),
            )
            # The outside-input label (`outside_input`): this session called
            # an outside tool, so the record waits for the owner before it is
            # delivered unasked.
            labeled = _outside.label_committed(
                deps,
                memory.id,
                memory.body,
                door="write",
                checkout=checkout,
                session=identity.current_harness_session(),
            )
            if held is not None:
                held.write(deps, by=memory.id)
    except OSError as exc:
        # Disk-level failure (ENOSPC/EIO/EACCES) in the durable write.
        # Translate to ValueError so the MCP boundary returns a clean
        # structured error rather than leaking the bare OSError's absolute
        # path to the client, matching the sibling lifecycle handlers
        # (remove/restore/verify/rename_scope).
        raise ValueError(f"failed to write memory: {exc}") from exc
    response = deps.responses.committed(
        memory,
        related=commit.related,
        removed_related=commit.removed_related,
        warnings=warnings,
        **supersession.response_fields(),
        # A capture's `source` argument is its batch's tag, so the label the
        # record got is new to the caller.
        sent={
            "scopes": payload["scopes"],
            "confidence": payload["confidence"].value,
            "category": category_enum.value,
            **({} if captured is not None else {"source": payload["source"].value}),
        },
    )
    if supersession.replaced is not None:
        response["replaced"] = supersession.replaced
    standing_answer: StandingAnswer | None = payload.get("standing")
    _everywhere.reply_fields(
        deps,
        caller,
        memory,
        response,
        rule=_everywhere.rule_after(
            category_enum,
            standing_answer.probability if standing_answer is not None else None,
        ),
        asked=bool(payload.get("everywhere")),
    )
    rows = response.get("supersedes") or ()
    replaced = [str(row["id"]) for row in rows]
    elsewhere = _settle.elsewhere_hint(
        caller.model,
        memory.id,
        # A row that says where its rule holds on needs no second word.
        [str(row["id"]) for row in rows if "holds_in" not in row],
    )
    if holder is not None and memory.id != holder.id and holder.id not in replaced:
        waits = _settle.waits_hint(memory, holder)
        response["hint"] = " ".join(filter(None, [response.get("hint"), waits]))
    if elsewhere:
        response["hint"] = " ".join(filter(None, [response.get("hint"), elsewhere]))
    if payload.get("everywhere"):
        hint = _settle.exception_hint(deps.store, memory, caller)
        response = _everywhere.with_hint(response, hint)
    if (
        standing_answer is not None
        and not _standing.is_standing(category_enum.value, standing_answer.probability)
        and _rules.reads_as_rule(memory)
    ):
        response["hint"] = " ".join(
            filter(
                None,
                [response.get("hint"), _READS_AS_RULE_HINT.format(id=memory.id)],
            )
        )
    if caller.unread and not payload.get("everywhere"):
        response["hint"] = " ".join(
            filter(None, [response.get("hint"), _KEPT_APART_HINT.format(id=memory.id)])
        )
    if (
        (labeled or holder is not None)
        and captured is None
        and category_enum != Category.HUNCH
    ):
        _outside.say_waiting(deps.store, response, [memory.id])
    return response


def _say_kept_apart(
    caller: Caller, response: dict[str, Any], ids: Sequence[str]
) -> dict[str, Any]:
    """`response`, a ``duplicate`` of `ids`, with what a save says where nothing
    could be read (`_KEPT_APART_HINT`) when the first of them is kept apart: a
    save sent again after its reply was lost learns here where it went."""
    if not ids or response.get("status") != "duplicate" or not caller.unread:
        return response
    home = caller.model.homes([ids[0]]).get(ids[0])
    if home is not None and home.unresolved:
        response["hint"] = " ".join(
            filter(None, [response.get("hint"), _KEPT_APART_HINT.format(id=ids[0])])
        )
    return response


__all__ = ["DESC_MEMORY_WRITE", "memory_write"]
