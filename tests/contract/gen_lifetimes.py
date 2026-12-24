"""Cases for `lifetimes.py`'s decision over one record.

The native build reads them in
``native/crates/bettermemory-core/tests/golden_lifetimes.rs``. The header
pins the day counts and the key scope's prefix. A row is one of:

- ``key``: ``key_of(s)``;
- ``days``: ``lifetime_days`` of the record ``m``;
- ``lapsed``: ``has_lapsed`` of the record ``m`` with the standing answer
  ``a``, the last use ``l`` and the instant ``n`` (null for none).

A record is its category ``c`` (null for none), source ``src``, scopes
``s``, body ``b``, last change ``u``, last verification ``v`` and last
recurrence ``re``. No row depends on the platform or the Python release.
"""

from __future__ import annotations

from datetime import datetime
from typing import Any

from bettermemory import lifetimes
from bettermemory.models import Category, Confidence, Memory, Source

from ._common import jsonl

#: A record's last change, and the instants each lifetime ends at.
_AT = "2026-01-02T03:04:05+00:00"
_STATE_END = "2026-01-16T03:04:05+00:00"
_HUNCH_END = "2026-02-01T03:04:05+00:00"
_FACT_END = "2026-04-02T03:04:05+00:00"
_LATE = "2036-01-02T03:04:05+00:00"


def _m(**fields: Any) -> dict[str, Any]:
    return {
        "c": None,
        "src": "inferred",
        "s": ["global"],
        "b": "The port is 6543.",
        "u": _AT,
        "v": None,
        "re": None,
        **fields,
    }


def _dt(text: str | None) -> datetime | None:
    return None if text is None else datetime.fromisoformat(text)


def _record(m: dict[str, Any]) -> Memory:
    at = datetime.fromisoformat(m["u"])
    return Memory(
        id="01ARZ3NDEKTSV4RRFFQ69G5FAV",
        created=at,
        updated=at,
        scopes=m["s"],
        confidence=Confidence.MEDIUM,
        source=Source(m["src"]),
        body=m["b"],
        category=None if m["c"] is None else Category(m["c"]),
        last_verified_at=_dt(m["v"]),
        last_corroborated=_dt(m["re"]),
    )


def _lapsed(
    m: dict[str, Any],
    n: str = _LATE,
    *,
    a: float | None = None,
    used: str | None = None,
) -> dict[str, Any]:
    now = datetime.fromisoformat(n)
    r = lifetimes.has_lapsed(_record(m), answer=a, last_used=_dt(used), now=now)
    return {"k": "lapsed", "m": m, "a": a, "l": used, "n": n, "r": r}


def _cases() -> list[dict[str, Any]]:
    out: list[dict[str, Any]] = []
    for scopes in (
        [],
        ["global"],
        ["key:deploy"],
        ["global", "key:deploy", "key:other"],
        ["key:"],
        ["key:", "key:a"],
        ["key", "keys:a", "Key:a", "projects:key:a"],
        ["key:a:b"],
    ):
        out.append({"k": "key", "s": scopes, "r": lifetimes.key_of(scopes)})
    for c in (None, *(category.value for category in Category)):
        for src in (source.value for source in Source):
            for scopes in (["global"], ["global", "key:deploy"]):
                m = _m(c=c, src=src, s=scopes)
                days = lifetimes.lifetime_days(_record(m))
                out.append({"k": "days", "m": m, "r": days})
                out.append(_lapsed(m))
    # Each kind at its end, a microsecond past it and a second before it.
    slot = _m(s=["key:deploy"])
    for m, end in (
        (_m(), _FACT_END),
        (_m(c="fact"), _FACT_END),
        (_m(c="user-inference"), _FACT_END),
        (_m(c="hunch"), _HUNCH_END),
        (slot, _STATE_END),
    ):
        out.append(_lapsed(m, _AT))
        out.append(_lapsed(m, end))
        out.append(_lapsed(m, end.replace("05+", "05.000001+")))
        out.append(_lapsed(m, end.replace("05+", "04+")))
    # Any later date renews it, and an earlier one does not.
    for at in ("2025-01-02T03:04:05+00:00", _STATE_END, "2026-01-17T03:04:05+00:00"):
        for n in ("2026-01-30T03:04:05+00:00", "2026-01-30T03:04:05.000001+00:00"):
            out.append(_lapsed({**slot, "v": at}, n))
            out.append(_lapsed({**slot, "re": at}, n))
            out.append(_lapsed(slot, n, used=at))
    # The instants are compared, whatever offset spells them, and a naive
    # date on the record is UTC.
    out.append(_lapsed(slot, "2026-01-16T05:04:05+02:00"))
    out.append(_lapsed(slot, "2026-01-16T05:04:05.000001+02:00"))
    out.append(_lapsed({**slot, "u": "2026-01-02T03:04:05"}, _STATE_END))
    out.append(
        _lapsed({**slot, "u": "2026-01-02T03:04:05"}, "2026-01-16T03:04:06+00:00")
    )
    out.append(_lapsed({**slot, "u": "2026-01-01T19:34:05-07:30"}, _STATE_END))
    # The standing answer decides a rule, and with none the words do.
    label = "Ruling: the tag waits for the owner."
    for c in (None, "fact", "hunch", "ambient"):
        for b in ("The port is 6543.", label):
            for a in (None, 0.0, 0.29, 0.3, 1.0):
                out.append(_lapsed(_m(c=c, b=b), a=a))
    # An agent's own "never" describes; no answer makes it no rule.
    out.append(_lapsed(_m(b="The job never retries.")))
    return out


def generate() -> dict[str, bytes]:
    cases = _cases()
    header = {
        "k": "header",
        "cases": len(cases),
        "days": {
            "fact": lifetimes.FACT_DAYS,
            "hunch": lifetimes.HUNCH_DAYS,
            "state": lifetimes.STATE_DAYS,
        },
        "key_scope": lifetimes.KEY_SCOPE,
    }
    return {"lifetimes.jsonl": jsonl([header, *cases])}
