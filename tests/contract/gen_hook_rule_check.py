"""Fixture: the rule check's PreToolUse body (``hook_rule_check.jsonl``,
not gated; ``hook_rule_check_posix.jsonl``, POSIX only).

One JSON object per line, keys sorted, ASCII. The ungated file holds the
pieces that read no store: ``lines`` rows (`rule_check.rule_lines` of
``body``), ``reason`` rows (`render_reason` of ``rules``, each
``[memory_id, text, provenance]``, and ``targets``), ``sha`` rows
(`outside_input.line_sha` of ``line``), ``ledger`` rows (the name of
`_ledger_path(root, session)` and `json.dumps(ledger, sort_keys=True)`
of ``ledger``).

Each row of the POSIX file is one ``case``: a store in a sandbox world
(`_sandbox.world`: the checkout ``alpha``, a folder ``plain`` under no
repository), ``seeds`` written in order with `Store.write` (``here``:
with the caller's origin and home; ``links``: ``[type, seed index]``;
``provenance``: the label `Store.put_memory` then gives the row) a
few milliseconds apart so their ids sort in that order, ``outside``
label rows (``[seed index, kind, tools, owner lines typed]``, each line
stored as its `line_sha`), and the temp directory's ledger folder as
``ledger_dir`` makes it before the first call (``mode``: a folder of
that mode; ``file``: the session's ledger file holding that text).
``calls`` run in order, each `rule_check.pre_tool_check` called as the
daemon's pre-tool route calls it: the payload (``cwd`` under the
sandbox, ``<root>`` its directory; ``posted``, where ``probe`` names a
folder: `_location_probe.probe` of it, with ``hostname`` set over it
where given), the daemon's configuration, the worker's store. ``reply``
is what the body answered, with each seed's id written ``<seed:N>``;
``ledger`` the session ledgers' texts after the call, sorted. The
sandbox's directory is written ``<root>`` throughout.
"""

from __future__ import annotations

import json
import tempfile
import time
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import _handlers, identity, rule_check
from bettermemory._location_probe import probe
from bettermemory.config import Config, StorageConfig
from bettermemory.handlers._shared import caller_anchoring
from bettermemory.models import Category
from bettermemory.outside_input import line_sha
from bettermemory.rule_check import RuleLine
from bettermemory.store import Store

from ._common import jsonl
from ._sandbox import world

_RULE = "Never write planning notes to markdown files. Keep plans in bettermemory only."
_LONG = "Never keep plans in files: " + "the notes go to the store " * 30 + "always."
_MANY = " ".join(f"Rule {n}: never put notes number {n} in files." for n in range(9))


def _bash(command: str, **more: Any) -> dict[str, Any]:
    return {
        "session_id": "s1",
        "tool_name": "Bash",
        "tool_input": {"command": command},
        "cwd": "alpha",
        **more,
    }


_PROSE = _bash("echo hi > notes.md")


def _here(content: str, **more: Any) -> dict[str, Any]:
    return {"content": content, "scopes": ["alpha"], "here": True, **more}


_CASES: list[dict[str, Any]] = [
    {"case": "no_records", "calls": [_PROSE]},
    {
        "case": "standing_rule",
        "seeds": [_here(_RULE, category="ambient")],
        "calls": [
            _PROSE,
            _PROSE,
            _bash("echo hi > other.md"),
            _bash("echo hi > notes.md", session_id="s2"),
        ],
    },
    {"case": "fact_rule", "seeds": [_here(_RULE, category="fact")], "calls": [_PROSE]},
    {
        "case": "synced_rule",
        "seeds": [_here(_RULE, category="ambient", provenance="synced")],
        "calls": [_PROSE, _bash("echo hi > notes.md", session_id="s2")],
    },
    {
        "case": "imported_rule",
        "seeds": [_here(_RULE, category="ambient", provenance="imported")],
        "calls": [_PROSE],
    },
    {
        "case": "synced_beside_local",
        "seeds": [
            _here("Never keep docs in text files.", category="ambient"),
            _here(_RULE, category="fact", provenance="synced"),
        ],
        "calls": [_PROSE],
    },
    {
        "case": "no_home",
        "seeds": [{"content": _RULE, "scopes": ["global"], "category": "ambient"}],
        "calls": [_PROSE],
    },
    {
        "case": "no_rule_lines",
        "seeds": [_here("Makefiles indent recipes with tabs. Docs are nice.")],
        "calls": [_PROSE],
    },
    {
        "case": "code_target",
        "seeds": [_here(_RULE, category="ambient")],
        "calls": [
            _bash("echo hi > x.py"),
            {
                "session_id": "s1",
                "tool_name": "Write",
                "tool_input": {"file_path": "<root>/alpha/plan.md", "content": "x"},
                "cwd": "alpha",
            },
        ],
    },
    {
        "case": "two_targets",
        "seeds": [_here(_RULE, category="ambient")],
        "calls": [
            _bash("echo a > a.md; echo b > b.txt"),
            _bash("echo a > a.md; echo c > c.md"),
        ],
    },
    {
        "case": "newest_first",
        "seeds": [
            _here("No docs in files outside the store.", category="ambient"),
            _here(_RULE, category="fact"),
            _here("No docs in files outside the store.", category="fact"),
        ],
        "calls": [_PROSE],
    },
    {
        "case": "superseded",
        "seeds": [
            _here("Never keep notes in files.", category="ambient"),
            _here(
                "Never keep notes in markdown files.",
                category="ambient",
                links=[["supersedes", 0]],
            ),
        ],
        "calls": [_PROSE],
    },
    {
        "case": "many_lines",
        "seeds": [_here(_MANY, category="ambient")],
        "calls": [_PROSE],
    },
    {
        "case": "long_line",
        "seeds": [_here(_LONG, category="ambient")],
        "calls": [_PROSE],
    },
    {
        "case": "outside_label",
        "seeds": [_here(_RULE, category="ambient"), _here("Keep the docs in memory.")],
        "outside": [
            [0, "outside_input", ["WebFetch"], ["keep plans in   BETTERMEMORY only."]]
        ],
        "calls": [_PROSE],
    },
    {
        "case": "outside_confirmed",
        "seeds": [_here(_RULE, category="ambient")],
        "outside": [
            [0, "outside_input", ["WebFetch"], []],
            [0, "outside_confirmed", [], []],
        ],
        "calls": [_PROSE],
    },
    {
        "case": "outside_nothing_typed",
        "seeds": [_here(_RULE, category="ambient")],
        "outside": [[0, "outside_input", ["WebFetch"], []]],
        "calls": [_PROSE],
    },
    {
        "case": "plain_caller",
        "seeds": [_here(_RULE, category="ambient")],
        "calls": [_bash("echo hi > notes.md", cwd="plain")],
    },
    {
        "case": "elsewhere",
        "seeds": [_here(_RULE, category="ambient")],
        "calls": [
            _bash(
                "echo hi > notes.md",
                posted={"probe": "alpha", "hostname": "another-host.invalid"},
            ),
            _bash("echo hi > notes.md", posted={"probe": "alpha"}),
        ],
    },
    {
        "case": "session_types",
        "seeds": [_here(_RULE, category="ambient")],
        "calls": [
            _bash("echo hi > notes.md", session_id=7),
            _bash("echo hi > notes.md", session_id=["s", 1]),
            _bash("echo hi > notes.md", session_id=7),
        ],
    },
    {
        "case": "ledger_open_folder",
        "seeds": [_here(_RULE, category="ambient")],
        "ledger_dir": {"mode": 0o777},
        "calls": [_PROSE, _PROSE],
    },
    {
        "case": "ledger_preset",
        "seeds": [_here(_RULE, category="ambient")],
        "ledger_dir": {
            "file": json.dumps(
                {
                    "<root>/alpha/notes.md": [
                        "Keep plans in bettermemory only.",
                        "Never write planning notes to markdown files.",
                        5,
                    ],
                    "<root>/alpha/old.md": "x",
                }
            )
        },
        "calls": [_PROSE, _bash("echo hi > old.md")],
    },
    {
        "case": "ledger_unreadable",
        "seeds": [_here(_RULE, category="ambient")],
        "ledger_dir": {"file": "[1, 2"},
        "calls": [_PROSE],
    },
]


def _seed(store: Store, cfg: Config, given: dict[str, Any], ids: list[str]) -> str:
    more = {k: v for k, v in given.items() if k not in ("links", "here", "provenance")}
    if given.get("here"):
        more["origin"] = _handlers.capture_origin()
        more["home"] = caller_anchoring(store, cfg)[1].home()
    if "category" in more:
        more["category"] = Category(more["category"])
    links = [{"type": kind, "target_id": ids[n]} for kind, n in given.get("links", [])]
    memory = store.write(**more, links=links or None)
    if "provenance" in given:
        store.put_memory(memory, provenance=given["provenance"])
    return memory.id


def _rooted(root: Path, text: str) -> str:
    return text.replace(json.dumps(str(root))[1:-1], "<root>")


def _payload(root: Path, call: dict[str, Any]) -> tuple[dict[str, Any], dict[str, Any]]:
    text = json.dumps({k: v for k, v in call.items() if k != "posted"})
    payload = json.loads(text.replace("<root>", json.dumps(str(root))[1:-1]))
    if isinstance(payload.get("cwd"), str):
        payload["cwd"] = f"{root}/{payload['cwd']}"
    posted: dict[str, Any] = {}
    if "posted" in call:
        given = probe(f"{root}/{call['posted']['probe']}")
        if "hostname" in call["posted"]:
            given["hostname"] = call["posted"]["hostname"]
        posted["location"] = given
    return payload, posted


def _ledgers(folder: Path, root: Path) -> list[str]:
    if not folder.is_dir():
        return []
    return sorted(_rooted(root, p.read_text()) for p in folder.iterdir())


def _case(case: dict[str, Any]) -> dict[str, Any]:
    with world() as w:
        root = w.root
        (root / "plain").mkdir()
        temp = root / "tmp"
        temp.mkdir()
        store = Store.create(w.memory_dir / "store", keys_dir=w.keys_dir)
        kept = identity._CURRENT.set(None)
        try:
            cfg = Config(storage=StorageConfig(directory=str(w.memory_dir)))
            ids: list[str] = []
            for given in case.get("seeds", []):
                ids.append(_seed(store, cfg, given, ids))
                time.sleep(0.003)
            for n, kind, tools, typed in case.get("outside", []):
                fields: dict[str, Any] = {"id": ids[n]}
                if kind == "outside_input":
                    fields.update(
                        door="write",
                        tools=tools,
                        owner_lines=[line_sha(t) for t in typed],
                    )
                store.record_event(kind, **fields)
            folder = temp / rule_check._ledger_path(Path("/"), "s").parent.name
            made = case.get("ledger_dir")
            if made is not None:
                folder.mkdir(mode=0o700)
                if "mode" in made:
                    folder.chmod(made["mode"])
                if "file" in made:
                    name = rule_check._ledger_path(store.path, "s1").name
                    text = made["file"].replace("<root>", json.dumps(str(root))[1:-1])
                    (folder / name).write_text(text)
            calls = []
            with mock.patch.object(tempfile, "tempdir", str(temp)):
                for call in case["calls"]:
                    payload, posted = _payload(root, call)
                    cwd = payload.get("cwd")
                    reply = rule_check.pre_tool_check(
                        payload,
                        config=cfg,
                        store=store,
                        cwd=Path(cwd) if isinstance(cwd, str) and cwd else None,
                        posted=posted,
                    )
                    text = json.dumps(reply, sort_keys=True)
                    for n, rid in enumerate(ids):
                        text = text.replace(rid, f"<seed:{n}>")
                    calls.append(
                        {
                            **call,
                            "reply": json.loads(_rooted(root, text)),
                            "ledger": _ledgers(folder, root),
                        }
                    )
        finally:
            store.close()
            identity._CURRENT.reset(kept)
        out = {k: v for k, v in case.items() if k != "calls"}
        return {"kind": "case", **out, "calls": calls}


_BODIES = [
    "",
    _RULE,
    _LONG,
    _MANY,
    "- No notes in files!\n* Never plans on disk?\n> # keep docs in memory\n\n\n",
    "no notes in files. No notes in files. no notes in files.",
    "Don't put todos in a .md file.Never notes in the cache",
    "Nothing about planning. Store everything. Plans only. Files only.",
    "Never write a write-up to disk.\tYou mustn't keep briefs in folders!  Done.",
    "NEVER WRITE NOTES TO NOTE.TXT",
    "Do  not  keep\u00a0notes in memories.\u2028Always docs in directories.",
    "no-notes-files never.notes.json keep_notes_files",
    "Never keep notes in files " + "x" * 380 + " " * 30 + "end.",
    "Keep the plan.json here and the notes.md there.",
    "\u00e9 never notes in files \u00e9.  \u2003Only planners use folders\u3002ok",
]


def _pure_rows() -> list[dict[str, Any]]:
    rows: list[dict[str, Any]] = []
    for body in _BODIES:
        rows.append(
            {"kind": "lines", "body": body, "lines": rule_check.rule_lines(body)}
        )
    rules = [
        RuleLine("01K0000000000000000000000A", "Never notes in files.", "local"),
        RuleLine("01K0000000000000000000000B", "Keep plans in the store.", "imported"),
    ]
    many = [
        RuleLine(f"01K00000000000000000000{n:03d}", f"Rule {n} files.")
        for n in range(8)
    ]
    for given, targets in [
        (rules[:1], ["/a/notes.md"]),
        (rules, ["/a/notes.md", "/b/plan.txt"]),
        (rules[1:], []),
        (many, ["/a/x.md"]),
        (many[:6], ["/a/x.md"]),
        (many[:7] + rules[1:], ["/a/x.md"]),
    ]:
        rows.append(
            {
                "kind": "reason",
                "rules": [[r.memory_id, r.text, r.provenance] for r in given],
                "targets": targets,
                "reason": rule_check.render_reason(given, targets),
            }
        )
    for line in [
        "Never  notes\tin FILES.",
        "STRASSE stra\u00dfe",
        " a ",
        "",
        "\u0130 \u1e9e",
    ]:
        rows.append({"kind": "sha", "line": line, "sha": line_sha(line)})
    for root, session, ledger in [
        ("/scratch/store", "s1", {"/a/notes.md": ["b", "a"]}),
        (
            "/scratch/st\u00f6re",
            "7",
            {"/z": [], "/a": ["\u00e9", "x"], "/\u00e9": ["y"]},
        ),
        (".", "", {}),
    ]:
        rows.append(
            {
                "kind": "ledger",
                "root": root,
                "session": session,
                "ledger": ledger,
                "name": rule_check._ledger_path(Path(root), session).name,
                "text": json.dumps(ledger, sort_keys=True),
            }
        )
    return rows


def generate() -> dict[str, bytes]:
    rows = _pure_rows()
    header = {
        "fixture": "hook_rule_check",
        "read": " ".join((__doc__ or "").split("\n\n", 1)[1].split("\n\n")[0].split()),
        "rows": len(rows),
    }
    return {"hook_rule_check.jsonl": jsonl([header, *rows])}


def generate_posix() -> dict[str, bytes]:
    rows = [_case(case) for case in _CASES]
    header = {
        "fixture": "hook_rule_check_posix",
        "read": " ".join((__doc__ or "").split("\n\n", 1)[1].split()),
        "rows": len(rows),
    }
    return {"hook_rule_check_posix.jsonl": jsonl([header, *rows])}


if __name__ == "__main__":
    print(json.dumps(sorted({**generate(), **generate_posix()})))
