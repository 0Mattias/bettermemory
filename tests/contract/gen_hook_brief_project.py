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
resolution gives, the ``category`` and the ``source`` where one is given,
a standing answer of ``standing`` (source ``review``, answered by
``fixture``) where one is given, and ``links``: each ``[type, n]`` a link
to seed n (from 0). A seed with ``days`` (its last change that long ago)
or ``said`` (how often the user said it) is put again as such a record
(`Store.put_memory`) before its answer. ``files`` are written first, each
the text of a file by its path in the sandbox (the project file of a
folder of ``alpha``).
Seed N's id is ``<ulid:N>`` (from 1). ``outside`` names the seeds an
``outside_input`` row labels (door ``commit``, session ``seed``);
``events`` the log rows recorded after them (session ``seed``), each
``[kind, n, fields]``: the ``id`` of seed n in a ``show``, its ``ids`` in
a ``use``;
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
from datetime import timedelta
from pathlib import Path
from typing import Any

from bettermemory import _handlers, identity, recall
from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.handlers._shared import caller_anchoring
from bettermemory.models import utcnow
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

#: The id the project file of ``alpha/part`` binds.
_PART = "bmp_0123456789ABCDEFGHJKMNPQRS"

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
    {
        # Whose rules apply where: the project's own, the ones written
        # outside any, and of those the ones that name a project there only.
        "case": "rules_everywhere",
        "seeds": [
            _s("Reviews go to Ana.", standing=0.9),
            _s("Ask before a force push.", at="plain", standing=0.9),
            _s("Beta ships on Fridays only.", at="beta", standing=0.9),
            _s(
                "Never deploy it on Friday.",
                at="plain",
                standing=0.9,
                scopes=["projects:beta"],
            ),
            _s(
                "Tag every release here.",
                at="plain",
                standing=0.9,
                scopes=["projects:alpha"],
            ),
            _s("Plain notes are no rule.", at="plain"),
        ],
        "calls": [_c(), _c(cwd="beta", session_id="s2"), _c(cwd="plain")],
    },
    {
        # A folder that is a project of its own: its rules are not its
        # parent's, and an exception there takes no rule from the parent.
        "case": "rules_sub_project",
        "files": {
            "alpha/part/bettermemory.toml": '[project]\nid = "%s"\nname = "part"\n'
            % _PART
        },
        "seeds": [
            _s("Every module has a test.", standing=0.9),
            _s("Part rule: no network.", at="alpha/part", standing=0.9),
            _s(
                "Not in part.",
                at="alpha/part",
                standing=0.9,
                links=[["supersedes", 0]],
            ),
            _s("Step nine.", scopes=["key:release"]),
            _s("Step two.", at="alpha/part", scopes=["key:release"]),
        ],
        "calls": [_c(), _c(cwd="alpha/part", session_id="s2")],
    },
    {
        # A record no agent answered for is a rule by its words: where it
        # names itself one, or the user said it and it directs.
        "case": "rules_by_words",
        "seeds": [
            _s("Ruling, 2026-10-23: squash every merge.\n\nWhy: history."),
            _s("Never push on Friday.", source="explicit-statement"),
            _s("The job never retries a file.", source="inferred"),
            _s("Always ask Ana first.", source="user-correction", standing=0.1),
            _s("Rule: maybe rebase?", category="hunch"),
            _s("Reviews go to Ana.", standing=0.9, days=30),
            _s("Must run make lint.", source="explicit-statement", at="plain"),
        ],
        "calls": [_c(), _c(session_id="s2")],
    },
    {
        "case": "rules_merged",
        "seeds": [
            _s("No plans in files.", at="plain", standing=0.9, said=3),
            _s("no plans\n in  FILES.\n\nWhy: they rot.", standing=0.9),
            _s("New.", standing=0.9),
            _s("Said twice.", standing=0.9, days=300, said=2),
            _s("Rule: ship\u00a0small.", standing=0.9, days=2),
            _s("rule: SHIP small.\n\nWhy: reviews.", days=1),
        ],
        "conflicts": [["cf-0123456789abcdef", 1, 2]],
        "calls": [_c()],
    },
    {
        "case": "rules_past_the_ceiling",
        "seeds": [
            *(
                _s(
                    f"Rule {n:02d} of the build: "
                    + "keep each step apart, " * 24
                    + f"and name it {n}. "
                    + "It has a reason that is long. " * 8,
                    standing=0.9,
                )
                for n in range(14)
            ),
            *(
                _s(
                    f"Everywhere {n}: " + "write what was run " * 12 + "down.",
                    at="plain",
                    standing=0.9,
                )
                for n in range(6)
            ),
            _s("Three of five.\n\nNext: docs.", scopes=["key:release"]),
            _RECENT[0],
        ],
        "calls": [_c(), _c(), _c()],
    },
    {
        "case": "values",
        "seeds": [
            _s("One of five.", scopes=["key:release"], days=2),
            _s("Two of five.\n\nNext: docs.", scopes=["key:release"], days=1),
            _s("The build server is down.", scopes=["infra", "key:ci"]),
            _s("Global slot.", at="plain", scopes=["key:life"]),
            _s("Maybe red.", scopes=["key:ci"], category="hunch"),
            _s("Rule: the freeze is on.", scopes=["key:freeze"]),
        ],
        "calls": [_c(), _c(), _c(source="clear")],
    },
    {
        # Each kind past its lifetime, one a moment short of it, and two
        # renewed: opened, and used by a reply; a use the server wrote by
        # itself renews nothing. What the user said never lapses, and
        # `Store.write` reads as theirs what names no source.
        "case": "lapsed",
        "seeds": [
            _s("Stale status.", scopes=["key:release"], days=15, source="inferred"),
            _s(
                "The user's own status.",
                scopes=["key:mine"],
                days=15,
                source="explicit-statement",
            ),
            _s("A fact of 80 days.", days=80, source="inferred"),
            _s("A fact of 91 days.", days=91, source="inferred"),
            _s("Opened last week.", days=120, source="inferred"),
            _s("Used last week.", days=120, source="inferred"),
            _s("Only returned last week.", days=120, source="inferred"),
            _s("Rule: old and in force.", days=900),
            _s("An answered rule, older.", days=901, standing=0.9),
        ],
        "events": [
            ["show", 4, {}],
            ["use", 5, {"outcome": "applied"}],
            ["use", 6, {"outcome": "applied", "auto": True}],
        ],
        "calls": [_c()],
    },
    {
        "case": "contradicted",
        "seeds": [
            _s("Two of five.", scopes=["key:release"]),
            _s("Ruling: ship on Friday."),
            _s("The port is 6543."),
            _RECENT[0],
        ],
        "events": [["use", n, {"outcome": "contradicted"}] for n in range(3)],
        "calls": [_c()],
    },
    {
        # A record whose first sentence is too long to show gives its place.
        "case": "openings",
        "seeds": [
            *(
                _s(f"Fact {n} is short. It has a second sentence. And a third.")
                for n in range(9)
            ),
            _s("x" * 700),
        ],
        "calls": [_c()],
    },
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
    answer = None if standing is None else StandingAnswer(standing, "review", "fixture")
    again = "days" in seed or "said" in seed
    memory = store.write(
        content=seed["content"],
        scopes=seed["scopes"],
        origin=origin,
        home=caller.home(),
        category=seed.get("category"),
        links=[{"type": t, "target_id": ids[n]} for t, n in seed.get("links", [])],
        standing=None if again else answer,
        **({"source": seed["source"]} if "source" in seed else {}),
    )
    if again:
        at = utcnow() - timedelta(days=seed.get("days", 0))
        said = seed.get("said", 1)
        update = {"created": at, "updated": at}
        if said > 1:
            update |= {"corroborations": said - 1, "last_corroborated": at}
        store.put_memory(memory.model_copy(update=update))
        if answer is not None:
            store.put_standing(memory.id, answer)
    return memory.id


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
        for name, content in case.get("files", {}).items():
            (w.root / name).parent.mkdir(parents=True)
            (w.root / name).write_text(content)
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
            for kind, n, fields in case.get("events", []):
                named = {"id": ids[n]} if kind == "show" else {"ids": [ids[n]]}
                Recorder(store=store, session_id="seed").record(kind, **named, **fields)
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
            "files": case.get("files", {}),
            "outside": case.get("outside", []),
            "events": case.get("events", []),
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
