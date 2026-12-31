"""memory_search's ranking front and its search event.

``handler_search_front.jsonl`` (ungated) holds the ``prior`` rows: they
run `sessions.find_prior_session_boundary` over scripted events:
both session field names, the harness session, naive, offset and
malformed timestamps, rows that are not dicts.

``handler_search_front_platform.jsonl`` holds the ``front`` rows. It is
gated as ``search_store.jsonl`` and ``search_outer.jsonl`` are (Unicode,
SQLite, platform): its hits carry score bits, which follow the platform's
``log``, ``exp`` and ``log1p`` and SQLite's ``bm25()``, its queries reach
the tokenizer past ASCII, and its stores are rebuilt by the reference's
SQLite. The ``front`` rows run lines 405-466 of `handlers.search.memory_search`
(without 427-428: the caller's origin and anchoring are the caller's, here
a caller with no repository, so no record is anchored) over two stores of
``search_store.jsonl``, rebuilt from the dump that file's header carries
(`gen_store_path.rebuild_store`) and opened read only: ``main`` with the
telemetry rows of ``EVENTS`` added (the recipe), and ``big``. The
admission is a double that answers from the admission data
``search_store.jsonl`` pins for the store, and reads each record's home
from its ``homes`` row. The clock is the fixture's (``_NOW``) for the
ranking and for the dicts. A row whose extra names ``sql`` runs on its
own copy of the store, rebuilt with those statements after the recipe.
Each row pins the front's outputs (the session
turn's recorder rows, the width and mode, the surface, the boundary, the
side map's ids, the hits' dicts with the leg `_attach_hit_signals` sets,
the legs, the count the width left out) and the ``search`` event
`_record_search` records for those dicts with the row's expansion. Python
values are written compactly:
a float as ``{"f": bits}``, a dict as ``{"d": [[key, value], ...]}``.
"""

from __future__ import annotations

import json
import struct
import tempfile
from collections.abc import Iterator
from datetime import datetime
from pathlib import Path
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import identity
from bettermemory import search as bsearch
from bettermemory._response import ResponseBuilder
from bettermemory.config import BehaviorConfig
from bettermemory.handlers import search as hs
from bettermemory.handlers._shared import _advance_turn
from bettermemory.sessions import find_prior_session_boundary
from bettermemory.membership import SEARCH_AUTO_SCOPE, SEARCH_UNSCOPED
from bettermemory.models import validate_scope
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._common import jsonl
from .gen_store import _NOW
from .gen_store_path import build, rebuild_store

STALE_AFTER_DAYS = 90

#: Telemetry rows added to the main store: (seq, ts, session, payload).
EVENTS = (
    (1001, "2026-05-20T00:00:00Z", "s-current", "{}"),
    (1002, "2026-05-25T13:00:00+02:00", "s-other", "{}"),
    (1003, "2026-05-29T00:00:00Z", "s-harness", "{}"),
    (1004, "2026-05-30T00:00:00", None, '{"session_id": "s-legacy"}'),
    (1005, "not a time", "s-late", "{}"),
)


def _recipe() -> list[str]:
    out = []
    for seq, ts, session, payload in EVENTS:
        sess = "NULL" if session is None else f"'{session}'"
        out.append(
            "INSERT INTO log(seq, ts, session, kind, payload, prev_mac, mac) "
            f"VALUES ({seq}, '{ts}', {sess}, 'search', '{payload}', '', '{seq:064x}')"
        )
    return out


def compact(value: Any) -> Any:
    """A Python value as JSON: a float by its bits, a dict as pairs."""
    if value is None or isinstance(value, (bool, str)):
        return value
    if isinstance(value, int):
        return value
    if isinstance(value, float):
        return {"f": f"{struct.unpack('>Q', struct.pack('>d', value))[0]:016x}"}
    if isinstance(value, datetime):
        return {"dt": value.isoformat()}
    if isinstance(value, (list, tuple)):
        return [compact(v) for v in value]
    if isinstance(value, dict):
        return {"d": [[compact(k), compact(v)] for k, v in value.items()]}
    raise TypeError(type(value).__name__)


# -- find_prior_session_boundary ----------------------------------------

_PRIOR: tuple[tuple[str, list[Any], str | None, str | None], ...] = (
    ("no session", [{"ts": "2026-01-01T00:00:00Z", "session": "b"}], None, None),
    ("empty session", [{"ts": "2026-01-01T00:00:00Z", "session": "b"}], "", None),
    ("no events", [], "a", None),
    ("only current", [{"ts": "2026-01-01T00:00:00Z", "session": "a"}], "a", None),
    (
        "other wins",
        [
            {"ts": "2026-01-01T00:00:00Z", "session": "a"},
            {"ts": "2026-01-02T00:00:00Z", "session": "b"},
            {"ts": "2026-01-03T00:00:00Z", "session": "a"},
        ],
        "a",
        None,
    ),
    (
        "latest not last",
        [
            {"ts": "2026-01-05T00:00:00Z", "session": "b"},
            {"ts": "2026-01-02T00:00:00Z", "session": "c"},
        ],
        "a",
        None,
    ),
    (
        "harness skipped",
        [
            {"ts": "2026-01-02T00:00:00Z", "session": "b"},
            {"ts": "2026-01-09T00:00:00Z", "session": "h"},
        ],
        "a",
        "h",
    ),
    (
        "harness none",
        [{"ts": "2026-01-09T00:00:00Z", "session": "h"}],
        "a",
        None,
    ),
    (
        "legacy field",
        [{"ts": "2026-01-04T00:00:00Z", "session_id": "b"}],
        "a",
        None,
    ),
    (
        "falsy session falls back",
        [
            {"ts": "2026-01-04T00:00:00Z", "session": "", "session_id": "b"},
            {"ts": "2026-01-05T00:00:00Z", "session": 0, "session_id": "c"},
            {"ts": "2026-01-06T00:00:00Z", "session": False, "session_id": "a"},
            {"ts": "2026-01-07T00:00:00Z", "session": None, "session_id": None},
        ],
        "a",
        None,
    ),
    (
        "truthy session wins over legacy",
        [{"ts": "2026-01-04T00:00:00Z", "session": "a", "session_id": "b"}],
        "a",
        None,
    ),
    (
        "session not a str",
        [
            {"ts": "2026-01-04T00:00:00Z", "session": 7},
            {"ts": "2026-01-05T00:00:00Z", "session": ["b"]},
            {"ts": "2026-01-06T00:00:00Z", "session": {"b": 1}},
            {"ts": "2026-01-03T00:00:00Z", "session": "b"},
        ],
        "a",
        None,
    ),
    (
        "rows not dicts",
        [
            ["ts", "session"],
            "b",
            None,
            3,
            {"ts": "2026-01-03T00:00:00Z", "session": "b"},
        ],
        "a",
        None,
    ),
    (
        "naive read as utc",
        [
            {"ts": "2026-01-03T00:00:00", "session": "b"},
            {"ts": "2026-01-02T23:00:00Z", "session": "c"},
        ],
        "a",
        None,
    ),
    (
        "offsets by instant",
        [
            {"ts": "2026-01-03T05:00:00+06:00", "session": "b"},
            {"ts": "2026-01-02T20:00:00-02:00", "session": "c"},
        ],
        "a",
        None,
    ),
    (
        "equal instants keep the first",
        [
            {"ts": "2026-01-03T06:00:00+06:00", "session": "b"},
            {"ts": "2026-01-03T00:00:00Z", "session": "c"},
            {"ts": "2026-01-02T22:00:00-02:00", "session": "d"},
        ],
        "a",
        None,
    ),
    (
        "malformed and missing ts",
        [
            {"ts": "garbage", "session": "b"},
            {"ts": 1767225600, "session": "b"},
            {"ts": None, "session": "b"},
            {"session": "b"},
            {"ts": "", "session": "b"},
            {"ts": "2026-01-01T00:00:00ZZ", "session": "b"},
            {"ts": "2026-01-01", "session": "c"},
        ],
        "a",
        None,
    ),
    (
        "fractions and z",
        [
            {"ts": "2026-01-01T00:00:00.123456Z", "session": "b"},
            {"ts": "2026-01-01T00:00:00.123455+00:00", "session": "c"},
        ],
        "a",
        None,
    ),
)


#: The rows with ``now``: one dated after it is no boundary.
_PRIOR_NOW: tuple[tuple[str, list[Any], str, str], ...] = (
    (
        "dated after now",
        [
            {"ts": "2026-01-02T00:00:00Z", "session": "b"},
            {"ts": "2026-02-09T00:00:00Z", "session": "c"},
            {"ts": "2026-01-03T00:00:00Z", "session": "a"},
        ],
        "a",
        "2026-01-04T00:00:00+00:00",
    ),
    (
        "all dated after now",
        [
            {"ts": "2026-01-04T00:00:00.000001Z", "session": "b"},
            {"ts": "2026-01-03T00:00:00Z", "session": "a"},
        ],
        "a",
        "2026-01-04T00:00:00+00:00",
    ),
    (
        "dated now",
        [{"ts": "2026-01-04T02:00:00+02:00", "session": "b"}],
        "a",
        "2026-01-04T00:00:00+00:00",
    ),
    (
        "own rows dated after now",
        [{"ts": "2026-02-09T00:00:00Z", "session": "a"}],
        "a",
        "2026-01-04T00:00:00+00:00",
    ),
)


def _prior_rows() -> Iterator[dict[str, Any]]:
    for label, events, current, harness in _PRIOR:
        found = find_prior_session_boundary(
            iter(events), current, current_harness_session_id=harness
        )
        yield {
            "kind": "prior",
            "label": label,
            "events": events,
            "current": current,
            "harness": harness,
            "boundary": None if found is None else found.isoformat(),
        }
    for label, events, asking, now in _PRIOR_NOW:
        found = find_prior_session_boundary(
            iter(events), asking, now=datetime.fromisoformat(now)
        )
        yield {
            "kind": "prior",
            "label": label,
            "events": events,
            "current": asking,
            "harness": None,
            "now": now,
            "boundary": None if found is None else found.isoformat(),
        }


# -- the front -----------------------------------------------------------


class _Admission:
    """The pool's and the ranking's admission, answered from the data
    ``search_store.jsonl`` pins for one store."""

    def __init__(self, data: dict[str, Any], conn: Any, nothing: str | None) -> None:
        self.projects = data["projects"]
        self.global_rows = {tuple(s): v for s, v in data["global_rows"]}
        self.conn = conn
        self.nothing = nothing
        self.homes: dict[str, str | None] = {}

    def admits_row(self, scopes: list[str], recorded: str | None) -> bool:
        if recorded is None:
            return False
        by_project = bool(self.projects.get(recorded, False))
        if recorded != "global":
            return by_project
        return bool(self.global_rows.get(tuple(scopes), by_project))

    def prime(self, ids: Any) -> None:
        for rid in ids:
            row = self.conn.execute(
                "SELECT project FROM homes WHERE record_id = ?", (rid,)
            ).fetchone()
            self.homes[rid] = None if row is None else str(row[0])

    def home(self, rid: str) -> Any:
        project = self.homes.get(rid)
        return None if project is None else SimpleNamespace(recorded_project=project)


class _Recorder:
    def __init__(self, store: Store, session: str) -> None:
        self.store = store
        self.session = session
        self.rows: list[Any] = []

    def record(self, kind: str, **fields: Any) -> None:
        self.rows.append([kind, compact(fields)])

    def session_for_request(self) -> str:
        return self.session


class _Clock(datetime):
    @classmethod
    def now(cls, tz: Any = None) -> datetime:  # type: ignore[override]
        return _NOW


#: (label, store, admission key, request, extra).
_FRONT: tuple[tuple[str, str, str, dict[str, Any], dict[str, Any]], ...] = (
    (
        "default width and mode",
        "main",
        "alpha/auto_scope",
        {"query": "docker compose"},
        {},
    ),
    (
        "unscoped surface",
        "main",
        "alpha/unscoped",
        {"query": "docker compose", "auto_scope": False},
        {},
    ),
    (
        "beta caller",
        "main",
        "beta/auto_scope",
        {"query": "postgres", "max_results": 3},
        {},
    ),
    (
        "plain caller",
        "main",
        "plain/auto_scope",
        {"query": "api", "max_results": 50},
        {},
    ),
    (
        "width clamped up",
        "main",
        "alpha/unscoped",
        {"query": "the cache policy", "max_results": 0},
        {},
    ),
    (
        "width clamped down",
        "main",
        "alpha/unscoped",
        {"query": "docker", "max_results": 900},
        {},
    ),
    (
        "keyword",
        "main",
        "alpha/unscoped",
        {"query": "docker compose", "mode": "keyword"},
        {},
    ),
    (
        "bm25",
        "main",
        "alpha/unscoped",
        {"query": "postgres upgrade 16.3", "mode": "bm25"},
        {},
    ),
    (
        "config mode",
        "main",
        "alpha/unscoped",
        {"query": "bm25"},
        {"search_mode": "keyword"},
    ),
    (
        "config width",
        "main",
        "alpha/unscoped",
        {"query": "api"},
        {"default_max_results": 2},
    ),
    (
        "scopes",
        "main",
        "alpha/unscoped",
        {"query": "api docker", "scopes": ["api"]},
        {},
    ),
    (
        "two scopes",
        "main",
        "alpha/unscoped",
        {"query": "docker postgres", "scopes": ["db", "tools"]},
        {},
    ),
    (
        "empty scope list",
        "main",
        "alpha/unscoped",
        {"query": "docker", "scopes": [], "exclude_scopes": []},
        {},
    ),
    (
        "excluded",
        "main",
        "alpha/unscoped",
        {"query": "docker policy", "exclude_scopes": ["tools"]},
        {},
    ),
    (
        "disabled",
        "main",
        "alpha/unscoped",
        {"query": "docker policy"},
        {"disabled": ["misc"]},
    ),
    (
        "disabled and excluded",
        "main",
        "alpha/unscoped",
        {"query": "api docker policy", "exclude_scopes": ["api"]},
        {"disabled": ["misc"]},
    ),
    (
        "writer filter",
        "main",
        "alpha/unscoped",
        {"query": "docker", "client": "claude-code"},
        {},
    ),
    (
        # The rescue leg would put 01 first: `built` and `approval`
        # expand to `build` and `policy`, both in its body.
        "rescue leg off",
        "main",
        "alpha/unscoped",
        {"query": "docker built approval"},
        {},
    ),
    ("nothing matches", "main", "alpha/unscoped", {"query": "zzzzqqq"}, {}),
    ("stopwords only", "main", "alpha/unscoped", {"query": "the and of"}, {}),
    ("empty query", "main", "alpha/unscoped", {"query": ""}, {}),
    ("unicode", "main", "alpha/unscoped", {"query": "Zürich kontoret"}, {}),
    (
        "admitted nothing",
        "main",
        "plain/auto_scope",
        {"query": "docker"},
        {"nothing": "no caller"},
    ),
    (
        "expansion carried",
        "main",
        "alpha/unscoped",
        {"query": "docker", "expand_top": True},
        {"expansion": ["01J00000000000000000000000", 2, "behind", 3]},
    ),
    ("bad mode", "main", "alpha/unscoped", {"query": "docker", "mode": "fuzzy"}, {}),
    (
        "bad scope",
        "main",
        "alpha/unscoped",
        {"query": "docker", "scopes": ["Tools"]},
        {},
    ),
    (
        "bad exclusion",
        "main",
        "alpha/unscoped",
        {"query": "docker", "exclude_scopes": ["a::b"]},
        {},
    ),
    (
        "since: legacy and naive",
        "main",
        "alpha/unscoped",
        {"query": "", "since_prior_session": True},
        {"session": "s-current", "harness": "s-harness"},
    ),
    (
        "since: offset boundary excludes its equal",
        "main",
        "alpha/unscoped",
        {"query": "", "since_prior_session": True},
        {"session": "s-legacy", "harness": "s-harness"},
    ),
    (
        "since: with a query",
        "main",
        "alpha/unscoped",
        {"query": "postgres docker", "since_prior_session": True},
        {"session": "s-legacy", "harness": "s-harness"},
    ),
    (
        "since: keyword",
        "main",
        "alpha/auto_scope",
        {"query": "docker", "since_prior_session": True, "mode": "keyword"},
        {"session": "s-legacy", "harness": "s-other"},
    ),
    (
        "since: admitted elsewhere",
        "main",
        "plain/auto_scope",
        {"query": "", "since_prior_session": True},
        {"session": "s-current", "harness": "s-harness"},
    ),
    (
        "since: excluded",
        "main",
        "alpha/unscoped",
        {"query": "", "since_prior_session": True, "exclude_scopes": ["tools"]},
        {"session": "s-legacy", "harness": "s-harness"},
    ),
    (
        "since: disabled",
        "main",
        "alpha/unscoped",
        {"query": "docker", "since_prior_session": True},
        {"session": "s-legacy", "harness": "s-harness", "disabled": ["tools"]},
    ),
    (
        "since: scopes",
        "main",
        "alpha/unscoped",
        {"query": "", "since_prior_session": True, "scopes": ["db"]},
        {"session": "s-legacy", "harness": "s-harness"},
    ),
    (
        "since: client filter",
        "main",
        "alpha/unscoped",
        {"query": "", "since_prior_session": True, "client": "claude-code"},
        {"session": "s-legacy", "harness": "s-harness"},
    ),
    (
        "since: model filter",
        "main",
        "alpha/unscoped",
        {"query": "", "since_prior_session": True, "model": "m-1"},
        {"session": "s-legacy", "harness": "s-harness"},
    ),
    (
        "since: an updated without offset is UTC",
        "main",
        "alpha/unscoped",
        {"query": "", "since_prior_session": True},
        {
            "session": "s-legacy",
            "harness": "s-harness",
            "sql": [
                "UPDATE memories SET updated = '2026-05-31T13:00:00' "
                "WHERE id = '01J00000000000000000000000'"
            ],
        },
    ),
    (
        "since: no harness",
        "main",
        "alpha/unscoped",
        {"query": "", "since_prior_session": True},
        {"session": "s-current"},
    ),
    (
        "since: no prior session",
        "big",
        "alpha/auto_scope",
        {"query": "ledger", "since_prior_session": True},
        {"session": "s-current"},
    ),
    (
        "since: empty session",
        "main",
        "alpha/unscoped",
        {"query": "", "since_prior_session": True},
        {"session": ""},
    ),
    (
        "big: auto scope",
        "big",
        "alpha/auto_scope",
        {"query": "ledger", "max_results": 6},
        {},
    ),
    (
        "big: unscoped",
        "big",
        "beta/unscoped",
        {"query": "vault quill", "auto_scope": False, "max_results": 6},
        {},
    ),
    (
        "big: more than a pool",
        "big",
        "beta/unscoped",
        {
            "query": "ledger quill vault harbor cobalt",
            "auto_scope": False,
            "max_results": 6,
        },
        {
            "sql": [
                "INSERT INTO homes(record_id, kind, project, checkout, rule, decided) "
                "SELECT id, 'memory', 'P001', 'K001', 'new', '2026-06-01T12:00:00Z' "
                "FROM memories WHERE id NOT IN (SELECT record_id FROM homes)"
            ],
        },
    ),
    ("big: newest", "big", "beta/unscoped", {"query": "", "auto_scope": False}, {}),
    (
        "big: excluded",
        "big",
        "alpha/review_strata",
        {"query": "ledger", "exclude_scopes": ["notes"], "mode": "bm25"},
        {},
    ),
)


def _stores() -> dict[
    str, tuple[dict[str, Any], dict[str, Any], list[str], dict[str, Any]]
]:
    built = build()
    return {
        "main": (built.schema, built.store["tables"], _recipe(), built.admissions),
        "big": (
            built.schema,
            built.stores["big"]["tables"],
            list(built.stores["big"]["recipe"]),
            built.stores["big"]["admissions"],
        ),
    }


def _front(
    store: Store,
    conn: Any,
    admissions: dict[str, Any],
    who: str,
    request: dict[str, Any],
    extra: dict[str, Any],
) -> dict[str, Any]:
    behavior = BehaviorConfig(
        default_max_results=extra.get("default_max_results", 5),
        search_mode=extra.get("search_mode", "hybrid"),
    )
    recorder = _Recorder(store, extra.get("session", "s-request"))
    state = SessionState()
    for scope in extra.get("disabled", ()):
        state.disable(scope)
    deps: Any = SimpleNamespace(
        store=store,
        recorder=recorder,
        sessions=state,
        config=SimpleNamespace(behavior=behavior),
        responses=ResponseBuilder(stale_after_days=STALE_AFTER_DAYS),
    )
    admission = _Admission(admissions[who], conn, extra.get("nothing"))
    query = request["query"]
    scopes = request.get("scopes")
    exclude_scopes = request.get("exclude_scopes")
    auto_scope = request.get("auto_scope", True)
    since = request.get("since_prior_session", False)
    client = request.get("client")
    model = request.get("model")
    out: dict[str, Any] = {}
    try:
        # Lines 405-466 of `memory_search`, 427-428 taken as given.
        st = deps.sessions.for_request(None)
        _advance_turn(st, deps.recorder)
        out["turn_rows"] = list(recorder.rows)
        max_results, resolved_mode = hs._request_width_and_mode(
            deps, request.get("max_results"), request.get("mode")
        )
        if scopes:
            scopes = [validate_scope(s) for s in scopes]
        if exclude_scopes:
            exclude_scopes = [validate_scope(s) for s in exclude_scopes]
        excluded = set(st.disabled_scopes) | set(exclude_scopes or ())
        surface = SEARCH_AUTO_SCOPE if auto_scope else SEARCH_UNSCOPED
        prior_boundary = hs._prior_session_boundary(deps, since)
        pool = hs._candidate_pool(
            deps,
            query,
            since_prior_session=since,
            prior_boundary=prior_boundary,
            scopes=scopes,
            excluded=excluded,
            admission=admission,  # type: ignore[arg-type]
            client=client,
            model=model,
        )
        hits, matched_leg, unlisted = hs._rank_pool(
            deps,
            pool,
            query,
            scopes=scopes,
            excluded=excluded,
            admission=admission,  # type: ignore[arg-type]
            client=client,
            model=model,
            max_results=max_results,
            resolved_mode=resolved_mode,
            since_prior_session=since,
            anchoring=None,  # type: ignore[arg-type]
        )
        memories = (
            pool.hydrate.replaced(pool.memories)
            if pool.hydrate is not None
            else pool.memories
        )
        now = _NOW  # `utcnow()`, patched to the fixture's clock
        rows = [deps.responses.hit_to_dict(h, now=now) for h in hits]
    except (ValueError, TypeError) as exc:
        out["error"] = type(exc).__name__
        return out
    out.update(
        {
            "max_results": max_results,
            "mode": resolved_mode,
            "surface": surface,
            "excluded": sorted(excluded),
            "boundary": None if prior_boundary is None else prior_boundary.isoformat(),
            "memories": [m.id for m in memories],
            "legs": [[k, v] for k, v in matched_leg.items()],
            "unlisted": unlisted,
            "rows": compact(rows),
        }
    )
    # The leg `_attach_hit_signals` sets, then the event.
    for row in rows:
        leg = matched_leg.get(row["id"])
        if leg:
            row["matched_leg"] = leg
    expansion = hs._TopExpansion(*extra.get("expansion", (None, 0, None, None)))
    recorder.rows.clear()
    hs._record_search(
        deps,
        rows,
        hits,
        query=query,
        scopes=scopes,
        exclude_scopes=exclude_scopes,
        client=client,
        model=model,
        max_results=max_results,
        expand_top=request.get("expand_top", False),
        expansion=expansion,
        auto_scope=auto_scope,
        surface=surface,
        admission=admission,  # type: ignore[arg-type]
        since_prior_session=since,
        prior_boundary=prior_boundary,
        whole=[],
    )
    out["event"] = recorder.rows
    return out


def _front_rows() -> Iterator[dict[str, Any]]:
    stores = _stores()
    with tempfile.TemporaryDirectory() as raw:
        opened: dict[str, tuple[Store, Any, dict[str, Any]]] = {}
        try:
            for name, (schema, tables, recipe, admissions) in stores.items():
                folder = Path(raw) / name
                folder.mkdir()
                rebuild_store(schema, tables, recipe, folder / "memory.sqlite").close()
                store = Store.open(folder / "memory.sqlite", read_only=True)
                opened[name] = (store, store._conn, admissions)
            with (
                mock.patch.object(bsearch, "datetime", _Clock),
                mock.patch.object(hs, "utcnow", lambda: _NOW),
            ):
                for n, (label, name, who, request, extra) in enumerate(_FRONT):
                    store, conn, admissions = opened[name]
                    tampered = None
                    if "sql" in extra:
                        # The row's own store: this one rebuilt with the
                        # row's statements after its recipe.
                        schema, tables, recipe, _adm = stores[name]
                        folder = Path(raw) / f"row-{n}"
                        folder.mkdir()
                        rebuild_store(
                            schema,
                            tables,
                            [*recipe, *extra["sql"]],
                            folder / "memory.sqlite",
                        ).close()
                        tampered = Store.open(folder / "memory.sqlite", read_only=True)
                        store, conn = tampered, tampered._conn
                    harness = extra.get("harness")
                    with mock.patch.object(
                        identity, "current_harness_session", lambda h=harness: h
                    ):
                        bsearch.clear_token_cache()
                        # `for_request` binds the request's caller.
                        kept = identity._CURRENT.set(identity._CURRENT.get())
                        try:
                            result = _front(
                                store, conn, admissions, who, request, extra
                            )
                        finally:
                            identity._CURRENT.reset(kept)
                            if tampered is not None:
                                tampered.close()
                    yield {
                        "kind": "front",
                        "label": label,
                        "store": name,
                        "who": who,
                        "request": request,
                        "extra": extra,
                        **result,
                    }
        finally:
            for store, _conn, _adm in opened.values():
                store.close()


def generate() -> dict[str, bytes]:
    """``handler_search_front.jsonl``: the ``prior`` rows, which read no
    store and hold no score."""
    header = {
        "fixture": "handler_search_front",
        "front": "handler_search_front_platform.jsonl",
    }
    rows: list[Any] = [header, *_prior_rows()]
    return {"handler_search_front.jsonl": jsonl(rows)}


def generate_platform() -> dict[str, bytes]:
    """``handler_search_front_platform.jsonl``: the ``front`` rows, gated
    as ``search_store.jsonl`` and ``search_outer.jsonl`` are (score bits
    through the platform's ``log``, ``exp`` and SQLite's ``bm25()``, the
    tokenizer past ASCII, the stores the reference SQLite rebuilds)."""
    header = {
        "fixture": "handler_search_front_platform",
        "now": _NOW.isoformat(),
        "stale_after_days": STALE_AFTER_DAYS,
        "events": [list(e) for e in EVENTS],
        "recipe": _recipe(),
        "stores": (
            "main and big: search_store.jsonl's header's store and stores.big, "
            "rebuilt; main with this header's recipe after its own"
        ),
        "values": "a float is {'f': IEEE-754 bits}, a dict {'d': [[key, value], ...]}",
    }
    rows: list[Any] = [header, *_front_rows()]
    return {"handler_search_front_platform.jsonl": jsonl(rows)}


if __name__ == "__main__":  # pragma: no cover
    for name, data in {**generate(), **generate_platform()}.items():
        print(name, len(data))
        json.loads(data.splitlines()[0])
