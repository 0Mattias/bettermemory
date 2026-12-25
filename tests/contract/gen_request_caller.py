"""Fixture: the caller a request reads claims for, and whether a record
has a home (``handlers/_shared.py`` 433-474: `request_cwd`, `has_home`,
`caller_anchoring`), in ``request_caller*.jsonl``.

The native build reproduces the three in `request_caller` and is held to
these files.

``request_caller.jsonl`` (not gated) calls `caller_anchoring` with its
collaborators replaced by recorders: `store_schema.writes_rolled_back`
yields the case's answer (True: a store open for reading only by its
versions) and records its entry and exit; `_handlers.capture_origin`
answers an origin with the case's ``cwd``; `identity.current_harness_session`
answers the case's session; `location.resolve_caller` records the store,
the checkout token's write and ``strict`` it was handed in the config,
the cwd and the keyword arguments it was passed, and answers a stand-in
caller (or raises, for one case); `Anchoring` records the model and the
resolution it was built from. Each row holds that log of calls in order
and which values the answer holds. The real version check is
`store_versions`' to pin. `request_cwd` rows hold the origin's ``cwd``
and the answer. No row holds a host path.

``request_caller_posix.jsonl`` (POSIX only, as every store-backed file
whose store is bound to its resolved path) holds `has_home` over a store
rebuilt from ``store_bases.json``'s ``intact`` with home rows written by
SQL, opened by its owner (`Store.open(allow_rekey=True)`), each record
id with the answer or the class it raised.
"""

from __future__ import annotations

import contextlib
import dataclasses
import logging
import tempfile
import types
from collections.abc import Iterator
from pathlib import Path
from typing import Any
from unittest.mock import patch

from bettermemory import _handlers, identity, location, store_schema
from bettermemory.config import Config
from bettermemory.handlers import _shared
from bettermemory.store import Store

from ._common import captured_by, jsonl, text_field
from ._fixed import Ticker, fixed
from .gen_log import STORE_ID
from .gen_store_files import load_bases
from .gen_store_open import _engine, _made, setup
from .gen_store_open_upkeep import BIND, LOG0, LOG_STEP, WALL0, WALL_STEP

#: The store's path as the stand-in store spells it.
STORE_PATH = "/s/memory.sqlite"


class _Raised(Exception):
    """What the stand-in resolution raises for its failing case."""


def _anchoring_row(case: dict[str, Any]) -> dict[str, Any]:
    calls: list[Any] = []
    store: Any = types.SimpleNamespace(path=Path(STORE_PATH))
    model, resolution = object(), object()
    caller: Any = types.SimpleNamespace(model=model, resolution=resolution)
    config = Config()
    config = dataclasses.replace(
        config,
        membership=dataclasses.replace(
            config.membership,
            write_token=case["write_token"],
            strict=case["strict"],
        ),
    )

    @contextlib.contextmanager
    def writes_rolled_back(s: Any, *, always: bool = False) -> Iterator[bool]:
        assert s is store and not always
        calls.append(["enter", case["rolled_back"]])
        try:
            yield case["rolled_back"]
        finally:
            calls.append(["exit"])

    def capture_origin(*a: Any, **kw: Any) -> Any:
        assert not a and not kw
        calls.append(["origin"])
        return types.SimpleNamespace(cwd=case["cwd"])

    def current_harness_session() -> str | None:
        calls.append(["session"])
        return case["session"]

    def resolve_caller(s: Any, cfg: Any, cwd: Any, **kw: Any) -> Any:
        assert s is store
        others = dataclasses.replace(
            cfg,
            membership=dataclasses.replace(
                cfg.membership, write_token=config.membership.write_token
            ),
        )
        assert others == config, "only the token's write changes"
        seen: dict[str, Any] = {
            "resolve": True,
            "write_token": cfg.membership.write_token,
            "strict": cfg.membership.strict,
            "kwargs": sorted(kw),
            "same_config": cfg is config,
        }
        seen.update(text_field("cwd", cwd) if cwd is not None else {"cwd": None})
        session = kw.get("session")
        seen.update(
            text_field("session", session) if session is not None else {"session": None}
        )
        calls.append(seen)
        if case.get("raises"):
            raise _Raised("resolution")
        return caller

    def anchoring(m: Any, r: Any) -> Any:
        calls.append(["anchoring", m is model, r is resolution])
        return ("anchoring",)

    with contextlib.ExitStack() as stack:
        for p in (
            patch.object(store_schema, "writes_rolled_back", writes_rolled_back),
            patch.object(_handlers, "capture_origin", capture_origin),
            patch.object(identity, "current_harness_session", current_harness_session),
            patch.object(location, "resolve_caller", resolve_caller),
            patch.object(_shared, "Anchoring", anchoring),
        ):
            stack.enter_context(p)
        try:
            got: Any = _shared.caller_anchoring(store, config)
        except _Raised:
            answer: dict[str, Any] = {"raised": "resolution"}
        else:
            answer = {"anchoring": got[0] == ("anchoring",), "caller": got[1] is caller}
    row = {k: v for k, v in case.items() if k not in ("cwd", "session")}
    row.update(
        text_field("cwd", case["cwd"]) if case["cwd"] is not None else {"cwd": None}
    )
    row.update(
        text_field("session", case["session"])
        if case["session"] is not None
        else {"session": None}
    )
    return {**row, "calls": calls, **answer}


def _anchoring_cases() -> list[dict[str, Any]]:
    cases = []
    for rolled_back in (True, False):
        for write_token in (True, False):
            for strict in (False, True):
                for cwd, session in ((None, None), ("/w/a", "s-1")):
                    cases.append(
                        {
                            "rolled_back": rolled_back,
                            "write_token": write_token,
                            "strict": strict,
                            "cwd": cwd,
                            "session": session,
                        }
                    )
    for cwd, session in (
        ("", ""),
        ("/w/ü b", "ü"),
        ("/w/\udcff", "s\udc80"),
        (None, "s"),
    ):
        cases.append(
            {
                "rolled_back": True,
                "write_token": True,
                "strict": False,
                "cwd": cwd,
                "session": session,
            }
        )
    for rolled_back in (True, False):
        cases.append(
            {
                "rolled_back": rolled_back,
                "write_token": True,
                "strict": True,
                "cwd": "/w/a",
                "session": None,
                "raises": True,
            }
        )
    return cases


def _cwd_rows() -> list[dict[str, Any]]:
    rows = []
    for cwd in (None, "/w", "", "C:\\w", "/w/\udcff"):
        calls: list[str] = []

        def capture_origin(*a: Any, **kw: Any) -> Any:
            calls.append("origin")
            return types.SimpleNamespace(cwd=cwd)

        with patch.object(_handlers, "capture_origin", capture_origin):
            got = _shared.request_cwd()
        row: dict[str, Any] = {"request_cwd": True, "calls": calls}
        row.update(
            text_field("origin_cwd", cwd) if cwd is not None else {"origin_cwd": None}
        )
        row.update(text_field("answer", got) if got is not None else {"answer": None})
        rows.append(row)
    return rows


#: The home rows written into the store before it is opened.
HOMES = (
    ("01M7GGTCEEBDB241Y1CQTZHFS2", "global"),
    ("01M7GGTCEE3T15RHTXWWTTS8V4 ", "global"),
    ("gone-record", "global"),
    ("ü", "global"),
)

#: The record ids asked, the first three with a home row.
ASKED = (
    "01M7GGTCEEBDB241Y1CQTZHFS2",
    "gone-record",
    "ü",
    "01M7GGTCEE3T15RHTXWWTTS8V4",
    "01m7ggtceebdb241y1cqtzhfs2",
    "",
    "%",
    "gone_record",
    "\udcff",
)


def _homes_sql() -> list[dict[str, Any]]:
    values = ", ".join(
        f"('{rid}', '{kind}', 'p', NULL, 'r', '2001-02-03T04:05:06Z')"
        for rid, kind in HOMES
    )
    return [
        {
            "sql": "INSERT INTO homes(record_id, kind, project, checkout, rule, decided) "
            f"VALUES {values};"
        }
    ]


def _recipes() -> dict[str, list[dict[str, Any]]]:
    """Each store's recipe of `gen_store_open.setup`'s ops, by name."""
    return {"homes": [BIND, *_homes_sql()], "no_homes": [BIND]}


def _has_home_rows(bases: dict[str, Any]) -> list[dict[str, Any]]:
    rows = []
    for name, recipe in _recipes().items():
        with tempfile.TemporaryDirectory() as raw:
            case = Path(raw) / "c"
            _made("intact", bases, case)
            setup(recipe, case)
            log = Ticker(LOG0, LOG_STEP)
            wall = Ticker(WALL0, WALL_STEP)
            quiet = captured_by(
                logging.getLogger("bettermemory"), logging.NullHandler()
            )
            with fixed(log=log, wall=wall), _engine(), quiet:
                store = Store.open(
                    case / "memory.sqlite", keys_dir=case / "keys", allow_rekey=True
                )
                try:
                    for rid in ASKED:
                        try:
                            answer: dict[str, Any] = {
                                "answer": _shared.has_home(store, rid)
                            }
                        except Exception as exc:  # noqa: BLE001 - the raise is the record
                            answer = {"raised": type(exc).__name__}
                        rows.append(
                            {
                                "case": name,
                                **text_field("record_id", rid),
                                **answer,
                            }
                        )
                finally:
                    store.close()
            assert not log.read and not wall.read, "the open stamps nothing here"
    return rows


def generate() -> dict[str, bytes]:
    rows = [_anchoring_row(c) for c in _anchoring_cases()] + _cwd_rows()
    header = {"fixture": "request_caller", "store_path": STORE_PATH, "cases": len(rows)}
    return {"request_caller.jsonl": jsonl([header, *rows])}


def generate_posix() -> dict[str, bytes]:
    rows = _has_home_rows(load_bases())
    header = {
        "fixture": "request_caller_posix",
        "store_id": STORE_ID,
        "recipes": _recipes(),
        "cases": len(rows),
    }
    return {"request_caller_posix.jsonl": jsonl([header, *rows])}


__all__ = ["generate", "generate_posix"]
