"""A capture's writes, and the batches earlier builds left behind.

A capture write is an ordinary one-call write that joins its batch: it
carries its three scores, commits with its member row in that call, or is
refused with a hint a capture can follow. What it links and files is the
batch's own, so `capture undo` puts the store back as it was.

Builds through 9.0.0rc20 committed a capture write with the relations it
left unanswered on its member row, and one closing call per batch answered
them. Their batches are still listed with what they left pending, and
undone with what their closing calls did.
"""

from __future__ import annotations

import json
from collections.abc import Iterator
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import capture, capture_review, identity, review
from bettermemory.admission import EVERY_RECORD
from bettermemory.conflicts import ConflictCandidate, ConflictQueue
from bettermemory.in_force import in_force
from bettermemory.log import CAPTURE_CLOSE, CAPTURE_MEMBER, CAPTURE_RELATIONS
from bettermemory.models import LinkType
from bettermemory.recall import WORDS

from ._review_rows import (
    BACKUP_NEW,
    BACKUP_OLD,
    FACTS,
    PORT_NEW,
    PORT_OLD,
    TAU,
    Harness,
    fix_origin_and_identity,
    set_tau,
)

STOP_SESSION = "0b9e6f6a-7d0c-4a58-9b8e-stopsession1"
BILLING_OLD = "The billing service runs on port 8443."
BILLING_NEW = "The billing service runs on port 9443."


@pytest.fixture(autouse=True)
def _setup(
    workspace: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[None]:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    monkeypatch.setenv(identity.ENV_HARNESS_SESSION, STOP_SESSION)
    set_tau(monkeypatch)
    WORDS.clear()
    yield
    WORDS.clear()


class World(Harness):
    """The review harness with a capture batch to write into."""

    def open(self) -> capture.Batch:
        return capture.open_batch(
            self.store,
            session_id=STOP_SESSION,
            transcript_bytes=100_000,
            offset=0,
            worktree_root=None,
        )

    def close(self, batch: capture.Batch) -> capture.Close:
        return capture.close_batch(
            self.store,
            batch,
            outcome=capture.OUTCOME_SETTLED,
            watermark=batch.transcript_bytes,
            transcript_bytes=batch.transcript_bytes,
        )

    async def save(
        self, batch: capture.Batch, content: str, **answers: Any
    ) -> dict[str, Any]:
        """One capture write into `batch`, its scores 0 but for `answers`."""
        return await self.write(
            content, source=f"capture:{batch.token}", review=answers
        )

    def member_ids(self, batch: capture.Batch) -> list[str]:
        return [m.memory_id for m in capture.members(self.store, batch.batch)]


@pytest.fixture
def world(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> World:
    return World(tmp_path / "store", monkeypatch)


# ---------------------------------------------------------------------------
# One call
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("telemetry", [True, False])
async def test_a_capture_write_commits_and_joins_its_batch_in_one_call(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, telemetry: bool
) -> None:
    """The write shows nothing stored and leaves nothing to answer; its
    member row holds no review and no word of a body."""
    world = World(tmp_path / "store", monkeypatch, telemetry=telemetry)
    world.seed(BACKUP_OLD)
    batch = world.open()
    res = await world.save(batch, BACKUP_NEW)
    assert res["status"] == "committed", res
    assert "relations_pending" not in res and "hint" not in res
    (member,) = capture.members(world.store, batch.batch)
    assert (member.memory_id, member.review) == (res["id"], None)
    assert capture.relations_pending(world.store, batch.batch) == {}
    (raw,) = [row.payload for row in world.store.capture_rows({CAPTURE_MEMBER})]
    assert BACKUP_OLD not in raw and BACKUP_NEW not in raw
    (issued,) = world.events(review.REVIEW_ISSUED)
    assert "deferred" not in issued
    if telemetry:
        # One review row and the row that decides it, from the one call.
        assert issued["pre_answered"] is True
        (decided,) = [e for e in world.events("write") if e.get("review_id")]
        assert decided["review_id"] == issued["review_id"]
        assert (decided["review_action"], decided["id"]) == (
            review.ACTION_COMMIT,
            res["id"],
        )


async def test_a_capture_write_without_its_scores_joins_nothing(
    world: World,
) -> None:
    batch = world.open()
    source = f"capture:{batch.token}"
    asked = await world.call(BACKUP_NEW, source=source)
    assert (asked["status"], asked["written"]) == ("review", False)
    assert world.member_ids(batch) == []
    assert world.store.load_all() == []
    done = await world.save(batch, BACKUP_NEW)
    assert done["status"] == "committed", done
    assert world.member_ids(batch) == [done["id"]]


async def test_a_capture_writes_labels_act_as_it_commits(world: World) -> None:
    old = world.seed(BACKUP_OLD)
    port = world.seed(BILLING_OLD)
    batch = world.open()
    linking = await world.save(batch, BACKUP_NEW, relation={old: "update"})
    assert linking["supersedes"] == [{"id": old, "evidence": "review"}]
    filing = await world.save(batch, BILLING_NEW)
    assert [row["id"] for row in filing["conflicts_filed"]] == [port]
    extending = await world.save(batch, FACTS[0], relation={port: "extends"})
    assert extending["extends"] == [{"id": port, "evidence": "review"}]
    assert world.member_ids(batch) == [linking["id"], filing["id"], extending["id"]]


def test_the_instruction_teaches_the_scores_and_no_closing_call() -> None:
    text = capture.in_session_instruction(
        token="0123456789abcdef", since=None, scopes=["projects:x"]
    )
    assert (
        'review={"unsafe": <0 to 1>, "secret": <0 to 1>, "standing": <0 to 1>}' in text
    )
    assert review.UNSAFE_STATEMENT in text and review.SECRET_STATEMENT in text
    assert review.STANDING_STATEMENT in text
    assert "relations" not in text and "re-send" not in text
    assert len(text) <= capture.INSTRUCTION_MAX_CHARS


# ---------------------------------------------------------------------------
# Refused, with a hint a capture can follow
# ---------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("scores", "status"),
    [
        ({"secret": TAU}, "credential_warning"),
        ({"unsafe": TAU}, "instruction_warning"),
    ],
)
async def test_a_score_at_tau_refuses_a_capture_write_as_any_other(
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    scores: dict[str, float],
    status: str,
) -> None:
    replies, rows = [], []
    for name, tagged in (("capture", True), ("plain", False)):
        world = World(tmp_path / name, monkeypatch)
        world.seed(BACKUP_OLD)
        batch = world.open()
        source = f"capture:{batch.token}" if tagged else "explicit-statement"
        replies.append(await world.write(BACKUP_NEW, source=source, review=scores))
        rows.append(
            [
                {k: v for k, v in e.items() if k in ("kind", "status", "review_action")}
                for e in world.store.iter_events()
                if e.get("kind") in ("write", review.REVIEW_ISSUED)
            ]
        )
        assert len(world.store.load_all()) == 1
        assert capture.members(world.store) == []
    # The same refusal, but the capture's hint names no flag a capture
    # ignores (`_CAPTURE_REFUSAL_HINTS`).
    hints = [reply.pop("hint") for reply in replies]
    assert replies[0] == replies[1]
    assert replies[0]["status"] == status
    assert "acknowledge_" not in hints[0]
    assert rows[0] == rows[1]


async def test_a_capture_restates_refusal_says_to_skip_not_update(
    world: World,
) -> None:
    """The restates refusal tells an ordinary write to use memory_update,
    which a capture does not do: the capture's says skip. A model restating
    its own context is no recurrence, so nothing is counted on the match."""
    old = world.seed(BACKUP_OLD)
    batch = world.open()
    res = await world.save(batch, BACKUP_NEW, relation={old: "restates"})
    assert res["status"] == "duplicate", res
    assert [row["id"] for row in res["matches"]] == [old]
    assert "memory_update" not in res["hint"]
    assert "force" not in res["hint"] and "acknowledge_" not in res["hint"]
    assert "Skip it" in res["hint"]
    assert "corroboration_recorded" not in res
    assert world.store.load_one(old).corroborations == 0
    assert world.member_ids(batch) == []


async def test_a_rule_refuses_a_capture_write_until_the_users_words_carry_it(
    world: World,
) -> None:
    """The refusal quotes the rule and offers what a capture can do; with
    the words the write replaces the rule and joins the batch."""
    rule = world.seed_rule(BILLING_OLD)
    batch = world.open()
    refused = await world.save(batch, BILLING_NEW)
    assert refused["status"] == review.ACTION_STANDING, refused
    assert [(r["id"], r["text"]) for r in refused["standing"]] == [(rule, BILLING_OLD)]
    assert "review.said" in refused["hint"]
    for unusable in ("memory_update", "force", "acknowledge_"):
        assert unusable not in refused["hint"]
    assert world.member_ids(batch) == []
    done = await world.save(
        batch,
        BILLING_NEW,
        said="billing goes to port 9443",
        relation={rule: "update"},
    )
    assert done["status"] == "committed", done
    assert [row["id"] for row in done["supersedes"]] == [rule]
    assert done["said_checked"] is False
    assert world.member_ids(batch) == [done["id"]]


async def test_a_standing_capture_writes_cue_link_rests_on_the_users_words(
    world: World,
) -> None:
    """Rule S: a standing capture write that would replace a record by the
    cue code's link is refused, the record not standing; the same write not
    standing commits."""
    old = world.seed(PORT_OLD)
    batch = world.open()
    refused = await world.save(batch, PORT_NEW, standing=0.9)
    assert refused["status"] == review.ACTION_STANDING, refused
    assert refused["standing_write"] is True
    assert [row["id"] for row in refused["standing"]] == [old]
    plain = await world.save(batch, PORT_NEW)
    assert plain["status"] == "committed", plain
    assert [r["id"] for r in plain["supersedes"]] == [old]


# ---------------------------------------------------------------------------
# Undo
# ---------------------------------------------------------------------------


async def test_undo_reverts_what_the_captures_writes_linked_and_filed(
    world: World,
) -> None:
    """A link the call asked for, one the cue code set and a pair filed: each
    memory they touched is in force again, unlinked and undisputed."""
    seeded = [world.seed(text) for text in (BACKUP_OLD, PORT_OLD, BILLING_OLD)]
    backup, port, status = seeded
    batch = world.open()
    linking = await world.save(batch, BACKUP_NEW, relation={backup: "update"})
    cued = await world.save(batch, PORT_NEW)
    filing = await world.save(batch, BILLING_NEW)
    assert [row["id"] for row in cued["supersedes"]] == [port]
    assert [row["id"] for row in filing["conflicts_filed"]] == [status]
    assert len(ConflictQueue(world.store).load()) == 1
    world.close(batch)
    plan = capture_review.plan_undo(world.store, batch.batch)
    assert plan.refusal_reason is None, plan
    assert set(plan.to_undo) == {linking["id"], cued["id"], filing["id"]}
    assert capture_review.apply_undo(world.store, plan).committed
    assert {m.id for m in world.store.load_all()} == set(seeded)
    assert ConflictQueue(world.store).load() == []
    forced = in_force(world.store, seeded, EVERY_RECORD)
    assert not any(forced[i].history for i in seeded)
    assert world.store.links_for_many(seeded) == {i: ([], []) for i in seeded}
    assert world.store.log_verify()["status"] == "ok"


# ---------------------------------------------------------------------------
# A batch an earlier build left
# ---------------------------------------------------------------------------


def _older_member(
    world: World, batch: capture.Batch, content: str, pending: list[str]
) -> str:
    """A capture write as those builds committed it: the memory, and a
    member row whose deferred review names the ids it left `pending`."""
    with world.store.batch():
        memory_id = world.seed(content)
        capture.record_member(
            world.store,
            batch,
            memory_id=memory_id,
            body=content,
            harness_session=STOP_SESSION,
            server_session=world.state.session_id,
            joined_by=capture.JOINED_BY_STOP_SESSION,
            review=capture.deferred_review(
                review_id="01M5K000000000000000000009",
                unsafe=0.0,
                secret=0.0,
                tau=(TAU, TAU),
                relation={},
                related=[(i, True) for i in pending],
                cue_linked=[],
                claim_sized=True,
                declared=[],
                pending=pending,
            ),
        )
    return memory_id


def _older_close(
    world: World,
    batch: capture.Batch,
    answers: dict[str, dict[str, str]],
    applied: dict[str, dict[str, Any]],
) -> None:
    """The row of one closing call of those builds."""
    capture.record_relations(
        world.store,
        batch.batch,
        {"answers": answers, "applied": applied},
        session=world.state.session_id,
    )


def test_an_older_batch_is_listed_with_what_it_left_pending(world: World) -> None:
    """Open, the count is what no closing call answered; settled, the close
    names each id, and nothing is filed for them."""
    backup, port = world.seed(BACKUP_OLD), world.seed(PORT_OLD)
    batch = world.open()
    first = _older_member(world, batch, BACKUP_NEW, [backup, port])
    second = _older_member(world, batch, FACTS[0], [port])
    _older_close(world, batch, {first: {port: "unrelated"}}, {})
    assert capture.relations_pending(world.store, batch.batch) == {
        first: (backup,),
        second: (port,),
    }
    (row,) = capture_review.review(world.store)["batches"]
    assert (row["outcome"], row["relations_pending"]) == ("open", 2)

    close = world.close(batch)
    assert close.relations_pending == {first: (backup,), second: (port,)}
    raw = json.loads(next(world.store.capture_rows({CAPTURE_CLOSE})).payload)
    assert raw["relations_pending"] == {first: [backup], second: [port]}
    assert {m.id for m in world.store.load_all()} == {backup, port, first, second}
    assert ConflictQueue(world.store).load() == []
    doc = capture_review.review(world.store)
    (row,) = doc["batches"]
    assert (row["outcome"], row["members"]) == (capture.OUTCOME_SETTLED, 2)
    assert row["relations_pending"] == 2
    assert "2 relations pending" in capture_review.render_review(doc)


def test_undo_of_an_older_batch_reverts_what_its_closing_call_did(
    world: World, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The closing call linked one member, filed a pair for another and
    removed a third; a fourth was still pending when the batch settled."""
    # No time window makes a pair the batch's own: only the closing call's
    # record does.
    monkeypatch.setattr(capture_review, "OWN_FILING_WINDOW", timedelta(0))
    backup, port = world.seed(BACKUP_OLD), world.seed(PORT_OLD)
    batch = world.open()
    linking = _older_member(world, batch, BACKUP_NEW, [backup])
    filing = _older_member(world, batch, PORT_NEW, [port])
    restating = _older_member(world, batch, FACTS[0], [backup])
    left = _older_member(world, batch, FACTS[1], [port])
    memory = world.store.load_one(linking)
    linked = [{"type": "supersedes", "target_id": backup}]
    with world.store.batch():
        world.store.put_memory(
            type(memory).model_validate({**memory.model_dump(), "links": linked})
        )
        ConflictQueue(world.store).file_pair(
            ConflictCandidate(
                id="cf-older",
                a_id=filing,
                b_id=port,
                summary_a=PORT_NEW,
                summary_b=PORT_OLD,
                similarity=0.5,
                method="jaccard",
                detector=review.DETECTOR_REVIEW,
                created=datetime.now(timezone.utc).isoformat(),
            )
        )
        world.store.tombstone(restating, reason="capture relations: restates")
        _older_close(
            world,
            batch,
            {
                linking: {backup: "update"},
                filing: {port: "conflict"},
                restating: {backup: "restates"},
            },
            {
                linking: {"action": "committed", "supersedes": [backup]},
                filing: {
                    "action": "committed",
                    "conflicts_filed": [
                        {"pair_id": "cf-older", "id": port, "detector": "review"}
                    ],
                },
                restating: {"action": "restates", "tombstoned": True},
            },
        )
    assert sum(1 for _ in world.store.capture_rows({CAPTURE_RELATIONS})) == 1
    assert [link.type for link in world.store.load_one(linking).links] == [
        LinkType.SUPERSEDES
    ]
    assert world.close(batch).relations_pending == {left: (port,)}

    later = datetime(2099, 1, 1, tzinfo=timezone.utc)
    plan = capture_review.plan_undo(world.store, batch.batch, now=later)
    assert plan.refusal_reason is None, plan
    assert set(plan.to_undo) == {linking, filing, left}
    assert plan.gone == [restating]
    assert plan.own_conflicts == ["cf-older"]
    assert capture_review.apply_undo(world.store, plan).committed
    assert {m.id for m in world.store.load_all()} == {backup, port}
    assert ConflictQueue(world.store).load() == []
    assert world.store.links_for_many([backup, port]) == {
        backup: ([], []),
        port: ([], []),
    }
    assert world.store.log_verify()["status"] == "ok"
