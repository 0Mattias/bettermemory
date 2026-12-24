"""Fixture: the two recall hook bodies over a real store
(``hook_recall.jsonl``, not gated).

One JSON object per line, keys sorted, ASCII. Each row of kind ``case`` is
one store in a sandbox world (`_sandbox.world`: the checkout ``alpha``, a
folder ``plain`` under no repository) and the reference's own
`recall.prompt_recall` and `recall.session_brief`, called as the daemon's
hook routes call them (`daemon._add_prompt_route`,
`_add_session_start_route`): the daemon's configuration (``config``: the
settings the case changes, by section and key), the worker's store, a new
`RecallState` a case, ``posted`` as `daemon._posted` keeps it. The
process works from ``where``.

``calls`` run in order, `recall.WORDS` cleared before the first. Each
holds ``fn`` (``prompt`` or ``brief``), the payload's values (``prompt``,
``session_id``, ``harness``, ``prompt_id``, ``transcript_path``, ``cwd``
as a path under the sandbox, ``"<root>"`` its directory; ``posted``,
where ``probe`` names a folder: `_location_probe.probe` of it, with
``hostname`` set over the probe's where given), and what the body
answered:

- ``reply``: `HookResult.to_response()`, where the body answered before
  any record is read: `_prompt_turn` answered early, or the session
  brief's `_caller_resolution` asked the next question;
- ``past``: the step the body went on to (``_prompt_turn`` or
  ``_caller_resolution``), where it did; the reply is then a later
  unit's to pin, and absent here.

A reply's ``chars`` counts the sandbox's directory as ``<root>``.
``words``: `recall.WORDS` after the call, each key as ``[checkout,
prompts]`` (its store path is always the case's store) in recency order.
``logs``: what `bettermemory.recall` warned. The sandbox's directory is
written ``<root>`` throughout.
"""

from __future__ import annotations

import json
import logging
import os
from dataclasses import replace
from pathlib import Path
from typing import Any
from unittest import mock

from bettermemory import identity, recall
from bettermemory.location import Exchange
from bettermemory._location_probe import probe
from bettermemory.config import Config, StorageConfig
from bettermemory.recall_state import RecallState
from bettermemory.store import Store

from ._common import jsonl
from ._sandbox import world

_P = "how do I indent Makefiles"
_LONG = ("tabs before every recipe line " * 80).strip()


def _prompt(prompt: str, **more: Any) -> dict[str, Any]:
    return {
        "fn": "prompt",
        "prompt": prompt,
        "session_id": "s1",
        "cwd": "alpha",
        **more,
    }


def _brief(**more: Any) -> dict[str, Any]:
    return {"fn": "brief", "session_id": "s1", "cwd": "alpha", **more}


_CASES: list[dict[str, Any]] = [
    {"case": "prompt_in_checkout", "calls": [_prompt(_P, prompt_id="p1")]},
    {
        "case": "prompt_composed",
        "calls": [
            _prompt("<task-notification>done</task-notification>"),
            _prompt("  <cross-session-message from=x>hi</cross-session-message>"),
            _prompt("Another Claude session sent a message: hello"),
            _prompt("[Request interrupted by user]"),
            _prompt("<system-reminder>only this</system-reminder>"),
        ],
    },
    {
        "case": "prompt_envelopes",
        "calls": [
            _prompt("<system-reminder>a</system-reminder> hi there"),
            _prompt(
                "<SYSTEM-REMINDER x=1>a\nb</system-reminder >and <pasted_content/> here"
            ),
            _prompt("<system-reminder>never closed and then words"),
            _prompt(
                "<artifact-view-context id=1>v</artifact-view-context>look at <b>this</b>"
            ),
            _prompt("words <system-reminderx>kept</system-reminderx> whole"),
        ],
    },
    {"case": "prompt_long", "calls": [_prompt(_LONG)]},
    {
        "case": "prompt_two_checkouts",
        "calls": [
            _prompt("first words in alpha"),
            _prompt("words in plain", cwd="plain"),
            _prompt("second words in alpha", cwd="alpha//./"),
            _prompt("third words in alpha", cwd="alpha/"),
        ],
    },
    {"case": "prompt_plain", "where": "plain", "calls": [_prompt(_P, cwd="plain")]},
    {"case": "prompt_no_cwd_plain", "where": "plain", "calls": [_prompt(_P, cwd=None)]},
    {
        "case": "prompt_no_cwd_checkout",
        "where": "alpha",
        "calls": [_prompt(_P, cwd=None)],
    },
    {"case": "prompt_gone", "calls": [_prompt(_P, cwd="gone")]},
    {
        "case": "prompt_off",
        "config": {"behavior": {"prompt_recall": "off"}},
        "calls": [_prompt(_P)],
    },
    {
        "case": "prompt_everywhere_plain",
        "config": {"behavior": {"prompt_recall": "everywhere"}},
        "calls": [_prompt(_P, cwd="plain")],
    },
    {
        "case": "prompt_harness",
        "calls": [_prompt(_P, harness="codex", transcript_path="<root>/t.jsonl")],
    },
    {"case": "prompt_probed", "calls": [_prompt(_P, posted={"probe": "alpha"})]},
    {
        "case": "prompt_probed_elsewhere",
        "calls": [
            _prompt(_P, posted={"probe": "alpha", "hostname": "another-host.invalid"}),
        ],
    },
    {
        "case": "prompt_probed_elsewhere_token",
        "config": {"membership": {"write_token": False}},
        "calls": [
            _prompt(_P, posted={"probe": "alpha", "hostname": "another-host.invalid"}),
        ],
    },
    {"case": "brief_in_checkout", "calls": [_brief()]},
    {"case": "brief_plain", "calls": [_brief(cwd="plain")]},
    {
        "case": "brief_probed_elsewhere",
        "calls": [
            _brief(posted={"probe": "alpha", "hostname": "another-host.invalid"}),
        ],
    },
    {
        "case": "brief_then_prompt",
        "calls": [_brief(), _prompt("after the brief"), _prompt("and again")],
    },
]


def _config(w: Any, changes: dict[str, dict[str, Any]]) -> Config:
    cfg = Config(storage=StorageConfig(directory=str(w.memory_dir)))
    for section, keys in changes.items():
        cfg = replace(cfg, **{section: replace(getattr(cfg, section), **keys)})
    return cfg


def _rooted(root: Path, value: Any) -> Any:
    text = json.dumps(value)
    return json.loads(text.replace(json.dumps(str(root))[1:-1], "<root>"))


def _call(
    w: Any, store: Store, cfg: Config, state: RecallState, call: dict[str, Any]
) -> dict[str, Any]:
    root = w.root
    cwd = call.get("cwd")
    path = None if cwd is None else Path(f"{root}/{cwd}")
    posted: dict[str, Any] = {}
    if "posted" in call:
        given = probe(f"{root}/{call['posted']['probe']}")
        if "hostname" in call["posted"]:
            given["hostname"] = call["posted"]["hostname"]
        posted["location"] = given
    transcript = call.get("transcript_path")
    if transcript is not None:
        transcript = transcript.replace("<root>", str(root))
    past: list[str] = []
    real_turn = recall._prompt_turn
    real_resolution = recall._caller_resolution

    def turn(*args: Any, **kw: Any) -> Any:
        got = real_turn(*args, **kw)
        if isinstance(got, tuple):
            past.append("_prompt_turn")
            raise _Past
        return got

    def resolution(*args: Any, **kw: Any) -> Any:
        got = real_resolution(*args, **kw)
        if call["fn"] == "brief" and not isinstance(got, Exchange):
            past.append("_caller_resolution")
            raise _Past
        return got

    out: dict[str, Any] = {k: v for k, v in call.items()}
    with (
        mock.patch.object(recall, "_prompt_turn", turn),
        mock.patch.object(recall, "_caller_resolution", resolution),
    ):
        try:
            if call["fn"] == "prompt":
                result = recall.prompt_recall(
                    prompt=call["prompt"],
                    session_id=call["session_id"],
                    harness=call.get("harness"),
                    prompt_id=call.get("prompt_id"),
                    transcript_path=transcript,
                    cwd=path,
                    config=cfg,
                    store=store,
                    state=state,
                    posted=posted,
                )
            else:
                result = recall.session_brief(
                    session_id=call["session_id"],
                    harness=call.get("harness"),
                    transcript_path=transcript,
                    cwd=path,
                    config=cfg,
                    store=store,
                    state=state,
                    posted=posted,
                )
            reply = result.to_response()
            # The chars count the scratch directory's own path: counted as
            # `<root>` instead, so the row reads the same wherever it ran.
            held = str(reply["stdout"]).count(str(root))
            reply["chars"] -= held * (len(str(root)) - len("<root>"))
            out["reply"] = _rooted(root, reply)
        except _Past:
            out["past"] = past[0]
    out["words"] = [
        [checkout, list(prompts)]
        for (store_path, checkout), prompts in recall.WORDS._words.items()
        if str(store_path) == str(store.path)
    ]
    assert len(out["words"]) == len(recall.WORDS._words)
    return out


class _Past(Exception):
    """The body went on past the step this fixture pins."""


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
        store = Store.create(w.memory_dir / "store", keys_dir=w.keys_dir)
        kept = identity._CURRENT.set(None)
        logs = _Logs()
        logger = logging.getLogger("bettermemory.recall")
        logger.addHandler(logs)
        recall.WORDS.clear()
        try:
            cfg = _config(w, case.get("config", {}))
            state = RecallState()
            calls = [_call(w, store, cfg, state, call) for call in case["calls"]]
        finally:
            logger.removeHandler(logs)
            recall.WORDS.clear()
            store.close()
            identity._CURRENT.reset(kept)
        return {
            "kind": "case",
            "case": case["case"],
            "where": where,
            "config": case.get("config", {}),
            "calls": calls,
            "logs": [_rooted(w.root, line) for line in logs.lines],
        }


def generate() -> dict[str, bytes]:
    rows = [_case(case) for case in _CASES]
    header = {
        "fixture": "hook_recall",
        "read": " ".join((__doc__ or "").split("\n\n", 1)[1].split()),
        "rows": len(rows),
    }
    return {"hook_recall.jsonl": jsonl([header, *rows])}


if __name__ == "__main__":
    print(json.dumps(sorted(generate())))
