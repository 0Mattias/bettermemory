"""`memory_admin(action="conflicts")`: list the conflict queue and rule on a pair.

The corpus-inference arbitration surface. The server detects
memory-vs-memory disagreement candidates mechanically (high dedup-scan
similarity + a polarity flip or numeric divergence — see
`conflicts.py`); this action is where the model LISTS them, each member
as its id and an 80-character summary (`memory_show` reads a member in
full), and rules on each pair:

- verdict="contradiction": the pair genuinely disagrees. A
  `contradicts` link is written (a→b, with the note) BEFORE the verdict
  is stamped. Both members must still be ACTIVE for that to mean
  anything (see `_load_active_member`). Both memories then surface the
  link on every retrieval, and resolution happens through the normal
  verbs at the model's leisure (memory_verify the right one,
  memory_update or memory_remove the wrong one).
- verdict="compatible": the detector misfired (incidental negator,
  added-detail number). Any `contradicts` link between the pair is
  cleared first — the queue and the link layer are two authorities on
  the same question and a dismissal that left the edge standing would
  leave them permanently disagreeing — then the pair is dismissed and
  stays dismissed UNLESS either member's BODY later changes, which
  resurrects it.

Both verdicts hand `queue.resolve` the member bodies they just read, so
the row records what it actually judged. That is what makes the
resurrect rule immune to this very surface: both branches REWRITE
memories (one adds a link, the other strips one) and both bumps land on
memories that sit in other queued pairs too, so a rule keyed on
`updated` had arbitrating one pair re-queue unrelated dismissed ones.
Both branches also record a `conflict_verdict` event — a verdict that
rewrites memories has to be as visible in the log as every other
mutating operation, and the compatible branch mutates just as surely as
the contradiction branch does.

Scans run here (`scan=True`), the one caller of
`conflicts.scan_conflicts`. 8.x also scanned on every applying
consolidate pass, so its queue filled itself during curation; 9.0
removed that pass, and a scan is now a call to this action.
"""

from __future__ import annotations

from collections.abc import Callable, Sequence
from typing import TYPE_CHECKING, Any

from ..conflicts import (
    ConflictCandidate,
    ConflictQueue,
    scan_conflicts,
    split_judgeable,
)
from ..control_tokens import refuse_control_tokens
from ..membership import GLOBAL, Membership
from ..models import LinkType, Memory, MemoryLink
from ..recall_admission import summarize
from ..store import ConcurrentUpdateError, MemoryNotFoundError, TombstonedError
from ..store_schema import absent_text
from . import slots as _slots
from ._shared import Context, _advance_turn
from .write import MAX_LINKS

if TYPE_CHECKING:
    from .._handlers import ToolHandlers
    from ..store import Store


async def memory_conflicts(
    deps: ToolHandlers,
    scan: bool = False,
    resolve: str | None = None,
    verdict: str | None = None,
    note: str | None = None,
    max_results: int = 10,
    ctx: Context | None = None,
) -> dict[str, Any]:
    state = deps.sessions.for_request(ctx)
    _advance_turn(state, deps.recorder)

    if resolve is not None and scan:
        raise ValueError("pass either scan=True or resolve=<id>, not both")
    if max_results < 1:
        raise ValueError("max_results must be a positive integer")

    queue = ConflictQueue(deps.store)
    out: dict[str, Any] = {}
    counters: dict[str, int] | None = None

    if resolve is not None:
        out["resolved"] = _resolve_verdict(
            deps, queue, candidate_id=resolve, verdict=verdict, note=note
        )
    elif scan:
        memories = deps.store.load_all()
        claims, apart = _disagreeing(deps.store, memories)
        counters = scan_conflicts(deps.store, memories, claims=claims, apart=apart)
        out["scan"] = counters
        deps.recorder.record("conflict_scan", **counters)

    pending = queue.pending()
    pending.sort(key=lambda c: c.similarity, reverse=True)
    rows, listable, omitted = _render_pending(deps, pending, max_results=max_results)
    out["pending"] = rows
    out["pending_total"] = listable
    if resolve is None:
        hint = _pending_hint(omitted, listed=bool(rows), scan_counters=counters)
        if hint is not None:
            out["hint"] = hint
    return out


def _disagreeing(
    store: Store, memories: Sequence[Memory]
) -> tuple[frozenset[str], Callable[[str, str], bool]]:
    """The ids of `memories` that a scan compares, and whether two of them
    are no disagreement. One that another memory replaced, or that is held
    out of force, claims nothing now. Two that no session is shown together
    (another project's, or one across a boundary) are each right where they
    stand, as a write reads them (`write_settle.in_sight`). A pending pair
    marks both its memories disputed wherever a hook shows them, so a pair
    that is none of these would cast doubt on a true one."""
    model = Membership(store, "")
    homes = model.homes([memory.id for memory in memories]) if memories else {}
    forced = _slots.forced_at_home(store, model, memories, homes)
    claims = frozenset(
        i for i, read in forced.items() if not read.history and not read.held
    )

    def apart(a_id: str, b_id: str) -> bool:
        if a_id not in claims or b_id not in claims:
            return True
        a, b = homes.get(a_id), homes.get(b_id)
        if a is None or b is None or GLOBAL in (a.project, b.project):
            return False
        return not (a.project in b.chain or b.project in a.chain)

    return claims, apart


# The two numbers a `hint` has to hold apart, and the remedies for the
# gap between them. Assembled rather than inlined per branch: the
# omitted-row explanation is one fact and the mode only changes what to
# do about it, so the modes cannot drift into two accounts of the same
# state.
_UNJUDGEABLE_ROWS = (
    "{n} queued candidate(s) name a memory that is no longer active, so "
    "they are omitted from `pending` and `pending_total` — a one-sided pair "
    "cannot be judged. No count of arbitration work includes them. A "
    "scan's `pending_rows_on_disk` is the counter that does include them, "
    "because it counts the queue rather than judgeable work."
)
_COLLECT_BY_SCANNING = (
    "The rows sit in the queue until a full scan collects them: "
    "`bettermemory review conflicts --scan`. A scan collects "
    "nothing and reports "
    "`gc_deferred=1` instead whenever it cannot prove its snapshot "
    "accounted for every memory in the store — one it could not read must "
    "not look like a dead conflict member and take a settled "
    "verdict with it."
)
_GC_WAS_DEFERRED = (
    "The scan just run reported `gc_deferred=1`: it could not prove its "
    "snapshot accounted for every memory in the store, so it "
    "collected nothing rather than delete a settled verdict on the evidence "
    "of a bad read. These rows are what it left behind; the next pass that "
    "reads the store completely collects the ones whose member is really "
    "gone."
)
_GC_RAN_ANYWAY = (
    "The scan just run did collect (`gc_deferred=0`), so these rows turned "
    "one-sided only after its snapshot — a member removed, or a memory that "
    "stopped reading, in the moment since. The next scan collects them or "
    "lists them again, depending on which it was."
)
_NOTHING_PENDING = (
    "No pending conflict candidates. Run `bettermemory review conflicts "
    "--scan` after bulk writes."
)


def _pending_hint(
    omitted: int,
    *,
    listed: bool,
    scan_counters: dict[str, int] | None,
) -> str | None:
    """The prose beside the counts — `None` when the numbers stand alone.

    Said once, in the one place that knows how many rows the listing had
    to leave out. `scan_counters` is the merge result when this call ran
    a scan and `None` when it only listed, which decides the remedy: a
    scan cannot be prescribed as the fix by the response of a scan that
    just ran.

    Scan mode gets this hint at all because it is the only mode whose
    payload carries the raw queue-file count (`pending_rows_on_disk`)
    beside the judgeable `pending_total`, and a scan that deferred
    collection is exactly the pass that leaves those two apart. Silence
    there left one payload holding two different numbers for two
    different questions with nothing naming which was which.

    The empty-queue nudge stays list-only: prescribing a scan in the
    response of the scan that just ran is noise.
    """
    if omitted:
        if scan_counters is None:
            remedy = _COLLECT_BY_SCANNING
        elif scan_counters.get("gc_deferred"):
            remedy = _GC_WAS_DEFERRED
        else:
            remedy = _GC_RAN_ANYWAY
        return f"{_UNJUDGEABLE_ROWS.format(n=omitted)} {remedy}"
    if not listed and scan_counters is None:
        return _NOTHING_PENDING
    return None


def _render_pending(
    deps: ToolHandlers,
    pending: list[ConflictCandidate],
    *,
    max_results: int,
) -> tuple[list[dict[str, Any]], int, int]:
    """Render pending candidates into response rows.

    Returns `(rows, listable, omitted)`: the rows inside the
    `max_results` window, how many candidates could have been rendered
    in total, and how many were left out because a member no longer
    loads.

    `listable` — not `len(pending)` — is what the handler reports as
    `pending_total`, and the whole queue is walked to compute it rather
    than just the window. A row whose member vanished since the last
    scan cannot be judged (`_load_active_member` refuses the verdict), so
    counting it would put a nonzero total beside the very list it is
    missing from, next to a hint saying there is nothing to do. That
    number is what the model reads to decide whether arbitration work
    exists; a count that disagrees with its own list is worth more than
    the extra indexed loads walking the tail costs. Rows past the window
    still count — the total is deliberately allowed to exceed
    `len(rows)`, which is how a caller learns to raise `max_results`.

    The judgeable/omitted split itself is `conflicts.split_judgeable`.
    It was shared with `memory_scope_overview`'s
    `curation_pending.conflicts` counter, the session-start cue that
    sent the model here, until 9.0 removed that tool; the rule stays
    apart from this surface's liveness authority (per-row `load_one`
    below) so a second count would share it, because a cue that points
    at an empty list is the same phantom count in a second place.

    Dead rows are reported, never GC'd here. `upsert_scan` stays the
    queue's only garbage collector: it rules on liveness from one
    full-corpus snapshot, and only after checking that snapshot is
    COMPLETE against the root's file count — while this path has only
    per-row `load_one` misses, which a momentarily unparseable or
    unreadable file also produces. Deleting arbitration state from a
    read path on that evidence trades a phantom count (now fixed at the
    reporting layer) for lost judgment, and turns every list call into a
    locked rewrite racing the scan. The rows stay short-lived in the
    normal case: every applying curation pass calls the collector, which
    collects unless the store has a file it could not read.
    """
    live_sides: dict[str, dict[str, Any]] = {}
    dead_ids: set[str] = set()

    def is_active(memory_id: str) -> bool:
        """Liveness by per-row `load_one`, memoized in both directions —
        a memory in two candidate pairs is loaded once, and a dead id
        costs its full-directory `load_one` walk once. The rendered side
        falls out of the same load, so a judgeable row never re-reads to
        build its row."""
        if memory_id in live_sides:
            return True
        if memory_id in dead_ids:
            return False
        try:
            m = deps.store.load_one(memory_id)
        except (MemoryNotFoundError, TombstonedError):
            dead_ids.add(memory_id)
            return False
        live_sides[memory_id] = {"id": m.id, "body": " ".join(m.body.split())}
        return True

    judgeable, omitted = split_judgeable(pending, is_active)
    rows = [
        {
            "id": cand.id,
            "detector": cand.detector,
            # Present in `live_sides` by construction: `split_judgeable`
            # only keeps a row once `is_active` has loaded both members.
            **_sides(live_sides[cand.a_id], live_sides[cand.b_id]),
        }
        for cand in judgeable[:max_results]
    ]
    return rows, len(judgeable), omitted


#: The shared words a member's summary keeps before the two bodies part.
_SHARED_LEAD_CHARS = 24


def _sides(a: dict[str, str], b: dict[str, str]) -> dict[str, dict[str, str]]:
    """Each member as its id and a summary that starts where the two
    bodies first differ, keeping `_SHARED_LEAD_CHARS` of the text they
    share for context, from a word boundary: two records that open alike
    then read apart."""
    first, second = a["body"], b["body"]
    common = 0
    for x, y in zip(first, second):
        if x != y:
            break
        common += 1
    start = max(common - _SHARED_LEAD_CHARS, 0)
    if start:
        start = first.rfind(" ", 0, start) + 1

    def side(member: dict[str, str]) -> dict[str, str]:
        text = member["body"][start:]
        return {
            "id": member["id"],
            "summary": f"…{summarize(text)}" if start else summarize(text),
        }

    return {"a": side(a), "b": side(b)}


def _load_active_member(deps: ToolHandlers, memory_id: str) -> Memory:
    """Load one conflict member, refusing when it is no longer active.

    The refusal names the remedy (a re-scan GCs rows whose members died)
    because that is the only way out: the candidate stays pending until
    a full-corpus `upsert_scan` drops it, and re-issuing the verdict
    would keep failing the same way.
    """
    try:
        return deps.store.load_one(memory_id)
    except (MemoryNotFoundError, TombstonedError) as exc:
        raise ValueError(
            f"conflict member {memory_id} is no longer active "
            f"({absent_text(exc)}); "
            "re-scan (`bettermemory review conflicts --scan`) to GC "
            "the candidate"
        ) from exc


def _member_bodies(deps: ToolHandlers, candidate: ConflictCandidate) -> dict[str, str]:
    """`{memory_id: body}` for the pair, for the verdict's fingerprint.

    A member that no longer loads is simply ABSENT from the mapping
    rather than an error: a `compatible` verdict on a half-dead pair is
    harmless (`_clear_contradicts_links` takes the same line) and the row
    is GC'd by the next complete scan anyway. `ConflictQueue.resolve`
    then leaves that side hashless, on the `updated > verdict_ts`
    fallback — the honest answer when there is no body to fingerprint.

    Reads separately from `_clear_contradicts_links` rather than sharing
    its load: that one re-reads under its own CAS discipline, and a body
    is identical either side of a links-only rewrite, so the two extra
    indexed `load_one`s buy simplicity at no correctness cost.
    """
    bodies: dict[str, str] = {}
    for memory_id in (candidate.a_id, candidate.b_id):
        try:
            bodies[memory_id] = deps.store.load_one(memory_id).body
        except (MemoryNotFoundError, TombstonedError):
            continue
    return bodies


def _clear_contradicts_links(
    deps: ToolHandlers, a_id: str, b_id: str
) -> list[dict[str, str]]:
    """Drop `contradicts` edges between the pair, in BOTH directions.

    The confirm path only ever writes a→b, but the relation is symmetric
    per the `LinkType` contract and retrieval annotates from either
    direction (`_response.attach_link_annotations`), so a hand-written
    b→a edge is just as live and has to go too. Mirrors the confirm-side
    write down to `preserve_verification=True`: dropping a link is a
    metadata edit, and clobbering a `mark_verified` that landed
    concurrently would cost an attestation the verdict never judged.

    A member that is already gone is skipped rather than refused — a
    compatible verdict on a moot pair is harmless and the row is GC'd by
    the next scan either way. Returns one `{source, target}` row per
    memory actually rewritten.
    """
    cleared: list[dict[str, str]] = []
    for source_id, target_id in ((a_id, b_id), (b_id, a_id)):
        try:
            source = deps.store.load_one(source_id)
        except (MemoryNotFoundError, TombstonedError):
            continue
        remaining = [
            link
            for link in source.links
            if not (link.type == LinkType.CONTRADICTS and link.target_id == target_id)
        ]
        if len(remaining) == len(source.links):
            continue
        try:
            deps.store.update(
                source.model_copy(update={"links": remaining}),
                preserve_verification=True,
            )
        except ConcurrentUpdateError as exc:
            raise ValueError(
                f"memory {source_id} changed concurrently; re-fetch via "
                f"memory_show and retry the verdict ({exc})"
            ) from exc
        cleared.append({"source": source_id, "target": target_id})
    return cleared


def _resolve_verdict(
    deps: ToolHandlers,
    queue: ConflictQueue,
    *,
    candidate_id: str,
    verdict: str | None,
    note: str | None,
) -> dict[str, Any]:
    if verdict not in ("contradiction", "compatible"):
        raise ValueError(
            f"resolve requires verdict='contradiction' or 'compatible', got {verdict!r}"
        )
    # The note is kept on the conflict row and on the `contradicts` link,
    # which memory_show reads back (ENG-189).
    refuse_control_tokens("note", note)
    candidate = next((c for c in queue.pending() if c.id == candidate_id), None)
    if candidate is None:
        raise ValueError(
            f"no pending conflict candidate with id {candidate_id!r} "
            "(already resolved, or GC'd because a member was removed — "
            "`bettermemory review conflicts` lists what's live)"
        )

    if verdict == "compatible":
        # Snapshot the bodies BEFORE mutating anything: they are what
        # this verdict judged, and the fingerprint the row records is
        # what a later scan compares against to decide whether the pair
        # deserves re-arbitration. Clearing links below does not touch a
        # body, so before/after would hash the same — reading first just
        # keeps "what was judged" and "what was recorded" the same act.
        bodies = _member_bodies(deps, candidate)
        # Two authorities rule on the same question — this queue and the
        # `contradicts` link layer retrieval annotates from. A dismissal
        # that left a standing edge in place (written by an earlier
        # `contradiction` verdict on the resurrected pair, or by hand via
        # memory_update) would leave them permanently disagreeing: the
        # queue calls the pair settled while every retrieval keeps
        # flagging it, and nothing ever re-raises it for arbitration.
        # The clear runs INSIDE the queue flock via `before_stamp`
        # (pending re-check first, stamp last — see `resolve`): a
        # verdict that loses the race to a concurrent opposite verdict
        # finds the row already resolved and clears nothing, instead of
        # un-writing the winner's link on its way to `already_resolved`.
        cleared: list[dict[str, str]] = []
        resolved = queue.resolve(
            candidate_id,
            status="dismissed",
            note=note,
            member_bodies=bodies,
            before_stamp=lambda: cleared.extend(
                _clear_contradicts_links(deps, candidate.a_id, candidate.b_id)
            ),
        )
        # Same event the contradiction branch records, and for the same
        # reason: this branch rewrote up to two memories and retired a
        # queue row, so leaving it out of the log made a mutating
        # operation the one invisible thing in an audit trail every other
        # mutator writes to.
        deps.recorder.record(
            "conflict_verdict",
            candidate=candidate_id,
            verdict="compatible",
            a=candidate.a_id,
            b=candidate.b_id,
            memories_rewritten=len(cleared),
        )
        out: dict[str, Any] = {
            "id": candidate_id,
            "verdict": "compatible",
            "status": "dismissed" if resolved else "already_resolved",
            "links_cleared": cleared,
        }
        if cleared:
            out["hint"] = (
                "A stale `contradicts` link between the pair was removed, so "
                "retrieval no longer annotates the two as disagreeing. If that "
                "was wrong, re-link explicitly via memory_update."
            )
        return out

    # contradiction: the link write runs inside the queue flock via
    # `before_stamp` (pending re-check first, stamp last — see
    # conflicts.py `resolve`), so its `updated` bump still lands before
    # the verdict timestamp, and a verdict that lost the race to a
    # concurrent opposite verdict writes nothing at all.
    # BOTH members must still be active, not just the link's source: a
    # link whose target is tombstoned resolves to nothing at annotation
    # time (`_response._resolve` skips missing/tombstoned targets) and
    # the next full scan GCs the queue row, so the verdict's only
    # durable artifact would be invisible from the moment it was made.
    source = _load_active_member(deps, candidate.a_id)
    target = _load_active_member(deps, candidate.b_id)
    already = any(
        link.type == LinkType.CONTRADICTS and link.target_id == candidate.b_id
        for link in source.links
    )
    if not already and len(source.links) >= MAX_LINKS:
        raise ValueError(
            f"memory {candidate.a_id} holds {MAX_LINKS} links, the most a memory can, "
            "so the pair cannot be linked. Leave out one it no longer needs with "
            "memory_update(id, links=[...]), which takes the whole list, and give "
            "the verdict again."
        )
    link_written = False

    def _write_link_under_lock() -> None:
        nonlocal link_written
        if already:
            return
        new_link = MemoryLink(
            type=LinkType.CONTRADICTS,
            target_id=candidate.b_id,
            note=note or f"conflicts verdict ({candidate.detector} detector)",
        )
        try:
            deps.store.update(
                source.model_copy(update={"links": [*source.links, new_link]}),
                preserve_verification=True,
            )
        except ConcurrentUpdateError as exc:
            raise ValueError(
                f"memory {candidate.a_id} changed concurrently; re-fetch via "
                f"memory_show and retry the verdict ({exc})"
            ) from exc
        link_written = True

    # `source.body` is pre-link-write, which is the same body: the hook
    # only replaces `links`. Recorded for symmetry and forensics —
    # `confirmed` is terminal, so no scan ever consults these hashes.
    resolved = queue.resolve(
        candidate_id,
        status="confirmed",
        note=note,
        member_bodies={candidate.a_id: source.body, candidate.b_id: target.body},
        before_stamp=_write_link_under_lock,
    )
    deps.recorder.record(
        "conflict_verdict",
        candidate=candidate_id,
        verdict="contradiction",
        a=candidate.a_id,
        b=candidate.b_id,
        link_written=link_written,
    )
    return {
        "id": candidate_id,
        "verdict": "contradiction",
        "status": "confirmed" if resolved else "already_resolved",
        "link_written": link_written,
        "hint": (
            "The pair is now linked contradicts-wise and both sides "
            "surface it at retrieval. Resolve the substance next: "
            "memory_update(id, verified=True) the side that matches "
            "reality, then memory_update or memory_remove the other."
        ),
    }
