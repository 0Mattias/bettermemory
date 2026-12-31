"""memory_show MCP tool — handler implementation + DESC.

The handler reads a memory, or the few the call lists: load each, surface
every drift signal we can in one call (so the caller doesn't bounce back for
a second tool round-trip), issue a use-token so the auto-`record_use`
flow has something to commit on the next turn. The texts of one answer share
its limit (`answer_size.Room`); what does not fit is named with the call that
reads on.
"""

from __future__ import annotations
from .. import git_read_budget

from typing import TYPE_CHECKING, Any

from .. import standing as _standing
from .._response import isoformat, isoformat_optional, verdict_and_reason
from ..answer_size import Room
from ..models import utcnow
from ..recall_admission import marked_wrong
from ..store import MemoryNotFoundError, TombstonedError
from ..store_schema import absent_text
from ..verdict import claims_gone_false, memory_verdict
from . import everywhere as _everywhere
from ._shared import Context, _advance_turn, caller_anchoring
from .sight import note_overtaken
from .write_settle import log_end

if TYPE_CHECKING:
    from .._handlers import ToolHandlers
    from ..admission import Admission
    from ..models import Memory
    from ..claims import FalseClaim
    from ..location import Caller
    from ..session import SessionState
    from ..verdict import MemoryVerdict


DESC_MEMORY_SHOW = (
    "A memory in full, or several (`id`: a list). `start` reads on in a cut one."
)

#: How many memories one call opens.
MAX_SHOWN = 20


@git_read_budget.async_call
async def memory_show(
    deps: ToolHandlers,
    id: str | list[str],
    start: int = 0,
    ctx: Context | None = None,
) -> dict[str, Any]:
    """Body of the ``memory_show`` MCP tool. A list of ids is answered as
    ``{"memories": [...]}`` in its order, an id nothing is stored under with
    the store's word for it in its place: the others are still wanted."""
    ids = list(dict.fromkeys(id)) if isinstance(id, list) else [id]
    if not ids:
        raise ValueError("`id` names no memory")
    if len(ids) > MAX_SHOWN:
        raise ValueError(f"`id` lists {len(ids)} memories; one call opens {MAX_SHOWN}")
    if start and len(ids) > 1:
        raise ValueError("`start` reads on in one memory: name that one alone in `id`")
    state = deps.sessions.for_request(ctx)
    _advance_turn(state, deps.recorder)
    room = Room()
    if not isinstance(id, list):
        return _show_one(deps, state, id, start, room)
    shown: list[dict[str, Any]] = []
    for each in ids:
        try:
            shown.append(_show_one(deps, state, each, start, room))
        except (MemoryNotFoundError, TombstonedError) as exc:
            shown.append({"id": each, "error": absent_text(exc)})
    return {"memories": shown}


def _show_one(
    deps: ToolHandlers, state: SessionState, id: str, start: int, room: Room
) -> dict[str, Any]:
    """One memory as the answer carries it, its text from the character `start`
    on as far as `room` goes."""
    read_at = log_end(deps.store)
    # A removed or unknown id raises the store's own error, which the tool
    # boundary refuses with its words (`_refusals_as_tool_errors`).
    memory = deps.store.load_one(id)
    text, part = room.take(memory.id, memory.body, start)
    shown, caller, links, gone_false = _show_verdict(deps, memory)
    drift = shown.path_drift
    commit_drift = shown.commit_drift
    # The links payload carries `provenance` too: how the record entered
    # the store, from the index (schema v7) and never from the file,
    # since a hand-written frontmatter field cannot supply it. Null
    # until a rebuild has classified the row, the same null-when-no-
    # signal contract `path_drift` and `commit_drift` keep on this
    # surface. Read on the index open the links query already holds, so
    # the no-inbound show stays at two connections.
    index_reads = _links_payload(deps, memory)
    verified_locally_at = index_reads.pop("_verified_locally_at")
    trust_unavailable = index_reads.pop("_trust_unavailable")
    # Issue a use-token for this show before returning so the
    # auto-`record_use` flow has something to commit on the next
    # turn if the model doesn't override.
    token_map = state.issue_use_tokens([memory.id])
    shown_state = _show_response(deps, memory, shown, index_reads, token_map[memory.id])
    shown_state["body"] = text
    if part is not None:
        shown_state["part"] = part
    if gone_false:
        shown_state["_claims_false"] = gone_false
    _apply_show_trust_and_standing(
        deps, memory, shown_state, trust_unavailable, verified_locally_at
    )
    _apply_objection(deps, memory, shown_state, links, set(state.disabled_scopes))
    deps.recorder.record(
        "show",
        id=memory.id,
        path_drift_checked=len(drift.checked),
        path_drift_missing=len(drift.missing),
        verification_status=shown_state["verification"]["status"],
        staleness_verdict=verdict_and_reason(shown_state)[0],
        commit_drift_status=(commit_drift.status if commit_drift is not None else None),
        commits_since_verify=(
            commit_drift.commits_since_verify if commit_drift is not None else None
        ),
    )
    note_overtaken(deps, [memory.id], read_at)
    out = deps.responses.render_show(shown_state, memory, drift)
    # A held rule is delivered nowhere, whatever its home says.
    if out.get("held"):
        return out
    if _everywhere.recorded_everywhere(deps.store, memory.id):
        out["holds_in"] = _everywhere.EVERY_PROJECT
    elif not links.admits_id(memory.id):
        # Not of the caller's project, which `origin` can still name: a rule
        # moved into another one keeps where it was written.
        where = _everywhere.holds_in(caller, links.home(memory.id), memory.scopes)
        if where is not None:
            out["holds_in"] = where
    return out


def _apply_objection(
    deps: ToolHandlers,
    memory: Memory,
    shown_state: dict[str, Any],
    links: Admission,
    excluded: set[str],
) -> None:
    """Take the record and the show's state; keep on the state what on
    record objects to it, as the search keeps it on a hit: the active, admitted records
    that replaced it (`_response.superseding_ids`), those a `contradicts` link
    names in either direction (`_response.contradicting_ids`), the open pairs
    it is in (`_response_objections.disputing`) and the use that
    marked it wrong (`recall_admission.marked_wrong`).
    `_response.verdict_and_reason` reads them.

    A memory the caller's own project does not hold is read as a search over
    every project reads it."""
    from .._response import contradicting_ids, superseding_ids
    from .._response_objections import (
        disputing,
        holding_here,
        objecting_here,
        partly_superseding,
    )
    from ..membership import SEARCH_UNSCOPED

    record_id = shown_state["id"]
    if not links.admits_id(record_id):
        links = links.on(SEARCH_UNSCOPED)
    replaced = superseding_ids(
        deps.store, [record_id], admission=links, excluded_scopes=excluded
    )
    shown_state["_superseded_by"] = holding_here(
        links, record_id, replaced.get(record_id, [])
    )
    shown_state["partly_superseded_by"] = partly_superseding(
        deps.store, record_id, links, excluded
    )
    disputed = disputing(
        deps.store, [record_id], admission=links, excluded_scopes=excluded
    )
    pairs = disputed.get(record_id, [])
    here = objecting_here(links, record_id, [other for other, _pair in pairs])
    shown_state["_disputed_by"] = [pair for pair in pairs if pair[0] in here]
    contradicted = contradicting_ids(
        deps.store, [record_id], admission=links, excluded_scopes=excluded
    )
    shown_state["_contradicted_by"] = objecting_here(
        links, record_id, contradicted.get(record_id, [])
    )
    marks = marked_wrong(deps.store, [memory])
    shown_state["_marked_wrong"] = marks.get(record_id)


def _show_verdict(
    deps: ToolHandlers, memory: Memory
) -> tuple[MemoryVerdict, Caller, Admission, list[FalseClaim]]:
    """Take the shown memory; return its verdict for the caller's checkout,
    the caller, the caller's LINKS admission, and the claims of an unstamped record that
    no longer hold (`verdict.claims_gone_false`)."""
    from .. import _handlers as _h

    # One verdict for show and search (`verdict.memory_verdict`): the
    # calendar status, path drift over the full body (with the record's
    # attested paths) and the commit leg, read through the search's
    # per-hit memo, so a show of a row nothing has moved under forks no
    # git process. The commit leg is counted in the caller's checkout when
    # the caller's admission counts the record's home there (design 3.5),
    # else where the record is at home (`commit_legs`, ENG-229),
    # and a leg that applies and that nothing here reads is flagged and
    # never fresh. It is claim-anchored: narrowed to commits that touch
    # what the record cites, attests or claims, and None for a record
    # that cites nothing a commit could move. The rollup is
    # `verify.verdict_from_signals`.
    #
    # The caller is resolved once (design 3.1): its anchoring reads the
    # record's claims where design 3.6 reads them, and its LINKS admission
    # decides whether the commit leg is counted in the caller's checkout
    # or where the anchoring reads it.
    from ..admission import Admission as _Admission
    from ..membership import LINKS

    anchoring, caller = caller_anchoring(deps.store, deps.config)
    links = _Admission.of(LINKS, caller)
    verdict = memory_verdict(
        memory,
        caller_origin=_h.capture_origin(),
        now=utcnow(),
        stale_after_days=deps.config.behavior.verification_stale_days,
        anchoring=anchoring,
        admission=links,
    )
    gone_false = claims_gone_false([memory], anchoring=anchoring)
    return verdict, caller, links, gone_false.get(memory.id, [])


def _show_response(
    deps: ToolHandlers,
    memory: Memory,
    shown: MemoryVerdict,
    index_reads: dict[str, Any],
    use_token: str,
) -> dict[str, Any]:
    """Take the memory, verdict, token and index reads (popped in place);
    return the show's state, which the trust rule, the standing question
    and the event read, and `ResponseBuilder.render_show` turns into the
    response."""
    drift = shown.path_drift
    verification = shown.verification
    commit_drift = shown.commit_drift
    verdict = shown.staleness_verdict
    response: dict[str, Any] = {
        "id": memory.id,
        "scopes": memory.scopes,
        "confidence": memory.confidence.value,
        "source": memory.source.value,
        "category": (memory.category.value if memory.category is not None else None),
        "created": isoformat(memory.created),
        "updated": isoformat(memory.updated),
        "last_verified_at": isoformat_optional(memory.last_verified_at),
        "verification": verification.to_dict(),
        "staleness_verdict": verdict,
        "provenance": index_reads.pop("provenance"),
        "body": memory.body,
        "origin": deps.responses.origin_to_dict(memory.origin),
        "actor": deps.responses.actor_to_dict(memory.actor),
        "path_drift": drift.to_dict() if drift.should_report else None,
        "commit_drift": (commit_drift.to_dict() if commit_drift is not None else None),
        "use_token": use_token,
        **index_reads,
    }
    if shown.commit_drift_unread is not None:
        # The commit leg applies and its history was not read: `commit_drift`
        # stays null, the row says why and is not fresh.
        deps.responses.apply_commit_drift_unread(response, shown.commit_drift_unread)
    elif shown.commit_drift_unchecked is not None:
        # The commit leg applies and nothing here read it (ENG-229).
        deps.responses.apply_commit_drift_unchecked(
            response, shown.commit_drift_unchecked
        )
    return response


def _apply_show_trust_and_standing(
    deps: ToolHandlers,
    memory: Memory,
    response: dict[str, Any],
    trust_unavailable: bool,
    verified_locally_at: str | None,
) -> None:
    """Take the assembled response; apply the trust rule and standing question."""
    # The trust rule (6.6.0), applied to the assembled response and
    # before the event so the log records what the caller was told: a
    # synced record whose stamp this host never made reads
    # `verification.status: "remote"` and spot_check_required.
    if trust_unavailable:
        # The store was opened without its key, so the rule below has
        # nothing to read: neither the label nor whether this host made
        # the stamp.
        # `provenance: null` alone said "not classified yet", which is a
        # different and benign state; this says the question could not
        # be asked, and demotes a stamp of unknown origin.
        deps.responses.apply_trust_unavailable(response)
    else:
        deps.responses.apply_trust(
            response,
            provenance=response["provenance"],
            verified_locally_at=verified_locally_at,
        )
    # The standing question (unit RS-F7 part 1) rides the response of a
    # record with no answer for its current body while the question is
    # asked: the agent has it in hand, and memory_update(standing=...)
    # takes the answer, and reads the record against the rules in force
    # when it makes the record one (ENG-112).
    if (
        _standing.asking()
        and _standing.answers(deps.store, [memory.id]).get(memory.id) is None
    ):
        response["standing_question"] = _standing.question(memory.id)
    # A record held out of force says so: a standing one (ENG-200) with the
    # call that reads it against the rules in force, a fact whose
    # replacement was removed with the calls that settle it.
    if _standing.out_of_force(deps.store, [memory.id]):
        response["held"] = True
        if _standing.held_ids(deps.store, [memory.id]):
            response["held_hint"] = (
                "This standing memory came back when what replaced it was "
                "removed or unlinked, or by a restore. "
                + _standing.held_calls([memory.id])
            )
        else:
            response["held_hint"] = (
                "The memory that replaced this one was removed. "
                + _standing.UNCOVERED_HINT
                + _standing.settling_calls([memory.id])
            )


def _links_payload(deps: ToolHandlers, memory: Any) -> dict[str, Any]:
    """Build the `links` + `reverse_links` payload for memory_show.

    Forward `links` come from the record itself. Reverse
    `reverse_links` come from the store's `memory_links` table
    (`Store.links_with_status`): every memory that links AT this id is
    a row keyed on `target_id`, so the lookup is O(k) on the
    number of reverse links rather than O(N) on the store size.
    Surfaced so a retrieval consumer sees the relationship both
    ways (e.g. "this memory is superseded by X" alongside "X
    supersedes this").

    Both lists are omitted when empty. Reverse links carry `source_id`,
    forward links `target_id`; the response groups each list by type and
    note (`_response._grouped_links`).

    The same read returns the record's trust row, so the dict also
    carries `provenance` (always present; None when the store holds no
    trust row for the id or cannot check it), the private
    `_verified_locally_at` (this host's verification stamp) and
    `_trust_unavailable` (this store cannot check its rows,
    `Store.can_verify`).
    `memory_show` lifts them into its own slots and applies the trust
    rule, or `apply_trust_unavailable` in its place.
    """

    out: dict[str, Any] = {}
    if memory.links:
        out["links"] = [
            {
                "type": link.type.value,
                "target_id": link.target_id,
                **({"note": link.note} if link.note is not None else {}),
            }
            for link in memory.links
        ]
    _outbound, inbound, trust = deps.store.links_with_status(memory.id)
    trust_unavailable = not deps.store.can_verify
    out["provenance"] = trust.provenance if trust is not None else None
    out["_trust_unavailable"] = trust_unavailable
    out["_verified_locally_at"] = (
        trust.verified_locally_at if trust is not None else None
    )
    reverse: list[dict[str, Any]] = []
    for ltype, source_id, note in inbound:
        if source_id == memory.id:
            continue
        entry: dict[str, Any] = {"type": ltype, "source_id": source_id}
        if note is not None:
            entry["note"] = note
        reverse.append(entry)
    if reverse:
        out["reverse_links"] = reverse
    return out


__all__ = ["DESC_MEMORY_SHOW", "memory_show"]
