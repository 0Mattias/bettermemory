"""The model-facing text of a `memory_search` result.

`memory_search` returns a list of hit dicts. The MCP SDK turns a list
into one TextContent block per hit, each pretty-printed with 2-space
indentation, and every hit repeats the same ~390-byte
`verification.recommendation` paragraph word for word. That text is what
a client hands the model, and a tool result stays in the conversation, so
it is re-read on every later turn. Measured on a 5-hit search over a
sample store: ~1,140 bytes per hit, of which the memory snippet was ~90.

This module builds a leaner TEXT rendering of the same hits:

* one block of compact JSON (no indentation) instead of one per hit;
* each distinct recommendation once per response, under
  `verification_advice`, keyed by the `verification.status` each hit
  still carries (so no hit loses its advice, it just points at it);
* `stale_after_days` once per response instead of once per hit;
* no null fields, no `updated` when it equals `created`, no
  `provenance` when it is the default `local`, no zero drift counters;
* the ranking internals (`score`, `match_terms`, `matched_leg`) only
  when `BETTERMEMORY_SEARCH_DEBUG` is set.

What it deliberately does NOT change: the structured result. The
handler's return value and the tool's `structuredContent` keep their
full shape, so in-process callers, the event log, the benches and any
client that reads the structured payload see exactly what they saw
before. Only the human/model-readable text block is slimmed, and every
field not named above passes through untouched, so a signal added to a
hit later is shown by default rather than silently dropped.
"""

from __future__ import annotations

import json
import os
from typing import Any

#: Set to a truthy value to keep the ranking internals in the text.
DEBUG_ENV = "BETTERMEMORY_SEARCH_DEBUG"

_DEBUG_FIELDS = ("score", "match_terms", "matched_leg")
_ZERO_DROP_FIELDS = ("path_drift_checked", "path_drift_missing")


def _debug_enabled() -> bool:
    return os.environ.get(DEBUG_ENV, "").strip().lower() not in ("", "0", "false", "no")


def _drop_nulls(d: dict[str, Any]) -> dict[str, Any]:
    return {k: v for k, v in d.items() if v is not None}


def slim_hit(
    hit: dict[str, Any],
    advice: dict[str, str],
    stale_days: set[Any],
    *,
    debug: bool = False,
) -> dict[str, Any]:
    """Return the slim text form of one hit; record hoisted fields."""
    out = _drop_nulls(hit)
    if not debug:
        for key in _DEBUG_FIELDS:
            out.pop(key, None)
    for key in _ZERO_DROP_FIELDS:
        if out.get(key) == 0:
            out.pop(key)
    if out.get("provenance") == "local":
        out.pop("provenance")
    if "updated" in out and out.get("updated") == out.get("created"):
        out.pop("updated")
    verification = out.get("verification")
    if isinstance(verification, dict):
        v = _drop_nulls(verification)
        if v.get("last_verified_at") == out.get("last_verified_at"):
            v.pop("last_verified_at", None)
        rec = v.pop("recommendation", None)
        status = v.get("status")
        if isinstance(rec, str) and isinstance(status, str):
            # First text per status wins. Two hits with the same status but
            # different advice (a trust-unavailable row, say) keep theirs
            # inline rather than being folded into the wrong key.
            if advice.setdefault(status, rec) != rec:
                v["recommendation"] = rec
        elif rec is not None:
            v["recommendation"] = rec
        if "stale_after_days" in v:
            stale_days.add(v.pop("stale_after_days"))
        out["verification"] = v
    return out


def render_search_text(hits: list[dict[str, Any]], *, debug: bool | None = None) -> str:
    """Compact JSON text for a `memory_search` result."""
    if debug is None:
        debug = _debug_enabled()
    advice: dict[str, str] = {}
    stale_days: set[Any] = set()
    slim = [slim_hit(h, advice, stale_days, debug=debug) for h in hits]
    body: dict[str, Any] = {"hits": slim}
    if advice:
        body["verification_advice"] = advice
    if len(stale_days) == 1:
        body["stale_after_days"] = next(iter(stale_days))
    elif stale_days:
        # Never expected (one config per server), but never lose it.
        body["stale_after_days"] = sorted(stale_days, key=str)
    return json.dumps(body, separators=(",", ":"), ensure_ascii=False, default=str)


__all__ = ["DEBUG_ENV", "render_search_text", "slim_hit"]
