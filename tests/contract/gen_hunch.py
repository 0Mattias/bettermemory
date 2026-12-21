"""Cases for the `hunch` category where the reference reads it by itself.

The native build reads them in
``native/crates/bettermemory-core/tests/golden_hunch.rs``. The header pins
`models.Category`'s values in declaration order and
`models.HUNCH_FADE_DAYS`. A row is one of:

- ``faded``: ``models.hunch_faded(c, u, n)`` for the category ``c`` (null
  for none), `datetime.fromisoformat` of ``u`` and of ``n``; ``r`` is the
  answer, or ``{"e": <class>}`` where the subtraction raises.
- ``hit``: ``ResponseBuilder.render_hit(a)``; ``r`` is the hit's pairs in
  order. The rows hold `str`, `None`, `bool` and `int` values only.

`standing.is_standing`'s cases for a hunch are `standing.jsonl`'s. No row
depends on the platform or the Python release.
"""

from __future__ import annotations

from datetime import datetime
from typing import Any

from bettermemory._response import ResponseBuilder
from bettermemory.models import HUNCH_FADE_DAYS, Category, hunch_faded

from ._common import jsonl

# A record last changed here, and the instant thirty days on.
_AT = "2026-01-02T03:04:05+00:00"
_HORIZON = "2026-02-01T03:04:05+00:00"

_HIT = {
    "id": "a",
    "snippet": "s",
    "relevance": "high",
    "staleness_verdict": "fresh",
    "provenance": "local",
}


def _faded(c: str | None, u: str, n: str) -> dict[str, Any]:
    category = None if c is None else Category(c)
    try:
        r: Any = hunch_faded(
            category, datetime.fromisoformat(u), datetime.fromisoformat(n)
        )
    except TypeError as exc:
        r = {"e": type(exc).__name__}
    return {"k": "faded", "c": c, "u": u, "n": n, "r": r}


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
    for now in (
        # At its last change, at the horizon, and one microsecond past it.
        _AT,
        _HORIZON,
        "2026-02-01T03:04:05.000001+00:00",
        "2026-02-01T03:04:04.999999+00:00",
        "2027-01-02T03:04:05+00:00",
        # Before its last change: a negative difference.
        "2025-01-02T03:04:05+00:00",
        # The instants are compared, whatever offset spells them.
        "2026-02-01T05:04:05+02:00",
        "2026-02-01T05:04:05.000001+02:00",
        "2026-01-31T19:34:05.000001-07:30",
        # A naive `now` beside the aware `updated`.
        "2026-02-01T03:04:05.000001",
    ):
        out.append(_faded("hunch", _AT, now))
    # Two naive values subtract by their wall clocks; an aware `now` beside
    # a naive `updated` raises as the reverse does.
    naive = "2026-01-02T03:04:05"
    for now in (
        "2026-02-01T03:04:05",
        "2026-02-01T03:04:05.000001",
        "2026-02-01T03:04:05.000001+00:00",
    ):
        out.append(_faded("hunch", naive, now))
    # No other category fades, and its dates are not read: a mix of naive
    # and aware is no error.
    for c in (None, "fact", "user-inference", "ambient"):
        out.append(_faded(c, _AT, "2036-01-02T03:04:05+00:00"))
        out.append(_faded(c, _AT, "2036-01-02T03:04:05"))
        out.append(_faded(c, naive, "2036-01-02T03:04:05+00:00"))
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
        "days": HUNCH_FADE_DAYS,
    }
    return {"hunch.jsonl": jsonl([header, *cases])}
