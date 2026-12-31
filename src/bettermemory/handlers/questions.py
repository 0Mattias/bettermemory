"""The declarations a session's question asks for (design 8.8; the owner's
ruling of 2026-10-21: nothing in the product waits on a human at a terminal).

`bettermemory project answer`, `project unjoin` and the merge behind them,
which an agent runs in its shell as a person does. ``answer_question`` answers an open
membership question, the one named by ``id`` or the caller's checkout's
first: ``separate`` on the agent's own judgement (it keeps every record
where it is), ``join`` only on the user's words, quoted in ``said``.
``join_project`` merges a project the user names into the caller's
checkout's project (a legacy or an imported project whose question
closed as separate, offered again by the user); ``unjoin_project``
undoes a merge. Every declaration is one logged row naming the agent as
its principal (``agent:<harness session>``), and a join carries the
words it rests on.

The words are checked against what the prompt hook saw in the
checkout (`recall.WORDS`): a quote the hook never saw is refused. Where
the hook saw no prompt at all for the checkout (a client without hooks),
the quote is taken as given and the row and the reply say so
(``tethered`` false), since nothing there can check it.
"""

from __future__ import annotations

import json
from typing import TYPE_CHECKING, Any

from .. import identity, location, membership_lines
from ..control_tokens import folded_quote
from ..declare import declaring_model
from ..membership import (
    FILE_CONTRADICTION,
    FIRST_SIGHT,
    LEGACY,
    GLOBAL,
    OPEN,
    SUBPROJECT_CONTRADICTION,
    Declaration,
    Membership,
    Proposal,
)
from ..membership_records import WITHDRAWN
from ..recall import WORDS
from . import slots as _slots
from ._shared import Context, _advance_turn, request_cwd

if TYPE_CHECKING:
    from .._handlers import ToolHandlers


ANSWERS = ("separate", "join")


def _principal() -> str:
    session = identity.current_harness_session()
    return f"agent:{session}" if session else "agent:mcp"


def _named(model: Membership, project_id: str | None) -> str:
    """A project as a reply or a refusal names it, spelled as the
    membership lines spell one (`membership_lines._named`): its name, which
    a folder or an imported document chose, quoted, and its id (ENG-193)."""
    if project_id is None:
        return "no project"
    if project_id == GLOBAL:
        return GLOBAL
    canon = model.canonical(project_id) or project_id
    try:
        return membership_lines._named(model.project(canon).name, canon)
    except KeyError:
        return canon


def _caller(deps: ToolHandlers) -> tuple[Membership, str | None]:
    """The declaring model and the caller's checkout, resolved where the
    request stands (design 3.1)."""
    session = identity.current_harness_session()
    caller = location.resolve_caller(
        deps.store, deps.config, request_cwd(), session=session
    )
    model = declaring_model(deps.store, deps.config, session=session)
    return model, caller.resolution.checkout


def _question(model: Membership, qid: str | None, checkout: str | None) -> Proposal:
    if qid is not None:
        try:
            pr = model.proposal(qid)
        except KeyError:
            raise ValueError(f"no question {qid}") from None
        if pr.answer == WITHDRAWN:
            raise ValueError(
                f"question {qid} is closed: what it asked about is no longer there"
            )
        if pr.state != OPEN:
            raise ValueError(f"question {qid} is already answered ({pr.answer})")
        return pr
    if checkout is None:
        raise ValueError(
            "no question named and the caller stands in no checkout; pass `id`"
        )
    opened = [
        pr
        for pr in model.pending()
        if pr.checkout == checkout and pr.kind != SUBPROJECT_CONTRADICTION
    ]
    if not opened:
        raise ValueError(f"no open question in checkout {checkout}; pass `id`")
    return opened[0]


def _tether(
    deps: ToolHandlers,
    model: Membership,
    checkouts: list[str],
    said: str | None,
    what: str,
) -> tuple[str, bool]:
    """The user's words a join rests on, as the join's row keeps them and
    its reply returns them, and whether the hook saw them. The row keeps
    each chat-template control token in them by its bare name
    (`control_tokens.folded_quote`, ENG-189), and the hook's check reads
    the words as typed or with each token named, in the prompts the hook
    saw in `checkouts` or another checkout of one repository with one of
    them (`Membership.same_repository`, ENG-429)."""
    if said is None or not said.strip():
        raise ValueError(
            f"{what} merges two projects and rests on the user's words: pass "
            "`said` quoting the prompt in which the user said so, or answer "
            "`separate`"
        )
    quote = " ".join(said.split())
    kept = folded_quote(quote)
    wide = dict.fromkeys(s for k in checkouts for s in model.same_repository(k))
    seen = [k for k in wide if WORDS.seen(deps.store.path, k)]
    if not seen:
        return kept, False
    if any(WORDS.holds(deps.store.path, k, quote) for k in seen):
        return kept, True
    raise ValueError(
        "`said` is not in any prompt the hook saw in this checkout (the last "
        "twenty, whitespace and case folded, eight characters or more): quote "
        "the user's words as they typed them, or answer `separate`"
    )


def _with_values(line: str, values: str) -> str:
    """`line` with what the declaration did to the ``key:`` slots
    (`slots.declare`)."""
    return f"{line}. {values}" if values else line


def _reversal(done_rows: tuple[int, ...], deps: ToolHandlers) -> str | None:
    """How to undo what a join wrote: the project it merged, when it merged
    one (a moved checkout is undone by `bettermemory project new`)."""
    if not done_rows:
        return None
    for row in deps.store.membership_log(
        ["project_merged"], since_seq=min(done_rows) - 1
    ):
        if row.seq in done_rows:
            payload = json.loads(row.payload)
            if isinstance(payload, dict) and payload.get("project"):
                return f"bettermemory project unjoin {payload['project']}"
    return None


async def answer_question(
    deps: ToolHandlers,
    *,
    id: str | None,
    answer: str | None,
    target: str | None,
    said: str | None,
    ctx: Context | None,
    principal: str | None = None,
) -> dict[str, Any]:
    """Answer an open question. `principal` names who the declaration is
    logged as: the OS user of a command (``os:<name>``), else the request's
    agent. A person at a terminal joins on their own word, as
    `bettermemory project join` does; words quoted in `said` are checked
    whoever passes them."""
    _advance_turn(deps.sessions.for_request(ctx), deps.recorder)
    if answer not in ANSWERS:
        raise ValueError('a question takes the answer "separate" or "join"')
    model, mine = _caller(deps)
    pr = _question(model, id, mine)
    if pr.checkout is None:
        raise ValueError(f"question {pr.id} is on no checkout")
    by_owner = principal is not None
    principal = principal or _principal()
    if answer == "separate":
        where = membership_lines.run_in(None, pr.id)
        if pr.kind == SUBPROJECT_CONTRADICTION:
            folder = pr.evidence.get("dir")
            raise ValueError(
                f"question {pr.id} is about a folder's project file; a part of "
                f"its own writes a file: bettermemory project init --new "
                f"{membership_lines.run_in(folder if isinstance(folder, str) else None, pr.id)}"
            )
        if pr.kind == FILE_CONTRADICTION:
            raise ValueError(
                f"question {pr.id} is about the checkout's project file; keep "
                "the checkout's project with a fresh file: bettermemory project "
                f"init --rebind ({where}); a project of its own: bettermemory project init "
                f"--new ({where})"
            )
        if pr.kind == FIRST_SIGHT and model.filed_elsewhere(pr):
            raise ValueError(
                f"question {pr.id}: the checkout's project file is bound to "
                "another project; a project of its own writes a fresh file: "
                f"bettermemory project init --new ({where})"
            )
        was = model.canonical(model.checkout(pr.checkout).project)
        done, values = _slots.declare(
            deps.store,
            model,
            Declaration("new", principal, checkout=pr.checkout, proposal=pr.id),
        )
        location.forget()
        which = f"checkout {pr.checkout} is project {_named(model, done.project)}"
        if pr.kind == LEGACY:
            # About records kept elsewhere: the checkout's project stands.
            which = f"{_named(model, done.project)} is a project of its own"
        moved = "nothing moved"
        if model.canonical(model.checkout(pr.checkout).project) != was:
            # Asked of a checkout that was in the project: it leaves it.
            moved = (
                f"what was written there left {_named(model, was)} with it; to put "
                f"it back, run bettermemory project join {was} there"
            )
        return {
            "question": pr.id,
            "answer": "separate",
            "project": done.project,
            "line": _with_values(
                f"question {pr.id} answered: separate; {which}; {moved}", values
            ),
            "tethered": None,
        }
    named = {model.canonical(c) or c for c in pr.candidates}
    imported = pr.evidence.get("imported_project")
    if isinstance(imported, str):
        named.add(model.canonical(imported) or imported)
    chosen = model.canonical(target) if target else None
    if chosen is None:
        if len(named) != 1:
            raise ValueError(
                f"question {pr.id} names {len(named)} projects; name the one "
                "to join: " + ", ".join(_named(model, c) for c in sorted(named))
            )
        chosen = next(iter(named))
    elif chosen not in named:
        raise ValueError(
            f"question {pr.id} does not offer {_named(model, chosen)}; it names "
            + ", ".join(_named(model, c) for c in sorted(named))
        )
    quote: str | None
    tethered: bool | None
    if by_owner and said is None:
        quote, tethered = None, None
    else:
        quote, tethered = _tether(
            deps,
            model,
            [k for k in (pr.checkout, mine) if k],
            said,
            f"question {pr.id}'s join",
        )
    done, values = _slots.declare(
        deps.store,
        model,
        Declaration(
            "join",
            principal,
            checkout=pr.checkout,
            proposal=pr.id,
            target=chosen,
            said=quote,
        ),
    )
    location.forget()
    # Its own: a join of a folder's or of imported records leaves it there.
    stands = _named(model, model.checkout(pr.checkout).project)
    return {
        "question": pr.id,
        "answer": f"join:{chosen}",
        "project": done.project,
        "line": _with_values(
            f"question {pr.id} answered: join {_named(model, chosen)}; checkout "
            f"{pr.checkout} is project {stands}",
            values,
        ),
        "said": quote,
        "tethered": tethered,
        "reversal": _reversal(done.rows, deps),
    }


async def join_project(
    deps: ToolHandlers,
    *,
    id: str | None,
    said: str | None,
    ctx: Context | None,
    principal: str | None = None,
) -> dict[str, Any]:
    _advance_turn(deps.sessions.for_request(ctx), deps.recorder)
    if id is None or not id.strip():
        raise ValueError("name the project to merge")
    model, mine = _caller(deps)
    if mine is None:
        raise ValueError("the caller stands in no checkout; nothing to merge into")
    try:
        project = model.project(id)
    except KeyError:
        raise ValueError(f"no project {id}") from None
    src = model.canonical(project.id) or project.id
    k = model.checkout(mine)
    into = model.canonical(k.project) or k.project
    if src == into:
        return {
            "project": into,
            "line": f"{_named(model, src)} is already this checkout's project",
            "tethered": None,
        }
    # Named before the merge: once it is merged, `src` resolves to `into`
    # and the line would name the same project twice.
    merged_name = _named(model, src)
    quote: str | None
    tethered: bool | None
    if principal is not None and said is None:
        quote, tethered = None, None
    else:
        quote, tethered = _tether(deps, model, [mine], said, f"joining {merged_name}")
    _, values = _slots.declare(
        deps.store,
        model,
        Declaration(
            "absorb",
            principal or _principal(),
            checkout=mine,
            target=src,
            said=quote,
        ),
    )
    location.forget()
    return {
        "project": into,
        "merged": src,
        "line": _with_values(
            f"{merged_name} is merged into {_named(model, into)}; its "
            "records are delivered here from now on",
            values,
        ),
        "said": quote,
        "tethered": tethered,
        "reversal": f"bettermemory project unjoin {src}",
    }


async def unjoin_project(
    deps: ToolHandlers,
    *,
    id: str | None,
    ctx: Context | None,
    principal: str | None = None,
) -> dict[str, Any]:
    _advance_turn(deps.sessions.for_request(ctx), deps.recorder)
    if id is None or not id.strip():
        raise ValueError("name the merged project to undo")
    model, _mine = _caller(deps)
    try:
        p = model.project(id)
    except KeyError:
        raise ValueError(f"no project {id}") from None
    was = p.merged_into
    if was is None:
        raise ValueError(f"{_named(model, p.id)} is not merged into another project")
    _, values = _slots.declare(
        deps.store,
        model,
        Declaration("unjoin", principal or _principal(), target=p.id),
    )
    location.forget()
    return {
        "project": p.id,
        "was_into": was,
        "line": _with_values(
            f"{membership_lines._named(p.name, p.id)} is a project of its own "
            f"again, no longer merged into {_named(model, was)}",
            values,
        ),
    }


__all__ = ["ANSWERS", "answer_question", "join_project", "unjoin_project"]
