"""Fixture: the session brief of a caller in a project over a real store
(``hook_brief_project.jsonl``, POSIX only).

One JSON object per line, keys sorted, ASCII. Each row of kind ``case`` is
one store in a sandbox world (`_sandbox.world`: the checkout ``alpha``, a
second checkout ``beta``, a folder ``plain`` under no repository) and the
reference's own `recall.session_brief`, called as the daemon's
session-start route calls it (`daemon._add_session_start_route`): the
daemon's configuration (``config``: the settings the case changes, by
section and key), the worker's store, one `RecallState` for the case,
``posted`` empty. Each call runs in a copy of the case's context, as a
daemon job does, from the checkout ``alpha``.

``seeds`` are written first, in order, from the folder each names
(``at``): `Store.write` of the ``content`` and ``scopes``, with the
origin `_handlers.capture_origin` captures there, the home the caller's
resolution gives, the ``category`` where one is given, a standing answer
of ``standing`` (source ``review``, answered by ``fixture``) where one is
given, and ``links``: each ``[type, n]`` a link to seed n (from 0).
Seed N's id is ``<ulid:N>`` (from 1). ``outside`` names the seeds an
``outside_input`` row labels (door ``commit``, session ``seed``);
``conflicts`` the pending pairs put (``[id, a, b]``, created at a fixed
stamp).

``calls`` run in order. Each holds the payload's values (``session_id``,
``source``, ``harness``, ``agent_id``, ``agent_type``, ``cwd`` as a
folder of the sandbox, ``words``: the owner's prompts a transcript the
call writes first holds, one user row each) and what the body answered:
``reply``, `HookResult.to_response()` (its ``chars`` counting the
sandbox's directory as ``<root>``), and ``rows``, the log rows of the
brief's kinds the call wrote (``_KINDS``), each ``[kind, session,
payload]`` with the payload parsed. Values the run mints are written as
placeholders: a ULID as ``<ulid:N>`` numbered by first appearance in the
case, the seeds first, a time stamp as ``<stamp>``; the sandbox's
directory is ``<root>`` throughout. ``logs``: what
`bettermemory.recall` warned.
"""

from __future__ import annotations

import contextvars
import json
import logging
import os
import re
from dataclasses import replace
from pathlib import Path
from typing import Any

from bettermemory import _handlers, identity, recall
from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.handlers._shared import caller_anchoring
from bettermemory.recall_state import RecallState
from bettermemory.store import Store
from bettermemory.store_schema import StandingAnswer

from ._common import jsonl
from ._sandbox import world
from .gen_store_path import _repo

_ULID = re.compile(r"\b[0-9A-HJKMNP-TV-Z]{26}\b")
_STAMP = re.compile(
    r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})?"
)
_CREATED = "2026-01-01T00:00:00Z"
#: The log kinds the brief writes (the caller's resolution writes others).
_KINDS = frozenset(
    {"session_brief", "recall_suppressed", "segment_opened", "use", "unused"}
)


def _s(content: str, at: str = "alpha", **more: Any) -> dict[str, Any]:
    return {"at": at, "content": content, "scopes": ["infra"], **more}


def _c(**more: Any) -> dict[str, Any]:
    return {"session_id": "s1", "cwd": "alpha", **more}


_RULE = _s("Always run make lint before committing.", category="ambient")
_ASKED = _s("Releases are cut from the main branch only.", standing=0.9)
_RECENT = [
    _s("Makefiles indent recipes with tabs."),
    _s("The deploy script reads its host list from hosts.txt."),
    _s("CI caches the cargo registry between runs."),
]
_MANY = [
    _s(f"Note {n:02d} on the build: step {n} runs after step {n - 1}.")
    for n in range(1, 13)
]

_CASES: list[dict[str, Any]] = [
    {
        "case": "standing_and_recent",
        "seeds": [_RULE, _ASKED, *_RECENT],
        "calls": [_c(), _c(), _c(source="clear"), _c(session_id="s2")],
    },
    {
        "case": "recent_only",
        "seeds": _RECENT,
        "calls": [_c(source="startup"), _c(source="resume")],
    },
    {"case": "standing_only", "seeds": [_RULE], "calls": [_c()]},
    {"case": "many_recent", "seeds": [_RULE, *_MANY], "calls": [_c()]},
    {
        "case": "probe",
        "seeds": [_RULE, *_MANY, *_RECENT],
        "calls": [
            _c(words=["How do the Makefiles indent recipes?", "and the deploy hosts"]),
            _c(session_id="s2", words=["   "]),
        ],
    },
    {
        "case": "other_project",
        "seeds": [
            _s("Beta ships on Fridays.", at="beta"),
            _s("Plain notes.", at="plain"),
        ],
        "calls": [_c(), _c(cwd="beta")],
    },
    {
        "case": "withheld",
        "seeds": [
            _s("Alpha keeps its notes here."),
            _s("Beta ships on Fridays.", at="beta"),
            _s("Beta tags every release.", at="beta"),
        ],
        "outside": [0],
        "calls": [_c()],
    },
    {
        "case": "superseded",
        "seeds": [
            _s("The cache lives in /var/cache/old."),
            _s("The cache lives in /var/cache/new.", links=[["supersedes", 0]]),
            _s("Old rule: squash every merge.", category="ambient"),
            _s(
                "Rule: squash merges unless asked.",
                category="ambient",
                links=[["supersedes", 2]],
            ),
        ],
        "calls": [_c()],
    },
    {
        "case": "outside_and_disputed",
        "seeds": [*_RECENT, _RULE],
        "outside": [1],
        "conflicts": [["cf-0123456789abcdef", 0, 3], ["cf-0000000000aa", 0, 2]],
        "calls": [_c()],
    },
    {
        "case": "subagent",
        "seeds": [_RULE, *_RECENT],
        "calls": [
            _c(source="clear", agent_id="a1", agent_type="Explore"),
            _c(source="startup", agent_id="a1", agent_type="Explore"),
            _c(),
        ],
    },
    {
        "case": "telemetry_off",
        "config": {"telemetry": {"enabled": False}},
        "seeds": [_RULE, *_RECENT],
        "calls": [_c(), _c(source="clear")],
    },
    {"case": "codex", "seeds": _RECENT, "calls": [_c(harness="codex")]},
]


def _config(w: Any, changes: dict[str, dict[str, Any]]) -> Config:
    cfg = Config(storage=StorageConfig(directory=str(w.memory_dir)))
    for section, keys in changes.items():
        cfg = replace(cfg, **{section: replace(getattr(cfg, section), **keys)})
    return cfg


class _Names:
    """The case's placeholders: each ULID by first appearance."""

    def __init__(self, root: Path) -> None:
        self.root = str(root)
        self.seen: list[str] = []

    def text(self, value: str) -> str:
        value = value.replace(self.root, "<root>")

        def named(m: re.Match[str]) -> str:
            if m.group(0) not in self.seen:
                self.seen.append(m.group(0))
            return f"<ulid:{self.seen.index(m.group(0)) + 1}>"

        return _STAMP.sub("<stamp>", _ULID.sub(named, value))

    def walk(self, value: Any) -> Any:
        if isinstance(value, str):
            return self.text(value)
        if isinstance(value, list):
            return [self.walk(v) for v in value]
        if isinstance(value, dict):
            return {self.text(k): self.walk(v) for k, v in value.items()}
        return value


def _seeded(
    w: Any, store: Store, cfg: Config, seed: dict[str, Any], ids: list[str]
) -> str:
    os.chdir(w.root / seed["at"])
    origin = _handlers.capture_origin()
    _, caller = caller_anchoring(store, cfg)
    standing = seed.get("standing")
    return store.write(
        content=seed["content"],
        scopes=seed["scopes"],
        origin=origin,
        home=caller.home(),
        category=seed.get("category"),
        links=[{"type": t, "target_id": ids[n]} for t, n in seed.get("links", [])],
        standing=None
        if standing is None
        else StandingAnswer(standing, "review", "fixture"),
    ).id


def _last(store: Store) -> int:
    row = store._conn.execute("SELECT COALESCE(MAX(seq), 0) FROM log").fetchone()
    return int(row[0])


def _transcript(root: Path, words: list[str]) -> str:
    path = root / "t.jsonl"
    rows = [
        {"type": "user", "message": {"role": "user", "content": text}} for text in words
    ]
    path.write_text("".join(json.dumps(row) + "\n" for row in rows))
    return str(path)


def _call(
    w: Any,
    store: Store,
    cfg: Config,
    state: RecallState,
    names: _Names,
    call: dict[str, Any],
) -> dict[str, Any]:
    root = w.root
    os.chdir(root / "alpha")
    transcript = _transcript(root, call["words"]) if "words" in call else None
    before = _last(store)
    result = recall.session_brief(
        session_id=call["session_id"],
        source=call.get("source"),
        harness=call.get("harness"),
        transcript_path=transcript,
        agent_id=call.get("agent_id"),
        agent_type=call.get("agent_type"),
        cwd=Path(f"{root}/{call['cwd']}"),
        config=cfg,
        store=store,
        state=state,
        posted={},
    )
    reply = result.to_response()
    held = str(reply["stdout"]).count(str(root))
    reply["chars"] -= held * (len(str(root)) - len("<root>"))
    out: dict[str, Any] = dict(call)
    out["reply"] = names.walk(reply)
    out["rows"] = [
        [kind, names.text(session), names.walk(json.loads(payload))]
        for kind, session, payload in store._conn.execute(
            "SELECT kind, session, payload FROM log WHERE seq > ? ORDER BY seq",
            (before,),
        )
        if kind in _KINDS
    ]
    return out


class _Logs(logging.Handler):
    def __init__(self) -> None:
        super().__init__()
        self.lines: list[str] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.lines.append(record.getMessage())


def _case(case: dict[str, Any]) -> dict[str, Any]:
    with world() as w:
        (w.root / "plain").mkdir()
        _repo(w.root / "beta", "https://example.invalid/fixture/beta.git", 2)
        store = Store.create(w.memory_dir / "store", keys_dir=w.keys_dir)
        kept = identity._CURRENT.set(None)
        logs = _Logs()
        logger = logging.getLogger("bettermemory.recall")
        logger.addHandler(logs)
        names = _Names(w.root)
        try:
            cfg = _config(w, case.get("config", {}))
            ids: list[str] = []
            for seed in case["seeds"]:
                ids.append(_seeded(w, store, cfg, seed, ids))
            names.walk(ids)
            for n in case.get("outside", []):
                Recorder(store=store, session_id="seed").record(
                    "outside_input", id=ids[n], door="commit", tools=["WebFetch"]
                )
            for pair, a, b in case.get("conflicts", []):
                store.put_conflict(
                    {
                        "id": pair,
                        "a_id": ids[a],
                        "b_id": ids[b],
                        "summary_a": "a",
                        "summary_b": "b",
                        "similarity": 0.5,
                        "method": "fixture",
                        "detector": "fixture",
                        "created": _CREATED,
                        "status": "pending",
                    }
                )
            state = RecallState()
            calls = [
                contextvars.copy_context().run(_call, w, store, cfg, state, names, call)
                for call in case["calls"]
            ]
        finally:
            logger.removeHandler(logs)
            store.close()
            identity._CURRENT.reset(kept)
        return {
            "kind": "case",
            "case": case["case"],
            "config": case.get("config", {}),
            "seeds": case["seeds"],
            "outside": case.get("outside", []),
            "conflicts": case.get("conflicts", []),
            "calls": calls,
            "logs": [names.text(line) for line in logs.lines],
        }


def generate() -> dict[str, bytes]:
    rows = [_case(case) for case in _CASES]
    header = {
        "fixture": "hook_brief_project",
        "read": " ".join((__doc__ or "").split("\n\n", 1)[1].split()),
        "rows": len(rows),
    }
    return {"hook_brief_project.jsonl": jsonl([header, *rows])}


if __name__ == "__main__":
    print(json.dumps(sorted(generate())))
