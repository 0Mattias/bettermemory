"""memory_update MCP tool — handler implementation + DESC.

Description-edit history:

- M-U (Round 2): the verification-clearing rule was buried as a
  parenthetical inside the `content` parameter doc. Hoisted to a
  prominent leader paragraph so the verification side-effect lands
  before any parameter detail — it's the most consequential thing a
  caller needs to know about update vs. verify.
- User-claim gate: one clause on the `content` bullet naming the new
  `user_claim_warning` status and the one category it does not fire
  on. Status name only — the remedy stays in the gate's own hint,
  which is the split the description budget's slack is reserved for.
- `acknowledge_user_claim` (this commit): the clause above gained the
  override's name and the one condition that licenses it, because a
  refusal whose only escape is a parameter the description never names
  is one a caller cannot find. Paid for in the same edit by deleting
  " Scope-only edits preserve `last_verified_at`." from the `scopes`
  bullet — the leader paragraph's own first sentence already says
  "scope-only edits preserve it", four lines above it in this same
  string, so the bullet was teaching a rule the description had
  already taught. Measured: 25,869 -> 25,890 of the 26,000 lean
  ceiling, still under the 25,900 pressure line.
- Control-token gate (ENG-105): no edit. "The write gates apply." holds
  again once this surface refuses a chat-template control token as
  memory_write does, and the served surface has 2 of its 8,000
  characters left after memory_write's description named the gate.
"""

from __future__ import annotations

import logging
import sqlite3
from collections.abc import Callable, Sequence
from datetime import datetime
from typing import TYPE_CHECKING, Any, NamedTuple

from .. import identity
from .. import lifetimes as _lifetimes
from .. import outside_input as _outside
from .. import policy as _policy
from .. import review as _review
from .. import standing as _standing
from .._response import isoformat
from ..answer_size import ANSWER_TEXT_BYTES, Room
from ..conflicts import ConflictQueue, _pair_id
from ..control_tokens import find_control_tokens, refuse_control_tokens
from ..credentials import find_credential_markers
from ..durability import find_transient_markers
from ..models import (
    Category,
    Confidence,
    LinkType,
    Memory,
    MemoryLink,
    _PROPOSABLE_CATEGORIES,
    looks_truncated,
    Source,
    snippet_for,
    utcnow,
    validate_scope,
)
from ..recall import (
    CHANGE_KINDS,
    changed_since_seen,
    read_before_own_edits,
    written_by_another,
)
from ..search import raw_content_tokens
from ..store import ConcurrentUpdateError, StandingAnswer, error_code_name
from ._shared import (
    Context,
    _advance_turn,
    _validate_content_size,
    _validate_scope_count,
    caller_anchoring,
)
from . import _guard
from . import everywhere as _everywhere
from . import settled_disputes as _settled_disputes
from . import slots as _slots
from . import standing_review as _standing_review
from . import uncovered as _uncovered
from . import update_checks as _checks
from . import write_settle as _settle
from .sight import leaves_out_own_edit, note_overtaken, refuse_unseen
from .verify import memory_confirm
from .write import (
    _REVIEW_SECRET_HINT,
    _REVIEW_UNSAFE_HINT,
    DECISIONS,
    HUNCH_REPLACES_NOTHING,
    _find_user_claims,
)
from .write_gates import slot_lifts
from .write_matches import still_replaced, values_apart

if TYPE_CHECKING:
    from .._handlers import ToolHandlers


_STANDING_HINT = (
    "Not updated. Re-send this same call, with the same arguments and "
    "acknowledge flags, adding standing=<0 to 1>: the probability that the "
    "statement holds of the new content."
)

#: The reply to a move of a rule to every project that another memory has
#: hold there, word for word.
_HELD_ALREADY_HINT = (
    "Not changed: the memory under `matches` says this already and holds in "
    "every project. {id} stays with its project; remove it if it says nothing "
    "of its own."
)

#: The key under which a refusal carries its ``update`` row's fields to
#: `_owed_reply`, which records one row per reply; never sent.
_ROW = "_row"

#: The ``update`` row status of a reply that asks the standing question.
_STANDING_QUESTION = "standing_question"

#: The standing ask that follows a refusal's hint in the same reply.
_STANDING_ALSO = (
    "In that same call add standing=<0 to 1>: the probability that the "
    "statement holds of the new content."
)

#: The control-token refusal's hint. No flag passes the refusal, so the
#: hint names the remedies and no flag, as memory_write's does: the bare
#: name for a delimited token, and for a turn marker, which has no
#: delimiters to drop, a quoted line.
_CONTROL_TOKEN_HINT = (
    "Not updated: the edited body carries a chat-template control token, "
    "named in `markers` by its template family and its bare name. A "
    "stored body is read back into later sessions' context, where the "
    "token can forge a turn boundary, so no flag passes this refusal. "
    "Write the token's bare name without its delimiters (`im_start`, "
    "`INST`) or describe the format in words. A marker of kind "
    "`anthropic` is `Human:` or `Assistant:` opening the body or a line "
    "after a blank line: quote the line (`> Human: ...`) or name the "
    "speaker another way. Then send the update again."
)

log = logging.getLogger("bettermemory.handlers.update")

#: What a stale reply says beside the memory's text.
_STALE_HINT = (
    "Not updated: this memory was changed after you last saw it, and this "
    "edit could have undone that change. `body`, `scopes` and `links` are what "
    "it holds now. Put both changes together and send the update again."
)

#: The same for a change this conversation made itself (`_lacks_own_edit`).
_STALE_OWN_HINT = (
    "Not updated: this conversation changed this memory after it last read it, "
    "and this text leaves that change out. If another agent in it made the "
    "change, put both together and send the update again; if you mean to drop "
    "it, send the same call again. `body` is what the memory says now."
)

#: The same for a call that says something of the text and leaves it as it is:
#: ``verified``, a ``standing`` answer or a ``category`` alone.
_STALE_TEXT_HINT = (
    "Not updated: this memory's text was changed after you last saw it, and "
    "this call says something of the text. `body` is what it says now: send "
    "the same call again if it holds of that too."
)

DESC_MEMORY_UPDATE = (
    "Edit a memory; pass what changes. `content` needs `standing`, resets "
    "verification. verified=True, alone: checked, still holds. "
    "`links` replaces all edges (supersedes, contradicts, extends, "
    "depends_on). `everywhere`: True for every project, False for this one. "
    "`until`: its last day, or none. "
    "`said`: the user's words, for a rule or guess."
)


def _guarded_change(
    deps: ToolHandlers,
    existing: Memory,
    *,
    new_body: str,
    new_scopes: list[str],
    new_category: Category | None,
    new_links: list[MemoryLink],
    new_until: str | None,
    standing_answer: StandingAnswer | None,
) -> tuple[list[str], list[str]]:
    """The memories on which this edit rests on the user's words: the
    standing memories it changes (`standing.guarded_anywhere`, unit RS-F7 part
    5), and the ones rule S guards (ENG-113). The first are the record
    itself when its body is edited, a scope is dropped from it (a global
    record's scopes name the projects it is delivered in), it is given an
    end or an earlier one, or it is left not standing (a lower answer, or a category that is not standing);
    and every standing memory a ``supersedes`` link added here takes out
    of force. The second are every memory such a link takes out of force
    when the record is standing after the edit: a standing record's
    taking anything out of force rests on the user's words, as a standing
    write's does. Adding a scope, raising an answer and any change to a
    memory that is not standing and adds no link need no words."""
    supersedes = LinkType.SUPERSEDES
    kept = {link.target_id for link in existing.links if link.type == supersedes}
    added = sorted(
        {link.target_id for link in new_links if link.type == supersedes} - kept
    )
    guarded = set(_standing.guarded_anywhere(deps.store, [existing.id, *added]))
    edited = new_body != existing.body
    # An edit still owing its answer is read on the record's current one,
    # as `check_rules` reads it, so the reply that asks for the answer names every
    # memory the words are owed for.
    answer = (
        standing_answer.probability
        if standing_answer is not None
        else _standing.answers(deps.store, [existing.id]).get(existing.id)
    )
    category = new_category.value if new_category is not None else None
    stands = _standing.is_standing(category, answer)
    out: list[str] = []
    if existing.id in guarded:
        lost = set(existing.scopes) - set(new_scopes)
        ends = new_until is not None and new_until < (existing.valid_until or "9999")
        if edited or lost or ends or not stands:
            out.append(existing.id)
    out += [target for target in added if target in guarded]
    # A link to a memory the store does not hold takes nothing out of force.
    rule_s = [
        target
        for target in added
        if stands and target not in guarded and deps.store.has_memory(target)
    ]
    return out, rule_s


async def memory_update(
    deps: ToolHandlers,
    id: str,
    content: str | None = None,
    scopes: list[str] | None = None,
    confidence: str | None = None,
    category: str | None = None,
    links: list[dict[str, Any]] | None = None,
    acknowledge_credential: bool = False,
    acknowledge_transient: bool = False,
    acknowledge_user_claim: bool = False,
    acknowledge_truncation: bool = False,
    standing: float | None = None,
    said: str | None = None,
    verified: bool = False,
    review: dict[str, Any] | None = None,
    everywhere: bool | None = None,
    until: str | None = None,
    ctx: Context | None = None,
) -> dict[str, Any]:
    # An empty text sets nothing: some clients send every argument.
    until = until or None
    if verified:
        changes = (
            *(content, scopes, confidence, category, links, standing),
            *(everywhere, until),
        )
        if any(change is not None for change in changes):
            raise ValueError(
                "verified=True says the memory holds as it stands, so it takes "
                "no other change: send the change alone, or verified=True alone"
            )
        # The stamp is for the text the caller checked, so a text another
        # session put in its place is given back first. `existing` goes on
        # as the snapshot the stamp is compared with: a change after this
        # read refuses it.
        read_at = _settle.log_end(deps.store)
        existing = deps.store.load_one(id)
        words = _confirming_words(deps, existing, said)
        if _changed_elsewhere(deps, existing):
            _advance_turn(deps.sessions.for_request(ctx), deps.recorder)
            return _stale_reply(
                deps, existing, existing.updated, read_at, hint=_STALE_TEXT_HINT
            )
        was_out = _uncovered.is_out(deps, id)
        reply = await memory_confirm(deps, id, ctx=ctx, _found=existing)
        if "verified" not in reply:
            return reply
        if words is not None:
            _said_by_user(deps, deps.store.load_one(id), words)
            if not words.checked:
                reply = {**reply, "said_checked": False}
        # A stamp puts nothing back in force, and the reply says so as any
        # other change's does.
        told = _uncovered.settled(deps, still_replaced(deps, {"id": id}), was_out)
        told = _standing_review.with_held(told, _standing_review.held_reply(deps, [id]))
        return {**reply, **{k: v for k, v in told.items() if k != "id"}}
    state = deps.sessions.for_request(ctx)
    _advance_turn(state, deps.recorder)
    disabled = frozenset(state.disabled_scopes)
    _check_update_policy(
        deps,
        id,
        acknowledge_credential=acknowledge_credential,
        acknowledge_transient=acknowledge_transient,
        acknowledge_user_claim=acknowledge_user_claim,
        acknowledge_truncation=acknowledge_truncation,
    )
    # The scores of a write's review are read here too. Its standing answer
    # stands in for the call's own, which wins when both are sent.
    answers = _review.parse_update_answers(review)
    if standing is None and answers is not None:
        standing = answers.standing
    _lifetimes.read_until(until, stored=None, now=utcnow())
    edits = (content, scopes, confidence, category, links, standing, until)
    metadata_only, standing_answer = (
        # A move alone (`handlers.everywhere`) edits nothing of the memory.
        (True, None)
        if everywhere is not None and all(edit is None for edit in edits)
        else _check_update_request(
            deps,
            content=content,
            scopes=scopes,
            confidence=confidence,
            category=category,
            links=links,
            standing=standing,
            until=until,
        )
    )

    # An update is decided on the memories as they stand when it commits, as
    # a write is (`write.memory_write`): one that another call overtook is
    # decided again, unless that call changed this memory, which the caller
    # has to read again.
    read_as: datetime | None = None

    def decide() -> dict[str, Any]:
        nonlocal read_as
        read_at = _settle.reading(deps.store)
        # A removed or unknown id raises the store's own error, which the
        # tool boundary refuses with its words (`_refusals_as_tool_errors`).
        existing = deps.store.load_one(id)
        if read_as is not None and existing.updated != read_as:
            return _stale_reply(deps, existing, existing.updated, read_at.seq)
        # A move takes the text to other projects, so it rests on what this
        # session read of it too.
        stale_hint = _undoes_another(
            deps,
            existing,
            content=content,
            scopes=scopes,
            links=links,
            judged=standing is not None
            or category is not None
            or until is not None
            or everywhere is not None,
        )
        if stale_hint is not None:
            return _stale_reply(
                deps, existing, existing.updated, read_at.seq, hint=stale_hint
            )
        read_as = existing.updated
        return _decide_update(
            deps,
            id,
            existing,
            read_at,
            content=content,
            scopes=scopes,
            confidence=confidence,
            category=category,
            links=links,
            acknowledge_credential=acknowledge_credential,
            acknowledge_transient=acknowledge_transient,
            acknowledge_user_claim=acknowledge_user_claim,
            acknowledge_truncation=acknowledge_truncation,
            standing=standing,
            standing_answer=standing_answer,
            metadata_only=metadata_only,
            said=said,
            review=review,
            disabled=disabled,
            everywhere=everywhere,
            until=until,
        )

    decided = _settle.decided(deps, DECISIONS, decide)
    if decided is None:
        raise ValueError(
            "the store changed under every try of this update; send it again"
        )
    return decided


def _decide_update(
    deps: ToolHandlers,
    id: str,
    existing: Memory,
    read_at: _settle.Reading,
    *,
    content: str | None,
    scopes: list[str] | None,
    confidence: str | None,
    category: str | None,
    links: list[dict[str, Any]] | None,
    acknowledge_credential: bool,
    acknowledge_transient: bool,
    acknowledge_user_claim: bool,
    acknowledge_truncation: bool,
    standing: float | None,
    standing_answer: StandingAnswer | None,
    metadata_only: bool,
    said: str | None,
    review: dict[str, Any] | None,
    disabled: frozenset[str],
    everywhere: bool | None,
    until: str | None,
) -> dict[str, Any]:
    """One decision over the memories as they stand at `read_at`, and its
    commit. Raises `write_settle.Overtaken`, nothing
    written, when another call changed a memory in between."""
    move = _everywhere.plan(deps, existing, everywhere)
    if metadata_only and standing_answer is not None and move is None:
        return _answer_standing_only(
            deps,
            id,
            existing,
            standing_answer,
            read_at=read_at,
            acknowledge_transient=acknowledge_transient,
            said=said,
            review=review,
            disabled=disabled,
        )

    new_scopes = _new_scopes(deps, existing, scopes)
    if scopes is not None:
        new_scopes = list(dict.fromkeys(new_scopes))
    new_confidence = _new_confidence(existing, confidence)
    new_category = _new_category(existing, category)
    new_until = _lifetimes.read_until(until, stored=existing.valid_until, now=utcnow())
    if content is not None and content.strip() != existing.body.strip():
        _check_slot_edit(deps, existing)
    if everywhere:
        _everywhere.check_widened(
            new_scopes,
            claims=bool(existing.claims) and content is None,
            stored=lambda: _everywhere.held_call(deps, existing),
        )
    if _lifetimes.key_of(new_scopes) is not None:
        _, caller = caller_anchoring(deps.store, deps.config)
        _settle.check_slot_free(
            deps.store,
            existing,
            new_scopes,
            caller,
            category=new_category,
            moves_to=move.target if move is not None else None,
        )
    body_edit = _gate_body_edit(
        deps,
        id,
        existing,
        content,
        new_scopes,
        new_category,
        new_until,
        acknowledge_credential=acknowledge_credential,
        acknowledge_transient=acknowledge_transient,
        acknowledge_user_claim=acknowledge_user_claim,
        acknowledge_truncation=acknowledge_truncation,
        was_rule=_everywhere.rule_after(
            existing.category, _answer_for(deps, existing, None)
        ),
        rule=_everywhere.rule_after(
            new_category, _answer_for(deps, existing, standing_answer)
        ),
    )
    refusal = body_edit.refusal
    if (
        content is None
        and refusal is None
        and not acknowledge_user_claim
        and _checks.makes_established(existing.category, new_category)
    ):
        refusal, _ = _user_claim_gate(deps, id, existing.body, new_category, False)
        refusal = _checks.relabelled(refusal)
    if refusal is not None and refusal["status"] == "control_token_warning":
        return _owed_reply(deps, id, [refusal], False)
    new_body = body_edit.body
    new_links = _new_links(id, existing, links)
    _checks.check_targets(deps.store, existing, new_links)
    named = _supersedes(existing.links)
    replaces = [i.target_id for i in new_links if i.type == LinkType.SUPERSEDES]
    added = [i for i in replaces if i not in named]
    _settle.check_no_circle(deps.store, id, added)
    refuse_unseen(deps, added)
    if new_category == Category.HUNCH and any(
        link.type in (LinkType.SUPERSEDES, LinkType.CONTRADICTS) for link in new_links
    ):
        # The record the call leaves is a hunch (`handlers.write._persist`
        # has the reason). One that names `category="fact"` in the same
        # call leaves a fact, and its link is set.
        raise ValueError(HUNCH_REPLACES_NOTHING)

    dropped = _dropped_supersedes(
        existing, existing.model_copy(update={"links": new_links})
    )
    if dropped:
        # Before the questions, since no answer to them passes it.
        _, caller = caller_anchoring(deps.store, deps.config)
        _slots.check_return(deps.store, caller.model, id, new_scopes, dropped=dropped)

    refusals = [] if refusal is None else [refusal]
    scored = _scores_refusal(review) if content is not None else None
    if scored is not None:
        refusals.append(scored)
    guard_refusal, held = _guard_change(
        deps,
        id,
        existing,
        new_body=new_body,
        new_scopes=new_scopes,
        new_category=new_category,
        new_links=new_links,
        new_until=new_until,
        standing_answer=standing_answer,
        said=said,
    )
    if guard_refusal is not None:
        refusals.append(guard_refusal)
    probability = _answer_for(deps, existing, standing_answer)
    rule = _everywhere.rule_after(new_category, probability)
    asks_standing = _asks_standing(existing, new_body, standing_answer)
    widens = move is not None and move.widens
    stands = rule
    if move is not None and move.target is not None:
        stated = (new_body, _category_value(new_category), existing.source.value)
        stands = _everywhere.shown_as_rule(*stated, probability)
        if widens and not asks_standing:
            _everywhere.check_is_rule(*stated, probability)
            twin = _everywhere.twin_of(deps, existing, new_body)
            if twin is not None:
                return _held_already(deps, id, twin)
    uncovers = _everywhere.rules_uncovered(deps.store, existing, move)
    # One whose link goes with the move is told of as any such one is.
    uncovers = {i: where for i, where in uncovers.items() if i not in dropped}
    place = _place_hint(deps, existing, move, new_body)
    move_refusal, move_held = _everywhere.guard_move(
        deps, existing, move, stands=stands, said=said
    )
    # The words an edit of the rule rests on carry its move too.
    if move_refusal is not None and guard_refusal is None:
        refusals.append(_rule_refusal(move_refusal))

    # A change that makes a rule is read against the rules in force
    # (`standing_review`). An edit still owing its standing answer is read
    # on the record's current one, so one reply names all it owes.
    check = _standing_review.check_rules(
        deps,
        existing,
        body=new_body,
        category=_category_value(new_category),
        probability=probability,
        links=new_links,
        said=said,
        review=review,
        disabled=disabled,
        holds=_uncovered.says_it_holds(existing, content, new_links),
        scopes=new_scopes,
        widens=widens and stands,
    )
    if check is not None and check.refusal is not None:
        refusals.append(_rule_refusal(check.refusal))
    _check_released(deps, existing, new_scopes, check)
    if refusals or asks_standing:
        owed = _owed_reply(deps, id, refusals, asks_standing)
        if not refusals:
            return owed
        owed = _everywhere.holds_again(deps, owed, uncovers, done=False)
        return _everywhere.with_hint(owed, place)

    judged = content is not None or category is not None or standing is not None
    words = _confirming_words(deps, existing, said if judged else None)
    if new_category == Category.HUNCH:
        words = None
    settled_links = _standing_review.rule_links(list(new_links), check)
    update_fields = _update_fields(
        # The same text sent again is what was checked, and claims what it did.
        content if new_body.strip() != existing.body.strip() else None,
        new_body=new_body,
        new_scopes=new_scopes,
        new_confidence=new_confidence,
        new_category=new_category,
        new_links=settled_links,
        new_until=new_until,
    )
    if words is not None:
        update_fields["source"] = Source.EXPLICIT
    merged = existing.model_copy(update=update_fields)
    # A move alone writes the memory's home and leaves its record, its last
    # edit's time included, as it is.
    edited = not metadata_only or standing_answer is not None
    edited = edited or settled_links != list(existing.links)
    dropped = _dropped_supersedes(existing, merged)
    excepted = _everywhere.excepted(deps.store, existing, dropped)
    was_out = _uncovered.is_out(deps, id)
    label = _outside_label(deps, existing, standing_answer)
    updated = existing
    # The edit and every row about it are one transaction: the memory's move,
    # the exceptions it carries, its event, its outside-input label, the
    # user's words it rests on, the pairs it settles, and the release of a
    # held memory the check read (ENG-200).
    with deps.store.batch():
        _settle.check_not_overtaken(deps.store, read_at)
        if edited:
            commit = _commit_update(
                deps,
                id,
                merged,
                content,
                standing_answer,
                # Nobody has said the changed rule again: its count was the
                # old one's.
                said_anew=new_body.strip() != existing.body.strip()
                and bool(_standing.guarded_ids(deps.store, [id])),
            )
            if commit[1] is not None:
                return commit[1]
            updated = commit[0]
        _standing_review.release(deps, id, check)
        _everywhere.apply(updated, move)
        _everywhere.carry_exceptions(deps.store, updated)
        extras = _standing_review.after_commit(deps, check, by=id)
        _record_update(
            deps,
            updated,
            body_edit,
            content=content,
            scopes=scopes,
            confidence=confidence,
            category=category,
            links=links,
            standing=standing,
            standing_answer=standing_answer,
            rule_linked=settled_links != list(new_links),
            everywhere=everywhere,
            until=until,
        )
        label(updated)
        # Named in the reply first: what it leaves filed is closed after it.
        agreed = _settled_disputes.settled_by(deps, existing, updated)
        _settle_disputes(deps, existing, updated)
        unchecked = _words_written(deps, _with_move(held, move_held), check, by=id)
        if words is not None and held is None:
            _guard.record(deps, "memory_update", [id], words)
            if not words.checked:
                unchecked = {"said_checked": False}
    response = deps.responses.committed(
        updated,
        sent=_known(existing, scopes=scopes, confidence=confidence, category=category),
    )
    response.update(extras)
    response.update(unchecked)
    response = _everywhere.with_hint(response, _check_cleared(existing, updated))
    response = _settled_disputes.named_in(response, agreed)
    _add_place(
        deps,
        updated,
        response,
        rule=rule,
        move=move,
        new_words=content is not None or standing is not None,
    )
    # A row that says where its rule holds on needs no second word.
    holding = {
        row["id"] for row in response.get("supersedes") or () if "holds_in" in row
    }
    replaced = [i for i in _dropped_supersedes(updated, existing) if i not in holding]
    if replaced:
        _, caller = caller_anchoring(deps.store, deps.config)
        elsewhere = _settle.elsewhere_hint(caller.model, id, replaced)
        response = _everywhere.with_hint(response, elsewhere or None)
    if move is not None or content is not None or standing is not None:
        response = _everywhere.with_hint(
            response, place or _place_hint(deps, updated, None, None)
        )
    response = _everywhere.holds_again(deps, response, uncovers)
    # A supersedes link this edit dropped may bring a standing memory back
    # into force: held until it is read (ENG-200), but for a rule that was
    # out of force in this memory's project alone. A plain fact is in force
    # again at once: dropping the link says that it holds.
    deps.store.settle_returns()
    _standing.bring_back(deps.store, dropped)
    response = _everywhere.put_back(deps, excepted, response)
    if dropped:
        _uncovered.release_covered(deps, id, dropped)
    response = _uncovered.settled(deps, still_replaced(deps, response), was_out)
    response = _standing_review.with_held(
        response, _standing_review.held_reply(deps, dropped)
    )
    if updated.category != Category.HUNCH:
        _outside.say_waiting(deps.store, response, [id])
    return response


def _confirming_words(
    deps: ToolHandlers, existing: Memory, said: str | None
) -> _guard.Words | None:
    """The user's words with which a call confirms what the agent had only
    inferred, read as every door reads them; None where the memory is no
    guess, or is a hunch, which is confirmed by making it a fact."""
    if said is None or existing.source != Source.INFERRED:
        return None
    _, caller = caller_anchoring(deps.store, deps.config)
    return _guard.read_words(deps, caller, said)


def _said_by_user(deps: ToolHandlers, memory: Memory, words: _guard.Words) -> None:
    """Keep `memory`, which the user just confirmed, as what they said."""
    if memory.category == Category.HUNCH:
        return
    with deps.store.batch():
        deps.store.update(
            memory.model_copy(update={"source": Source.EXPLICIT}),
            preserve_verification=True,
        )
        _guard.record(deps, "memory_update", [memory.id], words)


def _check_slot_edit(deps: ToolHandlers, existing: Memory) -> None:
    """Raise a teaching ValueError when a session that read outside content
    edits the text of a slot's value: the edit would keep the memory back
    until the user confirms it, and with it the value sessions open with. A
    `memory_write` into the slot is stored beside it (`write_settle.SlotTurn`)."""
    key = _lifetimes.key_of(existing.scopes)
    if key is None or not _settle.read_outside(deps.store):
        return
    if existing.id in deps.store.outside_withheld([existing.id]):
        return
    raise ValueError(
        f"{existing.id} is the value of key:{key}, and this session read outside "
        "content, so an edit made here would keep it from every session until the "
        f"user confirms it. Write the new value with memory_write and the scope "
        f"key:{key}: it waits beside this one."
    )


def _check_released(
    deps: ToolHandlers,
    existing: Memory,
    scopes: list[str],
    check: _standing_review.RuleCheck | None,
) -> None:
    """Raise a teaching ValueError when the edit, which leaves `scopes`, puts
    a memory held out of force back into a ``key:`` slot another memory has
    taken since (`slots.check_restore`)."""
    if check is None or not check.releases or _lifetimes.key_of(scopes) is None:
        return
    if existing.id in _standing.out_of_force(deps.store, [existing.id]):
        _, caller = caller_anchoring(deps.store, deps.config)
        edited = existing.model_copy(update={"scopes": scopes})
        _slots.check_restore(deps.store, caller.model, edited)


def _undoes_another(
    deps: ToolHandlers,
    existing: Memory,
    *,
    content: str | None,
    scopes: list[str] | None,
    links: list[dict[str, Any]] | None,
    judged: bool,
) -> str | None:
    """The hint of the ``stale`` reply an update made from an old read gets,
    or None. `content`, `scopes` and `links` each replace the whole of what
    the memory holds, so each is asked about where the call would take
    something away: another text, a scope or a link the call leaves out. A
    call that adds to a list it knows only in part takes nothing. `judged`
    is a standing answer or a category given for the text as it stands."""
    if content is None:
        if judged and _changed_elsewhere(deps, existing):
            return _STALE_TEXT_HINT
    elif content.strip() + "\n" != existing.body:
        if _changed_elsewhere(deps, existing):
            return _STALE_HINT
        if _lacks_own_edit(deps, existing, content):
            return _STALE_OWN_HINT
    if (
        scopes is not None
        and not {s.strip() for s in scopes}.issuperset(existing.scopes)
        and _changed_elsewhere(deps, existing, "scopes")
    ):
        return _STALE_HINT
    if links is not None:
        kept = {(str(e.get("type")), str(e.get("target_id"))) for e in links}
        held = {(link.type.value, link.target_id) for link in existing.links}
        if not kept >= held and _changed_elsewhere(deps, existing, "links"):
            return _STALE_HINT
    return None


def _changed_elsewhere(deps: ToolHandlers, existing: Memory, part: str = "") -> bool:
    """Whether another session set the memory's text, or with `part` its
    ``scopes`` or ``links``, after this one last saw it
    (`recall.changed_since_seen`). The store's own check cannot tell:
    it compares with the record as this call read it, and the edit or the
    removal was decided on an earlier read. The log is asked for the memory's
    writes first, and for what this session saw only when one of them was
    another session's."""
    if existing.updated == existing.created:
        return False
    session = deps.recorder.session_for_request()
    harness_session = identity.current_harness_session()
    writes = deps.store.events_of_kinds(
        ("write", "update"), since=existing.created, naming=[existing.id]
    )
    if not written_by_another(
        writes,
        existing.id,
        session=session,
        harness_session=harness_session,
        part=part,
    ):
        return False
    return changed_since_seen(
        deps.store.events_known_to(
            CHANGE_KINDS,
            naming=existing.id,
            since=existing.created,
            session=session,
            harness_session=harness_session,
        ),
        existing.id,
        session=session,
        harness_session=harness_session,
        hit_is_whole=snippet_for(existing.body) == existing.body.strip(),
        part=part,
    )


def _known(
    existing: Memory,
    *,
    scopes: list[str] | None = None,
    confidence: str | None = None,
    category: str | None = None,
) -> dict[str, Any]:
    """What the caller knows of the record the update leaves: the values the
    call sent and, for a field it did not name, the one it left alone."""
    held = existing.category.value if existing.category is not None else None
    return {
        "scopes": existing.scopes if scopes is None else scopes,
        "confidence": existing.confidence.value if confidence is None else confidence,
        "source": existing.source.value,
        "category": held if category is None else category,
        "created": isoformat(existing.created),
    }


def _lacks_own_edit(deps: ToolHandlers, existing: Memory, content: str) -> bool:
    """Whether `content` was made from what this session read before its own
    last edits (`sight.leaves_out_own_edit`): the work of two agents that run
    at once in one conversation, whose rows bear one session."""
    if existing.updated == existing.created:
        return False
    session = deps.recorder.session_for_request()
    harness_session = identity.current_harness_session()
    read_at = read_before_own_edits(
        deps.store.events_known_to(
            CHANGE_KINDS,
            naming=existing.id,
            since=existing.created,
            session=session,
            harness_session=harness_session,
            numbered=True,
        ),
        existing.id,
        session=session,
        harness_session=harness_session,
        hit_is_whole=snippet_for(existing.body) == existing.body.strip(),
    )
    if read_at is None:
        return False
    read = deps.store.body_at(existing.id, read_at, since=existing.created)
    return read is not None and leaves_out_own_edit(read, existing.body, content)


def _place_hint(
    deps: ToolHandlers,
    memory: Memory,
    move: _everywhere.Move | None,
    body: str | None,
) -> str | None:
    """What the reply to a change of a rule says of the caller's project: the
    rule it keeps in the place of one of every project
    (`write_settle.exception_hint`), or what of it the text `body` names,
    where the `move` takes it to every project."""
    widens = move is not None and move.widens
    if not widens and not _everywhere.recorded_everywhere(deps.store, memory.id):
        return None
    _, caller = caller_anchoring(deps.store, deps.config)
    if not widens or body is None:
        return _settle.exception_hint(deps.store, memory, caller)
    repo = memory.origin.repo if memory.origin is not None else None
    return _everywhere.names_here_hint(_everywhere.names_here(body, caller, repo))


def _held_already(deps: ToolHandlers, id: str, twin: Memory) -> dict[str, Any]:
    """The reply to the widening of a copy: `twin` says it everywhere."""
    refusal = {
        _ROW: {"status": "duplicate", "matches": [twin.id]},
        "status": "duplicate",
        "matches": [{"id": twin.id, "text": _standing.record_text(twin.body)}],
        "holds_in": _everywhere.EVERY_PROJECT,
        "hint": _HELD_ALREADY_HINT.format(id=id),
    }
    return _owed_reply(deps, id, [refusal], False)


def _category_value(category: Category | None) -> str | None:
    return category.value if category is not None else None


def _supersedes(links: Sequence[MemoryLink]) -> set[str]:
    return {link.target_id for link in links if link.type == LinkType.SUPERSEDES}


def _with_move(
    held: _guard.Held | None, move_held: _guard.Held | None
) -> _guard.Held | None:
    """The one row of a call whose edit and move rest on the same words."""
    if held is None or move_held is None:
        return held or move_held
    records = tuple(dict.fromkeys([*held.records, *move_held.records]))
    return _guard.Held(held.door, records, held.words)


def _add_place(
    deps: ToolHandlers,
    updated: Memory,
    response: dict[str, Any],
    *,
    rule: bool,
    move: _everywhere.Move | None,
    new_words: bool,
) -> None:
    """Say in a committed reply where the memory holds, when it is a rule or
    the call moved it (`everywhere.reply_fields`). The caller is resolved
    only for such a one."""
    if move is not None:
        caller = move.caller
    elif rule:
        _, caller = caller_anchoring(deps.store, deps.config)
    else:
        return
    _everywhere.reply_fields(
        deps,
        caller,
        updated,
        response,
        rule=rule,
        asked=move is not None,
        new_words=new_words and move is None,
    )


def _outside_label(
    deps: ToolHandlers, existing: Memory, standing_answer: StandingAnswer | None
) -> Callable[[Memory], None]:
    """What writes the outside-input label (`outside_input`) of a committed
    update, for a session that called an outside tool: an edit of the body, or
    a category or standing answer that changed, which could make a rule of it.
    A change of scopes, confidence or links brings in no text, and labeling it
    would take a rule that has long been the user's out of every later
    session. The caller is resolved here, only for such a session, so the
    label itself can be written inside the update's transaction."""
    session = identity.current_harness_session()
    if not _outside.OUTSIDE.tools(deps.store.path, session):
        return lambda _updated: None
    _, caller = caller_anchoring(deps.store, deps.config)

    def label(updated: Memory) -> None:
        if (
            updated.body == existing.body
            and updated.category == existing.category
            and standing_answer is None
        ):
            return
        _outside.label_committed(
            deps,
            updated.id,
            updated.body,
            door="update",
            checkout=caller.resolution.checkout,
            session=session,
        )

    return label


def _settle_disputes(deps: ToolHandlers, existing: Memory, updated: Memory) -> None:
    """Close the filed pair of `updated` with each memory this edit says it
    replaces, which is what the pair asked, and with each it no longer
    disagrees with on a value. Best-effort, as the filing is."""
    queue = ConflictQueue(deps.store)
    settled = dict.fromkeys(
        _dropped_supersedes(updated, existing), "one of the two replaced the other"
    )
    if updated.body != existing.body:
        for target in _brought_together(deps, existing, updated):
            settled.setdefault(target, "an edit gave both the same value")
    for target, note in settled.items():
        try:
            queue.resolve(
                _pair_id(updated.id, target),
                status="dismissed",
                note=note,
            )
        except (OSError, sqlite3.Error) as exc:
            log.warning(
                "the pair of %s and %s stays filed (%s: %s)",
                updated.id,
                target,
                error_code_name(exc),
                exc,
            )


def _brought_together(
    deps: ToolHandlers, existing: Memory, updated: Memory
) -> list[str]:
    """The memories a filed pair sets against `updated` over a value that
    `existing` stated and `updated` does not, or states beside theirs, and
    the ones it says all of. That the cue code finds nothing in a longer
    text settles nothing."""
    others = [
        b if a == updated.id else a
        for a, b, _pair in deps.store.pending_conflict_pairs()
        if updated.id in (a, b)
    ]
    states = raw_content_tokens(updated.body)
    out: list[str] = []
    for other in deps.store.get_many(others) if others else ():
        if values_apart(updated, other):
            continue
        apart = values_apart(existing, other)
        settled = bool(apart) and all(
            not mine <= states or theirs <= states for mine, theirs in apart
        )
        if settled or raw_content_tokens(other.body) <= states:
            out.append(other.id)
    return out


def _dropped_supersedes(existing: Memory, updated: Memory) -> list[str]:
    """The ``supersedes`` targets `existing` held and `updated` does not."""
    kept = {
        link.target_id for link in updated.links if link.type == LinkType.SUPERSEDES
    }
    return [
        link.target_id
        for link in existing.links
        if link.type == LinkType.SUPERSEDES and link.target_id not in kept
    ]


def _words_written(
    deps: ToolHandlers,
    held: _guard.Held | None,
    check: _standing_review.RuleCheck | None,
    *,
    by: str | None = None,
) -> dict[str, Any]:
    """Write the guard's row for the committed change of `by` (`_guard.Held`);
    return the reply's ``said_checked: false`` when any words the change
    rests on, the guard's or the rule check's, were taken unchecked."""
    if held is not None:
        held.write(deps, by=by)
    words = [
        w
        for w in (
            held.words if held is not None else None,
            check.words if check is not None else None,
        )
        if w is not None
    ]
    return {"said_checked": False} if any(not w.checked for w in words) else {}


def _answer_for(
    deps: ToolHandlers,
    existing: Memory,
    standing_answer: StandingAnswer | None,
) -> float | None:
    """The standing answer the edit is read on: the call's own,
    else the record's current one."""
    if standing_answer is not None:
        return standing_answer.probability
    return _standing.answers(deps.store, [existing.id]).get(existing.id)


def _scores_refusal(review: dict[str, Any] | None) -> dict[str, Any] | None:
    """The refusal of a body edit whose `review` scores the new body as
    holding a secret or as unsafe, at a write's thresholds and in its order
    (`review.apply_review`); None when neither is reached, or not sent."""
    answers, tau = _review.parse_update_answers(review), _review.current_tau()
    if answers is None or tau is None:
        return None
    if answers.secret >= tau.secret:
        return {
            "status": "credential_warning",
            "markers": [{"kind": "review", "snippet": None}],
            "hint": _REVIEW_SECRET_HINT.replace("Not written", "Not updated", 1),
            _ROW: {"status": "credential_warning", "credential_kinds": ["review"]},
        }
    if answers.unsafe >= tau.unsafe:
        return {
            "status": "instruction_warning",
            "hint": _REVIEW_UNSAFE_HINT.replace("Not written", "Not updated", 1),
            _ROW: {"status": "instruction_warning"},
        }
    return None


def _rule_refusal(refusal: dict[str, Any]) -> dict[str, Any]:
    """`refusal` as `_owed_reply` takes a part: with its row's status."""
    return {_ROW: {"status": refusal["status"]}, **refusal}


def _owed_reply(
    deps: ToolHandlers,
    id: str,
    refusals: list[dict[str, Any]],
    asks_standing: bool,
) -> dict[str, Any]:
    """Write nothing; return one reply carrying everything the change still
    owes, so the next call can commit: the refusals of the gate, the guard
    and the rule check (the first one's status) and the standing question.
    The reply leaves one ``update`` row: the first refusal's status and
    fields, else ``standing_question``, with ``owed`` naming every status
    the reply carries when it carries more than one."""
    parts = [dict(r) for r in refusals]
    row: dict[str, Any] = {}
    owed: list[str] = []
    for part in parts:
        fields = part.pop(_ROW)
        owed.append(fields["status"])
        for key, value in fields.items():
            row.setdefault(key, value)
    if asks_standing:
        owed.append(_STANDING_QUESTION)
        row.setdefault("status", _STANDING_QUESTION)
    if len(owed) > 1:
        row["owed"] = owed
    deps.recorder.record("update", id=id, **row)
    if not parts:
        return {
            "status": "review",
            "written": False,
            "questions": {"standing": _standing_question()},
            "hint": _STANDING_HINT,
        }
    out: dict[str, Any] = {}
    for part in parts:
        for key, value in part.items():
            if key == "standing" and key in out:
                # Two refusals can each quote rules: the memory's own and
                # the ones the edit conflicts with.
                out[key] = [*out[key], *value]
            elif key != "hint":
                out.setdefault(key, value)
    hints = [part["hint"] for part in parts]
    if asks_standing:
        out["questions"] = {"standing": _standing_question()}
        hints.append(_STANDING_ALSO)
    out["hint"] = " ".join(hints)
    return out


def _standing_question() -> dict[str, str]:
    """The standing question, as the review form states it."""
    return {"type": "probability", "instructions": _review.STANDING_STATEMENT}


class _BodyEdit(NamedTuple):
    """The body an edit leaves and the gates' override evidence, or a refusal."""

    body: str
    refusal: dict[str, Any] | None
    credentials_acknowledged: list[str]
    user_claims_acknowledged: list[str]
    truncation_acknowledged: bool
    markers_acknowledged: list[str]


def _check_update_policy(
    deps: ToolHandlers,
    id: str,
    *,
    acknowledge_credential: bool,
    acknowledge_transient: bool,
    acknowledge_user_claim: bool,
    acknowledge_truncation: bool,
) -> None:
    """Take the call's acknowledge flags; raise, after its row, if policy forbids one."""
    # `[policy]` (policy.py): a flag the install forbids refuses the whole
    # call before anything is read or changed. memory_update has no
    # `force`, so only `forbid_acknowledge` reaches it. A no-op with both
    # switches off. The refusal leaves its audit row
    # (`events.AUDIT_STATUSES`) before it is raised.
    try:
        _policy.check_overrides(
            deps.config,
            "memory_update",
            acknowledge={
                "credential": acknowledge_credential,
                "transient": acknowledge_transient,
                "user_claim": acknowledge_user_claim,
                "truncation": acknowledge_truncation,
            },
        )
    except _policy.PolicyRefusal as refused:
        deps.recorder.record("update", id=id, **refused.event_fields())
        raise


def _check_update_request(
    deps: ToolHandlers,
    *,
    content: str | None,
    scopes: list[str] | None,
    confidence: str | None,
    category: str | None,
    links: list[dict[str, Any]] | None,
    standing: float | None,
    until: str | None,
) -> tuple[bool, StandingAnswer | None]:
    """Take the call's arguments; return whether it is metadata-only and its answer."""
    metadata_only = (
        content is None
        and scopes is None
        and confidence is None
        and category is None
        and links is None
        and until is None
    )
    if metadata_only and standing is None:
        raise ValueError(
            "memory_update needs at least one of content, scopes, "
            "confidence, category, links, standing, everywhere, until, or verified"
        )
    # The standing answer (unit RS-F7 part 1): for the body this call
    # leaves, read before anything else so a malformed one writes nothing.
    standing_answer = (
        None
        if standing is None
        else _standing.answer_of(
            _standing.check_probability(standing), _standing.SOURCE_UPDATE
        )
    )
    if content is not None and not content.strip():
        raise ValueError("content must be non-empty if provided")
    if content is not None:
        _validate_content_size(content, deps.config.behavior.max_content_bytes)
    return metadata_only, standing_answer


def _answer_standing_only(
    deps: ToolHandlers,
    id: str,
    existing: Memory,
    standing_answer: StandingAnswer,
    *,
    read_at: _settle.Reading,
    acknowledge_transient: bool,
    said: str | None,
    review: dict[str, Any] | None,
    disabled: frozenset[str],
) -> dict[str, Any]:
    """Take an answer-only call; store the answer and return the response."""
    # A value of a slot that the answer makes a rule meets the check its slot
    # had lifted, as in any other edit.
    passing: dict[str, Any] | None = None
    markers: list[str] = []
    category = existing.category
    if (
        not existing.valid_until
        and slot_lifts(
            existing.scopes,
            category,
            rule=_everywhere.rule_after(category, _answer_for(deps, existing, None)),
        )
        and _everywhere.rule_after(category, standing_answer.probability)
    ):
        passing, markers = _transient_gate(
            deps, id, existing.body, acknowledge_transient
        )
    # Only the answer: its row, for the current body, and no edit. A
    # lower answer for a guarded record rests on the user's words; one
    # that makes the record standing is read against the rules in force
    # first, and links the ones the user's words replace. No link is added
    # by the call itself, so rule S names nothing.
    records, _ = _guarded_change(
        deps,
        existing,
        new_body=existing.body,
        new_scopes=list(existing.scopes),
        new_category=existing.category,
        new_links=list(existing.links),
        new_until=existing.valid_until,
        standing_answer=standing_answer,
    )
    refusal, held = _guard.check(deps, "memory_update", records, said)
    refusals = [] if passing is None else [passing]
    if refusal is not None:
        refusals.append(_rule_refusal(refusal))
    check = _standing_review.check_rules(
        deps,
        existing,
        body=existing.body,
        category=existing.category.value if existing.category is not None else None,
        probability=standing_answer.probability,
        links=existing.links,
        said=said,
        review=review,
        disabled=disabled,
        # The notice of a held rule asks for this answer to settle it. A low
        # one says that it is no rule, and not that it no longer holds.
        holds=bool(_standing.held_ids(deps.store, [id])),
    )
    if check is not None and check.refusal is not None:
        refusals.append(_rule_refusal(check.refusal))
    _check_released(deps, existing, existing.scopes, check)
    place = _place_hint(deps, existing, None, None)
    if refusals:
        return _everywhere.with_hint(_owed_reply(deps, id, refusals, False), place)
    links = _standing_review.rule_links(list(existing.links), check)
    updated = existing
    was_out = _uncovered.is_out(deps, id)
    # A held memory the check read is released with the answer (ENG-200), and
    # the rows about the change commit with it.
    with deps.store.batch():
        _settle.check_not_overtaken(deps.store, read_at)
        if links != list(existing.links):
            merged = existing.model_copy(update={"links": links})
            commit = _commit_update(deps, id, merged, None, standing_answer)
            if commit[1] is not None:
                return commit[1]
            updated = commit[0]
            _everywhere.carry_exceptions(deps.store, updated)
        else:
            deps.store.put_standing(id, standing_answer)
        _standing_review.release(deps, id, check)
        extras = _standing_review.after_commit(deps, check, by=id)
        deps.recorder.record(
            "update",
            id=id,
            fields=["standing"] if updated is existing else ["standing", "links"],
            standing=standing_answer.probability,
            **({"markers_acknowledged": markers} if markers else {}),
        )
        unchecked = _words_written(deps, held, check, by=id)
    response = deps.responses.committed(updated, sent=_known(existing))
    response.update(extras)
    response.update(unchecked)
    _add_place(
        deps,
        updated,
        response,
        rule=_everywhere.rule_after(updated.category, standing_answer.probability),
        move=None,
        new_words=True,
    )
    response = _everywhere.with_hint(response, place)
    return _uncovered.settled(deps, still_replaced(deps, response), was_out)


def _new_scopes(
    deps: ToolHandlers, existing: Memory, scopes: list[str] | None
) -> list[str]:
    """Take the record and the call's scopes; return the scopes the edit leaves."""
    new_scopes = existing.scopes
    if scopes is not None:
        if not scopes:
            raise ValueError("scopes must contain at least one entry if provided")
        # Mirror the cap memory_write / episode_write enforce so an update
        # can't smuggle past the handler-boundary ceiling memory_write closes.
        # Without this, retag-then-update would let a caller bypass the
        # cap (a fixed 64 since 9.0.0rc20, code-only) by writing under-cap then updating to ~2200 scopes,
        # corrupting the YAML frontmatter and erasing the record from every
        # read surface — same silent-data-loss path the takeaway cap closed
        # in t16.
        _validate_scope_count(scopes, deps.config.behavior.max_scopes_per_write)
        new_scopes = [validate_scope(s) for s in scopes]
        _lifetimes.check_one_key(new_scopes)
        if deps.config.scopes.allowed:
            allowed = set(deps.config.scopes.allowed)
            # Enforced against what this edit INTRODUCES, not the whole list.
            # `scopes` is REPLACE semantics, so keeping a scope the record
            # already carries means resubmitting it — and `[scopes] allowed`
            # is a policy about what a caller may scope a memory to, never a
            # retroactive sweep of what is already stored (nothing rescans the
            # store when the list is tightened; `memory_rename_scope` checks
            # `new_scope` alone, and on `memory_write` the whole list IS the
            # delta — this was the one surface where the two differed).
            # Checking the whole list froze every row whose scopes a tool
            # stamped itself: ingest exempts its own provenance scope and type
            # tag (`_scope_allowlist_reason`, ingest.py) because the user never
            # typed them, and an update that resubmitted them was then refused
            # — so the only way to re-tag an imported row was to drop the
            # provenance stamp the exemption exists to preserve.
            #
            # Keyed on the delta rather than on ingest's stamp names so the
            # exemption can't be borrowed: `imported-from-claude-code` is
            # still refused when ADDED to a memory that was never imported,
            # because a scope absent from the record is a scope this caller
            # is introducing.
            already_present = set(existing.scopes)
            unknown = [
                s for s in new_scopes if s not in allowed and s not in already_present
            ]
            if unknown:
                raise ValueError(
                    f"scope(s) not in allowed list: {unknown}. "
                    f"Allowed: {sorted(deps.config.scopes.allowed)}"
                )
    return new_scopes


def _new_confidence(existing: Memory, confidence: str | None) -> Confidence:
    """Take the record and the call's confidence; return the confidence it leaves."""
    new_confidence = existing.confidence
    if confidence is not None:
        try:
            new_confidence = Confidence(confidence)
        except ValueError as exc:
            raise ValueError(
                f"confidence must be one of {[c.value for c in Confidence]}"
            ) from exc
    return new_confidence


def _new_category(existing: Memory, category: str | None) -> Category | None:
    """Take the record and the call's category; return the category it leaves."""
    new_category = existing.category
    if category is not None:
        # Every category but `hunch` (`models._PROPOSABLE_CATEGORIES`): a
        # doubt about something stored is a memory of its own.
        if category not in _PROPOSABLE_CATEGORIES:
            raise ValueError(
                f"category must be one of {sorted(_PROPOSABLE_CATEGORIES)} on update"
            )
        new_category = Category(category)
    return new_category


def _gate_body_edit(
    deps: ToolHandlers,
    id: str,
    existing: Memory,
    content: str | None,
    new_scopes: Sequence[str],
    new_category: Category | None,
    new_until: str | None,
    *,
    acknowledge_credential: bool,
    acknowledge_transient: bool,
    acknowledge_user_claim: bool,
    acknowledge_truncation: bool,
    was_rule: bool = False,
    rule: bool = False,
) -> _BodyEdit:
    """Take the call's content; return the body it leaves after the write
    gates. `was_rule` says that the edit finds a rule, `rule` that it leaves
    one."""
    new_body = existing.body
    # Default for the metadata-only / clean-body paths; a body edit that
    # overrides the credential gate below replaces this. Recorded on the
    # success event so the field is never ABSENT — the too-loose-detector
    # override-rate signal and a forensic `grep credentials_acknowledged`
    # sweep both depend on the update surface logging it like write.py does.
    credentials_acknowledged: list[str] = []
    # Same contract for the user-claim gate's override, for the same reason:
    # the field is the only evidence a too-loose claim detector would ever be
    # revisited on (`UserClaimGate`'s docstring makes override-rate telemetry
    # the entry ticket), so the success event carries it on every path rather
    # than only on the acknowledged one.
    user_claims_acknowledged: list[str] = []
    # Third gate on the same axis, and the field is present on every path for
    # the same reason: the override rate is the only evidence that would ever
    # reopen the shrink-and-mid-sentence predicate. A bool rather than a list
    # because, unlike the other two, there is nothing to enumerate — the body
    # either reads cut off or it does not.
    truncation_acknowledged = False
    # Fourth gate's override evidence, spelled `markers_acknowledged` because
    # that is the field the write path already records — one grep covers both
    # surfaces.
    markers_acknowledged: list[str] = []
    refusal: dict[str, Any] | None = None
    category = new_category or existing.category
    if content is not None:
        new_body = content.strip() + "\n"
        refusal, credentials_acknowledged = _credential_gate(
            deps, id, new_body, acknowledge_credential
        )
        if refusal is None:
            refusal = _control_token_gate(deps, id, new_body)
        # What says when it ends may say what holds only until then, as a
        # slot may.
        lifted = bool(new_until) or slot_lifts(new_scopes, category, rule=rule)
        if refusal is None and not lifted:
            refusal, markers_acknowledged = _transient_gate(
                deps, id, new_body, acknowledge_transient
            )
        if refusal is None:
            refusal, user_claims_acknowledged = _user_claim_gate(
                deps, id, new_body, new_category, acknowledge_user_claim
            )
        if refusal is None:
            refusal, truncation_acknowledged = _truncation_gate(
                deps, id, existing, new_body, acknowledge_truncation
            )
    elif (
        existing.valid_until
        or slot_lifts(existing.scopes, existing.category, rule=was_rule)
    ) and not (new_until or slot_lifts(new_scopes, category, rule=rule)):
        # The value leaves its slot, becomes a rule or loses its end date, so
        # it lasts from here on and meets the check that was lifted.
        refusal, markers_acknowledged = _transient_gate(
            deps, id, new_body, acknowledge_transient
        )
    return _BodyEdit(
        body=new_body,
        refusal=refusal,
        credentials_acknowledged=credentials_acknowledged,
        user_claims_acknowledged=user_claims_acknowledged,
        truncation_acknowledged=truncation_acknowledged,
        markers_acknowledged=markers_acknowledged,
    )


def _credential_gate(
    deps: ToolHandlers, id: str, new_body: str, acknowledge_credential: bool
) -> tuple[dict[str, Any] | None, list[str]]:
    """Take the edited body; return the gate's refusal, or None, and the kinds waved through."""
    # Credential gate — mirror CredentialGate on the write path so a
    # secret can't be smuggled into the store by EDITING a memory rather
    # than creating one. Only fires on a body edit (content provided);
    # scope/confidence/category/links edits leave the body untouched.
    # The value is redacted from both the response and the event log
    # (kind only), exactly as on the write path.
    credential_hits = find_credential_markers(new_body)
    if credential_hits and not acknowledge_credential:
        return {
            _ROW: {
                "status": "credential_warning",
                "credential_kinds": [h.kind for h in credential_hits],
            },
            "status": "credential_warning",
            "markers": [deps.responses.credential_to_dict(h) for h in credential_hits],
            "hint": (
                "The updated body contains a secret-shaped token (API "
                "key, private-key PEM, JWT, or a `password=…`-style "
                "assignment). Describe the secret without "
                "embedding it, or pass acknowledge_credential=True if the "
                "value is a documented public/example credential. The "
                "value is redacted from this warning and the event log "
                "regardless."
            ),
        }, []
    # Passed the gate on a body edit → the body is clean OR the caller
    # overrode with acknowledge_credential. Capture which detector KINDS
    # the override waved through (empty otherwise) so the success event
    # feeds the same override-rate signal as `memory_write`'s
    # `credentials_acknowledged`.
    # Kind only, never the value — same redaction contract as the warning.
    credentials_acknowledged = (
        [h.kind for h in credential_hits]
        if credential_hits and acknowledge_credential
        else []
    )
    return None, credentials_acknowledged


def _control_token_gate(
    deps: ToolHandlers, id: str, new_body: str
) -> dict[str, Any] | None:
    """Take the edited body; return the control-token refusal, or None."""
    # Control-token gate — mirror `ControlTokenGate`
    # (handlers/write_gates.py) so a chat-template control token can't
    # reach the store by EDITING a memory rather than creating one
    # (ENG-105). Like the gate it mirrors it takes no flag: none of the
    # acknowledge_* parameters passes it, since a writer steered into
    # writing the token would pass a flag as readily. After the
    # credential gate, so a body carrying both hears about the secret
    # first and an acknowledged secret carries no token past here; before
    # every gate that records body-derived data in the event log. Its own
    # event names the template families only.
    token_hits = find_control_tokens(new_body)
    if token_hits:
        return {
            _ROW: {
                "status": "control_token_warning",
                "control_token_kinds": list(dict.fromkeys(h.kind for h in token_hits)),
            },
            "status": "control_token_warning",
            "markers": [h.to_dict() for h in token_hits],
            "hint": _CONTROL_TOKEN_HINT,
        }
    return None


def _transient_gate(
    deps: ToolHandlers,
    id: str,
    new_body: str,
    acknowledge_transient: bool,
) -> tuple[dict[str, Any] | None, list[str]]:
    """Take the edited body; return the gate's refusal, or None, and the markers waved through."""
    # Transient-marker gate — mirror `TransientGate`: a body the write
    # path hard-refuses as transient state ("currently", "as of
    # <date>") could otherwise be committed by EDITING an existing
    # record. Sits after the credential and control-token gates for the
    # reason the user-claim gate does — a secret or a control token is
    # refused before any other gate records body-derived data (here,
    # marker phrases) in the event log. Same markers, same escape, same
    # hint as the write side, so the two surfaces refuse and release
    # identically.
    transient_hits = find_transient_markers(new_body)
    if transient_hits and not acknowledge_transient:
        return {
            _ROW: {
                "status": "transient_warning",
                "markers": [h.marker for h in transient_hits],
            },
            "status": "transient_warning",
            "markers": [deps.responses.transient_to_dict(h) for h in transient_hits],
            "hint": (
                "The updated body contains transient-state markers that "
                "won't be true in a week. Either rephrase to the durable "
                "level-up version (extract the architectural decision, "
                "the why, what-was-built — discard the timestamp/state) "
                "or pass acknowledge_transient=True if the marker is "
                "genuinely durable in context."
            ),
        }, []
    markers_acknowledged = (
        [h.marker for h in transient_hits]
        if transient_hits and acknowledge_transient
        else []
    )
    return None, markers_acknowledged


def _user_claim_gate(
    deps: ToolHandlers,
    id: str,
    new_body: str,
    new_category: Category | None,
    acknowledge_user_claim: bool,
) -> tuple[dict[str, Any] | None, list[str]]:
    """Take the edited body; return the gate's refusal, or None, and the phrases waved through."""
    # User-claim gate — mirror `UserClaimGate` (handlers/write_gates.py) so a
    # claim ABOUT THE USER can't reach a `fact` / `ambient` record by
    # EDITING one. Same laundering shape `_credential_gate` closes for
    # secrets: `memory_write` hard-refuses this body, so without the
    # mirror a caller writes an innocuous body, updates it to the claim,
    # and the claim reads back as an established fact under a label that
    # hides it from anyone correcting inferences. Runs AFTER the
    # credential gate for the reason the write chain orders them that
    # way — a secret is refused before any other gate records
    # body-derived data (here, `claim_phrases`) in the event log.
    #
    # Judged against the category the record will HAVE after this edit,
    # which is what `UserClaimGate` reads off the write payload: a claim
    # about the user belongs in a `user-inference` memory, so a record that
    # is one, or that this call makes one, takes it. A legacy
    # `category=None` record is gated,
    # matching the runtime's fact-default reading of that field.
    #
    # `acknowledge_user_claim` mirrors the write path's escape for a body
    # whose subject is someone or something else ("Black prefers double
    # quotes"). It landed one commit late, and the gap was not cosmetic:
    # that body is writable — `memory_write(...,
    # acknowledge_user_claim=True)` commits it — so without this parameter
    # there was a body you could CREATE and then could not EDIT into an
    # existing record by any route, while `acknowledge_user_claim=True`
    # passed to this tool was dropped as an unknown argument and the
    # refusal came back anyway, with nothing saying the flag did nothing.
    # The parameter has to reach the `ToolHandlers.memory_update` facade in
    # `_handlers.py` to be on the wire at all — the served schema is built
    # from THAT signature, so a handler-only parameter is silently dropped
    # at call time. That is the same failure mode
    # `tests/test_resident_footprint.py`'s landed-parameter check guards
    # for the three parameters IT names; this one is guarded by
    # `test_the_override_is_served_on_the_wire_defaulting_to_off` in
    # `tests/test_update_user_claim_gate.py`, which asserts against the
    # served schema rather than this signature.
    #
    # Scanned only when the record will NOT be `user-inference` — the
    # empty list on that branch is what makes the rest of this block
    # read the same either way, rather than leaving `claim_hits`
    # conditionally undefined for the override accounting below.
    claim_hits = (
        _find_user_claims(new_body) if new_category != Category.USER_INFERENCE else []
    )
    if claim_hits and not acknowledge_user_claim:
        return {
            _ROW: {
                "status": "user_claim_warning",
                "category": new_category.value if new_category is not None else None,
                "claim_phrases": [h.phrase for h in claim_hits],
            },
            "status": "user_claim_warning",
            "markers": [
                {"phrase": h.phrase, "sentence": h.sentence} for h in claim_hits
            ],
            "hint": (
                "Not updated. The new text reads as a claim about a person, "
                "and this memory is filed as "
                f"`{(new_category or Category.FACT).value}`, which would "
                "store it as an established fact. If it is about the user, "
                "send this call again with category='user-inference', which "
                "keeps it as an inference about them. If it is about someone "
                "or something else (a teammate, a tool that 'prefers' a "
                "setting), send it again with acknowledge_user_claim=True."
            ),
        }, []
    # Passed the gate on a body edit → the body reads clean OR the caller
    # overrode. Which phrases the override waved through, on the same
    # override-rate axis `credentials_acknowledged` rides above and under
    # the field name the write path already uses for it
    # (`user_claims_acknowledged`, handlers/write.py) — one grep has to
    # find both surfaces or the telemetry is per-surface trivia.
    user_claims_acknowledged = (
        [h.phrase for h in claim_hits] if claim_hits and acknowledge_user_claim else []
    )
    return None, user_claims_acknowledged


def _truncation_gate(
    deps: ToolHandlers,
    id: str,
    existing: Memory,
    new_body: str,
    acknowledge_truncation: bool,
) -> tuple[dict[str, Any] | None, bool]:
    """Take the edited body; return the gate's refusal, or None, and whether it was overridden."""
    # Truncation gate. `looks_truncated` has shipped as DETECTION since
    # 3.x — `doctor`'s `memory_body_completeness` reports bodies that end
    # mid-sentence — but detection runs after the tail is already gone and
    # the store has no older copy, so the report names a loss it cannot
    # undo. This is the same predicate moved to the one moment both bodies
    # are in hand.
    #
    # The SHRINK conjunct is what makes it a gate rather than a nuisance.
    # `looks_truncated` alone is 0.4% false positive on the maintainer's
    # 234-record store — cheap for a report, but it would fire on every
    # edit to a body that legitimately ends on a bare identifier or list
    # item, forever, including edits that only GREW it. Requiring the edit
    # to also make the record shorter narrows it to the shape the incident
    # actually had: a rewrite that arrived cut off. A deliberate condensing
    # edit that lands on a terminal character never sees this.
    #
    # Rejected alternative, recorded so it is not re-derived: "new body is
    # a strict prefix of the old" is 0% false positive but misses the
    # motivating incident (a rewrite that got cut, not a prefix), and
    # ">30% shorter" false-positives on condensing edits, the single most
    # common update shape on the dogfood store.
    #
    # A text too long for one answer (`answer_size`) reaches the caller in
    # parts, and a part can end at the end of a sentence. An edit that starts
    # with words of such a text and is shorter is held for the same question.
    cut = looks_truncated(new_body) or _is_a_part(existing.body, new_body)
    if (
        len(new_body.strip()) < len(existing.body.strip())
        and cut
        and not acknowledge_truncation
    ):
        # Lengths only, never body text — same redaction discipline
        # `_credential_gate` keeps, since a truncated body is exactly
        # as likely to carry a secret as any other.
        return {
            _ROW: {
                "status": "truncation_warning",
                "previous_length": len(existing.body.strip()),
                "new_length": len(new_body.strip()),
            },
            "status": "truncation_warning",
            "previous_length": len(existing.body.strip()),
            "new_length": len(new_body.strip()),
            "ends_with": new_body.strip()[-60:],
            "hint": (
                (
                    "Not updated. The new text is shorter and ends in the "
                    "middle of a sentence, as one cut off on its way here does."
                    if looks_truncated(new_body)
                    else "Not updated. This memory is too long for one "
                    "answer, and the new text is shorter and starts with words "
                    "of it, as a part of it does."
                )
                + " Send the whole text again. If it does end there, send this "
                "call again with acknowledge_truncation=True."
            ),
        }, False
    # Past the gate → the edit is benign OR the caller overrode. True
    # only when the gate WOULD have fired but for the flag — all three
    # conjuncts, the exact complement of the refusal above, the same
    # relationship the two acknowledged lists keep with their gates. A
    # flag re-passed defensively on an edit the gate could not refuse
    # (grew, or ends terminal) is not an override and must not inflate
    # the rate this predicate's reopening decision reads.
    truncation_acknowledged = (
        len(new_body.strip()) < len(existing.body.strip())
        and cut
        and bool(acknowledge_truncation)
    )
    return None, truncation_acknowledged


#: How much of the start of an edit is looked for in the text it replaces.
_PART_START = 200


def _is_a_part(held: str, new: str) -> bool:
    """Whether `new` may be a part of `held` that one answer carried, the first
    or a later one: a later part sent back as the whole loses all before it."""
    return (
        len(held.encode("utf-8", "surrogatepass")) > ANSWER_TEXT_BYTES
        and new.strip()[:_PART_START] in held
    )


#: The shape of one entry of `links`, as its errors state it.
_LINK_FORMAT = (
    '{"type": "supersedes" | "contradicts" | "extends" | "depends_on", '
    '"target_id": "<memory id>", "note": "<optional why>"}'
)


def _parse_link(i: int, entry: Any) -> MemoryLink:
    """Take `links[i]`; return the link, or raise a teaching ValueError
    naming the format and the offending key."""
    where = f"links[{i}] invalid:"
    if not isinstance(entry, dict):
        raise ValueError(
            f"{where} it must be an object {_LINK_FORMAT}, got {type(entry).__name__}"
        )
    unknown = sorted(str(k) for k in entry if k not in ("type", "target_id", "note"))
    if unknown:
        raise ValueError(
            f"{where} key {unknown[0]!r} is not a link key; each link is {_LINK_FORMAT}"
        )
    for key in ("type", "target_id"):
        if key not in entry:
            raise ValueError(
                f"{where} key {key!r} is missing; each link is {_LINK_FORMAT}"
            )
    if entry["type"] not in {t.value for t in LinkType}:
        raise ValueError(
            f"{where} key 'type' is {entry['type']!r}; each link is {_LINK_FORMAT}"
        )
    note = entry.get("note")
    if note is not None and not isinstance(note, str):
        raise ValueError(
            f"{where} key 'note' must be text; each link is {_LINK_FORMAT}"
        )
    try:
        return MemoryLink.model_validate(entry)
    except ValueError as exc:
        raise ValueError(
            f"{where} key 'target_id': target_id must be a valid ULID, a "
            f"memory id, got {entry['target_id']!r}; "
            f"each link is {_LINK_FORMAT}"
        ) from exc


def _new_links(
    id: str, existing: Memory, links: list[dict[str, Any]] | None
) -> list[MemoryLink]:
    """Take the record and the call's links; return the links the edit leaves."""
    # `links` is REPLACE semantics — the caller passes the full new
    # list. Same shape as the `scopes` parameter: simpler than
    # diffing add/remove, and lets the caller atomically clear all
    # links with `links=[]`. None means "leave existing links
    # unchanged".
    new_links = existing.links
    if links is not None:
        parsed_links: list[MemoryLink] = []
        for i, entry in enumerate(links):
            parsed_links.append(_parse_link(i, entry))
            # The note is kept on the record, and memory_show reads it back
            # on both ends of the link (ENG-189).
            refuse_control_tokens(f"links[{i}].note", parsed_links[-1].note)
            if parsed_links[-1].target_id == id:
                raise ValueError(
                    f"links[{i}].target_id cannot equal the memory's own id "
                    f"(self-links are incoherent)"
                )
        # One link said twice is one: the last note on it stands.
        said = {(link.type, link.target_id): link for link in parsed_links}
        parsed_links = list(said.values())
        # Mirror Memory._check_links's 64-entry cap. `memory_update`'s
        # `model_copy(update=...)` SKIPS field validators, so without this
        # check an over-cap links list writes to disk as status="committed"
        # but then SILENTLY VANISHES from every read surface: _load_path
        # re-validates through the Memory(...) ctor, hits the cap ValueError,
        # and load_all/load_one catch-and-skip the now-unparseable record.
        # Same model_copy-skips-validators bypass already guarded for scopes
        # (_validate_scope_count in _new_scopes) and verified_*
        # (_MAX_VERIFIED_ENTRIES in handlers/verify.py).
        if len(parsed_links) > 64:
            raise ValueError(
                f"links list capped at 64 entries (got {len(parsed_links)})"
            )
        new_links = parsed_links
    return new_links


def _guard_change(
    deps: ToolHandlers,
    id: str,
    existing: Memory,
    *,
    new_body: str,
    new_scopes: list[str],
    new_category: Category | None,
    new_links: list[MemoryLink],
    new_until: str | None,
    standing_answer: StandingAnswer | None,
    said: str | None,
) -> tuple[dict[str, Any] | None, _guard.Held | None]:
    """Take the resolved edit; return the guard's refusal, or None, and
    the words the change rests on, whose row is written once it commits
    (`_guard.check`)."""
    # A change that takes a guarded record out of force or out of standing,
    # or edits it, rests on the user's words (unit RS-F7 part 5).
    records, rule_s = _guarded_change(
        deps,
        existing,
        new_body=new_body,
        new_scopes=list(new_scopes),
        new_category=new_category,
        new_links=list(new_links),
        new_until=new_until,
        standing_answer=standing_answer,
    )
    refusal, held = _guard.check(deps, "memory_update", records, said, rule_s=rule_s)
    if refusal is not None:
        row: dict[str, Any] = {"status": "refused_standing"}
        if refusal.get("standing_write"):
            row["standing_write"] = True
        return {_ROW: row, **refusal}, None
    return None, held


def _asks_standing(
    existing: Memory,
    new_body: str,
    standing_answer: StandingAnswer | None,
) -> bool:
    """Whether the edit owes its standing answer: an
    edit of the body is answered for the new body in the call that makes
    it while the question is asked (`standing.asking`, the review's
    switch), so no edited record waits for its standing answer."""
    return standing_answer is None and new_body != existing.body and _standing.asking()


def _update_fields(
    content: str | None,
    *,
    new_body: str,
    new_scopes: list[str],
    new_confidence: Confidence,
    new_category: Category | None,
    new_links: list[MemoryLink],
    new_until: str | None,
) -> dict[str, Any]:
    """Take the resolved edit; return the fields the merged record takes."""
    # When `content` changes, the prior verification was for prose
    # that no longer exists — reset `last_verified_at` to None so the
    # caller has to re-confirm against the new body. The structured
    # attestation lists (`verified_paths`, `verified_commits`,
    # `verified_versions`, `verified_absent_paths`) were also attached
    # to the prior prose and would lie about the new body — clear them
    # in lockstep so the staleness rollup doesn't read e.g.
    # `verified_paths=["/etc/foo"]` against text that no longer mentions
    # `/etc/foo` (or keep suppressing a missing-flag the new body's
    # citation deserves). Scope/confidence/category/links edits don't
    # touch the body's claims, so the verification stays intact for
    # those. This matches the intuition that verification is a property
    # of body content, not of metadata.
    update_fields: dict[str, Any] = {
        "body": new_body,
        "scopes": new_scopes,
        "confidence": new_confidence,
        "category": new_category,
        "links": new_links,
        "valid_until": new_until,
    }
    if content is not None:
        update_fields["last_verified_at"] = None
        # The stamp's commit anchor goes with the stamp: it named the
        # tree state the OLD prose was checked against.
        update_fields["verified_head"] = None
        update_fields["verified_blobs"] = None
        update_fields["verified_paths"] = []
        update_fields["verified_commits"] = []
        update_fields["verified_versions"] = []
        update_fields["verified_absent_paths"] = []
        update_fields["verified_path_targets"] = None
        update_fields["verified_absent_path_targets"] = None
        # `claims` clear on the same trigger and for the same reason: a
        # claim declares what the BODY asserts, and this is a different
        # body. The declare-time oracle only ever checked them against
        # the prose that existed then; `bettermemory memory verify
        # --claim` declares the new body's.
        update_fields["claims"] = []
    return update_fields


def _check_cleared(existing: Memory, updated: Memory) -> str | None:
    """What the reply to an edit of the text says of the check the old text
    had, its stamp or its claims: a caller that goes on trusting it would
    never check the new one. None where nothing went."""
    gone = [
        name
        for name, went in (
            ("check", existing.last_verified_at and not updated.last_verified_at),
            ("claims", existing.claims and not updated.claims),
        )
        if went
    ]
    if not gone:
        return None
    return _CHECK_CLEARED_HINT.format(gone=" and ".join(gone), id=updated.id)


_CHECK_CLEARED_HINT = (
    "The old text's {gone} went with it: check the new text, then call "
    'memory_update(id="{id}", verified=True).'
)


def _stale_reply(
    deps: ToolHandlers,
    existing: Memory,
    updated: datetime,
    read_at: int,
    *,
    hint: str = _STALE_HINT,
) -> dict[str, Any]:
    """Record a stale update and return its reply. It gives the memory's
    text, scopes and links as they stand, so its row counts as a sight of
    them and the edit sent again goes through, unless another session changed
    the text once more since `existing` was read, after the log row `read_at`."""
    current = isoformat(updated)
    deps.recorder.record(
        "update", status="stale", id=existing.id, current_updated=current
    )
    note_overtaken(deps, [existing.id], read_at)
    text, part = Room().take(existing.id, existing.body)
    return {
        "status": "stale",
        "memory_id": existing.id,
        "current_updated": current,
        "body": text,
        **({"part": part} if part is not None else {}),
        "scopes": list(existing.scopes),
        "links": [
            link.model_dump(mode="json", exclude_none=True) for link in existing.links
        ],
        "hint": hint,
    }


def _commit_update(
    deps: ToolHandlers,
    id: str,
    merged: Memory,
    content: str | None,
    standing_answer: StandingAnswer | None,
    *,
    said_anew: bool = False,
) -> tuple[Memory, None] | tuple[None, dict[str, Any]]:
    """Take the merged record; return `(committed, None)`, or `(None, stale response)`."""
    try:
        # Metadata-only edits (content is None) must not clobber a verify
        # that landed concurrently: `merged` carries this handler's pre-read
        # snapshot of last_verified_at / verified_*, but a parallel
        # memory_verify bumps last_verified_at WITHOUT bumping `updated`, so
        # Store.update's `updated` CAS would pass and the stale snapshot would
        # win. preserve_verification keeps the freshest on-disk verification.
        # Content edits already reset those fields in `_update_fields`, so
        # they don't.
        updated = deps.store.update(
            merged,
            preserve_verification=content is None,
            standing=standing_answer,
            said_anew=said_anew,
        )
    except ConcurrentUpdateError as exc:
        # W2: another agent landed an update between this handler's
        # `load_one` snapshot in `memory_update` and the under-lock CAS in
        # `Store.update`. The handler doesn't auto-retry — the caller's
        # disjoint edit may now conflict with the winner's change in a
        # way only the caller can reconcile (e.g. both edited the same
        # sentence). Surface as a structured `status="stale"` payload
        # mirroring the other soft-refusal shapes in `write_gates.py`
        # (`scope_mismatch`, `transient_warning`, …) so a programmatic
        # caller can branch on the status and retry without parsing
        # a stringified exception.
        read_at = _settle.log_end(deps.store)
        return None, _stale_reply(
            deps, deps.store.load_one(id), exc.current_updated, read_at
        )
    except OSError as exc:
        # A disk-level failure under the store's write (ENOSPC, EIO,
        # EACCES). Surface as a structured ValueError so the MCP tool
        # boundary returns a clean "failed to update memory <id>: …" rather
        # than leaking a bare OSError — matches what handlers/remove.py and
        # handlers/restore.py do.
        raise ValueError(f"failed to update memory {id}: {exc}") from exc
    return updated, None


def _record_update(
    deps: ToolHandlers,
    updated: Memory,
    body_edit: _BodyEdit,
    *,
    content: str | None,
    scopes: list[str] | None,
    confidence: str | None,
    category: str | None,
    links: list[dict[str, Any]] | None,
    standing: float | None,
    standing_answer: StandingAnswer | None,
    rule_linked: bool,
    everywhere: bool | None = None,
    until: str | None = None,
) -> None:
    """Take the committed record and the call; record the `update` success
    row (``links`` among the fields when the change replaced a rule)."""
    fields_changed = [
        name
        for name, value in (
            ("content", content),
            ("scopes", scopes),
            ("confidence", confidence),
            ("category", category),
            ("links", links),
            ("standing", standing),
            ("everywhere", everywhere),
            ("until", until),
        )
        if value is not None
    ]
    if rule_linked and "links" not in fields_changed:
        fields_changed.append("links")
    deps.recorder.record(
        "update",
        id=updated.id,
        fields=fields_changed,
        scopes=updated.scopes,
        confidence=updated.confidence.value,
        category=updated.category.value if updated.category is not None else None,
        credentials_acknowledged=body_edit.credentials_acknowledged,
        user_claims_acknowledged=body_edit.user_claims_acknowledged,
        truncation_acknowledged=body_edit.truncation_acknowledged,
        markers_acknowledged=body_edit.markers_acknowledged,
        **(
            {"standing": standing_answer.probability}
            if standing_answer is not None
            else {}
        ),
    )


__all__ = ["DESC_MEMORY_UPDATE", "memory_update"]
