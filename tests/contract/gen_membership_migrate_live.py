"""Fixture: the whole membership migration over real folders and
repositories (``membership_migrate_live_posix.jsonl``, POSIX only: it makes
symbolic links and spells paths as the host does).

`gen_membership_migrate_run`'s fixtures hold the run's steps to the
reference over a machine of fakes. Here each case is a sandbox of its own,
one store and the reference's `migrate` as its owner's open calls it, for
machine ``M1`` with the clock at `NOW`. ``steps`` run in order; a path is
relative to the sandbox, and ``<root>`` in a text or a parameter is the
sandbox's directory:

- ``dir``, ``file`` (``text``), ``link`` (``to``), ``move`` (``to``);
- ``repo``: a repository with a commit of each file ``files`` names (one a
  commit, its text its name), and ``remote`` where one is given;
- ``git``: a git command run at ``at``, dated `DAY`;
- ``dated``: the files ``git init`` wrote at ``at`` given the time
  ``day``, days after 2023-11-14;
- ``record``: a row of ``table`` with the id, ``created`` (a day as
  above), the origin and the verified commits given; ``{"at": path,
  "back": n}`` for a commit is the n-th before the head there. Rows are
  inserted, so no log row tells of them;
- ``migrate``: the run, with the switches given. It pins ``report``
  (`to_dict`) and ``lines`` as JSON text, ``log`` (the rows it added, each
  as ``[kind, payload]``) and ``homes`` (each home as ``[record, project,
  checkout, rule]``, by record).

Placeholders are `gen_live_tools`'s.
"""

from __future__ import annotations

import json
import os
import subprocess
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

from bettermemory import location
from bettermemory.machine import MachineFacts, MachineIdentity
from bettermemory.membership_migrate import migrate
from bettermemory.store import Store

from ._common import jsonl
from ._sandbox import world
from .gen_live_tools import Names, _log_rows

#: Later than any repository a run makes: a record written after it is of
#: the repository there.
NOW = datetime(2099, 6, 1, tzinfo=timezone.utc)
DAY = "2026-01-02T00:00:00Z"
DAY_ZERO = datetime(2023, 11, 14, tzinfo=timezone.utc)
LATE = 27_000

_ALPHA = "https://example.invalid/acme/alpha.git"
_OLD = "https://example.invalid/acme/old.git"
_NEW = "https://example.invalid/other/new.git"
_LOST = "https://example.invalid/acme/lost.git"
_UNKNOWN = "a" * 40
_FILE = '[project]\nid = "bmp_0123456789ABCDEFGHJKMNPQ{}"\nname = "{}"\n'


def folder(at: str) -> dict[str, Any]:
    return {"op": "dir", "at": at}


def file(at: str, text: str) -> dict[str, Any]:
    return {"op": "file", "at": at, "text": text}


def named(at: str, tail: str, name: str) -> dict[str, Any]:
    """The project file of a folder."""
    return file(f"{at}/bettermemory.toml", _FILE.format(tail, name))


def link(at: str, to: str) -> dict[str, Any]:
    return {"op": "link", "at": at, "to": to}


def move(at: str, to: str) -> dict[str, Any]:
    return {"op": "move", "at": at, "to": to}


def repo(at: str, *files: str, remote: str | None = None) -> dict[str, Any]:
    return {"op": "repo", "at": at, "files": list(files), "remote": remote}


def git(at: str, *args: str) -> dict[str, Any]:
    return {"op": "git", "at": at, "args": list(args)}


def dated(at: str, day: int) -> dict[str, Any]:
    return {"op": "dated", "at": at, "day": day}


def back(at: str, n: int = 0) -> dict[str, Any]:
    return {"at": at, "back": n}


def record(
    label: str,
    *,
    table: str = "memories",
    day: int = LATE,
    root: str | None = None,
    cwd: str | None = None,
    repo: str | None = None,
    head: Any = None,
    cited: tuple[Any, ...] = (),
    origin: bool = True,
) -> dict[str, Any]:
    at = cwd or root
    made: dict[str, Any] = {}
    if at is not None:
        made["cwd"] = f"<root>/{at}"
    if repo is not None:
        made["repo"] = repo
    if root is not None:
        made["worktree_root"] = f"<root>/{root}"
    return {
        "op": "record",
        "id": label,
        "table": table,
        "day": day,
        "origin": made if origin else None,
        "head": head,
        "cited": list(cited),
    }


def run(**switches: bool) -> dict[str, Any]:
    return {"op": "migrate", "switches": switches}


_CASES: list[dict[str, Any]] = [
    {
        "case": "every_rule",
        "steps": [
            repo("alpha", "a1", "a2", "a3", remote=_ALPHA),
            folder("alpha/src"),
            git("", "clone", "-q", "<root>/alpha", "<root>/alpha-2"),
            git("alpha-2", "remote", "set-url", "origin", _ALPHA),
            repo("beta", "b1", "b2"),
            git("", "clone", "-q", "<root>/beta", "<root>/beta-copy"),
            git("beta-copy", "remote", "remove", "origin"),
            repo("wsam6", "w1", "w2"),
            repo("delta", "d1"),
            folder("delta/sub"),
            named("vault", "RS", "vault"),
            folder("vault/notes"),
            folder("outside"),
            record("a1", root="alpha", repo=_ALPHA, cited=(back("alpha", 2),)),
            record("a2", root="alpha", repo=_ALPHA, head=back("alpha")),
            record("a-removed", table="tombstones", root="alpha", repo=_ALPHA),
            record("a-ep", table="episodes", root="alpha"),
            record("clone", root="alpha-2", repo=_ALPHA),
            record("bc", root="beta-copy"),
            record("b1", root="beta"),
            record("w1", root="wsam6"),
            record("copy", root="gone/copy", repo=_ALPHA, head=back("alpha", 1)),
            record(
                "desk",
                root="gone/wsam6",
                cited=(back("wsam6"), back("wsam6", 1)),
            ),
            record("desk-ep", table="episodes", root="gone/wsam6"),
            record("dsh1", root="gone/dsh", cited=(back("alpha", 2), _UNKNOWN)),
            record("dsh2", root="gone/dsh", cited=(back("alpha"),)),
            record("gamma", root="gone/gamma", repo=_ALPHA),
            record("twin", root="gone/beta-twin", head=back("beta")),
            record("lost", root="gone/lost", repo=_LOST, head=_UNKNOWN),
            record("d4", cwd="alpha/src"),
            record("d4-ep", table="episodes", cwd="alpha/src"),
            record("rem", cwd="gone-cwd", repo=_ALPHA),
            record("nowhere", cwd="gone-cwd", repo="https://example.invalid/x/y"),
            record("out", cwd="outside"),
            record("void", origin=False),
            record("delta", cwd="delta/sub"),
            record("vault", cwd="vault/notes"),
            run(dry_run=True),
            run(),
            record("a-late", root="alpha", repo=_ALPHA),
            record("lost-late", root="gone/lost", repo=_LOST),
            run(),
            run(),
        ],
    },
    {
        "case": "another_repository_in_its_place",
        "steps": [
            repo("work/client", "one", "two", remote=_OLD),
            dated("work/client", 1),
            record(
                "o1", day=2, root="work/client", repo=_OLD, head=back("work/client")
            ),
            record("o2", day=3, root="work/client"),
            record("o3", day=4, root="work/client", repo=_OLD),
            move("work/client", "work/archive"),
            repo("work/client", "one", "other", remote=_NEW),
            dated("work/client", 5),
            record("n1", day=6, root="work/client", repo=_NEW),
            record("n2", day=7, root="work/client"),
            record("n3", day=8, root="work/client", head=back("work/client", 1)),
            run(),
            record("o4", day=2, root="work/client", repo=_OLD),
            record("n4", day=9, root="work/client", repo=_NEW),
            run(),
            move("work/client", "elsewhere"),
            record("n5", day=10, root="work/client", repo=_NEW),
            run(),
        ],
    },
    {
        "case": "a_replaced_repository_with_no_remote_now",
        "steps": [
            repo("client", "one", remote=_OLD),
            dated("client", 1),
            record("o1", day=2, root="client", repo=_OLD),
            record("o2", table="tombstones", day=3, root="client", repo=_OLD),
            move("client", "kept"),
            repo("client", "x"),
            dated("client", 5),
            record("k1", day=6, root="kept", repo=_OLD),
            run(write_token=False),
        ],
    },
    {
        "case": "a_sub_project_and_a_worktree_inside_the_root",
        "steps": [
            repo("app", "one", remote=_ALPHA),
            named("app/part", "RT", "part"),
            folder("app/part/deep"),
            folder("app/src"),
            git("app", "worktree", "add", "-q", "-b", "feature", ".trees/feature"),
            record("root", root="app", repo=_ALPHA),
            record("src", table="episodes", cwd="app/src"),
            record("part", table="episodes", cwd="app/part"),
            record("deep", table="episodes", cwd="app/part/deep"),
            record("tree", table="episodes", cwd="app/.trees/feature"),
            run(),
        ],
    },
    {
        "case": "folder_projects_inside_one_another",
        "steps": [
            named("writing", "RV", "writing"),
            named("writing/a", "RW", "a"),
            named("writing/a/b", "RX", "b"),
            folder("writing/a/b/drafts"),
            folder("writing/notes"),
            link("linked", "writing"),
            repo("writing/tool", "t"),
            record("outer", root="writing"),
            record("notes", table="episodes", cwd="writing/notes"),
            record("b", table="episodes", cwd="writing/a/b/drafts"),
            record("a", table="episodes", cwd="writing/a"),
            record("spelled", table="episodes", cwd="linked/a"),
            record("tool", table="episodes", cwd="writing/tool"),
            run(),
        ],
    },
    {
        "case": "a_copied_project_file",
        "steps": [
            named("one", "RY", "one"),
            named("two", "RY", "one"),
            folder("two/in"),
            record("one", root="one"),
            record("two", root="two"),
            record("in", table="episodes", cwd="two/in"),
            run(),
        ],
    },
    {
        "case": "strict",
        "steps": [
            repo("alpha", "a1", "a2", remote=_ALPHA),
            git("", "clone", "-q", "<root>/alpha", "<root>/alpha-2"),
            git("alpha-2", "remote", "set-url", "origin", _ALPHA),
            record("a", root="alpha", repo=_ALPHA),
            record("b", root="alpha-2", repo=_ALPHA, head=back("alpha", 1)),
            record("c", root="gone", repo=_ALPHA),
            run(strict=True),
        ],
    },
    {
        "case": "origins_no_build_wrote",
        "steps": [
            file("plain", "a file"),
            record("file", root="plain"),
            record("nested", root="plain/below"),
            record("up", root="gone/../plain"),
            record("nul", root="nul\x00in"),
            record("wide", root="gone/é", cwd="gone/日本"),
            record("short", root="gone/s", head="abc", cited=("zz", "ABCDEF0")),
            run(),
        ],
    },
]


def _filled(value: Any, root: Path) -> Any:
    if isinstance(value, dict):
        if "back" in value:
            rev = f"HEAD~{value['back']}"
            return _git(root / value["at"], "rev-parse", rev).strip()
        return {k: _filled(v, root) for k, v in value.items()}
    if isinstance(value, list):
        return [_filled(v, root) for v in value]
    return value.replace("<root>", str(root)) if isinstance(value, str) else value


def _git(at: Path, *args: str) -> str:
    env = {**os.environ, "GIT_AUTHOR_DATE": DAY, "GIT_COMMITTER_DATE": DAY}
    done = subprocess.run(
        ["git", *args], cwd=at, env=env, check=True, capture_output=True, text=True
    )
    return done.stdout


def _day(day: int) -> datetime:
    return DAY_ZERO + timedelta(days=day)


def _insert(store: Store, root: Path, step: dict[str, Any]) -> None:
    created = _day(step["day"]).strftime("%Y-%m-%dT%H:%M:%SZ")
    origin = step["origin"]
    if origin is not None:
        origin = json.dumps(_filled(origin, root), sort_keys=True)
    head, cited = (_filled(step[k], root) for k in ("head", "cited"))
    if step["table"] == "episodes":
        store.conn.execute(
            "INSERT INTO episodes(id, session_id, created, body, origin_json) "
            "VALUES (?, 's', ?, 'b', ?)",
            [step["id"], created, origin],
        )
    else:
        gone = step["table"] == "tombstones"
        store.conn.execute(
            f"INSERT INTO {step['table']}(id, created, updated, confidence, body, "
            "scopes_json, provenance, source, origin_json, verified_head, "
            "verified_commits_json"
            + (", removed, removed_reason" if gone else ", scopes_text")
            + ") VALUES (?, ?, ?, 'high', 'b', '[]', 'p', 'explicit', ?, ?, ?"
            + (", 'r', 'why')" if gone else ", 's')"),
            [step["id"], created, created, origin, head, json.dumps(cited)],
        )
    store.conn.commit()


def _do(root: Path, step: dict[str, Any]) -> None:
    at = root / step["at"]
    if step["op"] == "dir":
        at.mkdir(parents=True)
    elif step["op"] == "file":
        at.parent.mkdir(parents=True, exist_ok=True)
        at.write_text(step["text"], encoding="utf-8")
    elif step["op"] == "link":
        at.symlink_to(root / step["to"])
    elif step["op"] == "move":
        at.rename(root / step["to"])
    elif step["op"] == "git":
        _git(at, *_filled(step["args"], root))
    elif step["op"] == "repo":
        at.mkdir(parents=True)
        _git(at, "init", "-q", "-b", "main")
        for name in step["files"]:
            (at / name).write_text(name, encoding="utf-8")
            _git(at, "add", name)
            _git(at, "commit", "-q", "-m", name)
        if step["remote"] is not None:
            _git(at, "remote", "add", "origin", step["remote"])
    else:
        assert step["op"] == "dated", step
        when = _day(step["day"]).timestamp()
        for name in ("description", "info/exclude"):
            os.utime(at / ".git" / name, (when, when))


def _migrated(store: Store, names: Names, switches: dict[str, bool]) -> dict[str, Any]:
    machine = MachineIdentity(
        "M1", MachineFacts(None, None, None), None, False, False, False, None
    )
    last = max((seq for seq, _, _ in _log_rows(store)), default=0)
    location.forget()
    report = migrate(store, machine, now=lambda: NOW, **switches)
    return {
        "log": [
            [kind, names(payload)]
            for seq, kind, payload in _log_rows(store)
            if seq > last
        ],
        "report": names(json.dumps(report.to_dict())),
        "lines": names(json.dumps(report.lines())),
        "homes": [
            [r[0], *(None if v is None else names(v) for v in r[1:])]
            for r in store.conn.execute(
                "SELECT record_id, project, checkout, rule FROM homes ORDER BY record_id"
            )
        ],
    }


def _case(case: dict[str, Any]) -> dict[str, Any]:
    with world() as w:
        root = Path(os.path.realpath(w.root)) / "box"
        root.mkdir()
        os.chdir(root)
        names = Names(str(root))
        store = Store.create(w.memory_dir / "store", keys_dir=w.keys_dir)
        steps = []
        try:
            for step in case["steps"]:
                if step["op"] == "migrate":
                    step = {**step, **_migrated(store, names, step["switches"])}
                elif step["op"] == "record":
                    _insert(store, root, step)
                else:
                    _do(root, step)
                steps.append(step)
        finally:
            store.close()
    return {"case": case["case"], "steps": steps}


def generate_posix() -> dict[str, bytes]:
    rows = [_case(case) for case in _CASES]
    header = {
        "fixture": "membership_migrate_live",
        "read": " ".join((__doc__ or "").split("\n\n", 1)[1].split()),
        "rows": len(rows),
    }
    return {"membership_migrate_live_posix.jsonl": jsonl([header, *rows])}
