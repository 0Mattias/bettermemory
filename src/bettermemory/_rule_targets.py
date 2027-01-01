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
redirection of a program (``pytest > log``) is not authoring. The other ways
a command writes a document are read for prose files alone
(`scripted_targets`): ``sed -i``, ``cp`` and ``mv``, and a file an inline
script opens for writing by its plain name. Of all of those,
a prose file (``.md``, ``.txt`` and kin) anywhere, or any file outside
the caller's worktree, is shaped like planning or documentation. A
``.txt`` that a program reads (``requirements.txt``, a fixture) is not
prose.
"""

from __future__ import annotations

import os
import posixpath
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

# A heredoc's delimiter, bare or in matching quotes; ``<<<`` opens none. Each
# quote is its own choice rather than a backreference: the native engine
# refuses backreferences.
_HEREDOC = re.compile(
    r"(?<!<)<<(?!<)-?[ \t]*(?:'([^'\n]+)'|" r'"([^"\n]+)"|' r"\\?([\w.-]+))"
)
#: What sends a program's output to a file.
_REDIRECTS = frozenset({">", ">>", ">|", "&>", "&>>"})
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
            raw.extend(scripted_targets(command))
    out: list[str] = []
    for value in raw:
        path = _absolute(value, cwd)
        if path is not None and path not in out:
            out.append(path)
    return out


def _strip_heredoc_bodies(command: str) -> tuple[str, bool]:
    """The command with heredoc bodies removed, and whether it had one.

    A body is the model's own text: a ``>`` inside Markdown or JSON is
    not a redirect and must not be read as one. What no later line closes is
    no heredoc: ``1<<N`` shifts a number."""
    lines = command.split("\n")
    last = {line.strip(): at for at, line in enumerate(lines)}
    kept: list[str] = []
    pending: list[str] = []
    found = False
    for at, line in enumerate(lines):
        if pending:
            if line.strip() == pending[0]:
                pending.pop(0)
            continue
        kept.append(line)
        named = (m[1] or m[2] or m[3] for m in _HEREDOC.finditer(line))
        delimiters = [name for name in named if last.get(name, 0) > at]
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


def _statements(command: str) -> list[list[str]]:
    """The statements of a command, each its words and operators, without
    what its heredocs hold; none when a quote does not close."""
    stripped, _ = _strip_heredoc_bodies(command)
    statements: list[list[str]] = [[]]
    for token in _tokens(stripped) or []:
        if token in {";", "&&", "||", "&", "\n"}:
            statements.append([])
        else:
            statements[-1].append(token)
    return [statement for statement in statements if statement]


def bash_authored_targets(command: str) -> list[str]:
    """Redirect and ``tee`` targets of the statements that write typed text.

    A statement (one ``;`` / ``&&`` / newline separated piece, pipes
    kept together) authors text when it holds a heredoc or starts a
    pipeline stage with ``echo`` / ``printf``. Its ``>`` / ``>>``
    targets and ``tee`` operands are returned as written (relative or
    with ``~``); file-descriptor redirects such as ``2>&1`` are not
    targets."""
    out: list[str] = []
    for statement in _statements(command):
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
            if token in _REDIRECTS and i + 1 < len(statement):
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
                    if arg in _REDIRECTS or arg.startswith("<"):
                        break
                    if not arg.startswith("-"):
                        out.append(arg)
                    j += 1
                i = j
                continue
            i += 1
    return [t for t in out if t and not t.startswith("/dev/")]


# An inline script: an interpreter where a command starts, and a file it opens
# for writing or writes whole, by a name in quotes.
_INTERPRETER = re.compile(r"(?:^|[\s;&|(/])(?:python[0-9.]*|node|bun|deno)(?=\s)")
_SCRIPT_WRITES = (
    re.compile(
        r"""\bopen\(\s*["']([^"'\n]+)["']\s*,\s*(?:mode\s*=\s*)?["'][bt+]*[wax]"""
    ),
    re.compile(r"""\bPath\(\s*["']([^"'\n]+)["']\s*\)\s*\.\s*write_(?:text|bytes)\("""),
    re.compile(r"""\b(?:write|append)File(?:Sync)?\(\s*["']([^"'\n]+)["']"""),
)
#: The one-letter options of each that may stand before the ``i`` of its
#: in-place option in one word (``-Ei``, ``-0pi``), since they take no value.
_BEFORE_IN_PLACE = {"sed": "nErsuz", "perl": "0123456789acdlnpstuwWX"}
#: The options of ``sed`` and ``perl`` that take the next word.
_TAKES_A_WORD = frozenset({"-e", "-f", "--expression", "--file"})


def _is_prose(path: str) -> bool:
    return os.path.splitext(path)[1].lower() in PROSE_SUFFIXES


def _edited_in_place(program: str, words: list[str]) -> list[str]:
    """The prose files ``sed -i`` or ``perl -i`` edits: their operands. The
    script is one too, unless ``-e`` gave it, and is no file by its suffix."""
    if not any(
        word.startswith("--in-place")
        or word.startswith("-")
        and word[1:].lstrip(_BEFORE_IN_PLACE[program]).startswith("i")
        for word in words
    ):
        return []
    out: list[str] = []
    skip = False
    for word in words:
        if skip:
            skip = False
        elif word in _TAKES_A_WORD:
            skip = True
        elif not word.startswith("-") and " " not in word and _is_prose(word):
            out.append(word)
    return out


def _copied_to(words: list[str]) -> list[str]:
    """The prose files ``cp`` or ``mv`` makes: its last operand, or each
    prose file of the others below it where it names a folder."""
    operands = [word for word in words if word and not word.startswith("-")]
    if len(operands) < 2:
        return []
    *sources, last = operands
    if _is_prose(last):
        return [last]
    if os.path.splitext(last.rstrip("/"))[1] not in ("", "."):
        return []
    return [
        posixpath.join(last, posixpath.basename(source))
        for source in sources
        if _is_prose(source)
    ]


def _without_redirects(stage: list[str]) -> list[str]:
    """The words of a pipeline stage but for its redirects: ``2>/dev/null``
    is three of them."""
    out: list[str] = []
    named = False
    for word in stage:
        if named:
            named = False
        elif word and set(word) <= set("<>&"):
            named = True
            if out and out[-1].isdigit():
                out.pop()
        else:
            out.append(word)
    return out


def scripted_targets(command: str) -> list[str]:
    """The prose files a command writes by another way than a redirect:
    edited in place, copied or moved there, or written by an inline script
    under a name that stands in it."""
    out: list[str] = []
    for statement in _statements(command):
        stage: list[str] = []
        for token in [*statement, "|"]:
            if token not in _SEPARATORS:
                stage.append(token)
                continue
            name, *words = _without_redirects(stage) or [""]
            program = os.path.basename(name)
            if program in _BEFORE_IN_PLACE:
                out += _edited_in_place(program, words)
            elif program in ("cp", "mv"):
                out += _copied_to(words)
            stage = []
    if _INTERPRETER.search(command):
        for writes in _SCRIPT_WRITES:
            out += [name for name in writes.findall(command) if _is_prose(name)]
    return out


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
    "scripted_targets",
    "worktree_of",
    "write_targets",
]
