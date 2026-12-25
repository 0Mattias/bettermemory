"""The curation a client is no longer served, run from the command line.

bettermemory 9 serves five tools. What `memory_verify` and `memory_admin`
did beyond them is here: one function per command, each over the handler
body that did the work, so a command and the native port's comparison read
one implementation. The commands stay with their parsers:
`bettermemory memory verify` (`memory_move_cmd`), `review conflicts`,
`review misses` and `review standing` (`review_cmd`), `project answer`,
`project merge` and `project unjoin` (`project_cmd`).

A command prints text for a person, or with ``--json`` the body's own reply.
A refusal is one line on stderr and exit 2, with nothing written. `review
standing` records the answers it can and exits 2 when one was left out.
"""

from __future__ import annotations

import asyncio
import json
import sys
from collections.abc import Callable, Coroutine, Mapping
from typing import TYPE_CHECKING, Any, NoReturn

from ..history import printable
from ._common import CliContext, cli_context, cli_recorder

if TYPE_CHECKING:
    from .._handlers import ToolHandlers

__all__ = [
    "acknowledge",
    "answer_question",
    "conflicts",
    "merge",
    "standing",
    "unjoin",
    "verify",
]


def _refuse(message: str) -> NoReturn:
    """One line on stderr and exit 2. It can quote a path or a name the
    filesystem chose, so it goes through `printable`."""
    sys.stderr.write(f"bettermemory: {printable(message)}\n")
    raise SystemExit(2)


def _words(said: str | None) -> None:
    """Refuse a ``--said`` that is still the placeholder a line showed."""
    if said is not None and said.strip().startswith("<their words"):
        _refuse("put the user's own words after --said, not the placeholder")


def _deps(ctx: CliContext, attribution: str) -> ToolHandlers:
    """The bundle a handler body runs over, on this command's store: a
    session of its own and an admin-attributed recorder, so no rollup
    counts the command as a client's call."""
    from .._handlers import ToolHandlers
    from .._response import ResponseBuilder
    from ..session import SessionState

    state = SessionState()
    return ToolHandlers(
        config=ctx.config,
        store=ctx.store,
        sessions=state,
        recorder=cli_recorder(
            ctx, attribution=attribution, session_id=state.session_id
        ),
        responses=ResponseBuilder(
            stale_after_days=ctx.config.behavior.verification_stale_days
        ),
    )


def _run(
    attribution: str,
    make: Callable[[ToolHandlers], Coroutine[Any, Any, dict[str, Any]]],
) -> dict[str, Any]:
    """Run one body and return its reply, refusing as the tool boundary
    refuses: the body's own words, or the store's for a record that is not
    there or a store that is busy or full."""
    from .._handlers import _ABSENT, RefusedError, _kept_or_retryable
    from ..control_tokens import named_tokens
    from ..store_schema import absent_text

    ctx = cli_context()
    try:
        reply = asyncio.run(_kept_or_retryable(make, _deps(ctx, attribution)))
    except _ABSENT as exc:
        _refuse(absent_text(exc))
    except (ValueError, RefusedError) as exc:
        _refuse(str(exc))
    named: dict[str, Any] = named_tokens(reply)
    return named


def _json(reply: Mapping[str, Any]) -> None:
    sys.stdout.write(json.dumps(reply, indent=2) + "\n")


def _say(*lines: str) -> None:
    """Text for a terminal: each line escaped, since a memory's words, a
    path or a project's name is not this program's."""
    for line in lines:
        print(printable(line))


def verify(
    record: str,
    *,
    paths: list[str] | None,
    absent: list[str] | None,
    commits: list[str] | None,
    versions: list[str] | None,
    claims: list[str] | None,
    note: str | None,
    path_mode: Any,
    json_out: bool,
) -> None:
    """`bettermemory memory verify ID`: with no evidence named, what
    `memory_update(id, verified=True)` does; else the evidence as given."""
    from ..handlers.verify import memory_confirm, memory_verify

    given = (paths, absent, commits, versions, claims, note)
    for values in given[:-1]:
        if any(not value.strip() for value in values or ()):
            _refuse("an empty value names nothing that was checked")

    def make(deps: ToolHandlers) -> Coroutine[Any, Any, dict[str, Any]]:
        if all(value is None for value in given[:-1]) and path_mode == "auto":
            return memory_confirm(deps, record, note=note)
        return memory_verify(
            deps,
            record,
            note=note,
            verified_paths=paths,
            verified_commits=commits,
            verified_versions=versions,
            verified_absent_paths=absent,
            claims=claims,
            path_mode=path_mode,
        )

    reply = _run("cli_memory_verify", make)
    if reply.get("status") == "stale":
        _refuse(f"{record} changed while it was checked; read it and run this again")
    if json_out:
        _json(reply)
        return
    _say(f"Checked {reply['verified']} at {reply['last_verified_at']}")
    for label, key in (
        ("present", "verified_paths"),
        ("absent on purpose", "verified_absent_paths"),
        ("commits", "verified_commits"),
        ("versions", "verified_versions"),
        ("claims", "claims"),
    ):
        listed = reply.get(f"{key[:-1]}_targets") or reply.get(key)
        if listed:
            _say(f"  {label}: {', '.join(listed)}")


def conflicts(
    *,
    scan: bool,
    resolve: str | None,
    verdict: str | None,
    note: str | None,
    limit: int,
    json_out: bool,
) -> None:
    """`bettermemory review conflicts`: list, scan for, or rule on the
    pairs that may contradict each other."""
    from ..handlers.conflicts import memory_conflicts

    if resolve is None and (verdict is not None or note is not None):
        _refuse("--verdict and --note rule on one pair: name it with --resolve")
    if resolve is not None and verdict is None:
        _refuse("--resolve needs --verdict contradiction or --verdict compatible")
    reply = _run(
        "cli_review_conflicts",
        lambda deps: memory_conflicts(
            deps,
            scan=scan,
            resolve=resolve,
            verdict=verdict,
            note=note,
            max_results=limit,
        ),
    )
    if json_out:
        _json(reply)
        return
    if "resolved" in reply:
        done = reply["resolved"]
        _say(f"{done['id']}: {done['verdict']}, {done['status']}")
        if "hint" in done:
            _say(done["hint"])
    if "scan" in reply:
        counted = ", ".join(f"{key}={value}" for key, value in reply["scan"].items())
        _say(f"Scanned: {counted}")
    _say(f"Pairs waiting for a verdict: {reply['pending_total']}")
    for row in reply["pending"]:
        _say(f"  {row['id']} ({row['detector']})")
        for side in ("a", "b"):
            _say(f"    {row[side]['id']}: {row[side]['summary']}")
    if "hint" in reply:
        _say(reply["hint"])


def acknowledge(
    *, event: str | None, before: str | None, reason: str | None, json_out: bool
) -> None:
    """`bettermemory review misses`: mark missed searches as false alarms,
    one or all before a time."""
    from ..handlers.acknowledge_miss import (
        acknowledge_misses_before,
        memory_acknowledge_miss,
    )

    if (event is None) == (before is None):
        _refuse("name one missed search with --acknowledge, or a time with --before")
    if event is not None and reason is None:
        _refuse("--acknowledge needs --reason")

    def make(deps: ToolHandlers) -> Coroutine[Any, Any, dict[str, Any]]:
        if before is not None:
            return acknowledge_misses_before(deps, before, reason=reason)
        return memory_acknowledge_miss(deps, event or "", reason or "")

    reply = _run("cli_review_misses", make)
    if reply["status"] in ("not_found", "wrong_kind"):
        _refuse(reply["hint"])
    if json_out:
        _json(reply)
        return
    if before is not None:
        _say(f"Every missed search before {reply['cutoff_ts']} is acknowledged")
    else:
        _say(f"Acknowledged {reply['event_id']}")


def standing(*, answers: Mapping[str, float], said: str | None, json_out: bool) -> None:
    """`bettermemory review standing`: the memories nobody has said are, or
    are not, rules, and their answers."""
    from ..handlers.standing import answer_standing

    _words(said)
    if said is not None and not answers:
        _refuse("--said goes with an --answer that ends a rule")
    reply = _run(
        "cli_review_standing",
        lambda deps: answer_standing(deps, dict(answers) or None, said=said),
    )
    left = reply.get("standing_review", ())
    if json_out:
        _json(reply)
    if reply["status"] == "refused_standing":
        held = "; ".join(
            row["id"] + (f": {' '.join(row['text'].split())}" if row["text"] else "")
            for row in reply["standing"]
        )
        _refuse(
            "nothing recorded: the answer ends a standing rule, which only the "
            f"user does. {held}. If they said it no longer holds, run this again "
            "with --said and their words"
        )
    if json_out:
        if left:
            raise SystemExit(2)
        return
    if reply["answered"]:
        _say(f"Answered: {reply['answered']}")
    _say(f"Memories waiting for an answer: {reply['waiting']}")
    if "question" in reply:
        _say(f"For each, how likely it is that: {reply['question']['instructions']}")
    for row in reply.get("records", ()):
        _say(f"  {row['id']} ({row['updated']}, {', '.join(row['scopes'])})")
        _say(f"    {' '.join(row['text'].split())}")
    _say(reply["hint"])
    if left:
        raise SystemExit(2)


def answer_question(
    *,
    question: str,
    answer: str,
    project: str | None,
    said: str | None,
    json_out: bool,
) -> None:
    """`bettermemory project answer`: answer one open question, from any
    folder."""
    from ..handlers import questions
    from .project_cmd import principal

    if answer == "separate" and (project is not None or said is not None):
        _refuse("separate takes no project and no --said")
    _words(said)
    reply = _run(
        "cli_project_answer",
        lambda deps: questions.answer_question(
            deps,
            id=question,
            answer=answer,
            target=project,
            said=said,
            ctx=None,
            principal=principal(),
        ),
    )
    _declared(reply, json_out=json_out)


def merge(project: str, *, said: str | None, json_out: bool) -> None:
    """`bettermemory project merge`: another project's records come up in
    this checkout's project from now on."""
    from ..handlers import questions
    from .project_cmd import context, principal, project_or_refuse, read_model

    _words(said)
    project = project_or_refuse(read_model(context()), project)
    reply = _run(
        "cli_project_merge",
        lambda deps: questions.join_project(
            deps, id=project, said=said, ctx=None, principal=principal()
        ),
    )
    _declared(reply, json_out=json_out)


def unjoin(project: str, *, json_out: bool) -> None:
    """`bettermemory project unjoin`: undo a merge."""
    from ..handlers import questions
    from .project_cmd import principal

    reply = _run(
        "cli_project_unjoin",
        lambda deps: questions.unjoin_project(
            deps, id=project, ctx=None, principal=principal()
        ),
    )
    _declared(reply, json_out=json_out)


def _declared(reply: Mapping[str, Any], *, json_out: bool) -> None:
    if json_out:
        _json(reply)
        return
    _say(f"bettermemory: {reply['line']}")
    if reply.get("reversal"):
        _say(f"  undo: {reply['reversal']}")
