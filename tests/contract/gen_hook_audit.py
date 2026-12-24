"""Fixture: the Stop audit over a real store (``hook_audit.jsonl``, POSIX
only).

One JSON object per line, keys sorted, ASCII. Each row of kind ``case``
is one store in a sandbox world (`_sandbox.world`: the checkout
``alpha``, a folder ``plain`` under no repository) and the reference's
own `hook.audit_transcript`, called as the daemon's Stop route calls it
(`daemon._add_stop_route`): the daemon's configuration (``config``: the
settings the case changes, by section and key), the worker's store, one
`RecallState` for the case (the daemon's; a call with ``fresh`` true runs
over a new one from there on), ``posted`` as `daemon._posted` keeps it.

``seeds`` are written first, in order, from the folder each names
(``at``), as `gen_hook_brief_project` writes its own: `Store.write` of
the ``content`` and ``scopes``, with the origin
`_handlers.capture_origin` captures there and the home the caller's
resolution gives, and the ``source`` and ``days`` where a seed has them.
Seed N's id is ``<ulid:N>``. ``events`` are
then recorded in order, each through `events.Recorder(store=,
session_id=, enabled=True, worktree_root=)` with the folder ``at`` as the
worktree root and the fields given (``<ulid:N>`` in a field is seed N's
id). ``transcripts`` are written as JSON lines, one row each: ``user``
or ``assistant`` text, ``ago`` the seconds before the wall clock its
``timestamp`` reads, an optional ``prompt_id`` (``promptId``).

``calls`` run in order. Each names its ``transcript`` and holds the
payload's values (``session_id``, ``cwd`` as a folder of the sandbox,
``dry_run``, ``assistant_message``, ``harness``, ``prompt_id``,
``posted``: ``probe`` names the folder `_location_probe.probe` reads)
and what the body answered: ``reply``, the report's dict or None, and
``rows``, the log rows of the audit's kinds the call wrote, each
``[kind, session, payload]`` with the payload parsed. The hook's clock
(`hook.utcnow`, `hook._utcnow`) reads the wall clock plus 120 seconds,
past the probe's creation shield.

Values the run mints are written as placeholders: a ULID as
``<ulid:N>`` (numbered by first appearance in the case, the seeds first),
a time stamp as ``<stamp>``; the sandbox's directory is ``<root>``
throughout. ``logs``: what `bettermemory.hook` and `bettermemory.recall`
warned.
"""

from __future__ import annotations

import json
import logging
import os
import re
from dataclasses import replace
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from bettermemory import hook, identity
from bettermemory._location_probe import probe
from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.recall_state import RecallState
from bettermemory.store import Store

from ._common import jsonl
from ._sandbox import world
from .gen_hook_brief_project import _seeded

#: The seconds past the wall clock the hook's clock reads, so the seeds
#: stand past the probe's creation shield (60 s).
_LATER = 120
#: The rows the Stop audit writes.
_KINDS = frozenset(
    {"turn_audited", "search_miss", "use", "review_unanswered", "segment_opened"}
)
_ULID = re.compile(r"(?<![0-9A-Za-z])[0-9A-HJKMNP-TV-Z]{26}(?![0-9A-Za-z])")
_STAMP = re.compile(
    r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:\d{2})?"
)
#: A review minted long before the run: its chain is read back to then.
_REVIEW = "01HZ00000000000000000000AB"

_P = "which character do Makefiles indent recipe lines with"
_MAKE: list[dict[str, Any]] = [
    {"content": "Makefiles indent recipe lines with a tab.", "scopes": ["build"]},
    {"content": "Makefiles in alpha use tabs, never spaces.", "scopes": ["build"]},
    {"content": "The indent of a Makefile recipe is one tab.", "scopes": ["build"]},
]
_QUOTED = (
    "Recipe lines need a tab. Makefiles in alpha use tabs, never spaces, "
    "so every recipe line in this repository starts with one tab character."
)


def _seed(
    content: str, scopes: list[str], at: str = "alpha", **more: Any
) -> dict[str, Any]:
    return {"content": content, "scopes": scopes, "at": at, **more}


#: Two seeds written outside any project and one in ``alpha``: the probe's
#: top hit is not the caller's project, so a turn that searched nothing is
#: a miss.
_SEEDS = [_seed(**m, at=a) for m, a in zip(_MAKE, ["plain", "plain", "alpha"])]


def _row(kind: str, text: str, ago: int, **more: Any) -> dict[str, Any]:
    return {kind: text, "ago": ago, **more}


def _turn(
    prompt: str, reply: str | None = "Use tabs.", **more: Any
) -> list[dict[str, Any]]:
    rows = [_row("user", prompt, 300, **more)]
    if reply is not None:
        rows.append(_row("assistant", reply, 290, **more))
    return rows


def _call(transcript: str = "t", **more: Any) -> dict[str, Any]:
    return {"transcript": transcript, "session_id": "s1", "cwd": "alpha", **more}


_SEARCH = {
    "kind": "search",
    "session": "sess_a",
    "at": "alpha",
    "fields": {"query": "Makefiles", "returned": ["<ulid:1>", "<ulid:2>"]},
}

_CASES: list[dict[str, Any]] = [
    {"case": "empty_store", "transcripts": {"t": _turn(_P)}, "calls": [_call()]},
    {
        "case": "no_owner_prompt",
        "transcripts": {"t": _turn("<task-notification>done</task-notification>")},
        "calls": [_call()],
    },
    {
        "case": "no_turn",
        "transcripts": {"t": [_row("assistant", "hello", 10)]},
        "calls": [_call()],
    },
    {
        "case": "no_reply",
        "transcripts": {"t": _turn(_P, None)},
        "calls": [_call(), _call(assistant_message="From the payload.")],
    },
    {
        "case": "repeat",
        "seeds": _SEEDS,
        "transcripts": {"t": _turn(_P)},
        "calls": [_call(), _call(), _call(session_id="s2")],
    },
    {
        "case": "miss_telemetry_off",
        "config": {"telemetry": {"enabled": False}},
        "seeds": _SEEDS,
        "transcripts": {"t": _turn(_P)},
        "calls": [_call()],
    },
    {
        "case": "dry_run",
        "seeds": _SEEDS,
        "transcripts": {"t": _turn(_P)},
        "calls": [_call(dry_run=True), _call()],
    },
    {
        "case": "settles",
        "seeds": _SEEDS,
        "events": [
            _SEARCH,
            {
                "kind": "review_issued",
                "session": "sess_a",
                "at": "alpha",
                "fields": {"review_id": _REVIEW, "related": []},
            },
        ],
        "transcripts": {"t": _turn(_P, _QUOTED, prompt_id="p1")},
        "calls": [_call(prompt_id="p1", harness="claude-code"), _call(prompt_id="p1")],
    },
    {
        "case": "settles_elsewhere",
        "seeds": _SEEDS,
        "events": [_SEARCH],
        "transcripts": {"t": _turn(_P, _QUOTED)},
        "calls": [_call(cwd="plain")],
    },
    {
        "case": "interrupted",
        "seeds": _SEEDS,
        "transcripts": {
            "t": [
                _row("user", "how are Makefile recipes indented", 900, prompt_id="p0"),
                _row("assistant", "Looking.", 890, prompt_id="p0"),
                _row("user", "[Request interrupted by user]", 880, prompt_id="p0"),
                _row("user", _P, 300, prompt_id="p1"),
                _row("assistant", "Use tabs.", 290, prompt_id="p1"),
            ]
        },
        "calls": [_call(prompt_id="p1"), _call(prompt_id="p1", fresh=True)],
    },
    {
        "case": "harness_codex",
        "seeds": _SEEDS,
        "transcripts": {"t": _turn(_P, prompt_id="p9")},
        "calls": [_call(harness="codex", prompt_id="p9")],
    },
    {
        "case": "probed",
        "seeds": _SEEDS,
        "transcripts": {"t": _turn(_P)},
        "calls": [_call(posted={"probe": "alpha"})],
    },
    {
        "case": "plain_folder",
        "seeds": [_seed(**_MAKE[0], at="plain")],
        "transcripts": {"t": _turn(_P)},
        "calls": [_call(cwd="plain")],
    },
    {
        # A fact past its lifetime is no hit, in the turn audited and in
        # the interrupted one before it.
        "case": "lapsed",
        "seeds": [
            _seed(**_MAKE[0], at="plain", days=91, source="inferred"),
            _seed(**_MAKE[1], at="plain", days=80, source="inferred"),
            _seed(**_MAKE[2], days=91, source="inferred"),
        ],
        "transcripts": {
            "t": [
                _row("user", "how are Makefile recipes indented", 900, prompt_id="p0"),
                _row("assistant", "Looking.", 890, prompt_id="p0"),
                _row("user", "[Request interrupted by user]", 880, prompt_id="p0"),
                *_turn(_P, prompt_id="p1"),
            ]
        },
        "calls": [_call(prompt_id="p1")],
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

    def back(self, value: Any) -> Any:
        """A field's ``<ulid:N>`` as the id it names."""
        if isinstance(value, str):
            return re.sub(
                r"<ulid:(\d+)>", lambda m: self.seen[int(m.group(1)) - 1], value
            )
        if isinstance(value, list):
            return [self.back(v) for v in value]
        return value


def _rows(store: Store, after: int) -> list[tuple[str, str, str]]:
    got = store._conn.execute(
        "SELECT kind, session, payload FROM log WHERE seq > ? ORDER BY seq",
        (after,),
    )
    return [(str(k), str(n), str(p)) for k, n, p in got if k in _KINDS]


def _last(store: Store) -> int:
    row = store._conn.execute("SELECT COALESCE(MAX(seq), 0) FROM log").fetchone()
    return int(row[0])


def _transcript(path: Path, rows: list[dict[str, Any]], wall: datetime) -> None:
    lines = []
    for r in rows:
        stamp = (wall - timedelta(seconds=r["ago"])).isoformat().replace("+00:00", "Z")
        if "user" in r:
            row: dict[str, Any] = {
                "type": "user",
                "message": {"role": "user", "content": r["user"]},
                "timestamp": stamp,
            }
        else:
            row = {
                "type": "assistant",
                "message": {"content": [{"type": "text", "text": r["assistant"]}]},
                "timestamp": stamp,
            }
        if "prompt_id" in r:
            row["promptId"] = r["prompt_id"]
        lines.append(json.dumps(row) + "\n")
    path.write_text("".join(lines), encoding="utf-8")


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
    before = _last(store)
    reply = hook.audit_transcript(
        transcript_path=Path(f"{root}/{call['transcript']}.jsonl"),
        session_id=call["session_id"],
        config=cfg,
        store=store,
        cwd=Path(f"{root}/{call['cwd']}"),
        dry_run=bool(call.get("dry_run", False)),
        assistant_message=call.get("assistant_message"),
        harness=call.get("harness"),
        prompt_id=call.get("prompt_id"),
        state=state,
        posted=posted,
    )
    out: dict[str, Any] = dict(call)
    out["reply"] = names.walk(reply)
    out["rows"] = [
        [kind, names.text(session), names.walk(json.loads(payload))]
        for kind, session, payload in _rows(store, before)
    ]
    return out


class _Logs(logging.Handler):
    def __init__(self) -> None:
        super().__init__()
        self.lines: list[str] = []

    def emit(self, record: logging.LogRecord) -> None:
        self.lines.append(f"{record.name}: {record.getMessage()}")


def _case(case: dict[str, Any]) -> dict[str, Any]:
    with world() as w:
        (w.root / "plain").mkdir()
        store = Store.create(w.memory_dir / "store", keys_dir=w.keys_dir)
        kept = identity._CURRENT.set(None)
        logs = _Logs()
        loggers = [
            logging.getLogger(n) for n in ("bettermemory.hook", "bettermemory.recall")
        ]
        for logger in loggers:
            logger.addHandler(logs)
        names = _Names(w.root)
        saved = (vars(hook)["utcnow"], hook._utcnow)

        def later() -> datetime:
            return datetime.now(timezone.utc) + timedelta(seconds=_LATER)

        try:
            cfg = _config(w, case.get("config", {}))
            for seed in case.get("seeds", []):
                names.seen.append(_seeded(w, store, cfg, seed, names.seen))
            for event in case.get("events", []):
                recorder = Recorder(
                    store=store,
                    session_id=event["session"],
                    enabled=True,
                    worktree_root=str(w.root / event["at"]),
                )
                fields = {k: names.back(v) for k, v in event["fields"].items()}
                recorder.record(event["kind"], **fields)
            wall = datetime.now(timezone.utc)
            for name, rows in case.get("transcripts", {}).items():
                _transcript(w.root / f"{name}.jsonl", rows, wall)
            os.chdir(w.root / "alpha")
            vars(hook)["utcnow"] = later
            hook._utcnow = later
            state = RecallState()
            calls = []
            for c in case["calls"]:
                if c.get("fresh"):
                    state = RecallState()
                calls.append(_run(w, store, cfg, state, names, c))
        finally:
            vars(hook)["utcnow"], hook._utcnow = saved
            for logger in loggers:
                logger.removeHandler(logs)
            store.close()
            identity._CURRENT.reset(kept)
        return {
            "kind": "case",
            "case": case["case"],
            "config": case.get("config", {}),
            "seeds": case.get("seeds", []),
            "events": case.get("events", []),
            "transcripts": case.get("transcripts", {}),
            "calls": calls,
            "logs": [names.text(line) for line in logs.lines],
        }


def generate() -> dict[str, bytes]:
    rows = [_case(case) for case in _CASES]
    header = {
        "fixture": "hook_audit",
        "read": " ".join((__doc__ or "").split("\n\n", 1)[1].split()),
        "rows": len(rows),
    }
    return {"hook_audit.jsonl": jsonl([header, *rows])}


if __name__ == "__main__":
    print(json.dumps(sorted(generate())))
