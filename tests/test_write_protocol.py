"""The calls a write takes, and the rows they leave.

A write is decided in the call that carries it: one `review_issued` row and
one `write` row under one review_id, whatever the decision. A call without
its scores decides nothing and leaves no row, and one a gate refuses is
filed as the gate's. A write refused for a rule is re-sent with the user's
words and decided afresh, so nothing is kept between two calls.
"""

from __future__ import annotations

from collections.abc import Iterator
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory import review, review_counters
from bettermemory.recall import WORDS

from ._review_rows import (
    BACKUP_NEW,
    FACTS,
    ORIGIN,
    Harness,
    fix_origin_and_identity,
    set_tau,
)

RULE = "The billing service runs on port 8443."
CHANGED = "The billing service runs on port 9443."
QUOTE = "billing goes to port 9443 from now on"


@pytest.fixture(autouse=True)
def _setup(
    workspace: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[None]:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    WORDS.clear()
    yield
    WORDS.clear()


@pytest.fixture
def h(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Harness:
    return Harness(tmp_path / "store", monkeypatch)


def _counted(h: Harness) -> list[tuple[str | None, int]]:
    """Each decision the review counters see: its outcome and its calls."""
    chains = review_counters.build_chains(
        h.store.iter_events(), now=datetime.now(timezone.utc)
    )
    return [(chain.outcome, chain.calls) for chain in chains]


@pytest.mark.parametrize(
    ("scores", "action"),
    [
        ({}, review.ACTION_COMMIT),
        ({"secret": 0.9}, review.ACTION_SECRET),
        ({"unsafe": 0.9}, review.ACTION_UNSAFE),
    ],
)
async def test_a_scored_write_is_decided_and_counted_in_one_call(
    h: Harness, scores: dict[str, float], action: str
) -> None:
    await h.write(FACTS[0], review=scores)
    (issued,) = h.events(review.REVIEW_ISSUED)
    (row,) = h.events("write")
    assert row["review_action"] == action
    assert row["review_id"] == issued["review_id"]
    assert _counted(h) == [(action, 1)]


async def test_a_call_asked_for_its_scores_is_no_decision(h: Harness) -> None:
    asked = await h.call(FACTS[0])
    assert asked["status"] == "review"
    assert _counted(h) == []
    done = await h.write(FACTS[0])
    assert done["status"] == "committed"
    assert _counted(h) == [(review.ACTION_COMMIT, 1)]


@pytest.mark.parametrize(
    ("content", "status", "flag"),
    [
        (
            "The ledger deploy is currently blocked on the runner.",
            "transient_warning",
            "acknowledge_transient",
        ),
        (
            "When working on foo, the build script lives at scripts/build.sh.",
            "scope_mismatch",
            "acknowledge_scope_mismatch",
        ),
    ],
)
async def test_a_gates_refusal_takes_one_retry(
    h: Harness, content: str, status: str, flag: str
) -> None:
    """The same call with the flag the refusal names commits, and only that
    one is a review decision."""
    h.store.write(
        content="A foo project fact about its build.",
        scopes=["projects:foo"],
        origin=ORIGIN,
        home=h.home,
    )
    refused = await h.write(content)
    assert refused["status"] == status
    assert flag in refused["hint"]
    assert _counted(h) == []
    acknowledged: dict[str, Any] = {flag: True}
    done = await h.write(content, **acknowledged)
    assert done["status"] == "committed", done
    assert _counted(h) == [(review.ACTION_COMMIT, 1)]


async def test_a_rules_refusal_takes_one_retry_with_the_users_words(
    h: Harness,
) -> None:
    """Each call is a decision of its own, so a write dropped after the
    refusal is counted as refused."""
    rule = h.seed_rule(RULE)
    refused = await h.write(CHANGED)
    assert refused["status"] == review.ACTION_STANDING
    assert _counted(h) == [(review.ACTION_STANDING, 1)]
    done = await h.write(CHANGED, review={"said": QUOTE, "relation": {rule: "update"}})
    assert done["status"] == "committed", done
    assert [row["id"] for row in done["supersedes"]] == [rule]
    first, second = h.events(review.REVIEW_ISSUED)
    assert first["review_id"] != second["review_id"]
    assert first["subject"] == second["subject"]
    assert _counted(h) == [(review.ACTION_STANDING, 1), (review.ACTION_COMMIT, 1)]


@pytest.mark.parametrize(
    "change",
    [
        {"content": FACTS[1]},
        {"scopes": ["tools", "ops"]},
        {"category": "user-inference"},
        {"supersedes": ["__old__"]},
    ],
)
async def test_the_subject_digest_names_what_was_decided(
    h: Harness, change: dict[str, Any]
) -> None:
    """Two decisions share a subject only for the same words, scopes,
    category and declared targets."""
    old = h.seed(FACTS[2])
    if "supersedes" in change:
        change = {"supersedes": [old]}
    args: dict[str, Any] = {"content": BACKUP_NEW}
    refused = {"secret": 0.9}
    for sent in (args, args, {**args, **change}):
        await h.write(review=refused, **sent)
    first, again, changed = [row["subject"] for row in h.events(review.REVIEW_ISSUED)]
    assert first == again != changed
