"""Cases for the `hunch` category where the reference reads it by itself.

The native build reads them in
``native/crates/bettermemory-core/tests/golden_hunch.rs``. The header pins
`models.Category`'s values in declaration order. A row is ``hit``:
``ResponseBuilder.render_hit(a)``; ``r`` is the hit's pairs in order. The
rows hold `str`, `None`, `bool` and `int` values only.

`standing.is_standing`'s cases for a hunch are `standing.jsonl`'s. No row
depends on the platform or the Python release.
"""

from __future__ import annotations

from typing import Any

from bettermemory._response import ResponseBuilder
from bettermemory.models import Category

from ._common import jsonl

_HIT = {
    "id": "a",
    "snippet": "s",
    "relevance": "high",
    "staleness_verdict": "fresh",
    "provenance": "local",
}


def _hit(extra: dict[str, Any]) -> dict[str, Any]:
    row = {**_HIT, **extra}
    builder = ResponseBuilder.__new__(ResponseBuilder)
    return {
        "k": "hit",
        "a": row,
        "r": [[key, value] for key, value in builder.render_hit(row).items()],
    }


def _cases() -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    # The hit names the category of a hunch alone, after `held` and before
    # the body.
    for extra in (
        {"category": "hunch"},
        {"category": "fact"},
        {"category": "ambient"},
        {"category": "user-inference"},
        {"category": None},
        {"category": "Hunch"},
        {"category": "hunch "},
        {"category": ""},
        {"category": 3},
        {"category": True},
        {},
        {"category": "hunch", "held": True, "body": "b", "use_token": "t"},
        {"category": "hunch", "provenance": "synced", "held": False},
        {"category": "hunch", "trust_unavailable": True, "use_token": "t"},
    ):
        out.append(_hit(extra))
    return out


def generate() -> dict[str, bytes]:
    cases = _cases()
    header = {
        "k": "header",
        "cases": len(cases),
        "categories": [c.value for c in Category],
    }
    return {"hunch.jsonl": jsonl([header, *cases])}
