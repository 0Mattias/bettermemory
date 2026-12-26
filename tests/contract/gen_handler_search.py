"""memory_search whole: the composition and its passes.

``handler_search.jsonl`` runs `handlers.search.memory_search` whole, under
`git_read_budget.async_call`, over ``search_store.jsonl``'s main store
rebuilt as ``gen_handler_search_front`` rebuilds it (its recipe after the
dump) and opened read only; a row whose ``extra`` names a ``recipe`` runs on
its own copy with those statements after it. The file is gated as
``handler_search_front_platform.jsonl`` is (Unicode, SQLite, platform):
the hits' order and membership are each leg's FTS5 ``bm25()`` order over
the runner's SQLite and the tokenizer past ASCII, and the callers resolve
in git repositories made on the runner. The caller is outside any
repository: `capture_origin` answers None and `caller_anchoring` answers
no anchoring, so the commit legs read nothing and no record is anchored.
The verdict's `path_drift_or_failed` answers the empty report, as the
unrooted read of such a caller does, unless the row's ``extra`` names
``missing`` paths: then each is checked and missing, and cited by a claim
(``claim_anchored_missing``), so the verdict's calendar status decides
between recommending and requiring a check.

The search admission is the front's double (``search_store.jsonl``'s
admission data, homes read from the store); its ``on(LINKS)`` is a double
that admits every id but those the row hides, and counts drift for none.
The store is the real one but for the reads the relations make, which
answer from the row's script (``store``): the link rows, the trust rows
(None: a store without its key), the negative and the ``use`` events, the
returned marks and the standing rows of a held record. Each scripted read
answers by a rule the Rust double repeats: ``links_for_many`` as the
store's two queries order them, ``negative_uses`` every scripted row,
``events_of_kinds`` the ``use`` rows naming an asked id, ``returned_rows``
and ``standing_rows`` the scripted rows of the asked ids. ``scopes_for``
and ``load_one`` are the store's own.

The session's tokens and clock are the generator's: ``secrets.token_hex``
counts from zero (the session's own id takes the first), ``time.time``
answers ``TIME``. Each row pins the rendered answer (the tool's reply),
the recorder's rows (the turn's and the ``search`` event), the relation
reads in order, the links admission's calls, or the error's class.
Scores in the event are hybrid fusion scores (reciprocal ranks, rounded),
so their bits follow no platform's ``log`` or ``exp``; the ranks they are
made from do follow the platform's ``bm25()``. A row's ``extra`` may set
the response builder's ``stale_after_days`` and the verdict's
``verification_stale_days`` apart (the header's value otherwise). Python
values are written as ``gen_handler_search_front.compact`` writes them.
"""

from __future__ import annotations

import asyncio
import itertools
import tempfile
from collections.abc import Iterator
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import _handlers, identity, review
from bettermemory import admission as admission_mod
from bettermemory import search as bsearch
from bettermemory import verdict as verdict_mod
from bettermemory._response import ResponseBuilder
from bettermemory.config import BehaviorConfig
from bettermemory.handlers import search as hs
from bettermemory.session import SessionState
from bettermemory.store import Store
from bettermemory.store_schema import TrustRow
from bettermemory.verify_anchoring import PathDriftReport

from ._common import jsonl
from .gen_handler_search_front import STALE_AFTER_DAYS, _Admission, _Clock, _Recorder
from .gen_handler_search_front import _recipe, compact
from .gen_store import _NOW
from .gen_store_path import build, rebuild_store

#: `time.time()` for the session's tokens.
TIME = 1780000000.0

R = "01J0000000000000000000000"

#: A record id no store row holds: a link to it is skipped.
GONE = "01J0000000000000000000ZZZZ"

#: Sixty days before ``_NOW``: past a 30-day threshold, inside a 90-day one.
SIXTY_DAYS_AGO = "2026-04-02T12:00:00+00:00"


def rid(n: int) -> str:
    """The main store's record ``n``."""
    return f"{R}{n}" if n < 10 else f"01J000000000000000000000{n}"


class _Links:
    """``admission.on(LINKS)``: every id admitted but the hidden ones,
    drift counted for none; each call logged. No caller, so no link is read
    as one of a sub-project (`search._leave_out_exceptions`)."""

    caller = None

    def __init__(self, hidden: list[str]) -> None:
        self.hidden = set(hidden)
        self.calls: list[Any] = []

    def prime(self, ids: Any) -> None:
        self.calls.append(["prime", list(ids)])

    def admits_id(self, record_id: str) -> bool:
        self.calls.append(["admits_id", record_id])
        return record_id not in self.hidden

    def admitted_ids(self, ids: Any) -> list[str]:
        self.prime(ids)
        return [i for i in ids if self.admits_id(i)]

    def drift_counts(self, record_id: str) -> bool:
        self.calls.append(["drift_counts", record_id])
        return False


class _SearchAdmission(_Admission):
    def __init__(self, data: Any, conn: Any, nothing: Any, links: _Links) -> None:
        super().__init__(data, conn, nothing)
        self.links = links

    def on(self, surface: Any) -> _Links:
        return self.links


class _Store:
    """The real store, but for the relations' reads, which answer from the
    row's script; each scripted read is logged."""

    def __init__(self, store: Store, script: dict[str, Any]) -> None:
        self._store = store
        self.script = script
        self.reads: list[Any] = []

    def __getattr__(self, name: str) -> Any:
        return getattr(self._store, name)

    def links_for_many(self, ids: Any) -> Any:
        wanted = list(dict.fromkeys(ids))
        self.reads.append(["links_for_many", wanted])
        out: dict[str, Any] = {mid: ([], []) for mid in wanted}
        rows = self.script.get("links", [])
        for src, kind, dst, note in sorted(
            (r for r in rows if r[0] in out), key=lambda r: (r[0], r[1], r[2])
        ):
            out[src][0].append((kind, dst, note))
        for src, kind, dst, note in sorted(
            (r for r in rows if r[2] in out), key=lambda r: (r[2], r[1], r[0])
        ):
            out[dst][1].append((kind, src, note))
        return out

    def trust_rows(self, ids: Any) -> Any:
        self.reads.append(["trust_rows", list(ids)])
        trust = self.script.get("trust")
        if trust is None:
            return None
        return {k: TrustRow(*v) for k, v in trust.items() if k in ids}

    def open_conflict_pairs(self) -> Any:
        self.reads.append(["open_conflict_pairs"])
        return [tuple(pair) for pair in self.script.get("pairs", [])]

    def negative_uses(self, since: Any) -> Any:
        self.reads.append(["negative_uses", since.isoformat()])
        return [dict(e) for e in self.script.get("negative", [])]

    def events_of_kinds(self, kinds: Any, *, since: Any, naming: Any = None) -> Any:
        self.reads.append(
            ["events_of_kinds", list(kinds), since.isoformat(), sorted(naming)]
        )
        named = set(naming)
        return [
            dict(e)
            for e in self.script.get("uses", [])
            if e["kind"] in kinds and named & set(e.get("ids") or ())
        ]

    def returned_rows(self, ids: Any = None) -> Any:
        self.reads.append(["returned_rows", list(ids)])
        marked = self.script.get("returned", [])
        return {i: {"via": "v", "returned": "x"} for i in marked if i in ids}

    def standing_rows(self, ids: Any = None) -> Any:
        self.reads.append(["standing_rows", list(ids)])
        return [dict(r) for r in self.script.get("standing", []) if r["id"] in ids]


def _use(ts: str, ids: list[str], outcome: str, **kw: Any) -> dict[str, Any]:
    return {"kind": "use", "ts": ts, "ids": ids, "outcome": outcome, **kw}


#: (label, admission key, request, extra, store script).
CASES: tuple[tuple[str, str, dict[str, Any], dict[str, Any], dict[str, Any]], ...] = (
    ("plain", "alpha/unscoped", {"query": "docker compose"}, {}, {}),
    (
        "auto scope",
        "alpha/auto_scope",
        {"query": "docker policy"},
        {},
        {},
    ),
    ("width", "alpha/unscoped", {"query": "api docker", "max_results": 2}, {}, {}),
    ("no hits", "alpha/unscoped", {"query": "zzzzqqq"}, {}, {}),
    (
        "browse sets no leg",
        "alpha/unscoped",
        {"query": "", "since_prior_session": True},
        {"session": "s-legacy", "harness": "s-harness"},
        {},
    ),
    (
        "superseded and contradicts",
        "alpha/unscoped",
        {"query": "docker"},
        {},
        {
            "links": [
                [rid(3), "supersedes", rid(1), None],
                [rid(0), "contradicts", rid(2), "older"],
                [rid(1), "relates_to", rid(4), None],
            ]
        },
    ),
    (
        "inbound contradiction",
        "alpha/unscoped",
        {"query": "docker compose"},
        {},
        {"links": [[rid(5), "contradicts", rid(0), "wrong"]]},
    ),
    (
        "an excluded contradiction still objects",
        "alpha/unscoped",
        {"query": "docker", "exclude_scopes": ["db"]},
        {},
        {"links": [[rid(3), "contradicts", rid(1), None]]},
    ),
    (
        "a disabled contradiction does not",
        "alpha/unscoped",
        {"query": "docker"},
        {"disabled": ["db"]},
        {"links": [[rid(3), "contradicts", rid(1), None]]},
    ),
    (
        "a hidden link",
        "alpha/unscoped",
        {"query": "docker"},
        {"hidden": [rid(3)]},
        {
            "links": [
                [rid(3), "contradicts", rid(1), None],
                [rid(5), "supersedes", rid(0), None],
            ]
        },
    ),
    (
        "open pairs: two of the hits, a hidden side, a disabled one",
        "alpha/unscoped",
        {"query": "docker"},
        {"hidden": [rid(4)], "disabled": ["db"]},
        {
            "pairs": [
                [rid(0), rid(1), "cf-01"],
                [rid(4), rid(0), "cf-02"],
                [rid(0), rid(2), "cf-03"],
                [rid(3), rid(1), "cf-04"],
            ]
        },
    ),
    (
        "the replacement of the best hit leads it",
        "alpha/unscoped",
        {"query": "docker", "expand_top": True},
        {},
        {
            "links": [
                [rid(0), "supersedes", rid(1), None],
                [rid(2), "supersedes", rid(0), None],
            ]
        },
    ),
    (
        "trust rows",
        "alpha/unscoped",
        {"query": "docker"},
        {},
        {
            "trust": {
                rid(0): ["imported", None],
                rid(1): ["local", "2026-05-30T00:00:00+00:00"],
            }
        },
    ),
    (
        "every row trusted locally",
        "alpha/unscoped",
        {"query": "postgres"},
        {},
        {"trust": {rid(2): ["local", None], rid(3): ["local", None]}},
    ),
    (
        "recent negative outcomes",
        "alpha/unscoped",
        {"query": "docker"},
        {},
        {
            "negative": [
                _use("2026-06-01T10:00:00Z", [rid(0)], "ignored", session="s1"),
                _use("2026-06-01T11:00:00Z", [rid(1)], "contradicted", note="no"),
                _use("2026-05-29T11:00:00Z", [rid(9)], "ignored"),
            ],
            "uses": [
                _use("2026-06-01T10:00:00Z", [rid(0)], "ignored", session="s1"),
                _use("2026-06-01T11:00:00Z", [rid(1)], "contradicted", note="no"),
                _use("2026-06-01T11:30:00Z", [rid(1)], "applied"),
            ],
        },
    ),
    (
        "negative for no hit reads no use",
        "alpha/unscoped",
        {"query": "docker"},
        {},
        {"negative": [_use("2026-05-30T10:00:00Z", [rid(9)], "ignored")]},
    ),
    (
        "held",
        "alpha/unscoped",
        {"query": "docker"},
        {},
        {
            "returned": [rid(1), rid(7)],
            "standing": [
                {
                    "id": rid(1),
                    "category": "ambient",
                    "updated": "2026-05-28T12:00:00+00:00",
                    "scopes": ["tools"],
                    "recorded": None,
                    "log_mac": None,
                    "probability": None,
                    "body_sha256": None,
                }
            ],
        },
    ),
    (
        "held while the review is off",
        "alpha/unscoped",
        {"query": "docker"},
        {"tau": False},
        {"returned": [rid(1)]},
    ),
    (
        "expand the top hit",
        "alpha/unscoped",
        {"query": "docker compose staging cluster", "expand_top": True},
        {},
        {"links": [[rid(5), "contradicts", rid(0), None]]},
    ),
    (
        "expand asked, no lead",
        "alpha/unscoped",
        {"query": "postgres pool", "expand_top": True},
        {},
        {},
    ),
    (
        "a link to a record the store lacks",
        "alpha/unscoped",
        {"query": "postgres"},
        {},
        {
            "links": [
                [GONE, "contradicts", rid(2), "n"],
                [rid(2), "supersedes", GONE, None],
            ]
        },
    ),
    (
        "stale days apart",
        "alpha/unscoped",
        {"query": "docker compose staging cluster", "expand_top": True},
        {
            "stale_after_days": 30,
            "verification_stale_days": 90,
            "missing": ["deploy/compose.yml"],
            "recipe": [
                f"UPDATE memories SET last_verified_at = '{SIXTY_DAYS_AGO}' "
                f"WHERE id IN ('{rid(0)}', '{rid(1)}')"
            ],
        },
        {"trust": {rid(1): ["synced", None]}},
    ),
    (
        "admitted nothing",
        "plain/auto_scope",
        {"query": "docker"},
        {"nothing": "no caller"},
        {},
    ),
    (
        "client filter",
        "alpha/unscoped",
        {"query": "docker", "client": "claude-code"},
        {},
        {},
    ),
    ("bad mode", "alpha/unscoped", {"query": "docker", "mode": "fuzzy"}, {}, {}),
    (
        "bad scope",
        "alpha/unscoped",
        {"query": "docker", "scopes": ["Tools"]},
        {},
        {},
    ),
    # Each hit's source, named where it is not the user's own statement:
    # the store's records made the model's inferences but one, a user's
    # correction. Every other row's records are the user's statements.
    (
        "sources named",
        "alpha/unscoped",
        {"query": "docker compose", "expand_top": True},
        {
            "recipe": [
                "UPDATE memories SET source = 'inferred'",
                f"UPDATE memories SET source = 'user-correction' WHERE id = '{rid(1)}'",
            ],
        },
        {},
    ),
)


def _run(store: Store, admissions: Any, case: tuple[Any, ...]) -> dict[str, Any]:
    _label, who, request, extra, script = case
    behavior = BehaviorConfig(
        default_max_results=5,
        search_mode="hybrid",
        verification_stale_days=extra.get("verification_stale_days", STALE_AFTER_DAYS),
    )
    proxy = _Store(store, script)
    recorder = _Recorder(proxy, extra.get("session", "s-request"))  # type: ignore[arg-type]
    counter = itertools.count()
    with (
        mock.patch(
            "bettermemory.session.secrets.token_hex",
            lambda n: f"{next(counter):016x}",
        ),
        mock.patch("bettermemory.session.time.time", lambda: TIME),
    ):
        state = SessionState()
        for scope in extra.get("disabled", ()):
            state.disable(scope)
        deps: Any = SimpleNamespace(
            store=proxy,
            recorder=recorder,
            sessions=state,
            config=SimpleNamespace(behavior=behavior),
            responses=ResponseBuilder(
                stale_after_days=extra.get("stale_after_days", STALE_AFTER_DAYS)
            ),
        )
        links = _Links(extra.get("hidden", []))
        admission = _SearchAdmission(
            admissions[who], store._conn, extra.get("nothing"), links
        )
        tau = extra.get("tau", True)
        out: dict[str, Any] = {}
        with (
            mock.patch.object(admission_mod.Admission, "of", lambda s, c: admission),
            mock.patch.object(_handlers, "capture_origin", lambda *a, **k: None),
            mock.patch.object(hs, "caller_anchoring", lambda *a, **k: (None, None)),
            mock.patch.object(
                verdict_mod,
                "path_drift_or_failed",
                lambda *a, **k: PathDriftReport(
                    checked=tuple(extra.get("missing", ())),
                    missing=tuple(extra.get("missing", ())),
                    claim_anchored_missing=tuple(extra.get("missing", ())),
                ),
            ),
            mock.patch.object(review, "TAU_UNSAFE", review.TAU_UNSAFE if tau else None),
            mock.patch.object(
                identity, "current_harness_session", lambda: extra.get("harness")
            ),
        ):
            bsearch.clear_token_cache()
            kept = identity._CURRENT.set(identity._CURRENT.get())
            try:
                answer = asyncio.run(
                    hs.memory_search(
                        deps,
                        request["query"],
                        scopes=request.get("scopes"),
                        exclude_scopes=request.get("exclude_scopes"),
                        max_results=request.get("max_results"),
                        expand_top=request.get("expand_top", False),
                        auto_scope=request.get("auto_scope", True),
                        since_prior_session=request.get("since_prior_session", False),
                        mode=request.get("mode"),
                        client=request.get("client"),
                        model=request.get("model"),
                    )
                )
                out["answer"] = compact(answer)
            except (ValueError, TypeError) as exc:
                out["error"] = type(exc).__name__
            finally:
                identity._CURRENT.reset(kept)
    out["recorded"] = recorder.rows
    out["reads"] = proxy.reads
    out["links"] = links.calls
    return out


def _rows() -> Iterator[dict[str, Any]]:
    built = build()
    tables = built.store["tables"]
    with tempfile.TemporaryDirectory() as raw:

        def opened(name: str, recipe: list[str]) -> Store:
            folder = Path(raw) / name
            folder.mkdir()
            path = folder / "memory.sqlite"
            rebuild_store(built.schema, tables, [*_recipe(), *recipe], path).close()
            return Store.open(path, read_only=True)

        main = opened("main", [])
        try:
            with (
                mock.patch.object(bsearch, "datetime", _Clock),
                mock.patch.object(hs, "utcnow", lambda: _NOW),
            ):
                for n, case in enumerate(CASES):
                    label, who, request, extra, script = case
                    # A row naming a recipe runs on its own copy of the
                    # main store with those statements after it.
                    own = extra.get("recipe")
                    store = opened(f"row{n}", own) if own else main
                    try:
                        yield {
                            "label": label,
                            "who": who,
                            "request": request,
                            "extra": extra,
                            "store": script,
                            **_run(store, built.admissions, case),
                        }
                    finally:
                        if store is not main:
                            store.close()
        finally:
            main.close()


def generate() -> dict[str, bytes]:
    """``handler_search.jsonl``: memory_search whole over the main store."""
    header = {
        "fixture": "handler_search",
        "now": _NOW.isoformat(),
        "time": TIME,
        "stale_after_days": STALE_AFTER_DAYS,
        "missing": "a row's extra may name paths the verdict's path drift reports missing",
        "stale_days": (
            "a row's extra may name stale_after_days (the response builder's) "
            "and verification_stale_days (the verdict's); else the header's"
        ),
        "store": (
            "search_store.jsonl's main store with handler_search_front_platform"
            ".jsonl's recipe, read only; the relation reads scripted per row"
        ),
        "values": "a float is {'f': IEEE-754 bits}, a dict {'d': [[key, value], ...]}",
    }
    return {"handler_search.jsonl": jsonl([header, *_rows()])}


if __name__ == "__main__":  # pragma: no cover
    for name, data in generate().items():
        print(name, len(data))
