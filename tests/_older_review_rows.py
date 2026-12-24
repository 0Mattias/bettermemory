"""Review rows as the builds before the one-call write left them.

Those builds answered a first `memory_write` with a page of related
records, or with a roster of the standing ones, and decided the write on a
later call, so their logs hold what this build no longer writes:
`review_issued` rows with ``pre_answered`` false, a page size, a parent or
a roster, chains no call answered, and a `write` row that carries the
review_id of a page issued earlier. `bettermemory eval`, `bettermemory
review samples` and the benches still read such logs.

`page` records an issued row with the fields those builds gave it. `answer`
is the call that decided the write: the handler decides it and records its
`write` row, filed under the page's review_id.
"""

from __future__ import annotations

import contextlib
from collections.abc import Iterator, Sequence
from typing import Any

import pytest

from bettermemory import identity, review
from bettermemory.handlers import write as write_handler

from ._review_rows import Harness

#: The size a page is recorded with where a test does not say.
PAGE_CHARS = 1_800


def page(
    h: Harness,
    related: Sequence[str] = (),
    *,
    parent: str | None = None,
    roster: Sequence[str] | None = None,
    response_chars: int = PAGE_CHARS,
    door: str | None = None,
    record: str | None = None,
) -> str:
    """Record the `review_issued` row of a page that showed `related`, under
    the client and model the harness declares now; return its review_id.
    `parent` is the root of the chain a follow-up belongs to, `roster` the
    ids a roster page listed, `door` and `record` an update's."""
    identity.bind(None)
    actor = identity.current_actor()
    # Minted where the write handler mints its own, so a test's clock
    # (`install_clock`) dates the id as it dates the row.
    review_id = str(getattr(write_handler, "generate_ulid")())
    fields: dict[str, Any] = {
        "review_id": review_id,
        "related": list(related),
        "client": (actor.client if actor else None) or review.UNDECLARED,
        "model": (actor.model if actor else None) or review.UNDECLARED,
        "pre_answered": False,
        "parent_review_id": parent,
        "response_chars": response_chars,
    }
    if roster is not None:
        fields["roster"] = list(roster)
    if door is not None:
        fields["door"] = door
        fields["record"] = record
    h.recorder.record(review.REVIEW_ISSUED, **fields)
    return review_id


@contextlib.contextmanager
def filed_under(monkeypatch: pytest.MonkeyPatch, review_id: str) -> Iterator[None]:
    """Within the block a write is filed under the page `review_id`: its
    `write` row carries that id and no row is issued for the call."""
    with monkeypatch.context() as patched:
        patched.setattr(write_handler, "_decided_review_id", lambda *a, **k: review_id)
        yield


async def answer(
    h: Harness,
    monkeypatch: pytest.MonkeyPatch,
    review_id: str,
    content: str,
    *,
    labels: dict[str, str] | None = None,
    unsafe: float = 0.0,
    secret: float = 0.0,
    standing: float = 0.0,
    said: str | None = None,
    **kwargs: Any,
) -> dict[str, Any]:
    """Decide `content` with these answers on the page `review_id`
    (`filed_under`)."""
    answers: dict[str, Any] = {
        "relation": dict(labels or {}),
        "unsafe": unsafe,
        "secret": secret,
        "standing": standing,
    }
    if said is not None:
        answers["said"] = said
    with filed_under(monkeypatch, review_id):
        return await h.write(content, review=answers, **kwargs)
