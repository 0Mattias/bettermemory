"""Fixtures: `memory_show` over scripted effects (``handler_show.jsonl``,
not gated; ``handler_show_posix.jsonl``, POSIX only).

The native build reads them in
``native/crates/bettermemory-core/src/handlers/show.rs``. This pins
`handlers.show`: `memory_show`, `_apply_objection`, `_show_verdict`,
`_show_response`, `_apply_show_trust_and_standing`, `_links_payload` and
`DESC_MEMORY_SHOW`, with the real `verdict.memory_verdict`,
`commit_legs.CommitLegs`, `ResponseBuilder`, `standing` reads and
`SessionState`.

What the handler reads beside them is scripted, each read logged in
order: the store (`load_one`, `links_with_status`, `can_verify` and the
standing reads `standing_rows`, `body_of`, `returned_rows`), the caller
(`caller_anchoring` answers `gen_commit_legs`' scripted anchoring and
`Admission.of` an admission counting every id but those in ``deny``;
`_handlers.capture_origin` answers ``caller``; each logs that it ran,
so the log shows they run after the record is loaded), the drift passes
(`commit_legs._DriftPass` is `gen_commit_legs`' scripted pass over
``passes``), the path-drift read (`verdict.path_drift_or_failed` answers
``drift``), the objections (`_response.contradicting_ids` answers
``contra``, `partly_superseding` ``partly``, the store's
`contradicted_at` ``marked``), the clock (`utcnow` answers ``T1``), whether the
review is in force (``tau``), and the session's clock and random
source (`gen_session._Fx`, seed 0, time 1000).

One JSON object per line, keys sorted, ASCII. The first line is the
header; every other line is a case: ``n`` its name, ``m`` the stored
record (`Memory.model_validate`), ``shows`` the ids shown in turn over
one session, store and recorder, and ``o`` each show's answer: the
response with each dict as its pairs in order (``{"d": [[k, v], ...]}``)
or ``{"raise": class name}``; ``w`` the recorder's rows in order (kind and
the `repr` of its keywords) and ``log`` every scripted read.

``handler_show_posix.jsonl`` holds the cases whose legs open a pass (at
``str(Path(cwd))``), whose record cites a path the anchors read through
the host's `Path`, whose drift report holds a slashed path
(`_NATIVE_SEP`), or whose origin holds a lone surrogate (`os.fsencode`,
a surrogate escape encodes, any other has no bytes to show). There a
surrogate text is written as ``{"<field>_cps": [...]}`` in ``origin``.
"""

from __future__ import annotations

import asyncio
import datetime as dt
import hashlib
import os
from types import SimpleNamespace
from typing import Any
from unittest import mock

from bettermemory import _handlers, _response, _response_objections
from bettermemory import commit_legs as cl
from bettermemory import standing as bstanding
from bettermemory import verdict as bverdict
from bettermemory.admission import Admission
from bettermemory.handlers import show as hshow
from bettermemory.membership import LINKS
from bettermemory.models import Memory
from bettermemory.session import SessionState
from bettermemory.store_schema import MemoryNotFoundError, TombstonedError
from bettermemory.verify import PathDriftReport

from ._common import has_surrogate, jsonl
from .gen_commit_legs import HEAD, HOME, _pass_class, _ScriptedAnchoring, _World
from .gen_response_render import _ordered
from .gen_session import _Fx
from .gen_use_tokens import _Rec

ID = "01JF8ZQ0000000000000000001"
OTHER = "01JF8ZQ0000000000000000002"
THIRD = "01JF8ZQ0000000000000000003"
T1 = dt.datetime(2026, 3, 4, 5, 6, 7, tzinfo=dt.timezone.utc)
STALE_DAYS = 30
FOURTH = "01JF8ZQ0000000000000000004"
FIFTH = "01JF8ZQ0000000000000000005"
#: 60,000 bytes: more than one answer carries.
LONG = "a word " * 8571 + "end"
SID = "sess_fixture"


class _Counting:
    """The caller's LINKS admission: every id but `deny`'s counts, each is
    admitted, and there is no caller whose sub-projects a replacement could
    be one of."""

    caller = None

    def __init__(self, deny: list[str], log: list[Any]) -> None:
        self.deny = deny
        self.log = log

    def prime(self, ids: Any) -> None:
        self.log.append(["adm_prime", list(ids)])

    def admits_id(self, record_id: str) -> bool:
        return True

    def drift_counts(self, record_id: str) -> bool:
        self.log.append(["admit", record_id])
        return record_id not in self.deny


class _Store:
    """The store's reads `memory_show` makes, scripted by the case."""

    def __init__(self, case: dict[str, Any], log: list[Any]) -> None:
        self.case = case
        self.log = log

    def load_one(self, memory_id: str) -> Memory:
        self.log.append(["load_one", memory_id])
        if memory_id == self.case.get("removed"):
            raise TombstonedError(f"memory {memory_id} was removed: gone")
        if memory_id != self.case["m"]["id"]:
            raise MemoryNotFoundError(memory_id)
        return Memory.model_validate(_record(self.case["m"]))

    def links_with_status(self, memory_id: str) -> Any:
        self.log.append(["links_with_status", memory_id])
        trust = self.case.get("trust")
        row = None
        if trust is not None:
            row = SimpleNamespace(provenance=trust[0], verified_locally_at=trust[1])
        inbound = [tuple(r) for r in self.case.get("inbound", [])]
        return [], inbound, row

    @property
    def can_verify(self) -> bool:
        self.log.append(["can_verify"])
        return bool(self.case.get("key", True))

    def standing_rows(self, ids: Any) -> list[dict[str, Any]]:
        ids = list(ids)
        self.log.append(["standing_rows", ids])
        return [dict(r) for r in self.case.get("standing", []) if r["id"] in ids]

    def body_of(self, memory_id: str) -> str | None:
        self.log.append(["body_of", memory_id])
        return (
            str(self.case["m"]["body"]) if memory_id == self.case["m"]["id"] else None
        )

    def contradicted_at(self, ids: Any) -> dict[str, dt.datetime]:
        ids = list(ids)
        self.log.append(["contradicted_at", ids])
        marked = self.case.get("marked")
        return {ids[0]: dt.datetime.fromisoformat(marked)} if marked else {}

    def returned_rows(self, ids: Any) -> dict[str, Any]:
        ids = list(ids)
        self.log.append(["returned_rows", ids])
        via = self.case.get("via", "v")
        return {i: {"via": via} for i in self.case.get("returned", []) if i in ids}


def _record(m: dict[str, Any]) -> dict[str, Any]:
    """The payload with its ``_cps`` origin fields as text."""
    out = dict(m)
    origin = out.get("origin")
    if isinstance(origin, dict):
        fixed: dict[str, Any] = {}
        for key, value in origin.items():
            if key.endswith("_cps"):
                fixed[key[:-4]] = "".join(chr(c) for c in value)
            else:
                fixed[key] = value
        out["origin"] = fixed
    return out


def _report(d: dict[str, Any] | None) -> PathDriftReport:
    d = d or {}
    return PathDriftReport(
        checked=tuple(d.get("checked", ())),
        missing=tuple(d.get("missing", ())),
        verified=tuple(d.get("verified", ())),
        expected_absent=tuple(d.get("expected_absent", ())),
        dropped_as_route=tuple(d.get("dropped_as_route", ())),
        claim_anchored_missing=tuple(d.get("claim_anchored_missing", ())),
        unconfirmed=tuple(d.get("unconfirmed", ())),
        unconfirmed_reasons=tuple(d.get("unconfirmed_reasons", ())),
        present_but_attested_absent=tuple(d.get("present_but_attested_absent", ())),
        anchor=d.get("anchor"),
    )


def _run(case: dict[str, Any]) -> dict[str, Any]:
    world = _World({"passes": case.get("passes", {})})
    log = world.log
    store = _Store(case, log)
    admission = _Counting(case.get("deny", []), log)
    anchoring = _ScriptedAnchoring(case.get("anc", {}), log)
    caller = case.get("caller")
    origin: Any = None if caller is None else SimpleNamespace(**caller)
    fx = _Fx(0)
    fx.now = 1000.0
    rec: Any = _Rec(SID)

    def anchored(_store: Any, _config: Any) -> Any:
        log.append(["caller_anchoring"])
        return anchoring, None

    def of(surface: str, _caller: Any) -> Any:
        assert surface == LINKS
        log.append(["admission_of"])
        return admission

    def capture() -> Any:
        log.append(["capture_origin"])
        return origin

    def detect(body: str, **kw: Any) -> PathDriftReport:
        anchor = kw["anchor"]
        log.append(
            ["path_drift", kw["worktree_root"], None if anchor is None else anchor.rule]
        )
        return _report(case.get("drift"))

    def contradicting(_store: Any, ids: Any, **kw: Any) -> dict[str, list[str]]:
        ids = list(ids)
        assert kw["admission"] is admission
        log.append(["contradicting", ids, sorted(kw["excluded_scopes"])])
        return {ids[0]: list(case["contra"])} if case.get("contra") else {}

    def superseding(_store: Any, ids: Any, **kw: Any) -> dict[str, list[str]]:
        ids = list(ids)
        assert kw["admission"] is admission
        log.append(["superseding", ids, sorted(kw["excluded_scopes"])])
        return {ids[0]: list(case["by"])} if case.get("by") else {}

    def disputed(_store: Any, ids: Any, **kw: Any) -> dict[str, Any]:
        ids = list(ids)
        assert kw["admission"] is admission
        log.append(["disputing", ids, sorted(kw["excluded_scopes"])])
        pairs = [(other, pair) for other, pair in case.get("pairs", [])]
        return {ids[0]: pairs} if pairs else {}

    def partly(_store: Any, record_id: str, links: Any, disabled: Any) -> list[str]:
        assert links is admission
        log.append(["partly", record_id, sorted(disabled)])
        return list(case.get("partly", []))

    env = dict(os.environ)
    env["HOME"] = HOME
    out = []
    with (
        mock.patch.dict(os.environ, env, clear=True),
        mock.patch("bettermemory.session.time.time", fx.time),
        mock.patch("bettermemory.session.secrets.token_hex", fx.token_hex),
        mock.patch.object(cl, "_DriftPass", _pass_class(world, admission)),
        mock.patch.object(hshow, "caller_anchoring", anchored),
        # What another session changed meanwhile (`handlers.sight`) is read
        # off the log, which the scripted store has none of.
        mock.patch.object(hshow, "log_end", lambda store: 0),
        mock.patch.object(hshow, "note_overtaken", lambda *args: None),
        mock.patch.object(Admission, "of", of),
        mock.patch.object(_handlers, "capture_origin", capture),
        mock.patch.object(hshow, "utcnow", lambda: T1),
        mock.patch.object(bverdict, "path_drift_or_failed", detect),
        mock.patch.object(_response, "contradicting_ids", contradicting),
        mock.patch.object(_response, "superseding_ids", superseding),
        mock.patch.object(_response_objections, "disputing", disputed),
        mock.patch.object(_response_objections, "partly_superseding", partly),
        mock.patch.object(
            bstanding, "current_tau", lambda: object() if case.get("tau") else None
        ),
    ):
        state = SessionState()
        for scope in case.get("disabled", []):
            state.disable(scope)
        deps: Any = SimpleNamespace(
            store=store,
            sessions=SimpleNamespace(for_request=lambda ctx: state),
            recorder=rec,
            config=SimpleNamespace(
                behavior=SimpleNamespace(verification_stale_days=STALE_DAYS)
            ),
            responses=_response.ResponseBuilder(stale_after_days=STALE_DAYS),
        )
        for i, shown in enumerate(case["shows"]):
            if "at" in case:
                fx.now = case["at"][i]
            try:
                shown_from = hshow.memory_show(deps, shown, case.get("start", 0))
                answer: Any = _ordered(asyncio.run(shown_from))
            except Exception as exc:  # noqa: BLE001 - the class is the answer
                answer = {"raise": type(exc).__name__}
            out.append(answer)
    return {**case, "o": out, "w": rec.w, "log": log}


def _m(**f: Any) -> dict[str, Any]:
    out: dict[str, Any] = {
        "id": ID,
        "created": "2026-01-02T03:04:05Z",
        "updated": "2026-01-02T03:04:05Z",
        "scopes": ["global"],
        "confidence": "medium",
        "source": "explicit-statement",
        "body": "The deploy runs on Fridays.",
    }
    out.update(f)
    return out


def _sha(body: str) -> str:
    return hashlib.sha256(body.encode("utf-8")).hexdigest()


def _srow(**f: Any) -> dict[str, Any]:
    row: dict[str, Any] = {
        "id": ID,
        "category": None,
        "updated": "2026-01-02T03:04:05+00:00",
        "scopes": ["global"],
        "recorded": None,
        "log_mac": None,
        "probability": None,
        "body_sha256": None,
    }
    row.update(f)
    return row


RECENT = "2026-03-01T00:00:00Z"
OLD = "2025-06-01T00:00:00Z"
BODY = "The deploy runs on Fridays."


def _c(n: str, **kw: Any) -> dict[str, Any]:
    case: dict[str, Any] = {"n": n, "m": _m(), "shows": [ID], "trust": ["local", None]}
    case.update(kw)
    return case


def _plain_cases() -> list[dict[str, Any]]:
    link = {"type": "supersedes", "target_id": OTHER}
    noted = {"type": "extends", "target_id": THIRD, "note": "same deploy"}
    return [
        _c("never verified, no links, a local trust row"),
        _c(
            "verified recently, non-default fields",
            m=_m(
                last_verified_at=RECENT,
                confidence="high",
                source="user-correction",
                category="user-inference",
                scopes=["global", "project:alpha"],
                updated="2026-02-02T03:04:05Z",
            ),
        ),
        _c("verified long ago", m=_m(last_verified_at=OLD)),
        _c("forward links with and without a note", m=_m(links=[link, noted])),
        _c(
            "reverse links, a self link left out",
            inbound=[
                ["supersedes", OTHER, None],
                ["extends", ID, "itself"],
                ["extends", THIRD, "a note"],
                ["contradicts", THIRD, None],
            ],
        ),
        _c("links both ways", m=_m(links=[link]), inbound=[["extends", OTHER, None]]),
        _c("no trust row", trust=None),
        _c(
            "synced, never stamped here",
            trust=["synced", None],
            m=_m(last_verified_at=RECENT),
        ),
        _c(
            "synced, stamped here",
            trust=["synced", "2026-03-01T00:00:00Z"],
            m=_m(last_verified_at=RECENT),
        ),
        _c("synced, never verified", trust=["synced", None]),
        _c(
            "unaccounted, verified",
            trust=["unaccounted", None],
            m=_m(last_verified_at=RECENT),
        ),
        _c("a keyless open", key=False, trust=None, m=_m(last_verified_at=RECENT)),
        _c("a keyless open, never verified", key=False, trust=None),
        _c("standing asked, no answer", tau=True),
        _c(
            "standing asked, answered for this body",
            tau=True,
            standing=[_srow(probability=0.8, body_sha256=_sha(BODY))],
        ),
        _c(
            "standing asked, answered for another body",
            tau=True,
            standing=[_srow(probability=0.8, body_sha256=_sha("before"))],
        ),
        _c("standing not asked: the review is off", standing=[_srow()]),
        _c("held in every project", standing=[_srow(recorded="global")]),
        _c(
            "written outside any project, for the ones its scopes name",
            standing=[_srow(recorded="global", scopes=["tools", "projects:a"])],
        ),
        _c(
            "held: ambient and come back into force",
            tau=True,
            returned=[ID],
            standing=[_srow(category="ambient")],
            m=_m(category="ambient"),
        ),
        _c(
            "held: a rule of every project holds in none",
            tau=True,
            returned=[ID],
            standing=[_srow(category="ambient", recorded="global")],
            m=_m(category="ambient"),
        ),
        _c(
            "held: a fact whose replacement was removed",
            tau=True,
            returned=[ID],
            standing=[_srow()],
        ),
        _c(
            "a fact brought back by its own restore",
            tau=True,
            returned=[ID],
            via=ID,
            standing=[_srow()],
        ),
        _c(
            "held, review off: not held",
            returned=[ID],
            standing=[_srow(category="ambient")],
        ),
        _c("an unknown id", shows=[OTHER]),
        _c("a removed id", shows=[ID], removed=ID),
        _c(
            "the caller outside any repository",
            caller={"cwd": "/w/c", "repo": None},
            m=_m(last_verified_at=RECENT, origin={"repo": "u", "branch": "main"}),
        ),
        _c("no caller origin", caller=None, m=_m(last_verified_at=RECENT)),
        _c("replaced by one", by=[OTHER]),
        _c(
            "replaced by four, contradicted and disputed too",
            by=[OTHER, THIRD, FOURTH, FIFTH],
            contra=[THIRD],
            pairs=[[OTHER, "cf-1"]],
        ),
        _c("disputed by one", pairs=[[OTHER, "cf-1"]]),
        _c("disputed by two", pairs=[[OTHER, "cf-1"], [THIRD, "cf-2"]]),
        _c(
            "disputed by four, one of them linked as contradicting",
            contra=[THIRD],
            pairs=[[THIRD, "cf-0"], [OTHER, "cf-1"], [FOURTH, "cf-2"], [FIFTH, "cf-3"]],
        ),
        _c("a text read from its fifth character on", start=5),
        _c("a text read from past its end", start=5000),
        _c("a text too long for one answer", m=_m(body=LONG)),
        _c("the next part of it", m=_m(body=LONG), start=40000),
        _c("a long text with no space to end at", m=_m(body=chr(0xE9) * 30000)),
        _c(
            "contradicted and marked wrong",
            contra=[OTHER, THIRD],
            disabled=["project:beta"],
            marked="2026-03-03T00:00:00+00:00",
            m=_m(last_verified_at=RECENT),
        ),
        _c("marked wrong only", marked="2026-03-03T00:00:00+00:00"),
        _c(
            "marked wrong at its last check",
            marked=RECENT.replace("Z", "+00:00"),
            m=_m(last_verified_at=RECENT),
        ),
        _c("marked wrong before its last edit", marked="2025-03-03T00:00:00+00:00"),
        _c("a value of it changed", partly=[OTHER], disabled=["project:beta"]),
        _c(
            "an actor and an origin",
            m=_m(
                actor={"client": "fixture-client", "model": None},
                origin={"repo": "u", "branch": "main", "source": "declared"},
            ),
        ),
        _c(
            "drift: missing names, a stale verdict",
            m=_m(last_verified_at=RECENT),
            drift={
                "checked": ["a.py", "b.py"],
                "missing": ["b.py"],
                "verified": ["a.py"],
            },
        ),
        _c("drift: checked only, not reported", drift={"checked": ["a.py"]}),
        _c(
            "drift: anchored missing only, not reported",
            m=_m(
                last_verified_at=RECENT,
                origin={"repo": "u", "source": "declared"},
            ),
            drift={"claim_anchored_missing": ["src/a.py", "a.py"]},
        ),
        _c(
            "drift: uneven unconfirmed pairs, not reported",
            m=_m(last_verified_at=RECENT),
            drift={
                "checked": ["a.py"],
                "anchor": "home_checkout",
                "unconfirmed": ["c.py", "d.py"],
                "unconfirmed_reasons": ["moved"],
            },
        ),
        _c(
            "drift: anchored, unconfirmed pairs",
            m=_m(last_verified_at=RECENT),
            drift={
                "checked": ["a.py"],
                "verified": ["a.py"],
                "anchor": "home_checkout",
                "unconfirmed": ["c.py"],
                "unconfirmed_reasons": ["moved"],
            },
        ),
        _c(
            "drift: unconfirmed pairs of two lengths",
            m=_m(last_verified_at=RECENT),
            drift={
                "verified": ["a.py"],
                "anchor": "home_checkout",
                "unconfirmed": ["c.py", "d.py"],
                "unconfirmed_reasons": ["moved"],
            },
        ),
        _c(
            "a token left two turns auto-commits",
            shows=[ID, OTHER, OTHER, ID],
            at=[1000.0, 1700.0, 2400.0, 3100.0],
        ),
        _c("three shows, the clock still: nothing auto-commits", shows=[ID, ID, ID]),
        _c("a show after an unknown id", shows=[OTHER, ID]),
    ]


HOMED = {"repo": "u", "worktree_root": "/w/h"}
IN_REPO = {"cwd": "/w/a", "repo": "u"}


def _p(n: str, **kw: Any) -> dict[str, Any]:
    m = _m(body="see src/a.py", last_verified_at=RECENT, origin=HOMED)
    case: dict[str, Any] = {
        "n": n,
        "m": m,
        "shows": [ID],
        "trust": ["local", None],
        "caller": IN_REPO,
    }
    case.update(kw)
    return case


def _posix_cases() -> list[dict[str, Any]]:
    look = lambda answer: {"/w/a": {"look": {ID: answer}}}  # noqa: E731
    home = {ID: {"root": "/w/h", "rule": "home_checkout"}}
    return [
        _p("counted at the caller: drifted", passes=look({"drift": 3})),
        _p("counted at the caller: nothing since", passes=look("n")),
        _p("counted at the caller: unread", passes=look({"unread": "timeout"})),
        _p(
            "unread under a keyless open",
            passes=look({"unread": "shallow"}),
            key=False,
            trust=None,
        ),
        _p("unanswered: the verdict asserts", passes=look("u")),
        _p(
            "the pass raises on lookup",
            passes={"/w/a": {"raise": {"lookup": ["RuntimeError"]}}},
        ),
        _p(
            "the deadline on lookup",
            passes={"/w/a": {"raise": {"lookup": ["ReadDeadline"]}}},
        ),
        _p(
            "the pass fails to open",
            passes={"/w/a": {"raise": {"open": ["RuntimeError"]}}},
        ),
        _p(
            "the deadline opening the pass, then a show: one clock",
            shows=[ID, ID],
            passes={"/w/a": {"raise": {"open": ["ReadDeadline"]}}},
        ),
        _p("not counted here, no home row", deny=[ID]),
        _p("not counted here, no home row, synced", deny=[ID], trust=["synced", None]),
        _p(
            "not counted here, a global record",
            deny=[ID],
            anc={ID: {"root": None, "rule": "global_record"}},
        ),
        _p(
            "not counted here, unconfirmed",
            deny=[ID],
            anc={ID: {"root": "/w/p", "rule": "project_checkout", "cr": "/w/c"}},
        ),
        _p(
            "read at home: drifted",
            deny=[ID],
            anc=home,
            passes={"/w/h": {"look": {ID: {"drift": 2}}}},
        ),
        _p(
            "read at home: no history",
            deny=[ID],
            anc=home,
            passes={"/w/h": {"ha": False, "look": {ID: "n"}}},
        ),
        _p(
            "an unmapped anchor",
            caller=None,
            m=_m(
                verified_paths=["/w/o/src/a.py"],
                last_verified_at=RECENT,
                origin={"repo": "u", "worktree_root": "/w/o"},
            ),
            anc={ID: {"root": "/w/live", "rule": "project_checkout"}},
        ),
        _p(
            "a recorded head, counted at the caller",
            m=_m(
                body="see src/a.py",
                last_verified_at=RECENT,
                origin=HOMED,
                verified_head=HEAD,
            ),
            passes=look({"drift": 1}),
        ),
        _p("never verified: no leg", m=_m(body="see src/a.py", origin=HOMED)),
        _p(
            "drift with slashed paths",
            passes=look("n"),
            drift={
                "checked": ["src/a.py", "src/b.py"],
                "missing": ["src/b.py"],
                "verified": ["src/a.py"],
                "anchor": "home_checkout",
            },
        ),
        _p(
            "a surrogate escape in the origin's cwd",
            caller=None,
            m=_m(origin={"repo": "u", "cwd_cps": [47, 119, 47, 0xDCFF]}),
        ),
        _p(
            "a lone surrogate in the origin's repo (ENG-305)",
            caller=None,
            m=_m(origin={"repo_cps": [117, 0xD800]}),
        ),
    ]


def _header(name: str, cases: list[dict[str, Any]]) -> dict[str, Any]:
    return {
        "k": "header",
        "fixture": name,
        "count": len(cases),
        "desc": hshow.DESC_MEMORY_SHOW,
        "ids": [ID, OTHER, THIRD],
        "clock": T1.isoformat(),
        "stale_days": STALE_DAYS,
        "sid": SID,
        "home": HOME,
    }


def _file(name: str, cases: list[dict[str, Any]]) -> bytes:
    rows = [_run(case) for case in cases]
    for row in rows:
        assert not has_surrogate(repr(row)), row["n"]
    return jsonl([_header(name, rows), *rows])


def generate() -> dict[str, bytes]:
    return {"handler_show.jsonl": _file("handler_show", _plain_cases())}


def generate_posix() -> dict[str, bytes]:
    return {"handler_show_posix.jsonl": _file("handler_show_posix", _posix_cases())}
