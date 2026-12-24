"""What the four tools version 9 cut did, where it went.

`memory_verify` is `memory_update(id, verified=True)` and, with evidence
named, `bettermemory memory verify`. `memory_admin`'s curation is
`bettermemory review` and `bettermemory project`. Loop state is a memory
under a ``key:<name>`` scope. The scan at the end holds that nothing the
package can say to a client still sends it to a cut tool.
"""

from __future__ import annotations

import ast
import json
import os
import re
import sys
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

import pytest

import bettermemory
from bettermemory.config import Config, StorageConfig
from bettermemory.location import resolve_caller
from bettermemory.models import Memory, generate_ulid
from bettermemory.server import build_server
from bettermemory.server import main as cli_main
from bettermemory.session import SessionState
from bettermemory.standing import SOURCE_UPDATE, answer_of
from bettermemory.store import Store

from ._mcp import call_tool
from .test_server_commit_drift import _REMOTE, _init_repo

FACT = "The parser keeps a stack of open brackets."
_HOLE = "<their words, quoted for your shell>"


@pytest.fixture
def root(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Path:
    """Where the session and the commands stand, outside any repository."""
    here = tmp_path / "work"
    here.mkdir()
    monkeypatch.setenv("BETTERMEMORY_DIR", str(tmp_path / "store"))
    monkeypatch.chdir(here)
    return here


@pytest.fixture
def store(root: Path) -> Iterator[Store]:
    with Store(root.parent / "store") as opened:
        yield opened


@pytest.fixture
def server(store: Store, tmp_path: Path) -> Any:
    cfg = Config(storage=StorageConfig(directory=str(tmp_path / "store")))
    return build_server(config=cfg, store=store, state=SessionState())


async def _write(server: Any, content: str, *scopes: str, **more: Any) -> str:
    out = await call_tool(
        server,
        "memory_write",
        {"content": content, "scopes": list(scopes) or ["tools"], **more},
    )
    assert out["status"] == "committed", out
    return str(out["id"])


async def _update(server: Any, id: str, **change: Any) -> dict[str, Any]:
    out: dict[str, Any] = await call_tool(server, "memory_update", {"id": id, **change})
    return out


def bm(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str], *argv: str
) -> str:
    """`bettermemory <argv>` in process: its stdout."""
    monkeypatch.setattr(sys, "argv", ["bettermemory", *argv])
    capsys.readouterr()
    # On a thread of its own: a command runs its own event loop, and the
    # test calling it is inside one.
    with ThreadPoolExecutor(1) as alone:
        alone.submit(cli_main).result()
    return capsys.readouterr().out


def refused(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str], *argv: str
) -> str:
    """A command that must exit 2 and say why in one line; that line."""
    with pytest.raises(SystemExit) as caught:
        bm(monkeypatch, capsys, *argv)
    assert caught.value.code == 2
    said = capsys.readouterr()
    assert said.out == ""
    [line] = said.err.strip().splitlines()
    return line


# ---------------------------------------------------------------------------
# memory_update(id, verified=True)
# ---------------------------------------------------------------------------


async def test_verified_stamps_the_memory_and_leaves_the_rest(
    server: Any, store: Store
) -> None:
    id = await _write(server, FACT)
    before = store.load_one(id)

    out = await _update(server, id, verified=True)

    after = store.load_one(id)
    assert out["verified"] == id
    assert before.last_verified_at is None
    assert after.last_verified_at is not None
    assert (after.body, after.scopes, after.updated) == (
        before.body,
        before.scopes,
        before.updated,
    )


@pytest.mark.parametrize(
    "change",
    [
        {"content": "Another body."},
        {"scopes": ["infrastructure"]},
        {"confidence": "low"},
        {"category": "decision"},
        {"links": []},
        {"standing": 0.1},
    ],
    ids=lambda change: next(iter(change)),
)
async def test_verified_beside_a_change_writes_neither(
    server: Any, store: Store, change: dict[str, Any]
) -> None:
    """The stamp is of the memory as it stands, so a call that also changes
    it says two things, and neither is guessed."""
    id = await _write(server, FACT)
    before = store.load_one(id)
    with pytest.raises(Exception, match="verified=True alone"):
        await _update(server, id, verified=True, **change)
    assert store.load_one(id) == before


async def test_verified_false_alone_is_no_change(server: Any) -> None:
    id = await _write(server, FACT)
    with pytest.raises(Exception, match="or verified"):
        await _update(server, id, verified=False)


async def test_verified_records_each_cited_path_as_it_is_found(
    server: Any, store: Store, root: Path
) -> None:
    """One path that is there and one that is not: each goes on the record
    as it was found, so a later reader is not told of the missing one again,
    and is told when either turns."""
    there, gone = root / "there.toml", root / "gone.toml"
    there.write_text("x = 1\n")
    id = await _write(server, f"Settings sit in `{there}`, moved from `{gone}`.")

    out = await _update(server, id, verified=True)

    assert out["verified_paths"] == [str(there)]
    assert out["verified_absent_paths"] == [str(gone)]
    shown = await call_tool(server, "memory_show", {"id": id})
    in_json = {path: json.dumps(str(path)).strip('"') for path in (there, gone)}
    assert in_json[gone] not in json.dumps(shown.get("path_drift", ""))
    there.unlink()
    shown = await call_tool(server, "memory_show", {"id": id})
    assert in_json[there] in json.dumps(shown)


async def test_verified_follows_a_path_that_goes_and_comes_back(
    server: Any, store: Store, root: Path
) -> None:
    """Each check records what is there now: the only attested path gone, then
    back, and an absence the body never names kept through both."""
    path, old = root / "gen.py", root / "legacy.py"
    path.write_text("x = 1\n")
    id = await _write(server, f"The build writes `{path}` before the tests.")

    def attested() -> tuple[list[str], list[str]]:
        held = store.load_one(id)
        return list(held.verified_paths), list(held.verified_absent_paths)

    async def verdict() -> str:
        shown = await call_tool(server, "memory_show", {"id": id})
        return str(shown["staleness_verdict"])

    await _update(server, id, verified=True)
    assert attested() == ([str(path)], [])
    await call_tool(
        server, "memory_verify", {"id": id, "verified_absent_paths": [str(old)]}
    )
    path.unlink()
    assert await verdict() != "fresh"
    await _update(server, id, verified=True)
    assert attested() == ([], [str(path), str(old)])
    assert await verdict() == "fresh"
    path.write_text("x = 1\n")
    assert await verdict() != "fresh"
    await _update(server, id, verified=True)
    assert attested() == ([str(path)], [str(old)])
    assert await verdict() == "fresh"


async def test_verified_reads_an_old_spelling_as_the_file_it_names(
    server: Any, store: Store, root: Path
) -> None:
    """`x.py:12`, stored before targets were, is `x.py`: one path on one
    list, whichever way it moves."""
    path = root / "x.py"
    path.write_text("x = 1\n")
    id = await _write(server, "The lexer counts lines from one.")
    store.mark_verified(id, verified_paths=[f"{path}:12"])
    path.unlink()
    await _update(server, id, verified=True)
    held = store.load_one(id)
    assert list(held.verified_paths) == []
    assert list(held.verified_absent_paths) == [str(path)]
    path.write_text("x = 1\n")
    await _update(server, id, verified=True)
    held = store.load_one(id)
    assert list(held.verified_paths) == [str(path)]
    assert list(held.verified_absent_paths) == []


async def test_verified_asks_the_attested_paths_the_text_does_not_name(
    server: Any, store: Store, root: Path
) -> None:
    many = [root / f"gen{n}.py" for n in range(12)]
    cited = " ".join(f"`{path}`" for path in many)
    id = await _write(server, f"The generator once wrote {cited} into the tree.")
    store.mark_verified(id, verified_absent_paths=[str(path) for path in many])
    for path in many:
        path.write_text("x = 1\n")
    await _update(server, id, verified=True)
    held = store.load_one(id)
    assert sorted(held.verified_paths) == sorted(map(str, many))
    assert list(held.verified_absent_paths) == []


@pytest.mark.skipif(
    sys.platform == "win32" or getattr(os, "geteuid", lambda: 0)() == 0,
    reason="needs a folder this user may not read",
)
async def test_verified_leaves_a_path_it_may_not_read_where_it_was(
    server: Any, store: Store, root: Path
) -> None:
    shut = root / "shut"
    shut.mkdir()
    path = shut / "conf.toml"
    path.write_text("x = 1\n")
    id = await _write(server, f"The runner reads `{path}` at its start.")
    await _update(server, id, verified=True)
    shut.chmod(0)
    try:
        await _update(server, id, verified=True)
    finally:
        shut.chmod(0o700)
    assert list(store.load_one(id).verified_paths) == [str(path)]


async def test_verified_drops_no_attested_path_in_silence(
    server: Any, store: Store, root: Path
) -> None:
    here = [root / f"a{n}.py" for n in range(40)]
    back = [root / f"b{n}.py" for n in range(40)]
    for path in here + back:
        path.write_text("x = 1\n")
    id = await _write(server, "The lexer counts lines from one.")
    store.mark_verified(
        id,
        verified_paths=[str(path) for path in here],
        verified_absent_paths=[str(path) for path in back],
    )
    with pytest.raises(Exception, match="a record keeps 64"):
        await _update(server, id, verified=True)
    assert len(store.load_one(id).verified_absent_paths) == 40


async def test_verified_reads_relative_paths_in_the_memorys_checkout(
    server: Any, store: Store, root: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Not in the folder the call happens to come from."""
    _init_repo(root, remote=_REMOTE)
    (root / "src").mkdir()
    (root / "src" / "a.py").write_text("x = 1\n")
    id = await _write(server, "The lexer is `src/a.py`; `src/b.py` was folded into it.")
    monkeypatch.chdir(root / "src")
    for _ in range(2):
        await _update(server, id, verified=True)
        held = store.load_one(id)
        assert list(held.verified_paths) == ["src/a.py"]
        assert list(held.verified_absent_paths) == ["src/b.py"]


async def test_verified_does_not_outrank_a_claim_the_code_contradicts(
    server: Any,
    store: Store,
    root: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    _init_repo(root, remote=_REMOTE)
    code = root / "limits.py"
    code.write_text("RETRIES = 3\n")
    id = await _write(server, "Calls are tried three times (`limits.py`).")
    claim = "limits.py::RETRIES=3"
    bm(monkeypatch, capsys, "memory", "verify", id, "--claim", claim)
    stamp = store.load_one(id).last_verified_at
    assert store.load_one(id).claims == [claim]

    code.write_text("RETRIES = 5\n")
    with pytest.raises(Exception, match="bettermemory memory verify --claim"):
        await _update(server, id, verified=True)
    assert store.load_one(id).last_verified_at == stamp


async def test_verified_of_a_removed_or_unknown_memory_is_refused(
    server: Any,
) -> None:
    id = await _write(server, FACT)
    await call_tool(
        server, "memory_remove", {"id": id, "reason": "wrong", "restorable": True}
    )
    with pytest.raises(Exception, match=id):
        await _update(server, id, verified=True)
    unknown = "01HXYZNTAREAK0000000000ZZZ"
    with pytest.raises(Exception, match=unknown):
        await _update(server, unknown, verified=True)


# ---------------------------------------------------------------------------
# Loop state: a key:<name> memory
# ---------------------------------------------------------------------------

NOW = "Iteration {n}: currently rewriting the lexer, tests are red today."


async def test_loop_state_is_one_memory_the_next_value_replaces(
    server: Any, store: Store
) -> None:
    """Three states of one loop: written, written over, and updated by id.
    None is refused for saying what is true only now, and one memory holds
    the latest."""
    scopes = ["tools", "key:loop"]
    first = await _write(server, NOW.format(n=1), *scopes)
    out = await call_tool(
        server, "memory_write", {"content": NOW.format(n=2), "scopes": scopes}
    )
    assert out["status"] == "committed", out
    [held] = [m for m in store.iter_active() if "key:loop" in m.scopes]
    assert held.body.strip() == NOW.format(n=2)
    out = await _update(server, held.id, content=NOW.format(n=3))
    assert out["status"] == "committed", out
    [held] = [m for m in store.iter_active() if "key:loop" in m.scopes]
    assert held.body.strip() == NOW.format(n=3)
    assert first


async def test_the_same_words_outside_a_key_are_still_refused(server: Any) -> None:
    """Lifted for a slot and for nothing that only looks like one, and an
    edit that takes a slot's key away meets the check again."""
    for scopes in (["tools"], ["keys"], ["projects:key"]):
        out = await call_tool(
            server, "memory_write", {"content": NOW.format(n=1), "scopes": scopes}
        )
        assert out["status"] == "transient_warning", (scopes, out)
        assert "key:<name>" in out["hint"]
    id = await _write(server, NOW.format(n=1), "tools", "key:loop")
    out = await _update(server, id, content=NOW.format(n=2), scopes=["tools"])
    assert out["status"] == "transient_warning", out


async def test_a_value_that_leaves_its_slot_meets_the_check(
    server: Any, store: Store
) -> None:
    """Dropping the key alone makes work in progress a fact of ninety days."""
    id = await _write(server, NOW.format(n=1), "tools", "key:loop")
    out = await _update(server, id, scopes=["tools"])
    assert out["status"] == "transient_warning", out
    assert "key:loop" in store.load_one(id).scopes
    out = await _update(server, id, scopes=["infrastructure", "key:loop"])
    assert out["status"] == "committed", out
    out = await _update(server, id, scopes=["tools"], acknowledge_transient=True)
    assert out["status"] == "committed", out


async def test_a_hunch_takes_no_slot_so_its_key_lifts_nothing(server: Any) -> None:
    out = await call_tool(
        server,
        "memory_write",
        {
            "content": NOW.format(n=1),
            "scopes": ["tools", "key:loop"],
            "category": "hunch",
        },
    )
    assert out["status"] == "transient_warning", out


async def test_a_rule_takes_no_slot_so_its_key_lifts_nothing(
    server: Any, store: Store
) -> None:
    """An ambient memory has no end, so work in progress cannot be one."""
    rule = {"scopes": ["tools", "key:loop"], "category": "ambient"}
    out = await call_tool(server, "memory_write", {"content": NOW.format(n=1), **rule})
    assert out["status"] == "transient_warning", out
    id = await _write(server, NOW.format(n=1), "tools", "key:loop")
    out = await _update(server, id, category="ambient")
    assert out["status"] == "transient_warning", out
    assert store.load_one(id).category == "fact"


async def test_a_key_does_not_lift_any_other_check(server: Any) -> None:
    secret = "AKIA" + "IOSFODNN7" + "EXAMPLE"
    out = await call_tool(
        server,
        "memory_write",
        {"content": f"Currently using {secret}.", "scopes": ["key:loop"]},
    )
    assert out["status"] == "credential_warning", out


# ---------------------------------------------------------------------------
# The commands
# ---------------------------------------------------------------------------


async def test_memory_verify_alone_does_what_verified_does(
    server: Any,
    store: Store,
    root: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    there = root / "there.toml"
    there.write_text("x = 1\n")
    a = await _write(server, f"Settings sit in `{there}` for the runner.")
    b = await _write(server, f"The linter reads `{there}` before it starts.")
    await _update(server, a, verified=True)
    said = bm(monkeypatch, capsys, "memory", "verify", b)
    assert said.startswith(f"Checked {b} at ")
    assert f"present: {there}" in said

    def attested(memory: Memory) -> tuple[Any, ...]:
        return (memory.verified_paths, memory.verified_absent_paths)

    assert attested(store.load_one(a)) == attested(store.load_one(b))


async def test_memory_verify_records_the_evidence_named_and_no_other(
    server: Any,
    store: Store,
    root: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    there, gone = root / "there.toml", root / "gone.toml"
    there.write_text("x = 1\n")
    id = await _write(server, f"Settings sit in `{there}`, moved from `{gone}`.")
    out = json.loads(
        bm(
            monkeypatch,
            capsys,
            *("memory", "verify", id, "--absent", str(gone)),
            *("--version", "ruff 0.9", "--note", "looked", "--json"),
        )
    )
    assert out["verified"] == id
    held = store.load_one(id)
    assert list(held.verified_absent_paths) == [str(gone)]
    assert list(held.verified_versions) == ["ruff 0.9"]
    assert not held.verified_paths


async def test_memory_verify_refuses_in_one_line_and_stamps_nothing(
    server: Any,
    store: Store,
    root: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    id = await _write(server, FACT)
    missing = str(root / "never.py")
    line = refused(monkeypatch, capsys, "memory", "verify", id, "--path", missing)
    assert "never.py" in line and "--absent" in line
    line = refused(monkeypatch, capsys, "memory", "verify", id, "--path", "")
    assert "empty value" in line
    line = refused(monkeypatch, capsys, "memory", "verify", "nonsense")
    assert line.startswith("bettermemory: ")
    assert store.load_one(id).last_verified_at is None


async def test_review_conflicts_lists_rules_and_says_so(
    server: Any,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    said = "The homelab postgres backing grafana metrics listens on tcp port {}."
    a = await _write(server, said.format(5432), "infrastructure")
    b = await _write(server, said.format(5433), "infrastructure", force=True)
    listed = json.loads(
        bm(monkeypatch, capsys, "review", "conflicts", "--scan", "--json")
    )
    [pair] = listed["pending"]
    assert {pair["a"]["id"], pair["b"]["id"]} == {a, b}
    text = bm(monkeypatch, capsys, "review", "conflicts")
    assert "Pairs waiting for a verdict: 1" in text
    assert pair["id"] in text and a in text and b in text

    alone = refused(monkeypatch, capsys, "review", "conflicts", "--resolve", pair["id"])
    assert "--verdict" in alone
    refused(monkeypatch, capsys, "review", "conflicts", "--verdict", "compatible")

    text = bm(
        monkeypatch,
        capsys,
        *("review", "conflicts", "--resolve", pair["id"]),
        *("--verdict", "compatible", "--note", "two hosts"),
    )
    assert f"{pair['id']}: compatible" in text
    assert "Pairs waiting for a verdict: 0" in text


async def test_review_misses_acknowledges_one_or_all_before(
    store: Store,
    server: Any,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    memory = await _write(server, FACT)
    event = generate_ulid()
    store.record_event(
        "search_miss",
        session="sess_stop",
        event_id=event,
        top_hits=[{"id": memory, "score": 0.9, "relevance": "high"}],
        triggered_from="stop_hook",
    )
    line = refused(monkeypatch, capsys, "review", "misses", "--acknowledge", event)
    assert "--reason" in line
    text = bm(
        monkeypatch,
        capsys,
        *("review", "misses", "--acknowledge", event, "--reason", "a stopword probe"),
    )
    assert text == f"Acknowledged {event}\n"
    text = bm(
        monkeypatch, capsys, "review", "misses", "--before", "2026-01-01T00:00:00Z"
    )
    assert "Every missed search before 2026-01-01T00:00:00" in text
    refused(monkeypatch, capsys, "review", "misses", "--before", "yesterday")
    unknown = "01HXYZNTAREAK0000000000ZZZ"
    refused(
        monkeypatch,
        capsys,
        *("review", "misses", "--acknowledge", unknown, "--reason", "x"),
    )


async def test_review_standing_lists_and_records_answers(
    store: Store,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    # A record no write reviewed, as an import leaves one: homed where the
    # command stands, with no answer.
    config = Config(storage=StorageConfig(directory=str(tmp_path / "store")))
    home = resolve_caller(store, config, Path.cwd()).home()
    id = store.write(content=FACT, scopes=["tools"], home=home).id
    text = bm(monkeypatch, capsys, "review", "standing")
    assert "Memories waiting for an answer: 1" in text
    assert id in text and FACT in text

    text = bm(monkeypatch, capsys, "review", "standing", "--answer", f"{id}=0.1")
    assert "Answered: 1" in text
    assert "Memories waiting for an answer: 0" in text
    refused(monkeypatch, capsys, "review", "standing", "--answer", f"{id}=7")


@pytest.mark.shipped_tau
async def test_review_standing_exits_two_when_it_leaves_an_answer_out(
    store: Store,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    config = Config(storage=StorageConfig(directory=str(tmp_path / "store")))
    home = resolve_caller(store, config, Path.cwd()).home()
    rule, fact = (
        store.write(content=text, scopes=["tools"], home=home).id
        for text in ("Always run the linter before a commit.", FACT)
    )
    with pytest.raises(SystemExit) as caught:
        bm(
            monkeypatch,
            capsys,
            *("review", "standing", "--answer", f"{rule}=0.9"),
            f"{fact}=0.1",  # after one --answer, as the page's last line says
        )
    assert caught.value.code == 2
    said = capsys.readouterr().out
    assert "Answered: 1" in said and f"Not recorded for {rule}" in said

    store.put_standing(rule, answer_of(0.9, SOURCE_UPDATE))
    line = refused(monkeypatch, capsys, "review", "standing", "--answer", f"{rule}=0.1")
    assert rule in line and "--said" in line


async def test_a_command_refuses_what_says_nothing(
    server: Any,
    root: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """The placeholder of a printed command, words for no answer, and one
    memory answered twice."""
    for argv in (
        ("project", "answer", "Q001", "join", "P001", "--said", _HOLE),
        ("project", "merge", "P001", "--said", _HOLE),
        ("review", "standing", "--answer", "a=0.1", "--said", _HOLE),
    ):
        assert "the user's own words" in refused(monkeypatch, capsys, *argv)
    line = refused(monkeypatch, capsys, "review", "standing", "--said", "drop it")
    assert "--answer" in line
    twice = ("--answer", "a=0.1", "--answer", "a=0.9")
    with pytest.raises(SystemExit) as caught:
        bm(monkeypatch, capsys, "review", "standing", *twice)
    assert caught.value.code == 2
    assert "names a twice" in capsys.readouterr().err


async def test_a_note_alone_is_a_check_like_no_evidence_at_all(
    server: Any,
    store: Store,
    root: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    path = root / "there.toml"
    path.write_text("x = 1\n")
    id = await _write(server, f"Settings sit in `{path}` for the runner.")
    said = bm(monkeypatch, capsys, "memory", "verify", id, "--note", "looked")
    assert f"present: {path}" in said
    assert store.load_one(id).last_verified_at is not None


# ---------------------------------------------------------------------------
# Nothing still names a cut tool
# ---------------------------------------------------------------------------

_CUT = re.compile(
    r"(?<!cli_)memory_verify|memory_record_use|memory_admin|episode_write|episode_handoff"
    r"|`episode`|\bepisode\(action"
)

#: The modules a cut tool's body is, or whose job is to name one.
_MAY_NAME = {
    "handlers/__init__.py",
    "handlers/admin.py",
    "handlers/episode.py",
    "handlers/episode_handoff.py",
    "handlers/episode_write.py",
    "handlers/record_use.py",
    # The rows a release candidate's tools left in a log, by kind and name.
    "eval_model.py",
    "events.py",
}


def _live_strings(path: Path) -> Iterator[tuple[int, str]]:
    """Every string constant of a module that is not a docstring."""
    tree = ast.parse(path.read_text(encoding="utf-8"))
    docs = {
        id(node.body[0].value)
        for node in ast.walk(tree)
        if isinstance(
            node, (ast.Module, ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)
        )
        and node.body
        and isinstance(node.body[0], ast.Expr)
    }
    for node in ast.walk(tree):
        if (
            isinstance(node, ast.Constant)
            and isinstance(node.value, str)
            and id(node) not in docs
        ):
            yield node.lineno, node.value


def test_nothing_the_package_can_say_names_a_cut_tool() -> None:
    """A hint, a refusal, a session's first output or a command's help that
    named one would send a client to a tool it does not have."""
    source = Path(bettermemory.__file__).parent
    found = [
        f"{path.relative_to(source).as_posix()}:{line}: {match.group(0)}"
        for path in sorted(source.rglob("*.py"))
        if path.relative_to(source).as_posix() not in _MAY_NAME
        for line, text in _live_strings(path)
        for match in _CUT.finditer(text)
        # A module's own `__all__`.
        if text != match.group(0)
    ]
    assert found == []


def test_the_skill_and_the_prompt_name_no_cut_tool() -> None:
    repo = Path(__file__).resolve().parents[1]
    for name in ("plugin/skills/bettermemory/SKILL.md", "docs/system_prompt.md"):
        text = (repo / name).read_text(encoding="utf-8")
        assert _CUT.findall(text) == [], name
