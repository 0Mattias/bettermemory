"""memory_remove MCP tool: forget a memory, or set it aside as a tombstone."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

from .. import standing as _standing
from ..control_tokens import refuse_control_tokens
from ..credentials import find_credential_markers, secret_spans
from . import _guard
from . import standing_review as _standing_review
from ._shared import Context, _advance_turn, caller_anchoring

if TYPE_CHECKING:
    from .._handlers import ToolHandlers


DESC_MEMORY_REMOVE = (
    "Forget a memory for good: its text goes from the store and its log, and "
    "nothing restores it. restorable=True keeps a tombstone instead, with the "
    "reason it needs, for memory_admin restore."
)


async def memory_remove(
    deps: ToolHandlers,
    id: str,
    reason: str = "",
    said: str | None = None,
    acknowledge_credential: bool = False,
    restorable: bool = False,
    ctx: Context | None = None,
) -> dict[str, Any]:
    state = deps.sessions.for_request(ctx)
    _advance_turn(state, deps.recorder)
    if not restorable:
        # A forgotten memory keeps no reason: one that says why a fact is
        # wrong usually says the fact.
        return _forget(deps, id, said, session=state.session_id)
    if not reason or not reason.strip():
        raise ValueError("restorable=True needs a non-empty reason")
    # The tombstone keeps the reason, and a later write that overlaps the
    # body reads it back in `removed_matches` (ENG-189).
    refuse_control_tokens("reason", reason)
    # The reason is kept in the tombstone, written to the `remove` event and
    # read back in every later `removed_matches`, so a secret pasted into it
    # leaks as one in a body would: the same refusal and escape hatch as
    # memory_write's credential gate, checked before the store is touched.
    # The warning and the event carry the detector kinds, never the value.
    credential_hits = find_credential_markers(reason)
    if credential_hits and not acknowledge_credential:
        deps.recorder.record(
            "remove",
            id=id,
            status="credential_warning",
            credential_kinds=[h.kind for h in credential_hits],
        )
        return {
            "status": "credential_warning",
            "markers": [deps.responses.credential_to_dict(h) for h in credential_hits],
            "hint": (
                "The removal reason contains a secret-shaped token (API key, "
                "private-key PEM, JWT, or a `password=…`-style assignment). "
                "The reason is kept in the tombstone: describe the secret "
                "without embedding it, or pass acknowledge_credential=True "
                "if the value is a documented public/example credential. "
                "The value is redacted from this warning and the event log "
                "regardless."
            ),
        }
    # A standing memory is removed only on the user's words (unit RS-F7
    # part 5): the guard reads which of the ids are standing.
    refusal = _guard.guard(deps, "memory_remove", [id], said)
    if refusal is not None:
        deps.recorder.record("remove", id=id, status="refused_standing")
        return refusal
    # An id already removed (TombstonedError) or one the store does not
    # hold (NotFoundError) goes to the tool boundary as the store raised
    # it, which refuses with its words (`_refusals_as_tool_errors`).
    try:
        deps.store.tombstone(id, reason, session=state.session_id)
    except OSError as exc:
        # A disk-level failure under the store's write (ENOSPC, EIO,
        # EACCES). Surface as ValueError so the MCP tool boundary returns
        # a clean structured error rather than letting the bare OSError
        # leak.
        raise ValueError(f"failed to tombstone memory {id}: {exc}") from exc
    except ValueError as exc:
        # Reachable when even the adaptively-trimmed removal metadata (empty
        # reason, dropped session) does not fit under one of the two caps
        # `Store.tombstone`'s re-dump enforces. BOTH axes now reserve the
        # removal-metadata budget, so on either one this is a shape the store
        # can no longer MINT — only one it can still be handed:
        #   * the absolute file cap — a legacy record written within the
        #     removal-metadata headroom of it (`_MAX_WRITE_BYTES` reserves
        #     that headroom at admission, `_lifecycle_redump_cap` on every
        #     metadata-only re-dump);
        #   * the frontmatter-YAML cap — a record whose frontmatter ALREADY
        #     sat within that headroom of `_MAX_YAML_BYTES` before the
        #     discipline applied: a legacy or hand-written file, one arriving
        #     over `sync pull`, or such a file re-admitted by `restore`, which
        #     re-dumps at the flat caps so that no loadable tombstone becomes
        #     a one-way door. Dense verified_* lists grown by a legal
        #     memory_verify used to be the live route into this band and are
        #     not any more: `_lifecycle_redump_yaml_cap` refuses the growth,
        #     and `_yaml_admission_cap` refuses a content-admitting
        #     write/update that would land a record there.
        # Translate the raw cap-refusal into a remediation the caller can act
        # on instead of leaking the dumper's "refusing to write" text with no
        # next step. Note the frontmatter-YAML case is NOT fixed by a shorter
        # body (the body is outside the YAML region) — shrinking the
        # frontmatter is what makes room, so lead with that.
        raise ValueError(
            f"cannot tombstone memory {id}: even trimmed removal metadata does "
            f"not fit — the record sits within the removal-metadata headroom of "
            f"the frontmatter-YAML cap or the absolute file cap. Shrink it "
            f"first — memory_verify with empty verified_* lists to shrink the "
            f"frontmatter, or memory_update with a shorter body — then retry the "
            f"removal. ({exc})"
        ) from exc
    if credential_hits:
        # Acknowledged: the tombstone keeps the reason as given; the event
        # log gets it with every secret span redacted.
        logged = reason
        for start, end, kind in reversed(secret_spans(reason)):
            logged = f"{logged[:start]}[redacted:{kind}]{logged[end:]}"
        deps.recorder.record(
            "remove",
            id=id,
            reason=logged,
            credentials_acknowledged=[h.kind for h in credential_hits],
        )
    else:
        deps.recorder.record("remove", id=id, reason=reason)
    return _with_brought_back(deps, id, {"removed": id})


def _forget(
    deps: ToolHandlers, id: str, said: str | None, *, session: str | None
) -> dict[str, Any]:
    """Forget the memory `id`, active or already removed (`Store.forget`).
    One the store holds nothing of goes to the tool boundary as the store
    raised it."""
    refusal = _guard.guard(deps, "memory_remove", [id], said)
    if refusal is not None:
        deps.recorder.record("remove", id=id, status="refused_standing")
        return refusal
    try:
        done = deps.store.forget([id], session=session)
    except OSError as exc:
        raise ValueError(f"failed to forget memory {id}: {exc}") from exc
    deps.recorder.record("remove", id=id, forgotten=True)
    reply: dict[str, Any] = {"removed": id, "forgotten": True, "note": FOR_GOOD}
    if not done.cleared:
        reply["pending"] = PENDING_CLEAR
    return _with_brought_back(deps, id, reply)


def _with_brought_back(
    deps: ToolHandlers, id: str, reply: dict[str, Any]
) -> dict[str, Any]:
    """`reply` with the memories the removed one had replaced, none of which
    is in force again by the removal alone: ``held``, the standing ones,
    until each is read against the standing roster (ENG-200), and
    ``uncovered``, the plain facts, until the user says one holds again."""
    from ..admission import Admission
    from ..membership import REVIEW_STRATA

    back = _standing.brought_back(deps.store, [id])
    out = _standing_review.with_held(reply, _standing_review.held_reply(deps, back))
    found = _standing.uncovered_ids(deps.store, back)
    if not found:
        return out
    ids = [i for i in back if i in found]
    _, caller = caller_anchoring(deps.store, deps.config)
    out["uncovered"] = _standing.refusal_rows(
        deps.store, ids, Admission.of(REVIEW_STRATA, caller)
    )
    hint = _UNCOVERED_LEAD + _standing.UNCOVERED_HINT + _standing.settling_calls(ids)
    out["hint"] = f"{out['hint']} {hint}" if out.get("hint") else hint
    return out


#: What leads the hint on the memories under ``uncovered``.
_UNCOVERED_LEAD = (
    "Each memory under `uncovered` was replaced by the one this call removed. "
)


#: What every reply to a forget says: the call that sets a memory aside
#: instead is one argument away, and the reply is where a model that did not
#: mean this one learns of it before it tells the user the memory was removed.
FOR_GOOD = (
    "Permanent: its text is gone from the store and its log, and nothing "
    "restores it. A removal memory_admin can restore takes restorable=True "
    "and a reason."
)


#: What a reply says when the memory is gone and the store's freed space
#: could not be cleared yet (`store_forget.clear_residue`).
PENDING_CLEAR = (
    "Forgotten: nothing reads it any more. Another connection kept the store "
    "from clearing the freed space on disk; the next memory_remove does it."
)


__all__ = ["DESC_MEMORY_REMOVE", "FOR_GOOD", "PENDING_CLEAR", "memory_remove"]
