"""memory_show MCP tool — handler implementation + DESC.

The handler is a focused single-id read: load the memory, surface every
drift signal we can in one call (so the caller doesn't bounce back for
a second tool round-trip), issue a use-token so the auto-`record_use`
flow has something to commit on the next turn.
"""

from __future__ import annotations

import os
import sqlite3
from typing import TYPE_CHECKING, Any

from .._response import (
    external_input_to_dict,
    isoformat,
    isoformat_optional,
    trust_unavailable_recommendation,
)
from ..models import utcnow
from ..store import MemoryNotFoundError, TombstonedError
from ..verify import (
    compute_commit_drift,
    compute_staleness_verdict,
    compute_verification_status,
    detect_path_drift,
)
from ._shared import Context, _advance_turn

if TYPE_CHECKING:
    from .._handlers import ToolHandlers


DESC_MEMORY_SHOW = (
    "Fetch a single memory's full content by id. Typically used "
    "after a memory_search snippet looks relevant. The response "
    "carries the same staleness signals as a search hit:\n"
    "- `verification.status` ('never' / 'stale' / 'fresh') with an "
    "actionable `recommendation` when not fresh.\n"
    "- `staleness_verdict` (fresh / spot_check_recommended / "
    "spot_check_required) — rolled-up signal across calendar, path "
    "and commit drift.\n"
    "- `path_drift` (the full report; missing-on-disk paths "
    "listed).\n"
    "- `commit_drift` (when caller is inside the memory's origin "
    "repo) — `status: 'clean' | 'drift'` + `commits_since_verify`.\n"
    "- Forward `links` and `reverse_links` for navigation.\n\n"
    "When the verdict isn't fresh, spot-check one claim before "
    "relying. memory_verify(id, …) if it holds; memory_update if "
    "drifted (content updates reset last_verified_at, so verify "
    "again after the fix)."
)


async def memory_show(
    deps: ToolHandlers, id: str, ctx: Context | None = None
) -> dict[str, Any]:
    """Body of the ``memory_show`` MCP tool."""
    from .. import _handlers as _h

    state = deps.sessions.for_request(ctx)
    _advance_turn(state, deps.recorder)
    try:
        memory = deps.store.load_one(id)
    except TombstonedError as exc:
        raise ValueError(str(exc)) from exc
    except MemoryNotFoundError as exc:
        raise ValueError(str(exc)) from exc
    # Path-drift runs against the full body. We surface `path_drift`
    # only when there's something actionable: a memory with no path
    # claims (or all-healthy paths) returns the field as null so the
    # consumer can branch on `if path_drift is not None`. Without
    # that, every memory_show would carry an empty `path_drift` dict
    # and the model would learn to ignore the field even when it
    # mattered. `verified_paths` is threaded in so a path the user
    # has previously attested gets surfaced in `path_drift.verified`
    # even when no other claims drift.
    drift = detect_path_drift(
        memory.body,
        verified_paths=memory.verified_paths,
        absent_paths=memory.verified_absent_paths,
        worktree_root=memory.origin.worktree_root if memory.origin else None,
    )
    # Verification staleness is structurally always present — emitted
    # even for "fresh" memories — because consistent shape means the
    # consumer can branch on `verification.status` without an
    # existence check. The recommendation field is null on fresh,
    # populated otherwise; that's the actionable handle.
    verification = compute_verification_status(
        memory.last_verified_at,
        now=utcnow(),
        stale_after_days=deps.config.behavior.verification_stale_days,
    )
    # Commit-drift is the cwd-aware sibling of verification: when the
    # caller is currently inside a checkout of the same repo the
    # memory came from, count commits authored since the last verify.
    # Stays null when the caller isn't in the matching repo or the
    # memory has no anchor to count from — emitting an "unknown"
    # branch every consumer would have to filter is worse than
    # silence, mirroring path_drift's null-when-clean contract.
    # The count is claim-anchored: narrowed to commits that touched
    # the memory's cited/attested paths (a memory anchored to
    # `[/etc/foo]` reads as `clean` when the project moved but
    # `/etc/foo` didn't), and not applicable at all — None — for a
    # memory whose body cites no paths this repo's commits could
    # invalidate (`body` feeds the anchor derivation).
    commit_drift = compute_commit_drift(
        memory.last_verified_at,
        memory.origin.repo if memory.origin else None,
        caller_origin=_h.capture_origin(),
        verified_paths=memory.verified_paths,
        body=memory.body,
        claims=memory.claims,
        verified_head=memory.verified_head,
    )
    commit_drift_count_for_verdict: int | None = (
        commit_drift.commits_since_verify if commit_drift is not None else None
    )
    verdict = compute_staleness_verdict(
        verification=verification,
        # Claim-anchored subset only: attested paths that vanished, and
        # citations resolved against this memory's own recorded
        # worktree. The full `missing` list is still emitted below in
        # the `path_drift` block — prose absences stay visible as
        # evidence, they just no longer raise the tier. Rationale and
        # the 15-vs-3 measurement live on `verdict_from_signals`.
        path_drift_missing=len(drift.claim_anchored_missing),
        commit_drift_count=commit_drift_count_for_verdict,
    )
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
        # Who wrote it — the full shape, nulls included, so an absent
        # attestation reads as recorded rather than omitted. The key
        # itself is omitted when the writer declared nothing (identity).
        **(
            {"actor": actor_dict}
            if (actor_dict := deps.responses.actor_to_dict(memory.actor)) is not None
            else {}
        ),
        "path_drift": (
            drift.to_dict()
            if (drift.has_drift or drift.verified or drift.expected_absent)
            else None
        ),
        "commit_drift": (commit_drift.to_dict() if commit_drift is not None else None),
        "use_token": token_map[memory.id],
        # Corroboration rollup — omitted while zero (absence-as-signal,
        # matching the frontmatter and memory_to_dict shapes).
        **(
            {
                "corroborations": memory.corroborations,
                "last_corroborated": isoformat_optional(memory.last_corroborated),
            }
            if memory.corroborations
            else {}
        ),
        # The external-input label (`external_input.py`), omitted when
        # the record has none.
        **(
            {"external_input": external}
            if (external := external_input_to_dict(memory)) is not None
            else {}
        ),
        "verified_paths": list(memory.verified_paths),
        "verified_commits": list(memory.verified_commits),
        "verified_versions": list(memory.verified_versions),
        "verified_absent_paths": list(memory.verified_absent_paths),
        "claims": list(memory.claims),
        # The stamp's commit anchor, beside the attestations it was
        # stamped with; `null` on a record verified without a checkout
        # or before the field existed (the `commit_drift` block's
        # `basis` says which count that record gets).
        "verified_head": memory.verified_head,
        **index_reads,
    }
    # The trust rule (6.6.0), applied to the assembled response and
    # before the event so the log records what the caller was told: a
    # synced record whose stamp this host never made reads
    # `verification.status: "remote"` and spot_check_required.
    if trust_unavailable:
        # The index could not be read, so the rule below has nothing to
        # read: neither the label nor whether this host made the stamp.
        # `provenance: null` alone said "not classified yet", which is a
        # different and benign state; this says the question could not
        # be asked, and demotes a stamp of unknown origin.
        deps.responses.apply_trust_unavailable(
            response,
            recommendation=trust_unavailable_recommendation(deps.store.root),
        )
    else:
        deps.responses.apply_trust(
            response,
            provenance=response["provenance"],
            verified_locally_at=verified_locally_at,
        )
    deps.recorder.record(
        "show",
        id=memory.id,
        path_drift_checked=len(drift.checked),
        path_drift_missing=len(drift.missing),
        verification_status=response["verification"]["status"],
        staleness_verdict=response["staleness_verdict"],
        commit_drift_status=(commit_drift.status if commit_drift is not None else None),
        commits_since_verify=(
            commit_drift.commits_since_verify if commit_drift is not None else None
        ),
    )
    return response


def _links_payload(deps: ToolHandlers, memory: Any) -> dict[str, Any]:
    """Build the `links` + `reverse_links` payload for memory_show.

    Forward `links` come from the memory's own frontmatter. Reverse
    `reverse_links` are computed by querying the FTS5 index's
    `memory_links` table — every memory that links AT this id is
    a row keyed on `target_id`, so the lookup is O(k) on the
    number of reverse links rather than O(N) on the store size.
    Surfaced so a retrieval consumer sees the relationship both
    ways (e.g. "this memory is superseded by X" alongside "X
    supersedes this").

    Both lists are omitted when empty — absence-as-signal, so a
    consumer branches on key presence. That is the same contract the
    `corroborations` pair in the caller's return literal uses, and the
    OPPOSITE of the one `path_drift` / `commit_drift` take: those two
    keys are always emitted, with `null` as the no-signal value. Reverse
    links carry `source_id` so the consumer can navigate to the linking
    memory; forward links carry `target_id`.

    Fallback: if the index file doesn't exist (fresh install, just
    deleted) OR exists but reports zero indexed rows,
    `links_for_with_status` returns empty lists with
    `indexed_count == 0` and we walk the active set once. That matches
    the same fallback shape `_handlers.load_search_candidates` uses —
    search keeps working through a torn-down index, just slower.

    The present-but-empty case is the post-upgrade window: a
    `SCHEMA_VERSION` bump makes `_ensure_schema` drop+recreate the
    index tables EMPTY on the first index op after the upgrade (the
    index FILE still exists, `indexed_count` resets to 0) and the
    rows refill lazily per-write or via `bettermemory reindex`. An
    `exists()`-only guard would let the lookup return `[]` and emit
    NO reverse_links for affected memories through that window, even
    though the linking data is intact on disk. Routing the
    zero-row case to `load_all` too keeps reverse_links correct
    while the index repopulates.

    The count alone can't see the whole window, though: incremental
    Store hooks repopulate touched memories, so `indexed_count` climbs
    back above zero while the migration's `needs_rebuild` flag is still
    set and untouched legacy sources' `memory_links` rows are still
    missing. Flag-set is therefore treated exactly like a zero count —
    discard the (possibly partial) index answer and take the `load_all`
    scan — mirroring the `needs_rebuild` gate
    `_handlers.load_search_candidates` applies on the search surface.

    `links_for_with_status` returns the inbound links AND the
    `indexed_count` / `needs_rebuild` meta pair from a SINGLE index
    open — the unusable-index signals ride the connection the inbound
    query already holds. That keeps the common populated-but-no-inbound
    `memory_show` (most memories are not link targets) to ONE index
    open: a non-zero count with the flag clear proves the index is
    usable, so we return empty reverse_links with no second
    connection. A zero count (index absent or empty) or a set flag
    (rebuild pending) triggers the `load_all` scan.

    A torn / truncated `.index.sqlite` raises `sqlite3.DatabaseError`,
    an on-disk schema_version newer than this reader raises
    `index.IndexVersionError`, a poisoned non-integer meta row (a
    hand-edited or foreign-tool-written index) raises `ValueError`
    from the `int()` reads (`_ensure_schema`'s version check, the
    helper's own `indexed_count` read), and a store root that lost its
    write bit raises `OSError` when `_ensure_schema`'s migration
    branch has to O_CREAT the `.index.sqlite.lock` flock sidecar —
    all four surface out of `links_for_with_status` (it opens +
    `_ensure_schema`s the file), NOT as `indexed_count == 0`. We catch
    all four and route to the same zero-row `load_all` fallback:
    unparseable meta IS corruption (`index.status()` classifies it the
    same — and declares the same `OSError` class load-bearing for its
    never-raises contract), the index is a regenerable best-effort
    cache, and the canonical `.md` bodies are intact (still readable —
    the root kept its read bit), so the show must degrade gracefully
    rather than hard-crash for every id until reindex — mirroring the
    corruption tolerance `_handlers.load_search_candidates` already gets
    from the tolerant `index.status()`.

    The dict also carries `provenance`, always present and None whenever
    the index cannot answer, read on the same open as the inbound query.
    `memory_show` lifts it into its own slot; it rides here so the label
    costs no extra connection on the hot path.
    """
    from .. import index as _index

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
    # Whether the index could be read at all — the except arm below is
    # one way it cannot; an absent file, which `links_for_with_status`
    # reports as the same `(…, 0, False, None, None)` an unclassified
    # row gets, is the other. `os.path.exists`, not `Path.exists()`,
    # for the usual re-raise reason; one stat beside the open the links
    # query already pays.
    trust_unavailable = False
    try:
        # The sixth element is the row's local-verification stamp (schema
        # v8), read on the same open so the show path stays one index
        # open; `apply_trust` below consumes it.
        (
            outbound,
            inbound,
            indexed_count,
            needs_rebuild,
            provenance,
            verified_locally_at,
        ) = _index.links_for_with_status(deps.store.root, memory.id)
        trust_unavailable = not os.path.exists(_index.index_path(deps.store.root))
    except (OSError, ValueError, sqlite3.DatabaseError, _index.IndexVersionError):
        # A torn/truncated index raises DatabaseError; an on-disk
        # schema_version newer than this reader raises
        # IndexVersionError; a poisoned non-integer meta row raises
        # ValueError from the `int()` reads (`_ensure_schema`'s version
        # check, the helper's own `indexed_count` read) — unparseable
        # meta IS corruption, exactly as `index.status()` classifies
        # it; an unwritable store root raises OSError when
        # `_ensure_schema`'s migration branch has to O_CREAT the
        # `.index.sqlite.lock` flock sidecar (the class `status()`
        # declares load-bearing for its never-raises contract). All
        # fire inside `links_for_with_status` after it opens the file.
        # The index is a regenerable cache and the canonical .md
        # bodies are intact, so treat it as an unusable index (no
        # inbound, zero rows) and route to the reverse-scan fallback
        # below rather than hard-crashing memory_show for every id
        # until reindex. Same tolerance
        # `_handlers.load_search_candidates` gets from the
        # corruption-swallowing `index.status()`. `outbound`
        # is unused downstream (only `inbound` + `indexed_count` +
        # `needs_rebuild` drive the fallback), so it's dropped here.
        inbound, indexed_count, needs_rebuild = [], 0, False
        provenance = verified_locally_at = None
        trust_unavailable = True
    out["provenance"] = provenance
    out["_trust_unavailable"] = trust_unavailable
    # Carried to the handler under a private key: the trust rule
    # (`ResponseBuilder.apply_trust`) needs the assembled response, with
    # its `verification` block, not this links payload.
    out["_verified_locally_at"] = verified_locally_at
    if needs_rebuild:
        # Rebuild-pending window: a schema migration dropped the data
        # tables and the incremental hooks have refilled only touched
        # memories, so `memory_links` can be missing rows from every
        # untouched legacy source no matter what `indexed_count` says.
        # Discard the partial answer and take the zero-count path.
        inbound, indexed_count = [], 0
    reverse: list[dict[str, Any]] = []
    if inbound:
        for ltype, source_id, note in inbound:
            if source_id == memory.id:
                # Defensive: self-links shouldn't appear as reverse
                # since they're already in `links`. Skip to keep
                # the surface stable across index drift.
                continue
            entry: dict[str, Any] = {"type": ltype, "source_id": source_id}
            if note is not None:
                entry["note"] = note
            reverse.append(entry)
    elif indexed_count == 0:
        # No usable index — fall back to the old shape so a freshly-
        # initialised store (file absent) AND a post-upgrade store
        # (file present but tables dropped empty by the SCHEMA_VERSION
        # rebuild) still get reverse links. `links_for_with_status`
        # reports `indexed_count == 0` for the absent, empty, and
        # corrupt cases alike (rebuild-pending is coerced to zero
        # above) — read on the SAME connection it already opened for
        # the inbound query, so the common populated-but-no-inbound
        # case stays a single index open (no second `status()`
        # connection). Any zero count means the index can't answer, so
        # walk the active set. After the next write / reindex the index
        # repopulates and this branch stops firing.
        for other in deps.store.load_all():
            if other.id == memory.id:
                continue
            for link in other.links:
                if link.target_id == memory.id:
                    entry = {
                        "type": link.type.value,
                        "source_id": other.id,
                    }
                    if link.note is not None:
                        entry["note"] = link.note
                    reverse.append(entry)
    if reverse:
        out["reverse_links"] = reverse
    return out


__all__ = ["DESC_MEMORY_SHOW", "memory_show"]
