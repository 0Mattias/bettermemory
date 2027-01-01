"""Integration tests for claims-at-write on the MCP tools.

The oracle and the wire syntax are unit-tested in `test_claims.py`; the
detector is exercised through `tests/test_bench_rot.py` (the bench
imports the shipped functions). What this module owns is the WIRING:
that `memory_write` refuses a false claim and stores a true one, that
`memory_verify` re-checks stored claims before stamping, that a body
edit clears them, and — the reason the feature exists — that the
commit-drift leg narrows to claimed bindings end-to-end against a real
git repo: method-body churn in a claimed file reads `clean` where the
per-file incumbent nagged, and an edit to the claimed binding itself
reads `drift` with the claim named.

Fixture pattern follows `test_server_commit_drift.py`: a tmp repo with
controlled author dates, `capture_origin` monkeypatched to point at it,
assertions on the JSON the tools return.
"""

from __future__ import annotations

import os
import shutil
import subprocess
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

import pytest

from bettermemory.config import Config, StorageConfig
from bettermemory.events import Recorder
from bettermemory.origin import Origin
from bettermemory.server import build_server
from bettermemory.session import SessionState
from bettermemory.store import Store

from ._mcp import call_tool as _mcp_call
from ._internal_rows import raw_hits

_GIT_AVAILABLE = shutil.which("git") is not None
_REMOTE = "git@github.com:example/claims.git"

pytestmark = pytest.mark.skipif(not _GIT_AVAILABLE, reason="git not on PATH")


MODULE_SOURCE = '''\
"""Module under claim."""

TIMEOUT = 30

LIMITS = {
    "soft": 1,
    "hard": 2,
}


def handler():
    return 1


def other():
    return 1
'''


def _git(repo: Path, *args: str, when: datetime | None = None) -> None:
    env = os.environ.copy()
    if when is not None:
        iso = when.astimezone(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S+00:00")
        env["GIT_AUTHOR_DATE"] = iso
        env["GIT_COMMITTER_DATE"] = iso
    env.setdefault("GIT_AUTHOR_NAME", "Test")
    env.setdefault("GIT_AUTHOR_EMAIL", "test@example.com")
    env.setdefault("GIT_COMMITTER_NAME", "Test")
    env.setdefault("GIT_COMMITTER_EMAIL", "test@example.com")
    subprocess.run(["git", *args], cwd=repo, check=True, capture_output=True, env=env)


def _make_repo(tmp_path: Path) -> Path:
    repo = tmp_path / "repo"
    (repo / "pkg").mkdir(parents=True)
    (repo / "pkg" / "mod.py").write_text(MODULE_SOURCE)
    (repo / "notes.md").write_text("notes\n")
    _git(repo, "init", "--initial-branch=main")
    _git(repo, "remote", "add", "origin", _REMOTE)
    _git(repo, "add", ".")
    _git(
        repo,
        "commit",
        "-m",
        "initial",
        when=datetime(2025, 1, 1, tzinfo=timezone.utc),
    )
    return repo


def _edit_and_commit(
    repo: Path, rel: str, old: str, new: str, message: str, *, when: datetime
) -> None:
    target = repo / rel
    target.write_text(target.read_text().replace(old, new))
    _git(repo, "add", rel)
    _git(repo, "commit", "-m", message, when=when)


# A wall-clock-safe "after the verify" instant: the verify stamps real
# now, so drift-side commits are authored far in the future. Author-date
# space makes this exact — no sleeping, no clock coupling.
_FUTURE = datetime(2030, 6, 1, tzinfo=timezone.utc)


@pytest.fixture
def server_in_repo(memory_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch):
    """A server whose `capture_origin` reports the tmp repo — worktree
    root included, which is what the write-side claim oracle resolves
    against (`test_server_commit_drift.py`'s fixture predates
    `worktree_root` and omits it; claims cannot)."""
    repo = _make_repo(tmp_path)
    origin = Origin(cwd=str(repo), repo=_REMOTE, branch="main", worktree_root=str(repo))
    state = SessionState()
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))

    import bettermemory._handlers as handlers_module

    store = Store(memory_dir)
    rec = Recorder(store=store, session_id=state.session_id)
    server = build_server(config=cfg, store=store, state=state, recorder=rec)

    def fake_capture(cwd: Path | None = None) -> Origin:
        return origin

    monkeypatch.setattr(handlers_module, "capture_origin", fake_capture)
    return server, repo


async def _call(server: Any, name: str, **kwargs: Any) -> Any:
    return await _mcp_call(server, name, kwargs)


async def _write_claimed(server: Any, *claims: str) -> str:
    written = await _call(
        server,
        "memory_write",
        content="The drift gate lives in `pkg/mod.py` beside notes.md.",
        scopes=["tools"],
        claims=list(claims),
    )
    assert written["status"] == "committed"
    return written["id"]


# ---------------------------------------------------------------------------
# Write-side gate
# ---------------------------------------------------------------------------


async def test_write_stores_true_claims_and_show_returns_them(
    server_in_repo,
) -> None:
    server, _repo = server_in_repo
    memory_id = await _write_claimed(
        server, "pkg/mod.py::handler", "pkg/mod.py::TIMEOUT=30"
    )
    shown = await _call(server, "memory_show", id=memory_id)
    assert shown["claims"] == ["pkg/mod.py::handler", "pkg/mod.py::TIMEOUT=30"]


async def test_write_refuses_false_claim_with_reason(server_in_repo) -> None:
    server, _repo = server_in_repo
    with pytest.raises(Exception, match="do not hold"):
        await _call(
            server,
            "memory_write",
            content="Wrong claim about pkg/mod.py.",
            scopes=["tools"],
            claims=["pkg/mod.py::TIMEOUT=999"],
        )
    with pytest.raises(Exception, match="does not exist"):
        await _call(
            server,
            "memory_write",
            content="Claim on a file that is not there.",
            scopes=["tools"],
            claims=["pkg/gone.py"],
        )


@pytest.mark.parametrize("name", ["pkg/a\nb.py", "pkg/c\rr.py", "pkg/t\tab.py"])
async def test_write_refuses_a_claimed_path_holding_a_control_character(
    server_in_repo, name: str
) -> None:
    """git quotes a name holding a control character in every patch it
    prints, so claim drift cannot read a claim on it (ENG-220's re-review):
    the declaration is refused, naming the character, before the tree is
    asked."""
    server, _repo = server_in_repo
    with pytest.raises(Exception, match="control character"):
        await _call(
            server,
            "memory_write",
            content="A claim on a file whose name holds a control character.",
            scopes=["tools"],
            claims=[f"{name}::handler"],
        )


async def test_write_refuses_claims_without_worktree(
    memory_dir: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """No worktree, no claims — the oracle has nothing to check against."""
    state = SessionState()
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))

    import bettermemory._handlers as handlers_module

    store = Store(memory_dir)
    server = build_server(
        config=cfg,
        store=store,
        state=state,
        recorder=Recorder(store=store, session_id=state.session_id),
    )

    def fake_capture(cwd: Path | None = None) -> Origin:
        return Origin(cwd="/somewhere", repo=None, branch=None, worktree_root=None)

    monkeypatch.setattr(handlers_module, "capture_origin", fake_capture)

    with pytest.raises(Exception, match="worktree"):
        await _call(
            server,
            "memory_write",
            content="A body claiming code from nowhere.",
            scopes=["tools"],
            claims=["pkg/mod.py::handler"],
        )


async def test_verify_claims_fallback_for_legacy_origin_without_worktree(
    memory_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A pre-worktree_root record (`origin.repo` only) can still take
    claims at verify time when the caller sits in a matching checkout —
    the caller's tree speaks for the memory's. The 3.40.0 backfill
    measured the population this unblocks: 8 of 128 repo-matched
    records refused solely for the missing worktree field."""
    repo = _make_repo(tmp_path)
    state = SessionState()
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))

    import bettermemory._handlers as handlers_module

    store = Store(memory_dir)
    server = build_server(
        config=cfg,
        store=store,
        state=state,
        recorder=Recorder(store=store, session_id=state.session_id),
    )

    legacy = Origin(cwd=str(repo), repo=_REMOTE, branch="main", worktree_root=None)

    def capture_legacy(cwd: Path | None = None) -> Origin:
        return legacy

    monkeypatch.setattr(handlers_module, "capture_origin", capture_legacy)
    written = await _call(
        server,
        "memory_write",
        content="Legacy-era record citing pkg/mod.py from before worktree capture.",
        scopes=["tools"],
    )
    assert written["status"] == "committed"

    modern = Origin(cwd=str(repo), repo=_REMOTE, branch="main", worktree_root=str(repo))

    def capture_modern(cwd: Path | None = None) -> Origin:
        return modern

    monkeypatch.setattr(handlers_module, "capture_origin", capture_modern)
    verified = await _call(
        server, "memory_verify", id=written["id"], claims=["pkg/mod.py::handler"]
    )
    assert verified["claims"] == ["pkg/mod.py::handler"]


# ---------------------------------------------------------------------------
# Verify-side: stored-claim re-check, REPLACE semantics
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("given", [False, True], ids=["stored", "given"])
async def test_a_refused_check_quotes_no_whole_value_and_no_credential(
    server_in_repo, given: bool
) -> None:
    """As a search says it: the start of a long value, and none that reads as
    a credential."""
    server, repo = server_in_repo
    held = "AKIA" + "Q7ZP4MX2K9LT8RWD"
    source = 'TABLE = "short"\nAPI_KEY = "unset"\n'
    (repo / "pkg" / "table.py").write_text(source)
    claims = ["pkg/table.py::TABLE='short'", "pkg/table.py::API_KEY='unset'"]
    memory_id = await _write_claimed(server, *claims)
    (repo / "pkg" / "table.py").write_text(
        source.replace("short", "row " * 5_000).replace("unset", held)
    )
    asked = {"claims": claims} if given else {}
    with pytest.raises(Exception) as refused:
        await _call(server, "memory_verify", id=memory_id, **asked)
    said = str(refused.value)
    assert "`TABLE` in 'pkg/table.py' is currently `'row row" in said
    assert "…`, not `'short'` — update the claim" in said
    assert "`API_KEY` in 'pkg/table.py' has another value, which reads as a" in said
    assert held not in said and len(said) < 1_500


async def test_verify_refuses_when_stored_claim_went_false(
    server_in_repo,
) -> None:
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::TIMEOUT=30")
    verified = await _call(server, "memory_verify", id=memory_id)
    assert verified["claims"] == ["pkg/mod.py::TIMEOUT=30"]

    # The world moves: the constant changes value.
    _edit_and_commit(
        repo,
        "pkg/mod.py",
        "TIMEOUT = 30",
        "TIMEOUT = 60",
        "bump timeout",
        when=_FUTURE,
    )
    with pytest.raises(Exception, match="no longer hold"):
        await _call(server, "memory_verify", id=memory_id)

    # `claims=[]` is the explicit clear-and-stamp escape; audited, and it
    # drops the memory back to incumbent-governed drift. On a body whose
    # cited file resolves the clear has to come with an attestation — a
    # stamp attesting nothing is refused since 7.3.0.
    with pytest.raises(Exception, match="attests none of them"):
        await _call(server, "memory_verify", id=memory_id, claims=[])
    cleared = await _call(
        server, "memory_verify", id=memory_id, claims=[], verified_paths=["pkg/mod.py"]
    )
    assert "claims" not in cleared
    assert cleared["verified_paths"] == ["pkg/mod.py"]


async def test_verify_replaces_claims(server_in_repo) -> None:
    server, _repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::handler")
    reverified = await _call(
        server, "memory_verify", id=memory_id, claims=["pkg/mod.py::other"]
    )
    assert reverified["claims"] == ["pkg/mod.py::other"]
    shown = await _call(server, "memory_show", id=memory_id)
    assert shown["claims"] == ["pkg/mod.py::other"]


async def test_update_body_edit_clears_claims(server_in_repo) -> None:
    server, _repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::handler")
    updated = await _call(
        server,
        "memory_update",
        id=memory_id,
        content="A rewritten body that no longer cites that module.",
    )
    assert updated.get("status") != "stale"
    shown = await _call(server, "memory_show", id=memory_id)
    assert "claims" not in shown
    assert "last_verified_at" not in shown


# ---------------------------------------------------------------------------
# The read side — claim-governed narrowing, end to end
# ---------------------------------------------------------------------------


async def test_body_churn_in_claimed_file_reads_clean(server_in_repo) -> None:
    """THE HEADLINE. A commit edits `other()`'s body inside the claimed
    file. The per-file incumbent counted that commit (any-touch); the
    claim-governed leg checks the touched lines against the claimed
    binding, finds no implication, and the memory reads CLEAN — with
    the claim evaluation reported, so the model can see why."""
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::handler")
    await _call(server, "memory_verify", id=memory_id)

    _edit_and_commit(
        repo,
        "pkg/mod.py",
        "def other():\n    return 1",
        "def other():\n    return 2",
        "tweak other's body",
        when=_FUTURE,
    )

    shown = await _call(server, "memory_show", id=memory_id)
    drift = shown["commit_drift"]
    assert drift is not None
    assert drift["commits_since_verify"] == 0
    assert drift["commits_since_verify"] == 0
    assert drift["claim_drift"] == {"checked": 1, "drifted": []}
    assert shown["staleness_verdict"] == "fresh"


async def test_touching_claimed_binding_reads_drift_naming_the_claim(
    server_in_repo,
) -> None:
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::handler")
    await _call(server, "memory_verify", id=memory_id)

    _edit_and_commit(
        repo,
        "pkg/mod.py",
        "def handler():",
        "def handler(flag=None):",
        "change handler signature",
        when=_FUTURE,
    )

    shown = await _call(server, "memory_show", id=memory_id)
    drift = shown["commit_drift"]
    assert drift["commits_since_verify"] > 0
    assert drift["commits_since_verify"] == 1
    assert drift["claim_drift"]["checked"] == 1
    assert drift["claim_drift"]["drifted"] == ["pkg/mod.py::handler"]
    assert "pkg/mod.py::handler" in shown["reason"]
    assert shown["staleness_verdict"] == "spot_check_recommended"


async def test_unclaimed_cited_file_keeps_any_touch_rule(server_in_repo) -> None:
    """Declaring a claim narrows ONLY that file. The body also cites
    notes.md with no claim on it — a commit touching notes.md still
    escalates under the incumbent rule."""
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::handler")
    await _call(
        server, "memory_verify", id=memory_id, verified_paths=[str(repo / "notes.md")]
    )

    (repo / "notes.md").write_text("notes\nmore notes\n")
    _git(repo, "add", "notes.md")
    _git(repo, "commit", "-m", "touch notes", when=_FUTURE)

    shown = await _call(server, "memory_show", id=memory_id)
    drift = shown["commit_drift"]
    assert drift["commits_since_verify"] > 0
    assert drift["commits_since_verify"] == 1
    # The claim itself did not drift; the ungoverned anchor did.
    assert drift["claim_drift"] == {"checked": 1, "drifted": []}


async def test_search_hit_carries_claim_drift(
    server_in_repo, monkeypatch: pytest.MonkeyPatch
) -> None:
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::handler")
    await _call(server, "memory_verify", id=memory_id)

    _edit_and_commit(
        repo,
        "pkg/mod.py",
        "def handler(",
        "def handler_renamed(",
        "rename handler",
        when=_FUTURE,
    )

    hits = await _call(server, "memory_search", query="drift gate mod.py")
    hits = hits["result"] if isinstance(hits, dict) and "result" in hits else hits
    hit = next(h for h in hits if h["id"] == memory_id)
    # The caller's hit names the claim the commit touched.
    assert "pkg/mod.py::handler" in hit["reason"]
    assert hit["staleness_verdict"] == "spot_check_recommended"
    # The search's working row carries the count it computed.
    raw_hits(monkeypatch)
    hits = await _call(server, "memory_search", query="drift gate mod.py")
    hits = hits["result"] if isinstance(hits, dict) and "result" in hits else hits
    hit = next(h for h in hits if h["id"] == memory_id)
    assert hit["commit_drift_count"] == 1
    assert hit["claim_drift"]["drifted"] == ["pkg/mod.py::handler"]
    assert hit["staleness_verdict"] == "spot_check_recommended"


# ---------------------------------------------------------------------------
# A record no verify has stamped
# ---------------------------------------------------------------------------


async def _hit(server: Any, memory_id: str) -> dict[str, Any]:
    found = await _call(server, "memory_search", query="drift gate mod.py")
    hits = found["result"] if isinstance(found, dict) and "result" in found else found
    (hit,) = [h for h in hits if h["id"] == memory_id]
    return dict(hit)


async def test_a_claim_gone_false_is_named_on_a_record_never_verified(
    server_in_repo,
) -> None:
    """The commit leg counts from a stamp, and a write sets none: a record
    whose own claim the file contradicts came back as `fresh`."""
    server, repo = server_in_repo
    memory_id = await _write_claimed(
        server, "pkg/mod.py::TIMEOUT=30", "pkg/mod.py::handler"
    )
    assert (await _hit(server, memory_id))["staleness_verdict"] == "fresh"
    _edit_and_commit(
        repo, "pkg/mod.py", "TIMEOUT = 30", "TIMEOUT = 90", "raise", when=_FUTURE
    )

    shown = await _call(server, "memory_show", id=memory_id)
    hit = await _hit(server, memory_id)
    assert shown["staleness_verdict"] == "spot_check_recommended"
    assert "pkg/mod.py::TIMEOUT=30: " in shown["reason"]
    assert "currently `90`, not `30`" in shown["reason"]
    assert "pkg/mod.py::handler" not in shown["reason"]
    assert (hit["staleness_verdict"], hit["reason"]) == (
        shown["staleness_verdict"],
        shown["reason"],
    )

    _edit_and_commit(
        repo, "pkg/mod.py", "TIMEOUT = 90", "TIMEOUT = 30", "back", when=_FUTURE
    )
    assert (await _hit(server, memory_id))["staleness_verdict"] == "fresh"


@pytest.mark.parametrize("claim", ["pkg/mod.py", "pkg/mod.py::TIMEOUT=30"])
async def test_a_deleted_claimed_file_the_text_does_not_name_asks_for_a_check(
    server_in_repo, claim: str
) -> None:
    server, repo = server_in_repo
    written = await _call(
        server,
        "memory_write",
        content="The drift gate waits half a minute.",
        scopes=["tools"],
        claims=[claim],
    )
    assert (await _hit(server, written["id"]))["staleness_verdict"] == "fresh"
    (repo / "pkg" / "mod.py").unlink()
    hit = await _hit(server, written["id"])
    shown = await _call(server, "memory_show", id=written["id"])
    for read in (hit, shown):
        assert read["staleness_verdict"] == "spot_check_recommended"
        assert f"{claim}: the file is gone" in read["reason"]
    if "::" not in claim:
        assert shown["paths"] == {"pkg/mod.py": "missing; claimed present"}


async def test_a_deleted_claimed_file_the_text_names_is_told_once(
    server_in_repo,
) -> None:
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py")
    (repo / "pkg" / "mod.py").unlink()
    reason = (await _hit(server, memory_id))["reason"].replace(os.sep, "/")
    assert reason.count("pkg/mod.py") == 1 and "the file is gone" not in reason


async def test_an_annotation_makes_no_claim_false(server_in_repo) -> None:
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::TIMEOUT=30")
    source = repo / "pkg" / "mod.py"
    before = source.read_text()
    source.write_text(before.replace("TIMEOUT = 30", "TIMEOUT: int = 30"))
    assert (await _hit(server, memory_id))["staleness_verdict"] == "fresh"
    source.write_text(before.replace("TIMEOUT = 30", "TIMEOUT: int = 60"))
    assert "`60`, not `30`" in (await _hit(server, memory_id))["reason"]


async def test_an_annotation_makes_no_claim_of_a_verified_memory_false(
    server_in_repo,
) -> None:
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::TIMEOUT=30")
    await _call(server, "memory_verify", id=memory_id)
    _edit_and_commit(
        repo, "pkg/mod.py", "TIMEOUT = 30", "TIMEOUT: int = 30", "type", when=_FUTURE
    )
    assert (await _hit(server, memory_id))["staleness_verdict"] == "fresh"
    # A check says the same as the read, and still refuses another value.
    await _call(server, "memory_verify", id=memory_id)
    _edit_and_commit(
        repo, "pkg/mod.py", "int = 30", "int = 60", "raise it", when=_FUTURE
    )
    with pytest.raises(Exception, match="`60`, not `30`"):
        await _call(server, "memory_verify", id=memory_id)


async def test_the_reason_quotes_little_of_a_long_value_and_no_credential(
    server_in_repo,
) -> None:
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::TIMEOUT=30")
    source = repo / "pkg" / "mod.py"
    before = source.read_text()
    table = {f"key{i}": i for i in range(5000)}
    source.write_text(before.replace("TIMEOUT = 30", f"TIMEOUT = {table}"))
    reason = (await _hit(server, memory_id))["reason"]
    assert "currently `{'key0': 0" in reason and len(reason) < 400

    key = "sk_live_" + "4eC39HqLyjWDarjtT1zdp7dc"
    source.write_text(before.replace("TIMEOUT = 30", f"TIMEOUT = '{key}'"))
    hit = await _hit(server, memory_id)
    assert hit["staleness_verdict"] == "spot_check_recommended"
    assert "TIMEOUT" in hit["reason"] and key not in hit["reason"]


async def test_a_file_that_does_not_parse_says_nothing_of_a_claim(
    server_in_repo,
) -> None:
    """An edit half done is no evidence against the memory."""
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::TIMEOUT=30")
    (repo / "pkg" / "mod.py").write_text("TIMEOUT = (\n")
    assert (await _hit(server, memory_id))["staleness_verdict"] == "fresh"


# ---------------------------------------------------------------------------
# The absence shape end to end (T2)
# ---------------------------------------------------------------------------


async def _write_absence_claimed(server: Any) -> str:
    """A body telling the deletion story its claim asserts: pkg/legacy.py
    is gone on purpose. The body CITES the deleted path — the dominant
    real pattern per T1's cohort D — so the citation anchor and the
    governed claim path coincide, as they will in live records."""
    written = await _call(
        server,
        "memory_write",
        content=(
            "pkg/legacy.py was deleted on purpose; its retry logic moved "
            "into pkg/mod.py and must not come back."
        ),
        scopes=["tools"],
        claims=["!pkg/legacy.py"],
    )
    assert written["status"] == "committed"
    return written["id"]


async def test_write_refuses_absence_claim_while_path_exists(
    server_in_repo,
) -> None:
    server, _repo = server_in_repo
    with pytest.raises(Exception, match="absence claim"):
        await _call(
            server,
            "memory_write",
            content="Claims pkg/mod.py stays deleted while it plainly exists.",
            scopes=["tools"],
            claims=["!pkg/mod.py"],
        )


async def test_write_stores_absence_claim_when_path_is_gone(
    server_in_repo,
) -> None:
    server, _repo = server_in_repo
    memory_id = await _write_absence_claimed(server)
    shown = await _call(server, "memory_show", id=memory_id)
    # An absence claim names a path, so memory_show carries it in `paths`.
    assert "claims" not in shown
    # The read's key for the path is spelled with the platform's separator.
    (finding,) = [
        f
        for p, f in shown["paths"].items()
        if p.replace("\\", "/").endswith("pkg/legacy.py")
    ]
    assert "claimed absent" in finding


async def test_verify_refuses_stamp_when_absent_path_reappears(
    server_in_repo,
) -> None:
    """Escalation-on-reappearance at the strongest surface, with no
    verify-side code: the stored re-check inherits the inverted oracle,
    so `last_verified_at` cannot be stamped over a path that came back."""
    server, repo = server_in_repo
    memory_id = await _write_absence_claimed(server)
    verified = await _call(server, "memory_verify", id=memory_id)
    assert verified["claims"] == ["!pkg/legacy.py"]

    (repo / "pkg" / "legacy.py").write_text("BACK_FROM_THE_DEAD = True\n")
    _git(repo, "add", "pkg/legacy.py")
    _git(repo, "commit", "-m", "resurrect legacy module", when=_FUTURE)

    with pytest.raises(Exception, match="exists in the worktree"):
        await _call(server, "memory_verify", id=memory_id)


async def test_reappearance_escalates_commit_drift_naming_the_claim(
    server_in_repo,
) -> None:
    """The read-side mirror of the headline: a commit re-creating the
    claimed-absent path implicates the claim, escalates the verdict,
    and names `!pkg/legacy.py` so the model sees which polarity fired."""
    server, repo = server_in_repo
    memory_id = await _write_absence_claimed(server)
    await _call(server, "memory_verify", id=memory_id)

    (repo / "pkg" / "legacy.py").write_text(
        "RESURRECTED_CONSTANT_VALUE = 'back from the dead'\n"
    )
    _git(repo, "add", "pkg/legacy.py")
    _git(repo, "commit", "-m", "resurrect legacy module", when=_FUTURE)

    shown = await _call(server, "memory_show", id=memory_id)
    drift = shown["commit_drift"]
    assert drift is not None
    assert drift["commits_since_verify"] > 0
    assert drift["commits_since_verify"] == 1
    assert drift["claim_drift"]["checked"] == 1
    assert drift["claim_drift"]["drifted"] == ["!pkg/legacy.py"]
    assert shown["staleness_verdict"] == "spot_check_recommended"


# ---------------------------------------------------------------------------
# An unreadable origin worktree is invisible, not absent
# ---------------------------------------------------------------------------


def _unreadable_dir_is_enforceable() -> bool:
    """True when this process can actually be locked out of a directory.

    Windows does not honour POSIX mode bits here, and root walks through
    them, so on either the seal below is a no-op and the test would
    assert nothing.
    """
    import sys

    if sys.platform == "win32":
        return False
    getuid = getattr(os, "geteuid", None)
    return getuid is not None and getuid() != 0


@pytest.mark.skipif(
    not _unreadable_dir_is_enforceable(),
    reason="needs POSIX mode bits and a non-root euid",
)
async def test_verify_with_claims_refuses_cleanly_on_an_unreadable_worktree(
    memory_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A recorded worktree this machine cannot read must produce the
    designed refusal, not a raw OSError out of the tool.

    `Path.is_dir()` re-raises EACCES, so a claims-carrying
    `memory_verify` against a tree behind a permission-denied parent
    replaced the "not visible from this machine" ValueError — which is
    already the correct diagnosis for an unreadable tree — with a
    PermissionError escaping the handler. Same class as the estate
    check's `Path.exists()` probe, on the write/verify path instead of
    the health path."""
    sealed = tmp_path / "sealed"
    sealed.mkdir()
    repo = _make_repo(sealed)

    state = SessionState()
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))

    import bettermemory._handlers as handlers_module

    store = Store(memory_dir)
    server = build_server(
        config=cfg,
        store=store,
        state=state,
        recorder=Recorder(store=store, session_id=state.session_id),
    )
    origin = Origin(cwd=str(repo), repo=_REMOTE, branch="main", worktree_root=str(repo))

    def fake_capture(cwd: Path | None = None) -> Origin:
        return origin

    monkeypatch.setattr(handlers_module, "capture_origin", fake_capture)

    written = await _call(
        server,
        "memory_write",
        content="The drift gate lives in `pkg/mod.py`.",
        scopes=["tools"],
    )
    assert written["status"] == "committed"

    sealed.chmod(0o000)
    try:
        with pytest.raises(Exception, match="not visible from this machine"):
            await _call(
                server,
                "memory_verify",
                id=written["id"],
                claims=["pkg/mod.py::handler"],
            )
    finally:
        sealed.chmod(0o755)


@pytest.mark.skipif(
    not _unreadable_dir_is_enforceable(),
    reason="needs POSIX mode bits and a non-root euid",
)
async def test_verify_without_claims_skips_an_unreadable_worktree(
    memory_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The read-side legs treat an unreadable tree the way they already
    treat an invisible one: skip, don't raise.

    The stored-claim re-check and the attestation check both guarded
    `resolve()` and then called `Path.is_dir()` unguarded, so a verify
    from a machine that cannot read the recorded tree died instead of
    falling back to the documented synced-replica leniency."""
    sealed = tmp_path / "sealed"
    sealed.mkdir()
    repo = _make_repo(sealed)

    state = SessionState()
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))

    import bettermemory._handlers as handlers_module

    store = Store(memory_dir)
    server = build_server(
        config=cfg,
        store=store,
        state=state,
        recorder=Recorder(store=store, session_id=state.session_id),
    )
    origin = Origin(cwd=str(repo), repo=_REMOTE, branch="main", worktree_root=str(repo))

    def fake_capture(cwd: Path | None = None) -> Origin:
        return origin

    monkeypatch.setattr(handlers_module, "capture_origin", fake_capture)

    written = await _call(
        server,
        "memory_write",
        content="The drift gate lives in `pkg/mod.py`.",
        scopes=["tools"],
        claims=["pkg/mod.py::handler"],
    )
    assert written["status"] == "committed"

    sealed.chmod(0o000)
    try:
        stamped = await _call(server, "memory_verify", id=written["id"])
    finally:
        sealed.chmod(0o755)
    assert stamped["last_verified_at"] is not None


# ---------------------------------------------------------------------------
# A claim the detector cannot address must not narrow its file
# ---------------------------------------------------------------------------


async def test_container_claim_interior_edit_still_escalates(server_in_repo) -> None:
    """The floor: declaring a claim is never worse than not declaring it.

    A literal claim whose value is a container may have its source
    spread over several physical lines, and every literal route in
    `claim_level_drift` is blind to an interior one — the fragment route
    and `anchors_from_value` both require a `str`, and `_binding_token`
    matches at column 0, which an indented element never is. So the
    commit below genuinely falsifies the claim (`check_claim` says so)
    while the detector reports nothing.

    Before the governance fix that combination read CLEAN: the claim had
    taken `pkg/mod.py` out of the any-touch leg and put nothing in its
    place, so the memory stayed fresh across the commit that made its
    own claim false — strictly worse than never claiming. Now the path
    is left ungoverned, so the incumbent rule still speaks for it."""
    server, repo = server_in_repo
    memory_id = await _write_claimed(
        server, 'pkg/mod.py::LIMITS={"soft": 1, "hard": 2}'
    )
    await _call(server, "memory_verify", id=memory_id)

    _edit_and_commit(
        repo,
        "pkg/mod.py",
        '    "hard": 2,',
        '    "hard": 3,',
        "raise the hard limit",
        when=_FUTURE,
    )

    shown = await _call(server, "memory_show", id=memory_id)
    drift = shown["commit_drift"]
    assert drift is not None
    assert drift["commits_since_verify"] > 0
    assert drift["commits_since_verify"] == 1
    assert shown["staleness_verdict"] == "spot_check_recommended"


async def test_addressable_claim_on_the_same_file_still_narrows(
    server_in_repo,
) -> None:
    """The fix is scoped to the unaddressable kind, not to claims.

    A symbol claim on the same module keeps the narrowing the feature
    exists for: churn in another function's body reads clean. Asserted
    beside the test above so a future change cannot buy that one's
    safety by disabling narrowing wholesale."""
    server, repo = server_in_repo
    memory_id = await _write_claimed(server, "pkg/mod.py::handler")
    await _call(server, "memory_verify", id=memory_id)

    _edit_and_commit(
        repo,
        "pkg/mod.py",
        "def other():\n    return 1",
        "def other():\n    return 2",
        "tweak other's body",
        when=_FUTURE,
    )

    shown = await _call(server, "memory_show", id=memory_id)
    assert shown["commit_drift"]["commits_since_verify"] == 0
    assert shown["staleness_verdict"] == "fresh"


@pytest.mark.skipif(
    not _unreadable_dir_is_enforceable(),
    reason="needs POSIX mode bits and a non-root euid",
)
async def test_verify_names_a_stored_claim_it_could_not_check_without_accusing_it(
    memory_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """7.7.0 guarded the worktree ROOT; the claimed file one level down
    can still sit under a directory this process cannot traverse. The
    refusal used to read "stored claim(s) no longer hold", an accusation
    about a tree nothing read. It still refuses — a stamp asserts the
    record still matches reality — but says what happened."""
    repo = _make_repo(tmp_path)
    state = SessionState()
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))

    import bettermemory._handlers as handlers_module

    store = Store(memory_dir)
    server = build_server(
        config=cfg,
        store=store,
        state=state,
        recorder=Recorder(store=store, session_id=state.session_id),
    )
    origin = Origin(cwd=str(repo), repo=_REMOTE, branch="main", worktree_root=str(repo))

    def fake_capture(cwd: Path | None = None) -> Origin:
        return origin

    monkeypatch.setattr(handlers_module, "capture_origin", fake_capture)

    written = await _call(
        server,
        "memory_write",
        content="The drift gate lives in `pkg/mod.py`.",
        scopes=["tools"],
        claims=["pkg/mod.py::handler"],
    )
    assert written["status"] == "committed"

    (repo / "pkg").chmod(0o000)
    try:
        with pytest.raises(Exception, match="could not be checked here") as refused:
            await _call(server, "memory_verify", id=written["id"])
        assert "no longer hold" not in str(refused.value)
        # A fresh declaration under the same shadow gets the same
        # honesty from the shared gate: "could not be checked", not
        # "do not hold".
        with pytest.raises(Exception, match="could not be checked against") as declared:
            await _call(
                server,
                "memory_write",
                content="The other gate lives in `pkg/mod.py` too.",
                scopes=["tools"],
                claims=["pkg/mod.py::other"],
            )
        assert "do not hold" not in str(declared.value)
    finally:
        (repo / "pkg").chmod(0o755)


async def test_a_relative_attestation_under_a_dead_root_is_could_not_ask(
    memory_dir: Path, tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A synced record carries another host's `worktree_root`. Judging a
    fresh `verified_paths` list against that root made every relative
    entry read as a fabricated attestation ("do not exist on this
    machine") — the constant-function failure `_worktree_root_is_live`
    exists to close, and the gate the stored-list arm and the restore
    strip already apply. Relative entries under a dead root are now
    could-not-ask; an absolute entry is still judged, since it was
    attested as an on-this-machine observation."""
    repo = _make_repo(tmp_path)
    state = SessionState()
    cfg = Config(storage=StorageConfig(directory=str(memory_dir)))

    import bettermemory._handlers as handlers_module

    store = Store(memory_dir)
    server = build_server(
        config=cfg,
        store=store,
        state=state,
        recorder=Recorder(store=store, session_id=state.session_id),
    )
    dead = tmp_path / "never-here"
    origin = Origin(cwd=str(dead), repo=_REMOTE, branch="main", worktree_root=str(dead))

    def fake_capture(cwd: Path | None = None) -> Origin:
        return origin

    monkeypatch.setattr(handlers_module, "capture_origin", fake_capture)
    del repo  # the caller is NOT standing in a checkout of the record's repo

    written = await _call(
        server,
        "memory_write",
        content="The drift gate lives in `pkg/mod.py`.",
        scopes=["tools"],
    )
    stamped = await _call(
        server, "memory_verify", id=written["id"], verified_paths=["pkg/mod.py"]
    )
    assert stamped["verified"] == written["id"]
    assert stamped["last_verified_at"] is not None
    assert stamped["verified_paths"] == ["pkg/mod.py"]

    absent = tmp_path / "absent.toml"
    with pytest.raises(Exception, match="do not exist on this machine"):
        await _call(
            server,
            "memory_verify",
            id=written["id"],
            verified_paths=[str(absent)],
        )
