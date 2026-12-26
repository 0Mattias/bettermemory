"""memory_remove MCP tool: forget a memory, or set it aside as a tombstone."""

from __future__ import annotations

from pathlib import Path
from typing import TYPE_CHECKING, Any

from .. import standing as _standing
from .._response import isoformat
from ..control_tokens import refuse_control_tokens
from ..credentials import find_credential_markers, secret_spans
from ..mirror_format import TOMBSTONE_DIR, tombstone_filename
from ..native_program import ChangedError
from ..store_forget import (
    HELD,
    clear_residue,
    forget_everywhere,
    has_synced,
    look,
    put_at,
)
from ..store_unfinished import imported_directories
from . import _guard
from . import everywhere as _everywhere
from . import standing_review as _standing_review
from . import uncovered as _uncovered
from . import write_settle as _settle
from ._shared import Context, _advance_turn, caller_anchoring
from .sight import note_overtaken
from .update import _changed_elsewhere
from .write_settle import log_end

if TYPE_CHECKING:
    from .._handlers import ToolHandlers
    from ..models import Memory
    from ..store import Store


DESC_MEMORY_REMOVE = (
    "Forget a memory for good, its copies in the log too. restorable=True, "
    "with a reason, keeps a tombstone for `bettermemory tombstones restore`. "
    "`said`: the user's words, for a standing rule."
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
        return await _forget(deps, id, said, session=state.session_id)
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
    changed = _changed_reply(deps, id)
    if changed is not None:
        return changed
    # A standing memory is removed only on the user's words (unit RS-F7
    # part 5): the guard reads which of the ids are standing.
    refusal = _refused(deps, id, said)
    if refusal is not None:
        deps.recorder.record("remove", id=id, status="refused_standing")
        return refusal
    removal = _uncovered.before_removal(deps, id)
    excepted = _everywhere.before_removal(deps.store, id)
    # An id already removed (TombstonedError) or one the store does not
    # hold (NotFoundError) goes to the tool boundary as the store raised
    # it, which refuses with its words (`_refusals_as_tool_errors`).
    try:
        with deps.store.batch():
            # Asked again under the write lock, where no change can come in
            # between the answer and the removal.
            changed = _changed_reply(deps, id)
            if changed is not None:
                return changed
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
            f"first — memory_update with a new body, which drops the attestation "
            f"lists too — then retry the removal. ({exc})"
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
    return _with_brought_back(deps, removal, excepted, {"removed": id})


def _refused(deps: ToolHandlers, id: str, said: str | None) -> dict[str, Any] | None:
    """The refusal of a rule's removal without the user's words, which names
    the rule that the caller's project keeps in its place; else None."""
    refusal = _guard.guard(deps, "memory_remove", [id], said)
    if refusal is None:
        return None
    _, caller = caller_anchoring(deps.store, deps.config)
    hint = _settle.exception_hint(deps.store, deps.store.load_one(id), caller)
    return _everywhere.with_hint(refusal, hint)


async def _forget(
    deps: ToolHandlers,
    id: str,
    said: str | None,
    *,
    session: str | None,
    tries: int = 5,
) -> dict[str, Any]:
    """Forget the memory `id`, active or already removed (`Store.forget`).
    One the store holds nothing of goes to the tool boundary as the store
    raised it."""
    # Read before the text is, so a change after it is seen.
    read_at = put_at(deps.store, id)
    changed = _changed_reply(deps, id)
    if changed is not None:
        return changed
    refusal = _refused(deps, id, said)
    if refusal is not None:
        deps.recorder.record("remove", id=id, status="refused_standing")
        return refusal
    removal = _uncovered.before_removal(deps, id)
    _uncovered.say_left(deps, removal)
    old_files = _version_8_files(deps.store, id)
    excepted = _everywhere.before_removal(deps.store, id)
    try:
        if has_synced(deps.store.conn):
            # The native program does it, on a connection of its own, and
            # asks under its lock whether the memory is the one that was read.
            try:
                done = await forget_everywhere(
                    deps.store, id, session=session, read_at=read_at
                )
            except ChangedError:
                changed = _changed_reply(deps, id)
                if changed is not None:
                    return changed
                if tries <= 1:
                    raise
                # Its text is the same: a check, or a scope. Ask again.
                return await _forget(deps, id, said, session=session, tries=tries - 1)
            residue = done.residue
        else:
            found = look(deps.store, [id])
            with deps.store.batch():
                # As in `memory_remove`: under the lock nothing can change it.
                changed = _changed_reply(deps, id)
                if changed is not None:
                    return changed
                done = deps.store.forget([id], session=session, found=found)
            # A forget inside another transaction leaves this to its caller.
            residue = done.residue and clear_residue(deps.store)
    except OSError as exc:
        raise ValueError(f"failed to forget memory {id}: {exc}") from exc
    deps.recorder.record("remove", id=id, forgotten=True)
    reply: dict[str, Any] = {"removed": id, "forgotten": True, "note": FOR_GOOD}
    if residue == HELD:
        reply["pending"] = PENDING_CLEAR
    elif residue:
        reply["pending"] = PENDING_FAILED.format(why=residue)
    if left := [str(path) for path in old_files if path.is_file()]:
        reply["left_in_files"] = left
        reply["hint"] = LEFT_IN_FILES
    return _with_brought_back(deps, removal, excepted, reply)


def _changed_reply(deps: ToolHandlers, id: str) -> dict[str, Any] | None:
    """The ``stale`` reply for a memory whose text another session changed
    after this one last saw it, with the text as it stands, or None. What was
    to go is what this session read, and a forget takes the rest with it for
    good. The reply is a sight of the text (its ``show`` row), so the same
    call sent again goes through. A memory already removed has no text a
    change could be lost from."""
    if not deps.store.has_memory(id):
        return None
    read_at = log_end(deps.store)
    existing: Memory = deps.store.load_one(id)
    if not _changed_elsewhere(deps, existing):
        return None
    deps.recorder.record("remove", id=id, status="stale")
    deps.recorder.record("show", id=id)
    note_overtaken(deps, [id], read_at)
    return {
        "status": "stale",
        "memory_id": id,
        "current_updated": isoformat(existing.updated),
        "body": existing.body,
        "hint": _STALE_HINT,
    }


def _version_8_files(store: Store, id: str) -> list[Path]:
    """Where version 8 kept the memory `id`, when it was imported: by its file
    name, in each directory an import read and beside the store. Asked before
    the forget, which takes the name with the rest."""
    row = store.conn.execute(
        "SELECT filename FROM memories WHERE id = ? UNION ALL "
        "SELECT filename FROM tombstones WHERE id = ?",
        (id, id),
    ).fetchone()
    if row is None or not row[0]:
        return []
    name = Path(str(row[0])).name
    beside = store.path.parent
    others = {Path(d) for d in imported_directories(store.conn)} - {beside}
    return [
        path
        for root in (beside, *sorted(others))
        for path in (root / name, root / TOMBSTONE_DIR / tombstone_filename(name, id))
    ]


def _with_brought_back(
    deps: ToolHandlers,
    removal: _uncovered.Removal,
    excepted: _everywhere.Excepted,
    reply: dict[str, Any],
) -> dict[str, Any]:
    """`reply` with the memories the removed one had replaced:
    ``holds_again``, the rules of every project it was one project's
    exception to, in force there again (`everywhere.put_back`); ``held``, the
    other standing ones, until each is read against the rules in force
    (ENG-200); and ``uncovered``, the plain facts, held until the user says
    one holds again, and whatever is in force where the removed one did not
    cover it (`uncovered.after_removal`)."""
    out = _everywhere.put_back(deps, excepted, reply)
    rules = _standing.guarded_anywhere(deps.store, excepted.rules)
    back = _uncovered.settle_marks(deps, removal, rules)
    # A rule held before the removed memory replaced it has an older mark.
    held = _standing_review.held_reply(deps, [*back, *excepted.rules])
    out = _standing_review.with_held(out, held)
    return _uncovered.after_removal(deps, removal, back, out)


#: The reply to a removal that would take another session's change with it.
_STALE_HINT = (
    "Not removed: another session changed this memory after you last saw it. "
    "`body` is its text now. If all of it is to go, send the same call again; "
    "to keep a part, send memory_update the text without the rest."
)

#: What every reply to a forget says: the call that sets a memory aside
#: instead is one argument away, and the reply is where a model that did not
#: mean this one learns of it before it tells the user the memory was removed.
FOR_GOOD = (
    "Permanent: its text is gone from the store and its log, and nothing "
    "restores it. A removal `bettermemory tombstones restore` can undo takes "
    "restorable=True and a reason."
)


#: What a reply says when version 8's own file of the memory is still there.
LEFT_IN_FILES = (
    "Version 8's files under `left_in_files` still say it, in the text and in the "
    "file name. They are the user's old store, which bettermemory never changes. "
    "Tell the user, and delete them only when the user says so."
)

#: What a reply says when the memory is gone and the store's freed space
#: could not be cleared yet (`store_forget.clear_residue`).
PENDING_CLEAR = (
    "Forgotten: nothing reads it any more. Another connection kept the store "
    "from clearing the freed space on disk, where words of it can still stand; "
    "the next memory_remove does it, or the next start of bettermemory."
)

#: The same where the disk or the file would not let it (a full disk).
PENDING_FAILED = (
    "Forgotten: nothing reads it any more. The store's file could not be "
    "rewritten to clear the freed space ({why}), so words of it can still "
    "stand there. The next memory_remove, `bettermemory tombstones prune` or "
    "start of bettermemory tries again; it needs free disk space for about "
    "the size of the store."
)


__all__ = [
    "DESC_MEMORY_REMOVE",
    "FOR_GOOD",
    "LEFT_IN_FILES",
    "PENDING_CLEAR",
    "PENDING_FAILED",
    "memory_remove",
]
