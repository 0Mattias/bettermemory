"""Fixtures: what a tool call would write, for the PreToolUse rule check
(``rule_targets.jsonl``, ungated, and ``rule_targets_posix.jsonl``,
POSIX only).

The native build reads them in
``native/crates/bettermemory-core/src/rule_targets.rs``. This pins
`_rule_targets`'s `_tokens` (`shlex.shlex` as it is set up there),
`_strip_heredoc_bodies`, `bash_authored_targets`, `write_targets`,
`needs_check`, `worktree_of` and `checked_targets`.

``rule_targets.jsonl`` holds the rows that read no path: ``tokens``
(``o`` the token list, or null where `shlex` raised ValueError),
``strip`` (``o`` ``[text, found]``) and ``bash`` (``o`` the targets), over
written commands and a seeded sweep of short texts over the lexer's
special characters (`Lcg`, the generator's own).

``rule_targets_posix.jsonl`` holds the rows that read `posixpath` and the
file system: ``write`` (`write_targets` with ``HOME`` set to ``/h``),
``needs`` (`needs_check`), ``worktree`` (`worktree_of` over a scratch
tree under ``<root>``, the working directory the root) and ``checked``
(`checked_targets` over payloads whose ``cwd`` lies in that tree).
"""

from __future__ import annotations

import os
import tempfile
from typing import Any
from unittest import mock

from bettermemory import _rule_targets as rt

from ._common import jsonl

COMMANDS = [
    "",
    "ls",
    "echo hi > notes.md",
    "echo hi >> /var/plan.txt; ls > out.txt",
    "pytest > log.txt",
    "printf '%s' x | tee -a a.md b.txt > c.md",
    "cat <<EOF > plan.md\n# Plan\n> not a redirect\nEOF\nls",
    "cat <<'EOF' >plan.md\nbody\n  EOF  \necho done > x.md",
    'cat <<"END" | tee out.md\nx\nEND',
    "cat <<-EOF >a.md\n\tx\n\tEOF",
    "cat << EOF\nx",
    "echo a 2>&1 > b.md",
    "echo a >&2",
    "echo a > /dev/null",
    "echo 'unclosed",
    'echo "a\\"b" > "my notes.md"',
    "echo a\\",
    "echo x # > c.md",
    "echo x#y > d.md",
    "(echo a > p.md) && echo b > q.md || true > r.md",
    "echo a & echo b > s.md",
    "x=1 echo a > t.md",
    "tee",
    "echo a | tee -- x.md > y.md",
    "echo a >| f.md",
    "echo a > ''",
    "echo a > '<>'",
    "echo a\nls > z.md",
    "echo a;\nls > z.md",
    "echo a\r\nb > w.md",
    "echo ~/x > ~/notes.md",
    "cat <<A <<B > two.md\na\nA\nb\nB\nafter > n.md",
    "echo \u00e9 > \u00e9.md",
    "echo a>b.md",
    "echo a<<<c > h.md",
    "echo '\\' > k.md",
    'echo "x\\$y\\z" > m.md',
]


class Lcg:
    def __init__(self, seed: int) -> None:
        self.state = seed

    def next(self) -> int:
        self.state = (self.state * 6364136223846793005 + 1442695040888963407) % 2**64
        return self.state >> 33


ALPHABET = [
    "a",
    " ",
    ";",
    "&",
    "|",
    "(",
    ")",
    "<",
    ">",
    "'",
    '"',
    "\\",
    "#",
    "\n",
    "\r",
    "\t",
    "-",
    "e",
]


def _sweep() -> list[str]:
    lcg = Lcg(20261223)
    out = []
    for _ in range(400):
        n = lcg.next() % 10 + 1
        text = "".join(ALPHABET[lcg.next() % len(ALPHABET)] for _ in range(n))
        # Two backslashes in a row read as a UNC path to the host-fact
        # check; the lexer's escapes are pinned by single ones.
        if "\\\\" not in text:
            out.append(text)
    return out


def generate() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    for text in COMMANDS + _sweep():
        rows.append({"k": "tokens", "text": text, "o": rt._tokens(text)})
    for text in COMMANDS:
        stripped, found = rt._strip_heredoc_bodies(text)
        rows.append({"k": "strip", "text": text, "o": [stripped, found]})
        rows.append({"k": "bash", "text": text, "o": rt.bash_authored_targets(text)})
    return {"rule_targets.jsonl": jsonl([{"k": "header", "cases": len(rows)}, *rows])}


WRITES: list[tuple[str, Any, Any]] = [
    ("Write", {"file_path": "/a/b.md"}, "/w"),
    ("Write", {"file_path": "rel/b.md"}, "/w"),
    ("Write", {"file_path": "rel/b.md"}, None),
    ("Write", {"file_path": "rel/b.md"}, ""),
    ("Write", {"file_path": ""}, "/w"),
    ("Write", {"file_path": 3}, "/w"),
    ("Write", "not a dict", "/w"),
    ("Edit", {"file_path": "~/x.md"}, None),
    ("MultiEdit", {"file_path": "~nobody-here-xyz/x.md"}, "/w"),
    ("NotebookEdit", {"notebook_path": "n.ipynb", "file_path": "f.md"}, "/w/"),
    ("NotebookEdit", {"file_path": "f.md"}, "/w"),
    ("Bash", {"command": "echo a > x.md; echo b > ./x.md; echo c > ../w/x.md"}, "/w"),
    ("Bash", {"command": 5}, "/w"),
    ("Bash", {"command": "echo a > //x//y/../z.md"}, "//w"),
    ("Read", {"file_path": "/a.md"}, "/w"),
    ("Write", {"file_path": "/a/./b/../c.md"}, "/w"),
]

PATHS: list[tuple[str, Any]] = [
    ("/dev/null", None),
    ("/a/notes.md", None),
    ("/a/notes.MD", None),
    ("/a/notes.Markdown", None),
    ("/a/.md", None),
    ("/a/x.", None),
    ("/a/x.json", None),
    ("/a/x.json", "/a"),
    ("/a/x.json", "/b"),
    ("/a", "/a"),
    ("/a/", "/a/"),
    ("/ab/x.py", "/a"),
    ("/a/../b/x.py", "/a"),
    ("/a/b/x.py", "/a/./"),
    ("/x.py", "/"),
    ("/a/x.\u0130", None),
    ("/a/x.TXT", "/a"),
    ("rel.py", "/a"),
]


def _tree(root: str) -> None:
    os.makedirs(f"{root}/repo/.git")
    os.makedirs(f"{root}/repo/sub/deep")
    os.makedirs(f"{root}/wt/inner")
    with open(f"{root}/wt/.git", "w") as fh:
        fh.write("gitdir: x\n")
    os.makedirs(f"{root}/plain/x")
    os.symlink(f"{root}/repo/.git", f"{root}/linked.git")
    os.makedirs(f"{root}/lk")
    os.symlink(f"{root}/repo/.git", f"{root}/lk/.git")
    os.makedirs(f"{root}/dangling")
    os.symlink(f"{root}/nowhere", f"{root}/dangling/.git")


def _fill(v: Any, root: str) -> Any:
    if isinstance(v, str):
        return v.replace("<root>", root)
    if isinstance(v, dict):
        return {k: _fill(x, root) for k, x in v.items()}
    return v


def _unroot(v: Any, root: str) -> Any:
    if isinstance(v, str):
        return v.replace(root, "<root>")
    if isinstance(v, list):
        return [_unroot(x, root) for x in v]
    return v


def generate_posix() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = []
    with mock.patch.dict(os.environ, {"HOME": "/h"}):
        for tool, given, cwd in WRITES:
            rows.append(
                {
                    "k": "write",
                    "tool": tool,
                    "input": given,
                    "cwd": cwd,
                    "o": rt.write_targets(tool, given, cwd),
                }
            )
    for path, worktree in PATHS:
        rows.append(
            {
                "k": "needs",
                "path": path,
                "worktree": worktree,
                "o": rt.needs_check(path, worktree),
            }
        )
    cwds = [
        "<root>/repo",
        "<root>/repo/sub/deep",
        "<root>/repo/sub/deep/",
        "<root>/wt/inner",
        "<root>/plain/x",
        "<root>/lk",
        "<root>/dangling",
        "<root>/missing/a",
        "repo/sub",
        "plain",
        ".",
        "",
        None,
        "<root>//repo/./sub",
    ]
    payloads: list[dict[str, Any]] = [
        {
            "tool_name": "Write",
            "tool_input": {"file_path": "<root>/repo/src/x.py"},
            "cwd": "<root>/repo/sub",
        },
        {
            "tool_name": "Write",
            "tool_input": {"file_path": "<root>/elsewhere/x.py"},
            "cwd": "<root>/repo/sub",
        },
        {
            "tool_name": "Write",
            "tool_input": {"file_path": "plan.md"},
            "cwd": "<root>/repo",
        },
        {
            "tool_name": "Bash",
            "tool_input": {"command": "echo a > ../x.json; echo b > y.json"},
            "cwd": "<root>/repo",
        },
        {"tool_name": "Bash", "tool_input": {"command": "ls"}, "cwd": "<root>/repo"},
        {
            "tool_name": "Write",
            "tool_input": {"file_path": "x.py"},
            "cwd": "<root>/plain/x",
        },
        {
            "tool_name": "Write",
            "tool_input": {"file_path": "<root>/plain/y.py"},
            "cwd": "<root>/plain/x",
        },
        {"tool_name": 3, "tool_input": {"file_path": "/a.md"}, "cwd": "/"},
        {"tool_name": "Write", "tool_input": {"file_path": "/a.md"}, "cwd": 5},
        {"tool_name": "Write", "tool_input": {"file_path": "/a.py"}},
        {"tool_input": {"file_path": "/a.md"}},
    ]
    with tempfile.TemporaryDirectory() as tmp:
        root = os.path.realpath(tmp)
        _tree(root)
        here = os.getcwd()
        os.chdir(root)
        try:
            for cwd in cwds:
                tree = rt.worktree_of(_fill(cwd, root))
                rows.append({"k": "worktree", "cwd": cwd, "o": _unroot(tree, root)})
            with mock.patch.dict(os.environ, {"HOME": "/h"}):
                for payload in payloads:
                    targets = rt.checked_targets(_fill(payload, root))
                    rows.append(
                        {
                            "k": "checked",
                            "payload": payload,
                            "o": _unroot(targets, root),
                        }
                    )
        finally:
            os.chdir(here)
    return {
        "rule_targets_posix.jsonl": jsonl([{"k": "header", "cases": len(rows)}, *rows])
    }
