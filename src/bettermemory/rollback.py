"""`bettermemory rollback` — targeted, reversible removal by actor.

The identity resolver's third and last consumer. 7.10.0 stamped an
`actor` on every record, 7.12.0 let search and `memory_list` filter on
it, 7.14.0 pivoted the store by it in `memory_health`. This removes by
it: one agent's contributions leave the active set, everyone else's
stay, and `tombstones restore` puts any of them back.

**Why this was not `consolidate --by-actor` (8.x).** `consolidate` ran
its four structural passes unconditionally before any mode flag fired,
and its mode vocabulary was documented as extending those passes — so
a destructive rollback riding along would have meant "roll back this
one agent" also committed whole-store dedup tombstones and category
demotions. Beyond that mechanical trap, every other flag on
`consolidate` was a pass-tuning parameter, so `--by-actor` sitting
among them would have read as a scope filter ("run the passes over only this
actor's memories") rather than as a removal — a plausible, wrong and
destructive misreading that no help text fully repairs. And nothing here is
consolidation: nothing is merged, deduplicated, or judged. It is
operator-specified bulk removal with an undo, so it gets its own command.

**What "contribution" means here, precisely.** `actor` is stamped at
write time and an edit does not restamp it: `Store.update` takes no actor. So
this selects on AUTHORSHIP OF THE ORIGINAL WRITE — a record this actor
wrote and another client later rewrote IS selected; one another client
wrote and this actor extensively edited is NOT. That is what the stamp
means, but it is not what "roll back an agent's contributions" sounds
like, so both the help text and the rendered header say so.

**A slot.** A write with a ``key:`` scope rewrites the memory that holds
the key in place, so that memory's `actor` is the writer of its present
value and its `created` the first write of the key, which another client
may have made. Read as one write, a slot this actor overwrote inside the
window was reported as written before it, and without a window the removal
took the other client's value too. So a slot is read by its values
(`history.slot_values`), each with its writer and its time, and goes back
to the last one the selection does not cover; only one with no such value
is removed.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime
from typing import TYPE_CHECKING, Any

from .history import SlotValue, slot_values
from .identity import actor_matches
from .lifetimes import key_of
from .models import PATH_TARGET_FIELDS, LinkType, Memory, snippet_for
from .store_returned import out_before
from .standing import (
    bring_back,
    bring_back_undone,
    held_by_removal,
    held_ids,
    held_lines,
    hold_again,
    logged_answer,
    removed_exceptions,
    replaced_here_alone,
)
from .time_utils import isoformat_utc
from .store_schema import MemoryNotFoundError, NotFoundError, NotTombstonedError

if TYPE_CHECKING:
    from collections.abc import Callable

    from .store import Store


@dataclass
class RollbackCandidate:
    """One record the rollback would remove, or, with `back_to`, the slot
    it would put back to a value that stood before this client's.
    `updated` is the record's time as planned, which the apply checks."""

    memory_id: str
    created: str
    scopes: list[str]
    model: str | None
    summary: str
    back_to: Memory | None = None
    updated: datetime | None = None

    def to_dict(self) -> dict[str, Any]:
        out: dict[str, Any] = {
            "memory_id": self.memory_id,
            "created": self.created,
            "scopes": self.scopes,
            "model": self.model,
            "summary": self.summary,
        }
        if self.back_to is not None:
            out["back_to"] = {
                "client": self.back_to.actor.client if self.back_to.actor else None,
                "summary": snippet_for(self.back_to.body, max_chars=100),
            }
        return out


@dataclass
class RollbackAction:
    """A removal actually committed — only populated when the apply
    path ran and was authorised."""

    kind: str  # "tombstoned", or "reverted" for a slot put back
    memory_id: str
    detail: str

    def to_dict(self) -> dict[str, Any]:
        return {
            "kind": self.kind,
            "memory_id": self.memory_id,
            "detail": self.detail,
        }


@dataclass
class RollbackFailure:
    """A removal the apply pass attempted but could not complete.
    Aggregated so a run that hits ten I/O errors surfaces as one
    rollup rather than ten stray warnings."""

    memory_id: str
    reason: str

    def to_dict(self) -> dict[str, Any]:
        return {"memory_id": self.memory_id, "reason": self.reason}


@dataclass
class RollbackReport:
    """What a rollback selected, what it declined, and why.

    The four population counts PARTITION the active set exactly:

        len(candidates) + declined_undeclared
            + other_actor + out_of_window == total_active

    That is an asserted invariant (`assert_reconciles`), not a comment.
    It is affordable here for the same reason 7.14.0's actor slices
    could promise one: a memory carries exactly one actor, so the
    buckets cannot double-count the way a scope pivot does.

    `declined_undeclared` is the load-bearing one. `actor_matches`
    excludes a record with no actor by design — selection is not
    admission — and on a real store that is the overwhelming majority
    (378 of 417 active records when this shipped). A rollback that
    printed a small selection and said nothing about the other 90% would
    let an operator infer the store is mostly one actor's. So the count
    is reported rather than silently omitted, the same rule 7.14.0
    applied to its `undeclared` bucket.
    """

    client: str
    since: str | None
    candidates: list[RollbackCandidate] = field(default_factory=list)
    total_active: int = 0
    declined_undeclared: int = 0
    other_actor: int = 0
    out_of_window: int = 0
    applied: bool = False
    committed: bool = False
    refusal_reason: str | None = None
    actions_taken: list[RollbackAction] = field(default_factory=list)
    failures: list[RollbackFailure] = field(default_factory=list)
    # The standing memories the removed records replaced, back in force
    # and held until a memory_update reads each (ENG-200).
    held: list[str] = field(default_factory=list)

    def assert_reconciles(self) -> None:
        """Raise if the four populations do not sum to the active set.

        Called on every constructed report. A census that cannot
        reconcile against its own total is not evidence of anything,
        and the cheapest moment to find that out is here.
        """
        total = (
            len(self.candidates)
            + self.declined_undeclared
            + self.other_actor
            + self.out_of_window
        )
        if total != self.total_active:
            raise AssertionError(
                f"rollback report does not reconcile: selected "
                f"{len(self.candidates)} + undeclared {self.declined_undeclared} "
                f"+ other-actor {self.other_actor} + out-of-window "
                f"{self.out_of_window} = {total}, but the active set holds "
                f"{self.total_active}"
            )

    def to_dict(self) -> dict[str, Any]:
        return {
            "client": self.client,
            "since": self.since,
            "applied": self.applied,
            "committed": self.committed,
            "refusal_reason": self.refusal_reason,
            "total_active": self.total_active,
            "selected": len(self.candidates),
            "declined_undeclared": self.declined_undeclared,
            "other_actor": self.other_actor,
            "out_of_window": self.out_of_window,
            "candidates": [c.to_dict() for c in self.candidates],
            "actions_taken": [a.to_dict() for a in self.actions_taken],
            "failures": [f.to_dict() for f in self.failures],
            "held": list(self.held),
        }


def tombstone_reason(client: str, since: str | None) -> str:
    """The removal reason a rolled-back record carries.

    Names both the actor and the window, so the rollback is auditable
    from `tombstones list` alone without joining the event log — the
    same house shape 8.x's `consolidate` reasons used (`"<command> <mode>:
    <why>"`). The window is spelled out even when absent, because
    "all time" and "a window the reason forgot to record" must not read
    the same.
    """
    window = f"created since {since}" if since else "all time, no --since window"
    return f"{_reason_start(client)}{window})"


def _reason_start(client: str) -> str:
    return f"rollback --by-actor: written by client={client} ("


def store_slots(store: Store) -> Callable[[Memory], list[SlotValue]]:
    """What `plan_rollback` reads a slot's values with. Only a memory with
    a ``key:`` scope is one, and each costs a scan of the log."""

    def values(memory: Memory) -> list[SlotValue]:
        if key_of(memory.scopes) is None:
            return []
        return slot_values(store, memory.id)

    return values


def plan_rollback(
    memories: list[Memory],
    *,
    client: str,
    since: datetime | None = None,
    slots: Callable[[Memory], list[SlotValue]] | None = None,
) -> RollbackReport:
    """Select the records `client` wrote, and account for every one it
    did not.

    Pure over the memory list: no store, no index, no events. The actor
    is read off the loaded record rather than off the v11 index columns,
    which serve search's prefilter — the same call 7.14.0 made, and for
    the same reason (a report that promises a reconciliation invariant
    cannot draw its halves from two sources that can legitimately
    disagree, and this store has been observed one row out of sync with
    its own index).

    `since` filters `created`, never `updated`, because `actor` and
    `created` are stamped by the same write event. Filtering on
    `updated` would pair a write-time actor with an edit-time
    timestamp. `slots` gives the values a memory has held (`store_slots`);
    one that held several is judged by when each was written.
    """
    candidates: list[RollbackCandidate] = []
    declined_undeclared = 0
    other_actor = 0
    out_of_window = 0

    for memory in memories:
        actor = memory.actor
        # `actor_matches` is the single definition of the actor-
        # selection rule (it is also what search reads); respelling
        # it here is how two surfaces drift into disagreeing about who
        # wrote what. It excludes a record with
        # no actor, which is the case counted separately below.
        if actor is None or actor.client is None:
            declined_undeclared += 1
            continue
        if not actor_matches(actor, client=client, model=None):
            other_actor += 1
            continue
        values = slots(memory) if slots is not None else []
        rewritten = len(values) > 1
        if since is not None and not rewritten and memory.created < since:
            out_of_window += 1
            continue
        kept = [
            value
            for value in values
            if not actor_matches(value.memory.actor, client=client, model=None)
            or (since is not None and value.written < since)
        ]
        if rewritten and kept and kept[-1] is values[-1]:
            out_of_window += 1
            continue
        candidates.append(
            RollbackCandidate(
                memory_id=memory.id,
                created=memory.created.isoformat().replace("+00:00", "Z"),
                scopes=list(memory.scopes),
                model=actor.model,
                summary=snippet_for(memory.body, max_chars=100),
                back_to=kept[-1].memory if rewritten and kept else None,
                updated=memory.updated,
            )
        )

    candidates.sort(key=lambda c: (c.created, c.memory_id))
    report = RollbackReport(
        client=client,
        since=since.isoformat().replace("+00:00", "Z") if since else None,
        candidates=candidates,
        total_active=len(memories),
        declined_undeclared=declined_undeclared,
        other_actor=other_actor,
        out_of_window=out_of_window,
    )
    report.assert_reconciles()
    return report


def apply_rollback(
    store: Store,
    report: RollbackReport,
    *,
    session_id: str | None = None,
) -> RollbackReport:
    """Commit the planned removals as tombstones.

    Mutates and returns the same report. No event is recorded: a
    tombstone leaves the active set, and `Store.tombstone` already
    captures the reason and the session on the tombstone, which is what
    `tombstones list` reads. That mirrors 8.x's `consolidate` posture
    exactly — its dedup pass recorded `consolidate_update` for the
    keeper it rewrote and recorded nothing for the record it removed.

    One failure never aborts the pass; each is collected so a partial
    run reports precisely which records did not move.
    """
    dropped: dict[str, list[str]] = {}
    for candidate in report.candidates:
        reason = tombstone_reason(report.client, report.since)
        if candidate.back_to is not None:
            try:
                dropped[candidate.memory_id] = _put_back(store, candidate, session_id)
            except Exception as exc:  # noqa: BLE001 — never break the pass
                report.failures.append(
                    RollbackFailure(memory_id=candidate.memory_id, reason=str(exc))
                )
                continue
            report.actions_taken.append(
                RollbackAction(
                    kind="reverted", memory_id=candidate.memory_id, detail=reason
                )
            )
            continue
        try:
            store.tombstone(
                candidate.memory_id,
                reason=reason,
                session=session_id,
            )
        except Exception as exc:  # noqa: BLE001 — never break the pass
            report.failures.append(
                RollbackFailure(memory_id=candidate.memory_id, reason=str(exc))
            )
            continue
        report.actions_taken.append(
            RollbackAction(
                kind="tombstoned",
                memory_id=candidate.memory_id,
                detail=reason,
            )
        )
    report.committed = True
    undone = [a.memory_id for a in report.actions_taken if a.kind == "tombstoned"]
    # Each removal is committed by itself, and what it uncovered stays out
    # of force until this call. A run that was stopped never made it, and
    # its records are gone from this one's candidates.
    gone = [*_left_by_stopped_runs(store, report.client), *undone]
    bring_back_undone(store, gone, dropped)
    writes = {*gone, *dropped}
    removed_exceptions(store, gone)
    for slot, targets in dropped.items():
        marks = store.returned_rows(targets) if targets else {}
        for target in (i for i, row in marks.items() if row["via"] == slot):
            # The slot is active: only what is gone keeps a record out.
            if (via := out_before(store, target, writes)) is None:
                bring_back(store, [target])
            else:
                store.mark_returned(target, via=via, anew=True)
        hold_again(store, slot, replaced_here_alone(store, slot, targets))
    let_go = list(dict.fromkeys(i for targets in dropped.values() for i in targets))
    held = held_ids(store, let_go) if let_go else set()
    report.held = [
        *held_by_removal(store, undone),
        *(i for i in let_go if i in held),
    ]
    return report


def _put_back(
    store: Store, candidate: RollbackCandidate, session_id: str | None
) -> list[str]:
    """Put a slot back to `candidate.back_to`, with the standing answer that
    value had; return the memories only the value taken away replaced. What
    was verified of the old value may have changed since, so its stamps are
    not brought back. Raises when the memory changed after it was planned."""
    old = candidate.back_to
    assert old is not None and candidate.updated is not None
    current = store.load_one(candidate.memory_id)
    kept = {link.target_id for link in old.links if link.type == LinkType.SUPERSEDES}
    store.update(
        old.model_copy(
            update={
                "updated": candidate.updated,
                "last_verified_at": None,
                "verified_head": None,
                "verified_paths": [],
                "verified_commits": [],
                "verified_versions": [],
                "verified_absent_paths": [],
                **dict.fromkeys(PATH_TARGET_FIELDS),
            }
        ),
        session=session_id,
        standing=logged_answer(store, old),
    )
    return [
        link.target_id
        for link in current.links
        if link.type == LinkType.SUPERSEDES and link.target_id not in kept
    ]


def _left_by_stopped_runs(store: Store, client: str) -> list[str]:
    """The records earlier rollbacks of `client` removed whose uncovered
    facts are still marked as returned. A finished run left some too, which
    `bring_back_undone` decides as it did then."""
    ours = _reason_start(client)
    left: list[str] = []
    for via in dict.fromkeys(row["via"] for row in store.returned_rows().values()):
        try:
            reason = store.get_tombstone(via).removed_reason
        except (NotFoundError, MemoryNotFoundError, NotTombstonedError):
            continue
        if (reason or "").startswith(ours):
            left.append(via)
    return left


def render_text(report: RollbackReport) -> str:
    """Human-readable rollback report. Pairs with `render_json`."""
    lines: list[str] = []
    title = f"Rollback report — client={report.client}"
    if report.committed:
        title += " (APPLIED)"
    elif report.applied:
        title += " (refused)"
    else:
        title += " (dry-run)"
    lines.append(title)
    lines.append("=" * len(title))
    lines.append("")

    window = report.since or "all time (no --since window)"
    lines.append(f"Window: {window}")
    # State the sense of "contribution" in the output itself, not only
    # in --help. An operator reading a rollback report is exactly the
    # person who must not believe they rolled back an agent's INFLUENCE
    # when they rolled back its AUTHORSHIP.
    lines.append(
        "Selects records this client WROTE. The actor is stamped at "
        "write time and an edit does not restamp it, so a record it wrote "
        "and another client later edited is included, and a record it only "
        "edited is not. The value of a key: scope goes back to the last one "
        "that stands outside the selection, where there is one."
    )
    lines.append("")

    lines.append(f"Selected for removal ({len(report.candidates)})")
    if report.candidates:
        for c in report.candidates:
            model = f", model={c.model}" if c.model else ""
            lines.append(f"  {c.memory_id}  ({c.created}{model})")
            lines.append(f"    scopes: {', '.join(c.scopes)}")
            lines.append(f"    {c.summary}")
            if c.back_to is not None:
                writer = c.back_to.actor.client if c.back_to.actor else None
                lines.append(
                    f"    goes back to the value of {writer or 'an undeclared client'}, "
                    f"{isoformat_utc(c.back_to.updated)}: "
                    f"{snippet_for(c.back_to.body, max_chars=100)}"
                )
    else:
        lines.append("  (none)")
    lines.append("")

    lines.append(f"Not considered ({report.total_active} active records in total)")
    lines.append(
        f"  {report.declined_undeclared} declared no client at all "
        f"— excluded, not assumed to be someone else's"
    )
    lines.append(f"  {report.other_actor} written by another client")
    lines.append(f"  {report.out_of_window} written by this client before the window")
    lines.append("")

    if report.failures:
        lines.append(f"Failures ({len(report.failures)})")
        for f in report.failures:
            lines.append(f"  {f.memory_id}: {f.reason}")
        lines.append("")

    if report.committed:
        removed = [a for a in report.actions_taken if a.kind == "tombstoned"]
        lines.append(
            f"Removed {len(removed)} record(s). Restore any of "
            f"them with `bettermemory tombstones restore <ID>`."
        )
        back = len(report.actions_taken) - len(removed)
        if back:
            lines.append(
                f"Put {back} value(s) back to the one before. `bettermemory "
                f"memory history <ID> --diff` shows what was there."
            )
    elif report.refusal_reason:
        lines.append(f"NOTHING WAS REMOVED: {report.refusal_reason}")
    else:
        lines.append(
            "Dry run — nothing was removed. Re-run with --apply --yes to commit."
        )
    lines.extend(held_lines(report.held))
    return "\n".join(lines) + "\n"


def render_json(report: RollbackReport) -> str:
    import json

    return json.dumps(report.to_dict(), separators=(",", ":")) + "\n"
