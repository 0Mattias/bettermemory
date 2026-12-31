"""Every call a reply names is one that works.

A refusal ends with the call that gets past it. Two of them sent an agent in
a circle, each naming the call the other refuses, and others named a tool
argument or a command flag that does not exist. So each reply here is
provoked, every call it names is taken out of its text with the values it
gives, and each is sent, to a store of its own.
"""

from __future__ import annotations

import ast
import re
import shlex
from collections.abc import Awaitable, Callable, Iterator
from pathlib import Path
from typing import Any, NamedTuple

import pytest
from mcp.server.mcpserver.exceptions import ToolError

from bettermemory import cli
from bettermemory.models import Memory

from ._mcp import call_tool
from ._review_rows import NO_SCORES, Harness, fix_origin_and_identity, set_tau
from .test_recall_disputed import _file

_TOOLS = (
    "memory_search",
    "memory_show",
    "memory_write",
    "memory_update",
    "memory_remove",
)
_NAMED = re.compile(rf"\b({'|'.join(_TOOLS)})\(")
_FLAG = re.compile(
    r"\b(force|everywhere|acknowledge_\w+)=(True|False)|\b(category)='([\w-]+)'"
)
_REPLACES = re.compile(r'call again with supersedes=\["(\w+)"\]')
_SHELL = re.compile(r"`(bettermemory [^`]+)`")
_HOLE = re.compile(r"<([^<>]*)>")
_SCORED = '"standing": 1 in `review`'


class Reply(NamedTuple):
    """One reply and the call that got it. `text` is what a hole that asks for
    a memory's text is filled with, `id` the memory `id` stands for, and
    `other` the one it is weighed against; `score` is what the caller holds it
    for, as a rule."""

    tool: str
    sent: dict[str, Any]
    got: dict[str, Any]
    text: str = ""
    id: str = ""
    other: str = ""
    score: float = 0


Scene = Callable[[Harness], Awaitable[Reply]]


def _strings(value: Any) -> Iterator[str]:
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for inner in value.values():
            yield from _strings(inner)
    elif isinstance(value, list):
        for inner in value:
            yield from _strings(inner)


def _fill(hole: str, reply: Reply) -> Any:
    """What an agent puts where a call says ``<...>``."""
    if hole == "0 to 1":
        return reply.score
    if hole == "this write":
        return reply.id
    if hole == "the other":
        return reply.other
    if "words" in hole:
        return "from now on it is the other way round"
    if "text" in hole or "body" in hole:
        return reply.text
    raise AssertionError(f"no filling for <{hole}>")


def _parse(text: str, start: int, reply: Reply) -> dict[str, Any] | None:
    """The arguments of the call that opens at `start`, or None for one named
    without its values, as ``memory_update(id, verified=True)`` in a rule."""
    depth, end = 0, start
    for end in range(start, len(text)):
        depth += {"(": 1, ")": -1}.get(text[end], 0)
        if depth == 0:
            break
    holes: list[str] = []

    def keep(match: re.Match[str]) -> str:
        holes.append(match.group(1))
        return f"HOLE{len(holes) - 1}"

    source = _HOLE.sub(keep, text[start : end + 1])
    call = ast.parse(f"f{source}", mode="eval").body
    assert isinstance(call, ast.Call)

    def value(node: ast.expr) -> Any:
        if isinstance(node, ast.List):
            return [value(inner) for inner in node.elts]
        if isinstance(node, ast.Dict):
            return {
                value(key): value(inner)
                for key, inner in zip(node.keys, node.values)
                if key is not None
            }
        if isinstance(node, ast.Name):
            if node.id.startswith("HOLE"):
                return _fill(holes[int(node.id[4:])], reply)
            assert node.id == "id", node.id
            return reply.id
        return ast.literal_eval(node)

    args = {str(kw.arg): value(kw.value) for kw in call.keywords}
    if call.args:
        args["id"] = value(call.args[0])
    return args if args else None


def _calls(reply: Reply) -> list[tuple[str, dict[str, Any]]]:
    """Every tool call `reply` names: those written out, and its own call with
    each argument it says to add."""
    found: list[tuple[str, dict[str, Any]]] = []
    for text in _strings({k: v for k, v in reply.got.items() if k != "body"}):
        spans = []
        for match in _NAMED.finditer(text):
            args = _parse(text, match.end() - 1, reply)
            spans.append((match.start(), text.find(")", match.end())))
            if args is not None:
                found.append((match.group(1), args))
        for match in _FLAG.finditer(text):
            if any(start < match.start() < end for start, end in spans):
                continue
            name, flag, category, value = match.groups()
            added: dict[str, Any] = (
                {name: flag == "True"} if name else {category: value}
            )
            if category and _SCORED in text:
                added["review"] = {**reply.sent["review"], "standing": 1}
            found.append((reply.tool, {**reply.sent, **added}))
        for match in _REPLACES.finditer(text):
            again = {**reply.sent, "supersedes": [match.group(1)]}
            if "`review.said`" in text:
                again["review"] = {**again["review"], "said": "always do that"}
            found.append((reply.tool, again))
    return found


def _commands(got: dict[str, Any]) -> list[str]:
    return [found.group(1) for text in _strings(got) for found in _SHELL.finditer(text)]


# ---- the replies --------------------------------------------------------------


async def _write(h: Harness, content: str, **more: Any) -> tuple[dict[str, Any], Any]:
    args = {
        "content": content,
        "scopes": ["tools"],
        "review": {**NO_SCORES, **more.pop("review", {})},
        **more,
    }
    return args, await call_tool(h.server, "memory_write", args)


def _writes(content: str, *before: str, **more: Any) -> Scene:
    async def scene(h: Harness) -> Reply:
        held = [h.seed(text) for text in before]
        sent, got = await _write(h, content, **more)
        return Reply(
            "memory_write",
            sent,
            got,
            text=content,
            id=got.get("id", ""),
            other=held[0] if held else "",
        )

    return scene


def _updates(stored: str, content: str, **more: Any) -> Scene:
    async def scene(h: Harness) -> Reply:
        held = h.seed(stored)
        sent = {"id": held, "content": content, "standing": 0, **more}
        got = await call_tool(h.server, "memory_update", sent)
        return Reply("memory_update", sent, got, text=content, id=held)

    return scene


def _of_a_hunch(content: str, category: str, **review: float) -> Scene:
    """A claim whose hunch is stored already."""

    async def scene(h: Harness) -> Reply:
        await _write(h, content, category="hunch", acknowledge_user_claim=True)
        sent, got = await _write(h, content, category=category, review=review)
        assert got["status"] == "duplicate", got
        return Reply("memory_write", sent, got, text=content)

    return scene


def _said_by_the_user(content: str, **review: float) -> Scene:
    """What an agent stored as inferred, given again as the user's own words."""

    async def scene(h: Harness) -> Reply:
        await _write(h, content, review=review)
        sent, got = await _write(
            h, content, source="explicit-statement", review=review
        )
        assert "nothing left to do" not in got["hint"]
        return Reply("memory_write", sent, got, text=content)

    return scene


async def _removed_before(h: Harness) -> Reply:
    text = "The billing export runs at noon."
    held = h.seed(text)
    await call_tool(
        h.server,
        "memory_remove",
        {"id": held, "restorable": True, "reason": "it moved"},
    )
    sent, got = await _write(h, text)
    return Reply("memory_write", sent, got, text=text, id=held)


async def _shown(h: Harness, held: str) -> Reply:
    got = await call_tool(h.server, "memory_show", {"id": held})
    return Reply("memory_show", {"id": held}, got, text=got["body"], id=held)


def _replacing(h: Harness, target: str, text: str) -> Memory:
    return h.store.write(
        content=text,
        scopes=["tools"],
        origin=h.store.load_one(target).origin,
        home=h.home,
        links=[{"type": "supersedes", "target_id": target}],
    )


async def _held_fact(h: Harness) -> Reply:
    old = h.seed("Dmitri owns billing.")
    new = _replacing(h, old, "Elena owns billing.")
    sent = {"id": new.id}
    await call_tool(h.server, "memory_remove", sent)
    return await _shown(h, old)


async def _held_fact_as_removed(h: Harness) -> Reply:
    old = h.seed("Dmitri owns billing.")
    new = _replacing(h, old, "Elena owns billing.")
    got = await call_tool(h.server, "memory_remove", {"id": new.id})
    return Reply("memory_remove", {}, got, text="Dmitri owns billing.", id=old)


async def _held_rule(h: Harness) -> Reply:
    old = h.seed_rule("Never deploy on Fridays.")
    h.store.tombstone(_replacing(h, old, "Deploy whenever tests pass.").id, "x")
    # The hint names the update for "if the user says it holds".
    return (await _shown(h, old))._replace(score=1)


async def _disputed(h: Harness) -> Reply:
    a, b = (
        h.store.load_one(h.seed(f"The staging API listens on port {port}."))
        for port in (9400, 9500)
    )
    _file(h.store, a, b, "value")
    return await _shown(h, a.id)


SCENES: dict[str, tuple[str | None, Scene]] = {
    "a person, as a fact": (
        "user_claim_warning",
        _writes("Dana prefers rebase over merge."),
    ),
    "the user, as a fact": (
        "user_claim_warning",
        _writes("The user prefers short answers."),
    ),
    "the user, as context for every project": (
        "user_claim_warning",
        _writes(
            "The user prefers short answers.",
            category="ambient",
            everywhere=True,
            review={"said": "keep answers short in all my projects"},
        ),
    ),
    "the user, by an edit": (
        "user_claim_warning",
        _updates("Answers are short.", "The user prefers short answers."),
    ),
    "state that passes": (
        "transient_warning",
        _writes("Currently working on the importer; tests pass right now."),
    ),
    "state that passes, by an edit": (
        "transient_warning",
        _updates("The importer has tests.", "Currently working on the importer."),
    ),
    "the same words": (
        "duplicate",
        _writes("Rates come from the bank.", "Rates come from the bank."),
    ),
    "the same words, now the user's own": (
        "duplicate",
        _said_by_the_user("Rates come from the bank."),
    ),
    "the same rule, now the user's own": (
        "duplicate",
        _said_by_the_user("Always squash before merging.", standing=1),
    ),
    "nearly the same": (
        "duplicate",
        _writes(
            "The staging API listens on port 9400 behind the nginx reverse proxy.",
            "The staging API listens on port 9400 behind the nginx proxy.",
        ),
    ),
    "another value": (
        "committed",
        _writes(
            "The staging API listens on port 9500.",
            "The staging API listens on port 9400.",
        ),
    ),
    "the opposite": (
        "duplicate",
        _writes(
            "Push to main without a review.", "Never push to main without a review."
        ),
    ),
    "a hunch confirmed as a fact": (
        "duplicate",
        _of_a_hunch("The importer is slow because of the index.", "fact"),
    ),
    "a hunch confirmed about the user": (
        "duplicate",
        _of_a_hunch("The user prefers short answers.", "user-inference"),
    ),
    "a hunch confirmed as a rule": (
        "duplicate",
        _of_a_hunch("Answers stay under ten lines.", "ambient", standing=1),
    ),
    "a rule stored as a fact": (
        "duplicate",
        _writes(
            "Always squash before merging.",
            "Always squash before merging.",
            review={"standing": 1},
        ),
    ),
    "a rule scored as none": (
        "committed",
        _writes("Never push to main.", source="explicit-statement"),
    ),
    "removed before": ("previously_removed", _removed_before),
    "an edit that was cut off": (
        "truncation_warning",
        _updates(
            "The importer reads the rates from the bank every night at two.",
            "The importer reads the rates from the",
        ),
    ),
    "a fact out of force": (None, _held_fact),
    "a removal that leaves a fact out of force": (None, _held_fact_as_removed),
    "a rule out of force": (None, _held_rule),
    "a dispute": (None, _disputed),
}


@pytest.fixture
def harness(
    workspace: Path,
    tmp_path: Path,
    tmp_path_factory: pytest.TempPathFactory,
    monkeypatch: pytest.MonkeyPatch,
) -> Callable[[], Harness]:
    fix_origin_and_identity(monkeypatch, tmp_path_factory.mktemp("checkout"))
    set_tau(monkeypatch)
    made: list[Harness] = []

    def make() -> Harness:
        made.append(Harness(tmp_path / f"store{len(made)}", monkeypatch))
        return made[-1]

    return make


def _refused(got: Any) -> bool:
    status = got.get("status") if isinstance(got, dict) else None
    return status not in (None, "committed")


@pytest.mark.parametrize("name", SCENES)
async def test_every_call_a_reply_names_goes_through(
    harness: Callable[[], Harness], name: str
) -> None:
    status, scene = SCENES[name]
    first = await scene(harness())
    assert first.got.get("status") == status, first.got
    count = len(_calls(first))
    commands = _commands(first.got)
    assert count or commands or "nothing left to do" in first.got.get("hint", ""), (
        first.got
    )
    for i in range(count):
        h = harness()
        reply = await scene(h)
        tool, args = _calls(reply)[i]
        got = await call_tool(h.server, tool, args)
        assert not _refused(got), (tool, args, got)
    for command in commands:
        _parses(command)


async def test_the_scored_way_out_of_everywhere_goes_through(
    harness: Callable[[], Harness],
) -> None:
    """The refusal of `everywhere` for a plain note named the category that
    the next refusal takes back."""
    h = harness()
    text = "The user prefers short answers."
    with pytest.raises(ToolError) as caught:
        await _write(h, text, category="user-inference", everywhere=True)
    said = str(caught.value)
    assert "`standing` score of 1" in said and "ambient" not in said
    _, got = await _write(
        h,
        text,
        category="user-inference",
        everywhere=True,
        review={"standing": 1, "said": "keep answers short in all my projects"},
    )
    assert got["status"] == "committed", got
    _, got = await _write(harness(), text, category="user-inference")
    assert got["status"] == "committed", got


# ---- the commands -------------------------------------------------------------


def _parses(command: str) -> None:
    """The command line's own parser takes `command`, its holes filled."""
    filled = _HOLE.sub("X1", command.replace("...", "X1"))
    words = shlex.split(filled)[1:]
    parser, _ = cli._build_parser()
    try:
        parser.parse_args(words)
    except SystemExit as exc:
        raise AssertionError(f"no such command: {command}") from exc


def _texts() -> list[tuple[str, str]]:
    """Every string the package's code holds, docstrings left out, with the
    file it is in."""
    root = Path(cli.__file__).parents[1]
    found = []
    for path in sorted(root.rglob("*.py")):
        tree = ast.parse(path.read_text(encoding="utf-8"))
        docs = {
            id(node.body[0].value)
            for node in ast.walk(tree)
            if isinstance(
                node, (ast.Module, ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)
            )
            and node.body
            and isinstance(node.body[0], ast.Expr)
        }
        for node in ast.walk(tree):
            if id(node) in docs:
                continue
            if isinstance(node, ast.JoinedStr):
                text = "".join(
                    str(part.value) if isinstance(part, ast.Constant) else "<x>"
                    for part in node.values
                )
            elif isinstance(node, ast.Constant) and isinstance(node.value, str):
                text = node.value
            else:
                continue
            found.append((path.relative_to(root).as_posix(), text))
    return found


async def test_every_argument_a_text_names_exists(
    harness: Callable[[], Harness],
) -> None:
    """The code's own texts name no argument that its tool does not take."""
    served = {t.name: t for t in await harness().server.list_tools()}
    takes = {name: set(served[name].input_schema["properties"]) for name in _TOOLS}
    wrong = []
    for where, text in _texts():
        for match in _NAMED.finditer(text):
            inside = text[match.end() :].split(")")[0]
            bare = re.sub(r"\[.*?\]|\{.*?\}|\".*?\"|'.*?'|<.*?>", "", inside)
            for given in re.findall(r"\b(\w+)=", bare):
                if given not in takes[match.group(1)]:
                    wrong.append((where, match.group(0) + inside + ")", given))
    assert not wrong


def test_every_command_a_text_names_exists() -> None:
    """Nor a command, or a flag of one, that the program does not have."""
    names = set(cli._build_parser()[1])
    wrong = []
    for where, text in _texts():
        for command in _SHELL.findall(text):
            words = command.split()
            if len(words) < 2 or words[1].startswith(("<", "...")) or "{" in command:
                continue
            if words[1] not in names and words[1] != "--version":
                wrong.append((where, command))
    assert not wrong
