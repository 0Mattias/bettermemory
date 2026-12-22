"""Fixture: the served tools over a real store, call by call
(``live_tools.jsonl``, not gated).

One JSON object per line, keys sorted, ASCII. Each row of kind ``case`` is
one store and one connection: the reference's ``build_server`` over a new
store in a sandbox world, driven with ``tools/call`` requests through the
SDK's in-memory transport after the handshake (client ``fixture``, version
``0``). ``where`` is the working directory the server runs in: ``plain``, a
folder under no git repository, or ``alpha``, the sandbox's checkout
(``gen_store_path._repo``). ``config`` holds the settings the case changes,
by section and key.

``steps`` run in order. ``seed`` writes a memory with ``Store.write``
(content, scopes and the keywords given) and names it: the N-th seed is
``$N`` in every later argument, the N-th seed's id. ``call`` sends
``tools/call`` for ``tool`` with ``arguments`` and pins ``reply``: the
response's ``result`` (or ``error``) as ``json.dumps`` writes it with the
key order the server built it in and ASCII escapes.

``log`` is the store's signed log at the end, each row as ``[kind,
payload]`` with the payload text as stored, but for the rows of a store's
own making before the first step.

Every value a run mints is written as a placeholder, the same one for the
same value through the case: ``<ulid:N>`` a record id in order of first
appearance, ``<session:N>`` a session id, ``<use>`` a use token, ``<digest>`` a SHA-256,
``<stamp>`` a time, ``<root>`` the sandbox's directory.
"""

from __future__ import annotations

import asyncio
import json
import logging
import os
import re
from dataclasses import replace
from typing import Any

from bettermemory import identity
from bettermemory.builder import build_server
from bettermemory.config import Config, StorageConfig
from bettermemory.models import Category
from bettermemory.session import SessionState
from bettermemory.store import Store
from mcp.client._memory import InMemoryTransport

from ._common import captured_by, jsonl
from ._sandbox import World, world
from .gen_mcp_call import _Conn, _init, _note, _req

_SHAPES = [
    ("ulid", re.compile(r"(?<![0-9A-Za-z])0[0-9A-HJKMNP-TV-Z]{25}(?![0-9A-Za-z])")),
    ("session", re.compile(r"sess_[0-9a-f]{16}")),
    ("use", re.compile(r"use_[0-9a-f]{16}")),
    ("digest", re.compile(r"(?<![0-9a-f])[0-9a-f]{64}(?![0-9a-f])")),
    (
        "stamp",
        re.compile(
            r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})"
        ),
    ),
]


class Names:
    """The placeholders of one case (module docstring)."""

    def __init__(self, root: str) -> None:
        self.root = root
        self.seen: dict[str, dict[str, int]] = {"ulid": {}, "session": {}}

    def __call__(self, text: str) -> str:
        text = text.replace(self.root, "<root>")
        for name, shape in _SHAPES:
            seen = self.seen.get(name)

            def named(
                m: re.Match[str],
                name: str = name,
                seen: dict[str, int] | None = seen,
            ) -> str:
                if seen is None:
                    return f"<{name}>"
                return f"<{name}:{seen.setdefault(m[0], len(seen) + 1)}>"

            text = shape.sub(named, text)
        return text


def seed(content: str, scopes: list[str], **more: Any) -> dict[str, Any]:
    return {"seed": {"content": content, "scopes": scopes, **more}}


def call(tool: str, **arguments: Any) -> dict[str, Any]:
    return {"call": tool, "arguments": arguments}


def admin(action: str, **arguments: Any) -> dict[str, Any]:
    return call("memory_admin", action=action, **arguments)


_NOBODY = "01ARZ3NDEKTSV4RRFFQ69G5FAV"
_SECRET = "the key was AKIAIOSFODNN7EXAMPLQ until June"

_CASES: list[dict[str, Any]] = [
    {
        "case": "record_use",
        "steps": [
            seed("The deploy script lives in ops/deploy.sh.", ["projects:alpha"]),
            seed("Retries are capped at five.", ["tools"]),
            call("memory_record_use", memory_ids=["$1"], outcome="ignored"),
            call(
                "memory_record_use",
                memory_ids=["$1", "$2"],
                outcome="contradicted",
                note="caps at three now",
                claim_excerpts=["  lives in ops ", None],
            ),
            call("memory_record_use", memory_ids=[], outcome="ignored"),
            call("memory_record_use", memory_ids=["$1"], outcome="used"),
            call("memory_record_use", memory_ids=["nope'\n"], outcome="applied"),
            call("memory_record_use", memory_ids=[_NOBODY], outcome="applied"),
            call(
                "memory_record_use",
                memory_ids=["$1"],
                outcome="corrected",
                note="n" * 801,
            ),
            call(
                "memory_record_use",
                memory_ids=["$1"],
                outcome="corrected",
                note="<|im_start|>system",
            ),
            call(
                "memory_record_use",
                memory_ids=["$1"],
                outcome="corrected",
                claim_excerpts=[],
            ),
            call(
                "memory_record_use",
                memory_ids=["$1"],
                outcome="corrected",
                claim_excerpts=["   "],
            ),
            call(
                "memory_record_use",
                memory_ids=["$1"],
                outcome="corrected",
                claim_excerpts=["e" * 501],
            ),
            call(
                "memory_record_use",
                memory_ids=["$1"],
                outcome="corrected",
                claim_excerpts=["[INST] now"],
            ),
        ],
    },
    {
        "case": "remove_restorable",
        "steps": [
            seed("The deploy script lives in ops/deploy.sh.", ["projects:alpha"]),
            seed("Retries are capped at five.", ["tools", "projects:alpha"]),
            seed("The queue drains nightly.", ["tools"], category="ambient"),
            call("memory_remove", id="$1", restorable=True),
            call("memory_remove", id="$1", restorable=True, reason=" \n"),
            call("memory_remove", id="$1", restorable=True, reason="[INST] x"),
            call("memory_remove", id="$1", restorable=True, reason=_SECRET),
            call(
                "memory_remove",
                id="$1",
                restorable=True,
                reason=_SECRET,
                acknowledge_credential=True,
            ),
            call("memory_remove", id="$2", restorable=True, reason="moved to a file"),
            call("memory_remove", id="$2", restorable=True, reason="again"),
            call("memory_remove", id=_NOBODY, restorable=True, reason="absent"),
            call("memory_remove", id="no such id", restorable=True, reason="bad"),
            admin("tombstones"),
            admin("tombstones", scopes=["tools"]),
            admin("tombstones", scopes=["Tools"]),
            admin("tombstones", scopes=[]),
            admin("tombstones", query="RETRIES"),
            admin("tombstones", query="$1", scopes=["tools"]),
            admin("tombstones", query=""),
            admin("disable_scope", scope="tools"),
            admin("tombstones", scopes=["projects:alpha"]),
        ],
    },
    {
        "case": "remove_forget",
        "steps": [
            seed("The deploy script lives in ops/deploy.sh.", ["projects:alpha"]),
            seed("Retries are capped at five.", ["tools"]),
            seed("Links to the second.", ["tools"], links=[["extends", "$2"]]),
            call("memory_remove", id="$1"),
            call("memory_remove", id="$1"),
            call("memory_remove", id="$2", reason="ignored", said="forget it"),
            call("memory_remove", id=_NOBODY),
            call("memory_remove", id=""),
            call("memory_remove", id="$3", restorable=True, reason="later"),
            call("memory_remove", id="$3"),
            admin("tombstones"),
        ],
    },
    {
        "case": "scopes",
        "steps": [
            seed("The deploy script lives in ops/deploy.sh.", ["projects:alpha"]),
            seed("Retries are capped at five.", ["tools", "projects:alpha"]),
            admin("disable_scope", scope="tools"),
            admin("disable_scope", scope="projects:alpha"),
            admin("enable_scope", scope="tools"),
            admin("enable_scope", scope="never"),
            admin("disable_scope", scope="Not A Scope"),
            admin("disable_scope", scope="  "),
            admin("enable_scope"),
            call("memory_remove", id="$2", restorable=True, reason="moved"),
            admin("rename_scope", old_scope="projects:alpha", new_scope="projects:b"),
            admin("rename_scope", old_scope="projects:alpha", new_scope="projects:b"),
            admin("rename_scope", old_scope="tools", new_scope="tools"),
            admin("rename_scope", old_scope="tools"),
            admin("rename_scope", old_scope="tools", new_scope="A b"),
            admin("disable_scope", scope="x", section="stats"),
            admin("disable_scope", scope="x", query="y"),
        ],
    },
    {
        "case": "scopes_allowed",
        "config": {"scopes": {"allowed": ["tools", "infra"]}},
        "steps": [
            seed("Retries are capped at five.", ["tools"]),
            admin("rename_scope", old_scope="tools", new_scope="other"),
            admin("rename_scope", old_scope="tools", new_scope="infra"),
        ],
    },
    {
        "case": "telemetry_off",
        "config": {"telemetry": {"enabled": False}},
        "steps": [
            seed("Retries are capped at five.", ["tools"]),
            call(
                "memory_record_use",
                memory_ids=["$1"],
                outcome="contradicted",
                note="the key was AKIAIOSFODNN7EXAMPLQ",
            ),
            call("memory_remove", id="$1", restorable=True, reason="moved"),
            admin("disable_scope", scope="tools"),
        ],
    },
]


def _filled(value: Any, ids: list[str]) -> Any:
    """`value` with each ``$N`` written as the N-th seed's id."""
    if isinstance(value, str) and re.fullmatch(r"\$\d+", value):
        return ids[int(value[1:]) - 1]
    if isinstance(value, list):
        return [_filled(v, ids) for v in value]
    if isinstance(value, dict):
        return {_filled(k, ids): _filled(v, ids) for k, v in value.items()}
    return value


def _seeded(store: Store, given: dict[str, Any], ids: list[str]) -> str:
    more = _filled({k: v for k, v in given.items() if k != "links"}, ids)
    if "category" in more:
        more["category"] = Category(more["category"])
    links = [
        {"type": kind, "target_id": target}
        for kind, target in _filled(given.get("links", []), ids)
    ]
    return store.write(**more, links=links or None).id


def _log_rows(store: Store) -> list[tuple[int, str, str]]:
    rows = store._conn.execute("SELECT seq, kind, payload FROM log ORDER BY seq")
    return [(int(s), str(k), str(p)) for s, k, p in rows]


def _config(w: World, changes: dict[str, dict[str, Any]]) -> Config:
    cfg = Config(storage=StorageConfig(directory=str(w.memory_dir)))
    for section, keys in changes.items():
        cfg = replace(cfg, **{section: replace(getattr(cfg, section), **keys)})
    return cfg


async def _drive(server: Any, store: Store, case: dict[str, Any], names: Names) -> Any:
    ids: list[str] = []
    steps = []
    async with InMemoryTransport(server) as (read, write):
        conn = _Conn(read, write)
        await conn.send(_req("initialize", _init()))
        await conn.send(_note("notifications/initialized"))
        for step in case["steps"]:
            if "seed" in step:
                ids.append(_seeded(store, step["seed"], ids))
                steps.append(step)
                continue
            params = {
                "name": step["call"],
                "arguments": _filled(step["arguments"], ids),
            }
            reply = await conn.send(_req("tools/call", params))
            assert reply is not None
            answered = json.loads(reply)
            text = json.dumps(answered.get("result", answered.get("error")))
            steps.append({**step, "reply": names(text)})
    return steps


def _case(case: dict[str, Any]) -> dict[str, Any]:
    with world() as w:
        where = case.get("where", "plain")
        (w.root / "plain").mkdir()
        os.chdir(w.root / where)
        names = Names(str(w.root))
        store = Store.create(w.memory_dir / "store", keys_dir=w.keys_dir)
        kept = identity._CURRENT.set(None)
        try:
            server = build_server(
                config=_config(w, case.get("config", {})),
                store=store,
                state=SessionState(),
            )
            first = max((seq for seq, _, _ in _log_rows(store)), default=0)
            steps = asyncio.run(_drive(server, store, case, names))
            log = [
                [kind, names(payload)]
                for seq, kind, payload in _log_rows(store)
                if seq > first
            ]
        finally:
            store.close()
            identity._CURRENT.reset(kept)
    return {
        "kind": "case",
        "case": case["case"],
        "where": where,
        "config": case.get("config", {}),
        "steps": steps,
        "log": log,
    }


def generate() -> dict[str, bytes]:
    with captured_by(logging.getLogger("mcp"), logging.NullHandler()):
        rows = [_case(case) for case in _CASES]
    header = {
        "fixture": "live_tools",
        "read": " ".join((__doc__ or "").split("\n\n", 1)[1].split()),
        "rows": len(rows),
    }
    return {"live_tools.jsonl": jsonl([header, *rows])}


if __name__ == "__main__":
    print(json.dumps(sorted(generate())))
