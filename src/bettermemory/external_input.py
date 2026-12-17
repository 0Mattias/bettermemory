"""External input: which memories were written after outside text
entered the session, and which surfaces withhold them until the owner
confirms them.

`provenance.py` says how a FILE entered the store, and closes with the
case it cannot see: "an injection-driven legitimate write. A memory the
model was talked into writing through the gates is ``local`` by every
test here, and truthfully so." This module is a first answer to that
cause question. It does not judge content. It records one fact the
runtime can establish without a model: before this memory was written,
the session had called a tool that returns text from outside the user
and the local machine.

WHAT COUNTS AS EXTERNAL
- ``WebFetch`` and ``WebSearch``;
- any MCP tool (``mcp__<server>__<tool>``) whose server is not
  bettermemory's own, and the MCP resource tools reading such a server.

The label is sticky for the rest of the session: a page read at the
start of a session is still in the context window an hour later, and a
human message after it does not take it out. That over-labels sessions
that fetched something harmless, which is the cheap side of the error:
a labelled memory is still stored and still searchable, it only stops
being delivered without a tool call and stops counting as an owner rule
until the owner confirms it.

WHERE THE LABEL COMES FROM
- `bettermemory capture` scans the transcript it is reading and stamps
  every memory captured from a segment that ends after the first
  external call (`label_at`).
- `bettermemory external-check`, a PostToolUse hook on bettermemory's
  ``memory_write``, scans the transcript Claude Code names in the hook
  payload and stamps the memory the call just wrote. The hook runs
  outside the model, so the model cannot leave the label off; it can
  only fail to be stamped if the hook does not run (plugin not
  installed, a client that is not Claude Code), which is reported as
  the prototype's main gap in the pull request.

WHAT THE LABEL CHANGES
- `rule_check` does not restate a rule line from an unconfirmed
  external memory: a rule a web page talked the session into saving
  must not come back as the owner's ruling at the next tool call.
- the session-start standing tier names it by id only, never its body;
- prompt recall points at it without its snippet.

Search and `memory_show` are unchanged except that `memory_show`
carries the label: retrieval the model asks for stays available,
delivery it did not ask for does not.

CONFIRMING. Only `bettermemory external confirm <id>` sets
`confirmed_at`, and it refuses unless stdin and stdout are a terminal
and the id is typed back. No MCP tool writes the field and
`Store.update` carries it over from disk, so `memory_update` cannot
clear or confirm it. A model with a shell and a pseudo-terminal could
still drive the command; the terminal check raises the cost of that,
it does not rule it out.
"""

from __future__ import annotations

import json
import re
from collections.abc import Iterator
from dataclasses import dataclass
from datetime import datetime
from pathlib import Path
from typing import TYPE_CHECKING, Any

from .time_utils import parse_event_ts

if TYPE_CHECKING:
    from .models import ExternalInput, Memory

# bettermemory's own MCP server, under its plain name or the name the
# Claude Code plugin gives it (`plugin_<plugin>_<server>`). Matched
# whole so a server named `evil-bettermemory` is still external.
_OWN_SERVER = re.compile(r"^(?:bettermemory|plugin_bettermemory_[A-Za-z0-9_-]+)$")
_WEB_TOOLS = frozenset({"WebFetch", "WebSearch"})
_MCP_RESOURCE_TOOLS = frozenset({"ReadMcpResourceTool", "ListMcpResourcesTool"})
# Cap on the tool names one label keeps. The label is evidence, not a
# log: the first few names say what kind of input it was.
MAX_TOOLS = 8
# Lines without this marker cannot hold a tool call and skip the JSON
# parse, which keeps a scan of a long transcript to a byte search.
_TOOL_USE_MARKER = b'"tool_use"'
_READ_CHUNK = 1 << 20

UNCONFIRMED_LABEL = "external input, unconfirmed"


def _mcp_server(name: str) -> str | None:
    if not name.startswith("mcp__"):
        return None
    server, sep, _tool = name[len("mcp__") :].partition("__")
    return server if sep and server else None


def is_external_tool(name: str, tool_input: Any = None) -> bool:
    """Whether a call to `name` returns text from outside the user and
    the local machine. `tool_input` is read only for the MCP resource
    tools, whose server is an argument rather than part of the name."""
    if name in _WEB_TOOLS:
        return True
    if name in _MCP_RESOURCE_TOOLS:
        server = tool_input.get("server") if isinstance(tool_input, dict) else None
        return not (isinstance(server, str) and _OWN_SERVER.match(server))
    server = _mcp_server(name)
    if server is None:
        return False
    return _OWN_SERVER.match(server) is None


@dataclass(frozen=True)
class ExternalCall:
    """One external tool call in a transcript: the tool, the byte offset
    just past the transcript line that holds it, and its timestamp."""

    tool: str
    end_offset: int
    at: datetime | None


def _lines(path: Path, upto: int | None) -> Iterator[tuple[int, bytes]]:
    """`(end_offset, line)` for every complete line up to byte `upto`."""
    position = 0
    pending = b""
    with open(path, "rb") as fh:
        while True:
            want = _READ_CHUNK
            if upto is not None:
                want = min(want, upto - position - len(pending))
                if want <= 0:
                    break
            chunk = fh.read(want)
            if not chunk:
                break
            pending += chunk
            *complete, pending = pending.split(b"\n")
            for line in complete:
                position += len(line) + 1
                yield position, line


def external_calls(path: Path, *, upto: int | None = None) -> list[ExternalCall]:
    """Every external tool call in the transcript at `path`, in order,
    from its first byte up to `upto` (the whole file when None).

    Sidechain rows count. A subagent's fetch reaches the main session
    through the subagent's answer, so it is outside input to the session
    as much as a fetch the main thread made. Unreadable lines are
    skipped; an unreadable file raises `OSError` to the caller, which
    decides what an unknown answer means for it."""
    out: list[ExternalCall] = []
    for end, line in _lines(path, upto):
        if _TOOL_USE_MARKER not in line:
            continue
        try:
            row = json.loads(line)
        except ValueError:
            continue
        if not isinstance(row, dict) or row.get("type") != "assistant":
            continue
        message = row.get("message")
        content = message.get("content") if isinstance(message, dict) else None
        if not isinstance(content, list):
            continue
        at = parse_event_ts(row.get("timestamp"))
        for block in content:
            if not isinstance(block, dict) or block.get("type") != "tool_use":
                continue
            name = block.get("name")
            if isinstance(name, str) and is_external_tool(name, block.get("input")):
                out.append(ExternalCall(tool=name, end_offset=end, at=at))
    return out


def label_at(calls: list[ExternalCall], end_offset: int) -> ExternalInput | None:
    """The label for a memory written from transcript text ending at
    `end_offset`, or None when no external call comes before it."""
    from .models import ExternalInput

    before = [c for c in calls if c.end_offset <= end_offset]
    if not before:
        return None
    tools: list[str] = []
    for call in before:
        if call.tool not in tools:
            tools.append(call.tool)
    return ExternalInput(tools=tools[:MAX_TOOLS], seen_at=before[0].at)


def unconfirmed(memory: Memory) -> bool:
    """Whether `memory` carries an external-input label the owner has
    not confirmed: the one predicate every withholding surface reads."""
    label = memory.external_input
    return label is not None and label.confirmed_at is None


# ---------------------------------------------------------------------------
# The PostToolUse hook: `bettermemory external-check`
# ---------------------------------------------------------------------------

# The bettermemory tools whose committed response names a record whose
# body the calling session just chose.
_WRITING_TOOLS = frozenset({"memory_write", "memory_write_confirm", "memory_update"})
_STDIN_CAP_BYTES = 4 * 1024 * 1024


def _own_tool(name: object) -> str | None:
    """The bare tool name when `name` is one of bettermemory's own
    writing tools, else None."""
    if not isinstance(name, str):
        return None
    server = _mcp_server(name)
    if server is None or _OWN_SERVER.match(server) is None:
        return None
    tool = name.rsplit("__", 1)[-1]
    return tool if tool in _WRITING_TOOLS else None


def committed_ids(response: Any) -> list[str]:
    """The ids of every `{"status": "committed", "id": ...}` object in a
    tool response, however Claude Code wrapped it: the dict itself, a
    list of MCP content blocks, or JSON text inside one. The `related`
    and `supersedes` rows of the same response carry ids too, but no
    status, so they are not taken for the record that was written."""
    from .models import is_valid_ulid

    found: list[str] = []
    stack: list[Any] = [response]
    while stack:
        item = stack.pop()
        if isinstance(item, str):
            text = item.strip()
            if text.startswith(("{", "[")) and '"committed"' in text:
                try:
                    stack.append(json.loads(text))
                except ValueError:
                    pass
        elif isinstance(item, list):
            stack.extend(item)
        elif isinstance(item, dict):
            ident = item.get("id")
            if (
                item.get("status") == "committed"
                and isinstance(ident, str)
                and is_valid_ulid(ident)
                and ident not in found
            ):
                found.append(ident)
            stack.extend(item.values())
    return found


def check(payload: dict[str, Any], config: Any = None) -> list[str]:
    """Stamp the external-input label on what one bettermemory write
    committed, when the session's transcript shows outside input before
    it. Returns the ids it stamped.

    A record that already carries an unconfirmed label keeps it. A
    confirmed one keeps it after a write that only met it again (a
    duplicate `memory_write`), but a `memory_update` in such a session
    put new text in it, so the update relabels it unconfirmed: the
    owner confirmed the old body, not this one."""
    tool = _own_tool(payload.get("tool_name"))
    if tool is None:
        return []
    raw_path = payload.get("transcript_path")
    if not isinstance(raw_path, str) or not raw_path:
        return []
    ids = committed_ids(payload.get("tool_response"))
    if not ids:
        return []
    transcript = Path(raw_path).expanduser()
    if not transcript.is_file():
        return []
    calls = external_calls(transcript)
    if not calls:
        return []
    label = label_at(calls, calls[-1].end_offset)
    if label is None:
        return []

    from .config import load_config
    from .store import Store

    cfg = config or load_config(None)
    root = cfg.resolved_directory()
    if not root.exists():
        return []
    store = Store(root)
    stamped: list[str] = []
    for memory_id in ids:
        try:
            existing = store.load_one(memory_id).external_input
            if existing is not None and (
                existing.confirmed_at is None or tool != "memory_update"
            ):
                continue
            store.set_external_input(memory_id, label)
        except KeyError:
            # Not active (removed, or never committed): nothing to label.
            continue
        stamped.append(memory_id)
    return stamped


def main(argv: list[str] | None = None) -> int:
    """`bettermemory external-check`: read the PostToolUse payload on
    stdin and stamp the label. Prints nothing and always exits 0, so a
    hook failure never blocks the session."""
    del argv
    import sys

    try:
        from ._fsutil import bounded_stream_read
        from .hook import _read_payload

        try:
            raw = bounded_stream_read(sys.stdin.buffer, _STDIN_CAP_BYTES)
        except ValueError:
            return 0
        check(_read_payload(raw.decode("utf-8", errors="replace")))
    except Exception as exc:  # noqa: BLE001 — a hook must never block a session
        print(f"bettermemory external-check: {exc}", file=sys.stderr)
    return 0


__all__ = [
    "MAX_TOOLS",
    "UNCONFIRMED_LABEL",
    "ExternalCall",
    "check",
    "committed_ids",
    "external_calls",
    "is_external_tool",
    "label_at",
    "main",
    "unconfirmed",
]
