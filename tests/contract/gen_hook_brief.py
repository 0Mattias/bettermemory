"""Fixture: the session brief past its caller's resolution over a real
store (``hook_brief.jsonl``, POSIX only).

One JSON object per line, keys sorted, ASCII. Each row of kind ``case`` is
one store in a sandbox world (`_sandbox.world`: the checkout ``alpha``, a
folder ``plain`` under no repository) and the reference's own
`recall.session_brief`, called as the daemon's session-start route calls
it (`daemon._add_session_start_route`): the daemon's configuration
(``config``: the settings the case changes, by section and key), the
worker's store, one `RecallState` a case, ``posted`` as `daemon._posted`
keeps it. The process works from ``where``. Before the calls the case
writes ``seeds`` (`Store.write` of each ``content`` and ``scopes``) and,
where ``orphan`` is set, a saved orphan beside the store file before it
is created (`Store.create` records it). Each call runs in a copy of the
case's context, as a daemon job does.

``calls`` run in order. Each holds the payload's values (``session_id``,
``source``, ``harness``, ``agent_id``, ``agent_type``, ``cwd`` as a path
under the sandbox, ``transcript``: the name of a transcript under the
sandbox the call writes first, holding one ``compact_boundary`` row of
uuid ``marker`` stamped at the call's clock, written ``"<now>"``), and
what the body answered:

- ``reply``: `HookResult.to_response()`, its ``event_id`` written
  ``"<ulid>"`` where there is one;
- ``past``: ``_select_brief`` where the body went on to the brief of a
  caller in a project, which a later unit pins.

``rows``: the event rows the call recorded, in log order, each without
its ``ts``, an ``opened_at`` written ``"<time>"``, a ULID written
``"<ulid>"``. ``logs``: what
`bettermemory.recall` warned. The sandbox's directory is written
``<root>`` throughout; a reply's ``chars`` counts it as ``<root>``.
"""

from __future__ import annotations

import contextvars
import json
import logging
import os
import re
from dataclasses import replace
from datetime import datetime, timezone
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import identity, recall
from bettermemory.config import Config, StorageConfig
from bettermemory.recall_state import RecallState
from bettermemory.store import Store

from ._common import jsonl
from ._sandbox import world

_ORPHAN = "memory.sqlite.orphaned-20260101T000000Z.sqlite"
_ULID = re.compile(r"\b[0-9A-HJKMNP-TV-Z]{26}\b")
_SEED = {"content": "Makefiles indent recipes with tabs.", "scopes": ["infra"]}


def _brief(**more: Any) -> dict[str, Any]:
    return {"session_id": "s1", "cwd": "alpha", **more}


_CASES: list[dict[str, Any]] = [
    {"case": "checkout_empty", "calls": [_brief(), _brief(session_id="s2")]},
    {"case": "plain_empty", "calls": [_brief(cwd="plain")]},
    {"case": "gone_empty", "calls": [_brief(cwd="gone")]},
    {"case": "no_cwd", "where": "plain", "calls": [_brief(cwd=None)]},
    {"case": "startup", "calls": [_brief(source="startup"), _brief(source="other")]},
    {"case": "clear", "calls": [_brief(source="clear"), _brief(source="clear")]},
    {"case": "resume", "calls": [_brief(source="resume")]},
    {"case": "compact_absent", "calls": [_brief(source="compact")]},
    {
        "case": "compact_marker",
        "calls": [
            _brief(source="compact", transcript="t.jsonl", marker="m-1"),
            _brief(source="compact", transcript="t.jsonl", marker="m-1"),
            _brief(source="compact", transcript="t.jsonl", marker="m-2"),
        ],
    },
    {
        "case": "subagent",
        "calls": [
            _brief(source="clear", agent_id="a1", agent_type="Explore"),
            _brief(source="compact", agent_id="agent-a2", agent_type=""),
        ],
    },
    {"case": "harness", "calls": [_brief(source="clear", harness="codex")]},
    {
        "case": "off",
        "config": {"behavior": {"session_brief": False}},
        "seeds": [_SEED],
        "calls": [_brief(cwd="gone"), _brief(cwd="gone", source="clear")],
    },
    {
        "case": "telemetry_off",
        "config": {"telemetry": {"enabled": False}},
        "seeds": [_SEED],
        "calls": [_brief(source="clear"), _brief(cwd="gone", source="clear")],
    },
    {"case": "plain_memory", "seeds": [_SEED], "calls": [_brief(cwd="plain")]},
    {
        "case": "gone_memory",
        "seeds": [_SEED],
        "calls": [
            _brief(cwd="gone", transcript="t.jsonl", marker="m-1"),
            _brief(cwd="gone", source="clear"),
            _brief(cwd="gone", source="compact"),
        ],
    },
    {"case": "checkout_memory", "seeds": [_SEED], "calls": [_brief()]},
    {"case": "orphan_plain", "orphan": True, "calls": [_brief(cwd="plain")]},
    {
        "case": "orphan_checkout",
        "orphan": True,
        "seeds": [_SEED],
        "calls": [_brief(cwd="gone"), _brief()],
    },
]


def _config(w: Any, changes: dict[str, dict[str, Any]]) -> Config:
    cfg = Config(storage=StorageConfig(directory=str(w.memory_dir)))
    for section, keys in changes.items():
        cfg = replace(cfg, **{section: replace(getattr(cfg, section), **keys)})
    return cfg


def _rooted(root: Path, value: Any) -> Any:
    text = json.dumps(value, default=str)
    text = text.replace(json.dumps(str(root))[1:-1], "<root>")
    return json.loads(_ULID.sub("<ulid>", text))


class _Past(Exception):
    """The body went on past the step this fixture pins."""


def _call(
    w: Any, store: Store, cfg: Config, state: RecallState, call: dict[str, Any]
) -> dict[str, Any]:
    root = w.root
    cwd = call.get("cwd")
    path = None if cwd is None else Path(f"{root}/{cwd}")
    transcript = None
    if "transcript" in call:
        transcript = f"{root}/{call['transcript']}"
        stamp = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")
        row = {
            "type": "system",
            "subtype": "compact_boundary",
            "uuid": call["marker"],
            "timestamp": stamp,
        }
        Path(transcript).write_text(json.dumps(row) + "\n")
    before = len(list(store.iter_events()))

    def select(*args: Any, **kw: Any) -> Any:
        raise _Past

    out: dict[str, Any] = {k: v for k, v in call.items()}
    with mock.patch.object(recall, "_select_brief", select):
        try:
            result = recall.session_brief(
                session_id=call["session_id"],
                source=call.get("source"),
                harness=call.get("harness"),
                transcript_path=transcript,
                agent_id=call.get("agent_id"),
                agent_type=call.get("agent_type"),
                cwd=path,
                config=cfg,
                store=store,
                state=state,
                posted={},
            )
            reply = result.to_response()
            held = str(reply["stdout"]).count(str(root))
            reply["chars"] -= held * (len(str(root)) - len("<root>"))
            out["reply"] = _rooted(root, reply)
        except _Past:
            out["past"] = "_select_brief"
    rows = []
    for event in list(store.iter_events())[before:]:
        event = dict(event)
        event.pop("ts", None)
        if "opened_at" in event:
            event["opened_at"] = "<time>"
        rows.append(_rooted(root, event))
    out["rows"] = rows
    return out


class _Logs(logging.Handler):
    def __init__(self) -> None:
        super().__init__()
        self.lines: list[str] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.lines.append(record.getMessage())


def _case(case: dict[str, Any]) -> dict[str, Any]:
    with world() as w:
        where = case.get("where", "alpha")
        (w.root / "plain").mkdir()
        os.chdir(w.root / where)
        if case.get("orphan"):
            (w.memory_dir / "store").mkdir(parents=True, exist_ok=True)
            (w.memory_dir / "store" / _ORPHAN).write_bytes(b"saved")
        store = Store.create(w.memory_dir / "store", keys_dir=w.keys_dir)
        for seed in case.get("seeds", []):
            store.write(content=seed["content"], scopes=seed["scopes"])
        kept = identity._CURRENT.set(None)
        logs = _Logs()
        logger = logging.getLogger("bettermemory.recall")
        logger.addHandler(logs)
        try:
            cfg = _config(w, case.get("config", {}))
            state = RecallState()
            # A daemon's job runs in a copy of its caller's context, so what
            # one call binds (`identity.bind_transcript`) is not the next's.
            calls = [
                contextvars.copy_context().run(_call, w, store, cfg, state, call)
                for call in case["calls"]
            ]
        finally:
            logger.removeHandler(logs)
            store.close()
            identity._CURRENT.reset(kept)
        return {
            "kind": "case",
            "case": case["case"],
            "where": where,
            "config": case.get("config", {}),
            "seeds": case.get("seeds", []),
            "orphan": bool(case.get("orphan")),
            "calls": calls,
            "logs": [_rooted(w.root, line) for line in logs.lines],
        }


def generate() -> dict[str, bytes]:
    rows = [_case(case) for case in _CASES]
    header = {
        "fixture": "hook_brief",
        "read": " ".join((__doc__ or "").split("\n\n", 1)[1].split()),
        "rows": len(rows),
    }
    return {"hook_brief.jsonl": jsonl([header, *rows])}


if __name__ == "__main__":
    print(json.dumps(sorted(generate())))
