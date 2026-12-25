"""What a tool call would write, for the PreToolUse rule check.

The client half of `bettermemory hook pre-tool` (`rule_check`): the hook
fires on every Write, Edit, MultiEdit, NotebookEdit and Bash call, and
almost none of them write a planning or documentation file. This module
answers that question from the hook's payload alone, with the standard
library only, so `_daemon_client` can end the common call before it
starts a daemon or imports anything else (as `_location_probe` keeps the
location probe light). The daemon's body (`rule_check.pre_tool_check`)
asks the same question with the same function.

A target is checked when the call would AUTHOR it: the path of a file
tool, and for Bash the redirect and ``tee`` targets of a statement that
writes text the model typed (a heredoc, ``echo``, ``printf``); output
redirection of a program (``pytest > log``) is not authoring. Of those,
a prose file (``.md``, ``.txt`` and kin) anywhere, or any file outside
the caller's worktree, is shaped like planning or documentation. A
``.txt`` that a program reads (``requirements.txt``, a fixture) is not
prose.
"""

from __future__ import annotations

import os
import re
import shlex
from pathlib import Path
from typing import Any

PROSE_SUFFIXES: frozenset[str] = frozenset(
    {".md", ".markdown", ".mdx", ".txt", ".rst", ".org", ".adoc"}
)

# A `.txt` that a program reads: a requirements list, a build file, test data.
_DATA_NAMES = ("requirements", "constraints", "CMakeLists.txt", "robots.txt")
_DATA_FOLDERS = frozenset({"fixtures", "testdata"})

_FILE_TOOLS: dict[str, str] = {
    "Write": "file_path",
    "Edit": "file_path",
    "MultiEdit": "file_path",
    "NotebookEdit": "notebook_path",
}

# A heredoc's delimiter, bare or in matching quotes. Each quote is its own
# choice rather than a backreference: the native engine refuses
# backreferences, and these three choices match exactly what
# ``(['"]?)NAME\1`` matches.
_HEREDOC = re.compile(
    r"<<-?\s*(?:'([A-Za-z_][A-Za-z0-9_]*)'"
    r'|"([A-Za-z_][A-Za-z0-9_]*)"'
    r"|([A-Za-z_][A-Za-z0-9_]*))"
)
_AUTHORING_COMMANDS = frozenset({"echo", "printf"})
_SEPARATORS = frozenset({";", "&&", "||", "|", "&", "(", ")", "\n"})


def write_targets(tool_name: str, tool_input: Any, cwd: str | None) -> list[str]:
    """Absolute paths the call would author, in call order, deduplicated."""
    if not isinstance(tool_input, dict):
        return []
    raw: list[str] = []
    field = _FILE_TOOLS.get(tool_name)
    if field is not None:
        value = tool_input.get(field)
        if isinstance(value, str) and value:
            raw.append(value)
    elif tool_name == "Bash":
        command = tool_input.get("command")
        if isinstance(command, str):
            raw.extend(bash_authored_targets(command))
    out: list[str] = []
    for value in raw:
        path = _absolute(value, cwd)
        if path is not None and path not in out:
            out.append(path)
    return out


def _strip_heredoc_bodies(command: str) -> tuple[str, bool]:
    """The command with heredoc bodies removed, and whether it had one.

    A body is the model's own text: a ``>`` inside Markdown or JSON is
    not a redirect and must not be read as one."""
    lines = command.split("\n")
    kept: list[str] = []
    pending: list[str] = []
    found = False
    for line in lines:
        if pending:
            if line.strip() == pending[0]:
                pending.pop(0)
            continue
        kept.append(line)
        delimiters = [
            m.group(1) or m.group(2) or m.group(3) for m in _HEREDOC.finditer(line)
        ]
        if delimiters:
            found = True
            pending.extend(delimiters)
    return "\n".join(kept), found


_PUNCTUATION = ";&|()<>\n"


class _Command:
    """A command as `shlex` reads one. It skips a comment with ``readline``,
    which leaves the line break here: the break ends the statement in front
    of the comment."""

    def __init__(self, text: str) -> None:
        self._text = text
        self._at = 0

    def read(self, size: int, /) -> str:
        start = self._at
        self._at = min(start + size, len(self._text))
        return self._text[start : self._at]

    def readline(self) -> str:
        end = self._text.find("\n", self._at)
        return self.read((len(self._text) if end < 0 else end) - self._at)

    def close(self) -> None:
        pass


def _tokens(text: str) -> list[str] | None:
    """The words and operators of a command, a line break outside quotes a
    token of its own; None when a quote does not close. A break behind a
    backslash or a pipe goes on with the statement and is no token."""
    lexer = shlex.shlex(
        _Command(text.replace("\\\n", "")), posix=True, punctuation_chars=_PUNCTUATION
    )
    lexer.whitespace = " \t\r"
    lexer.whitespace_split = True
    out: list[str] = []
    try:
        for token in lexer:
            if "\n" not in token or token.strip(_PUNCTUATION):
                out.append(token)
                continue
            # `shlex` gives operators that touch as one token.
            first, *rest = token.split("\n")
            if first:
                out.append(first)
            for part in rest:
                if out[-1:] not in (["|"], ["\n"]):
                    out.append("\n")
                if part:
                    out.append(part)
    except ValueError:
        return None
    return out


def bash_authored_targets(command: str) -> list[str]:
    """Redirect and ``tee`` targets of the statements that write typed text.

    A statement (one ``;`` / ``&&`` / newline separated piece, pipes
    kept together) authors text when it holds a heredoc or starts a
    pipeline stage with ``echo`` / ``printf``. Its ``>`` / ``>>``
    targets and ``tee`` operands are returned as written (relative or
    with ``~``); file-descriptor redirects such as ``2>&1`` are not
    targets."""
    stripped, _ = _strip_heredoc_bodies(command)
    tokens = _tokens(stripped)
    if tokens is None:
        return []
    statements: list[list[str]] = [[]]
    for token in tokens:
        if token in {";", "&&", "||", "&", "\n"}:
            statements.append([])
        else:
            statements[-1].append(token)
    out: list[str] = []
    for statement in statements:
        if not statement:
            continue
        authored = False
        stage_start = True
        for token in statement:
            if token in {"<<", "<<-"} or token.startswith("<<"):
                authored = True
            if stage_start and token in _AUTHORING_COMMANDS:
                authored = True
            stage_start = token in _SEPARATORS
        if not authored:
            continue
        i = 0
        while i < len(statement):
            token = statement[i]
            if token in {">", ">>", ">|"} and i + 1 < len(statement):
                target = statement[i + 1]
                # `>&2` / `2>&1` arrive as `>` `&` ... ; a bare `&` or a
                # punctuation token is never a filename.
                if target not in _SEPARATORS and not set(target) <= set("<>&|"):
                    out.append(target)
                i += 2
                continue
            if token == "tee":
                j = i + 1
                while j < len(statement) and statement[j] not in _SEPARATORS:
                    arg = statement[j]
                    if arg in {">", ">>", "<", "<<"}:
                        break
                    if not arg.startswith("-"):
                        out.append(arg)
                    j += 1
                i = j
                continue
            i += 1
    return [t for t in out if t and not t.startswith("/dev/")]


def _absolute(value: str, cwd: str | None) -> str | None:
    path = Path(os.path.expanduser(value))
    if not path.is_absolute():
        if not cwd:
            return None
        path = Path(cwd) / path
    return os.path.normpath(str(path))


def needs_check(path: str, worktree: str | None) -> bool:
    """Is this target shaped like a planning or documentation file?"""
    if path.startswith("/dev/"):
        return False
    named = Path(path)
    data = named.suffix.lower() == ".txt" and (
        named.name.startswith(_DATA_NAMES) or not _DATA_FOLDERS.isdisjoint(named.parts)
    )
    if named.suffix.lower() in PROSE_SUFFIXES and not data:
        return True
    if worktree is None:
        return False
    # Both sides normalised: on Windows the tool path arrives with
    # backslashes while `git rev-parse --show-toplevel` answers with
    # forward slashes, and the drive letter's case can differ.
    target = os.path.normcase(os.path.normpath(path))
    root = os.path.normcase(os.path.normpath(worktree))
    return not (target == root or target.startswith(root.rstrip(os.sep) + os.sep))


def worktree_of(cwd: str | None) -> str | None:
    """The nearest directory at or above `cwd` holding ``.git`` (a
    directory or a worktree's file), or `cwd` itself when there is none.
    Read from the file system, no git process: the hook pays for nothing
    on the calls that write nothing."""
    if not cwd:
        return None
    here = Path(cwd)
    for candidate in (here, *here.parents):
        if (candidate / ".git").exists():
            return str(candidate)
    return cwd


def checked_targets(payload: dict[str, Any]) -> list[str]:
    """The targets of the PreToolUse `payload` the rule check reads the
    store for, in call order; [] for every other call."""
    tool_name = payload.get("tool_name")
    if not isinstance(tool_name, str):
        return []
    cwd = payload.get("cwd") if isinstance(payload.get("cwd"), str) else None
    targets = write_targets(tool_name, payload.get("tool_input"), cwd)
    if not targets:
        return []
    worktree = worktree_of(cwd)
    return [t for t in targets if needs_check(t, worktree)]


__all__ = [
    "PROSE_SUFFIXES",
    "bash_authored_targets",
    "checked_targets",
    "needs_check",
    "worktree_of",
    "write_targets",
]
