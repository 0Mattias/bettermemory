"""HEAD, its branch and the ref tips of a repository that keeps its refs in
reftables (``extensions.refStorage = reftable``), asked of git: the tables
are git's alone to read, and ``HEAD`` and ``refs/heads`` are stubs that name
a branch no repository has. Read as files, every such repository looked like
one with no commit.

`location` asks here only where the files name neither a commit nor a
branch, so a repository with ordinary refs makes no git process, and a kept
capture is checked against the tables' lists (`table_lists`), which git
writes anew at each change of a ref.
"""

from __future__ import annotations

import os

from . import _git as _git_runner
from ._fsutil import read_leading
from .location_git import _FULL_HASH, FETCH_BUDGET, REF_TIPS_MAX

#: What git writes into ``HEAD`` there, for a program that knows no reftable.
STUB = "refs/heads/.invalid"


def is_stub(git_dir: str) -> bool:
    """Whether the ``HEAD`` in `git_dir` stands for one in a reftable."""
    try:
        head = read_leading(os.path.join(git_dir, "HEAD"), 255)
    except OSError:
        return False
    return head.strip() == b"ref: " + STUB.encode()


def table_lists(git_dir: str, common_dir: str) -> tuple[str, str]:
    """The files that list the tables: a linked worktree's own, which hold
    its HEAD, and the repository's."""
    return (
        os.path.join(git_dir, "reftable", "tables.list"),
        os.path.join(common_dir, "reftable", "tables.list"),
    )


def asked_head(git_dir: str) -> tuple[str | None, str | None] | None:
    """(commit HEAD names, branch) as git answers them; None where it does
    not answer within `FETCH_BUDGET`."""
    sha = _asked(git_dir, "rev-parse", "-q", "--verify", "HEAD^{commit}")
    ref = _asked(git_dir, "symbolic-ref", "-q", "HEAD")
    if sha is None or ref is None:
        return None
    branch = ref.removeprefix("refs/heads/") if ref.startswith("refs/heads/") else None
    return (sha if _FULL_HASH.fullmatch(sha) else None), branch


def asked_tips(git_dir: str) -> tuple[str, ...] | None:
    """`location_git._ref_tips`, as git answers it."""
    listed = _asked(
        git_dir,
        "for-each-ref",
        f"--count={REF_TIPS_MAX}",
        "--format=%(objectname)",
        "refs/heads",
        "refs/remotes",
    )
    if listed is None:
        return None
    return tuple(sorted({t for t in listed.split("\n") if _FULL_HASH.fullmatch(t)}))


def _asked(git_dir: str, *args: str) -> str | None:
    """git's answer, "" where it says there is none (exit 1)."""
    done = _git_runner.run_git(args, git_dir=git_dir, timeout=FETCH_BUDGET, text=False)
    if done is None or done.returncode not in (0, 1):
        return None
    return os.fsdecode(done.stdout.removesuffix(b"\n")) if not done.returncode else ""
