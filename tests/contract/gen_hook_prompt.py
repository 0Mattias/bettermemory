"""Fixture: the prompt recall past its turn over a real store
(``hook_prompt.jsonl``, POSIX only).

One JSON object per line, keys sorted, ASCII. Each row of kind ``case``
is one store in a sandbox world (`_sandbox.world`: the checkout
``alpha``, a second checkout ``beta``, a folder ``plain`` under no
repository) and the reference's own `recall.prompt_recall`, called as the
daemon's prompt route calls it (`daemon._add_prompt_route`): the daemon's
configuration (``config``: the settings the case changes, by section and
key), the worker's store, one `RecallState` for the case (the daemon's;
a call with ``fresh`` true runs over a new one from there on),
``posted`` as `daemon._posted` keeps it.

``seeds`` are written first, in order, from the folder each names
(``at``), as `gen_hook_brief_project` writes its own: `Store.write` of
the ``content`` and ``scopes``, with the origin
`_handlers.capture_origin` captures there and the home the caller's
resolution gives (``here``), and the ``source``, ``days`` and ``links``
where a seed has them. Seed N's id is ``<ulid:N>``.

``calls`` run in order, `recall.WORDS` cleared before the first. Each
holds the payload's values (``prompt``, ``session_id``, ``harness``,
``prompt_id``, ``transcript_path``, ``cwd`` as a folder of the sandbox,
``posted``: ``probe`` names the folder `_location_probe.probe` reads) and
what the body answered: ``reply``, `HookResult.to_response()` (its
``chars`` counting the sandbox's directory as ``<root>``), and ``rows``,
the log rows of the recall's kinds the call wrote, each ``[kind,
session, payload]`` with the payload parsed. Each call is made at the wall
clock plus 120 seconds (``now``), past the probe's creation shield.

Values the run mints are written as placeholders: a ULID as
``<ulid:N>`` (numbered by first appearance in the case, the seeds first),
a time stamp as ``<stamp>``; the sandbox's directory is ``<root>``
throughout. ``logs``: what `bettermemory.recall` warned.
"""

from __future__ import annotations

import json
import logging
import os
import re
from dataclasses import replace
from datetime import timedelta
from pathlib import Path
from typing import Any

from bettermemory import identity, recall
from bettermemory._location_probe import probe
from bettermemory.config import Config, StorageConfig
from bettermemory.models import utcnow
from bettermemory.recall_state import RecallState
from bettermemory.store import Store

from ._common import jsonl
from ._sandbox import world
from .gen_hook_brief_project import _seeded
from .gen_store_path import _repo

_P = "how do I indent Makefiles"
#: The seconds past the wall clock each call is made at, so the seeds
#: stand past the probe's creation shield (60 s).
_LATER = 120
#: The rows the prompt recall writes; the caller's resolution's own rows
#: are pinned by the membership fixtures.
_KINDS = frozenset(
    {
        "recall_held",
        "prompt_recall",
        "recall_suppressed",
        "segment_opened",
        "turn_audited",
        "unused",
        "use",
    }
)
_ULID = re.compile(r"(?<![0-9A-Za-z])[0-9A-HJKMNP-TV-Z]{26}(?![0-9A-Za-z])")
_STAMP = re.compile(
    r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})?"
)

_MAKE: list[dict[str, Any]] = [
    {"content": "Makefiles indent recipe lines with a tab.", "scopes": ["build"]},
    {"content": "Makefiles in alpha use tabs, never spaces.", "scopes": ["build"]},
    {"content": "The indent of a Makefile recipe is one tab.", "scopes": ["build"]},
    {"content": "Makefiles name phony targets first.", "scopes": ["build"]},
]


def _seed(
    content: str, scopes: list[str], at: str = "alpha", **more: Any
) -> dict[str, Any]:
    return {"content": content, "scopes": scopes, "at": at, **more}


def _call(prompt: str, **more: Any) -> dict[str, Any]:
    return {"prompt": prompt, "session_id": "s1", "cwd": "alpha", **more}


_CASES: list[dict[str, Any]] = [
    {"case": "empty_store", "calls": [_call(_P)]},
    {
        "case": "delivered",
        "seeds": [_seed(**m) for m in _MAKE[:3]],
        "calls": [_call(_P, prompt_id="p1")],
    },
    {
        "case": "delivered_then_seen",
        "seeds": [_seed(**m) for m in _MAKE],
        "calls": [
            _call(_P, prompt_id="p1"),
            _call(_P, prompt_id="p2"),
            _call("which Makefile targets are phony", prompt_id="p3"),
        ],
    },
    {
        "case": "two_sessions",
        "seeds": [_seed(**m) for m in _MAKE[:2]],
        "calls": [_call(_P), _call(_P, session_id="s2"), _call(_P)],
    },
    {
        # A call with ``fresh`` runs over a new `RecallState`: the store's
        # delivery rows still hold what the segment was shown.
        "case": "fresh_state",
        "seeds": [_seed(**m) for m in _MAKE[:2]],
        "calls": [_call(_P, prompt_id="p1"), _call(_P, prompt_id="p2", fresh=True)],
    },
    {
        "case": "no_hits",
        "seeds": [_seed(**_MAKE[0])],
        "calls": [_call("what colour is the sky over the harbour")],
    },
    {
        "case": "other_project",
        "seeds": [_seed(**_MAKE[0]), _seed(**_MAKE[1], at="beta")],
        "calls": [_call(_P), _call(_P, cwd="beta", session_id="s2")],
    },
    {
        "case": "plain_project_off",
        "seeds": [_seed(**_MAKE[0], at="plain")],
        "calls": [_call(_P, cwd="plain")],
    },
    {
        "case": "everywhere",
        "config": {"behavior": {"prompt_recall": "everywhere"}},
        "seeds": [_seed(**_MAKE[0], at="plain"), _seed(**_MAKE[1])],
        "calls": [_call(_P, cwd="plain"), _call(_P, session_id="s2")],
    },
    {
        "case": "telemetry_off",
        "config": {"telemetry": {"enabled": False}},
        "seeds": [_seed(**m) for m in _MAKE[:2]],
        "calls": [_call(_P), _call(_P), _call("the harbour sky")],
    },
    {
        "case": "harness_transcript",
        "seeds": [_seed(**m) for m in _MAKE[:2]],
        "calls": [
            _call(_P, harness="codex", transcript_path="<root>/missing.jsonl"),
            _call(_P, harness="codex", prompt_id="p9"),
        ],
    },
    {
        "case": "probed",
        "seeds": [_seed(**m) for m in _MAKE[:2]],
        "calls": [_call(_P, posted={"probe": "alpha"})],
    },
    {
        "case": "control_token",
        "seeds": [
            _seed("Makefiles indent with <|im_start|> tabs.", ["build"]),
        ],
        "calls": [_call(_P)],
    },
    {
        "case": "long_bodies",
        "seeds": [
            _seed("Makefiles indent " + "tabs before every recipe line " * 30, ["b"]),
            _seed("Makefile recipes " + "indent with one tab character " * 30, ["b"]),
            _seed("indent Makefiles " + "with tabs and only tabs here " * 30, ["b"]),
        ],
        "calls": [_call(_P)],
    },
    {
        # A fact past its lifetime is not recalled; one short of it and one
        # in the user's own words are.
        "case": "lapsed",
        "seeds": [
            _seed(**_MAKE[0], days=91, source="inferred"),
            _seed(**_MAKE[1], days=80, source="inferred"),
            _seed(**_MAKE[2], days=91, source="explicit-statement"),
        ],
        "calls": [_call(_P)],
    },
    {
        # Nor does it take the place of the live one it replaced.
        "case": "lapsed_head",
        "seeds": [
            _seed(**_MAKE[0]),
            _seed(
                "Recipes take tabs.",
                ["build"],
                days=91,
                source="inferred",
                links=[["supersedes", 0]],
            ),
        ],
        "calls": [_call(_P)],
    },
]


def _config(w: Any, changes: dict[str, dict[str, Any]]) -> Config:
    cfg = Config(storage=StorageConfig(directory=str(w.memory_dir)))
    for section, keys in changes.items():
        cfg = replace(cfg, **{section: replace(getattr(cfg, section), **keys)})
    return cfg


class _Names:
    """The case's placeholders: ULIDs numbered by first appearance."""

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


def _rows(store: Store, after: int) -> list[tuple[int, str, str, str]]:
    got = store._conn.execute(
        "SELECT seq, kind, session, payload FROM log WHERE seq > ? ORDER BY seq",
        (after,),
    )
    return [(int(s), str(k), str(n), str(p)) for s, k, n, p in got]


def _last(store: Store) -> int:
    row = store._conn.execute("SELECT COALESCE(MAX(seq), 0) FROM log").fetchone()
    return int(row[0])


def _run(
    w: Any,
    store: Store,
    cfg: Config,
    state: RecallState,
    names: _Names,
    call: dict[str, Any],
) -> dict[str, Any]:
    root = w.root
    posted: dict[str, Any] = {}
    if "posted" in call:
        posted["location"] = probe(f"{root}/{call['posted']['probe']}")
    transcript = call.get("transcript_path")
    if transcript is not None:
        transcript = transcript.replace("<root>", str(root))
    before = _last(store)
    result = recall.prompt_recall(
        prompt=call["prompt"],
        session_id=call["session_id"],
        harness=call.get("harness"),
        prompt_id=call.get("prompt_id"),
        transcript_path=transcript,
        cwd=Path(f"{root}/{call['cwd']}"),
        config=cfg,
        store=store,
        state=state,
        posted=posted,
        now=utcnow() + timedelta(seconds=_LATER),
    )
    reply = result.to_response()
    held = str(reply["stdout"]).count(str(root))
    reply["chars"] -= held * (len(str(root)) - len("<root>"))
    out: dict[str, Any] = dict(call)
    out["reply"] = names.walk(reply)
    out["rows"] = [
        [kind, names.text(session), names.walk(json.loads(payload))]
        for _, kind, session, payload in _rows(store, before)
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
        recall.WORDS.clear()
        names = _Names(w.root)
        try:
            cfg = _config(w, case.get("config", {}))
            for seed in case.get("seeds", []):
                names.seen.append(_seeded(w, store, cfg, seed, names.seen))
            os.chdir(w.root / "alpha")
            state = RecallState()
            calls = []
            for c in case["calls"]:
                if c.get("fresh"):
                    state = RecallState()
                calls.append(_run(w, store, cfg, state, names, c))
        finally:
            logger.removeHandler(logs)
            recall.WORDS.clear()
            store.close()
            identity._CURRENT.reset(kept)
        return {
            "kind": "case",
            "case": case["case"],
            "config": case.get("config", {}),
            "seeds": case.get("seeds", []),
            "calls": calls,
            "logs": [names.text(line) for line in logs.lines],
        }


def generate() -> dict[str, bytes]:
    rows = [_case(case) for case in _CASES]
    header = {
        "fixture": "hook_prompt",
        "read": " ".join((__doc__ or "").split("\n\n", 1)[1].split()),
        "rows": len(rows),
    }
    return {"hook_prompt.jsonl": jsonl([header, *rows])}


if __name__ == "__main__":
    print(json.dumps(sorted(generate())))
