"""`bettermemory project`: the projects membership knows, and the
declarations that settle them (RS-F6; design 2.1, 3.4, 8.8 and 8.10;
decisions D14 and D18; the owner's ruling of 2026-10-21, which retired
decision D6's terminal: nothing in the product waits on a human).

`list`, `show`, `why`, `pending` and `folder` read. `join`, `new` and `init` are
declarations: each prints what it is about to do and calls
`Membership.declare` with the OS user as the principal, from any stdin
(an agent's shell included); a refusal exits 2 with one line and changes
nothing. `answer`, `merge` and `unjoin` (`_curate`, over
`handlers/questions.py`) are the declarations a session's agent makes: a
question is answered by its id from any folder, and an agent's join quotes
the user in ``--said``, which the row keeps. `init` is the one caller of `project_file.write`, the only file
bettermemory writes into a working tree (design 1.1). Where it writes
decides what the file names (design 2.1, decision D13): at a repository's
root, the repository's project; below the root, a new sub-project of the
project enclosing that folder; in a plain folder, a folder project. A file
with `boundary = true` makes the project it binds a tenant wherever it lies
(B9); `--rebind` sets the project's boundary from the fresh file (B12).

A checkout that leaves its project (`new`, or a `join` that moves it)
takes along the parts whose files were bound inside it (B10). A part whose
file was first bound in another checkout stays with the project that holds
it, since one file id binds one project: the next session in that part
here asks once (L7), naming `project join <id>` and `project init --new`
in that folder. `new` refuses on a checkout whose root file is bound,
which `project init --new` answers with a fresh file (B11).
"""

from __future__ import annotations

import argparse
import base64
import getpass
import json
import os
import sqlite3
import sys
from collections.abc import Callable, Sequence
from dataclasses import replace
from pathlib import Path
from typing import TYPE_CHECKING, NoReturn, TypeVar

from .._printable import printable, quoted
from .._paths import basename

_T = TypeVar("_T")

if TYPE_CHECKING:
    from ..membership import (
        Checkout,
        Declared,
        Membership,
        Project,
        Proposal,
        Resolution,
        View,
    )
    from ..project_file import ProjectFile, ProjectFileError
    from ._common import CliContext


def add_subparser(
    sub: argparse._SubParsersAction[argparse.ArgumentParser],
) -> argparse.ArgumentParser:
    """Register ``project`` and its commands."""
    help_text = (
        "The projects membership knows (list, show, why, pending, folder) and the "
        "declarations that settle a checkout's project (join, new, init)."
    )
    parser = sub.add_parser("project", help=help_text, description=help_text)
    project_sub = parser.add_subparsers(dest="project_cmd")

    text = (
        "Every project with its id and name, its checkouts and their live "
        "views; provisional and unresolved projects marked."
    )
    project_sub.add_parser("list", help=text, description=text)

    text = (
        "One project: its witness commits, remotes, file ids, checkouts and "
        "open questions."
    )
    show = project_sub.add_parser("show", help=text, description=text)
    show.add_argument("id", metavar="ID", help="The project id (P001), or its name.")

    text = (
        "Why a record is where it is: its project, the checkout it was written "
        "in, the rule that decided it and every log row behind it."
    )
    why = project_sub.add_parser("why", help=text, description=text)
    why.add_argument("record", metavar="RECORD_ID", help="A memory or episode id.")

    text = (
        "Every open question with its line, which names the call that answers "
        "it, and the checkout it is about."
    )
    project_sub.add_parser("pending", help=text, description=text)

    text = (
        "Read a membership command's stored working directory as JSON, never "
        "shell text. For an open question, its part's folder or its checkout's "
        "latest folder on this machine; for a project file id, the nearest "
        "ancestor holding that file. Set a tool's working directory from path, "
        "or decode path_bytes_base64 with the filesystem codec when path is null. "
        "Does not resolve a checkout or change the store or project files."
    )
    folder = project_sub.add_parser("folder", help=text, description=text)
    folder.add_argument(
        "id",
        metavar="ID",
        help="An open question's id (Q12) or a project file's id (bmp_...).",
    )

    text = (
        "Declare this checkout part of project ID: answers the checkout's open "
        "question, or with none moves the checkout there."
    )
    join = project_sub.add_parser("join", help=text, description=text)
    join.add_argument("id", metavar="ID", help="The project id (P001), or its name.")

    text = (
        "Declare this checkout a project of its own: answers the checkout's open "
        "question with 'separate', or with none takes the checkout and what was "
        "written there out of its project, and re-mints its checkout token."
    )
    project_sub.add_parser("new", help=text, description=text)

    text = (
        "Answer an open question by its id, from any folder: `separate` keeps the "
        "two projects apart, `join` makes them one. `project pending` lists the "
        "questions. An agent joins only when the user said so, and quotes them "
        "with --said."
    )
    answer = project_sub.add_parser("answer", help=text, description=text)
    answer.add_argument("question", metavar="QUESTION_ID", help="The question (Q12).")
    answer.add_argument("answer", choices=["separate", "join"], help="The answer.")
    answer.add_argument(
        "project",
        nargs="?",
        metavar="ID",
        help="The project to join (P001), where the question names several.",
    )
    answer.add_argument(
        "--said",
        metavar="WORDS",
        help="The user's words the join rests on, kept on its log row.",
    )
    answer.add_argument("--json", action="store_true", help="Emit JSON.")

    text = (
        "Merge project ID into this checkout's project: its memories come up here "
        "from now on. `project unjoin ID` undoes it. (`project join ID` moves this "
        "checkout to that project instead.)"
    )
    merge = project_sub.add_parser("merge", help=text, description=text)
    merge.add_argument("id", metavar="ID", help="The project to merge in (P001).")
    merge.add_argument(
        "--said",
        metavar="WORDS",
        help="The user's words the merge rests on, kept on its log row.",
    )
    merge.add_argument("--json", action="store_true", help="Emit JSON.")

    text = (
        "Undo a merge: project ID is a project of its own again. What was written "
        "in its own folders since goes back with it; anything else stays."
    )
    unjoin = project_sub.add_parser("unjoin", help=text, description=text)
    unjoin.add_argument("id", metavar="ID", help="The merged project's id (P001).")
    unjoin.add_argument("--json", action="store_true", help="Emit JSON.")

    text = (
        "Write bettermemory.toml in this directory (the only file bettermemory "
        "writes into a working tree; commit it). At a repository's root it is "
        "bound to the repository's project; below the root it names a new "
        "sub-project of the project around this folder (the checkout keeps its "
        "own); in a plain folder it makes a folder project. --new gives the file "
        "a project of its own (at the root the checkout's too; below it a "
        "sub-project with an id of its own); --rebind replaces an existing file "
        "with a new id bound to the project it named."
    )
    init = project_sub.add_parser("init", help=text, description=text)
    mode = init.add_mutually_exclusive_group()
    mode.add_argument(
        "--new",
        action="store_true",
        help="A project of its own with a file id of its own: for this checkout "
        "at its root, for this folder alone below it.",
    )
    mode.add_argument(
        "--rebind",
        action="store_true",
        help="Replace the existing file with a new id bound to the project it "
        "named here: this checkout's at its root (the 'keep' answer when the file "
        "names another project), the folder's part below it.",
    )
    init.add_argument(
        "--name",
        type=str,
        default=None,
        metavar="N",
        help="The display name the file carries. Default: the folder's name.",
    )
    init.add_argument(
        "--boundary",
        action="store_true",
        help="Make the project the file names a tenant boundary that nothing "
        "crosses, at a repository's root, below it or in a plain folder; a "
        "replaced file keeps its boundary.",
    )
    return parser


def run(args: argparse.Namespace, *, sub_parser: argparse.ArgumentParser) -> None:
    """Dispatch handler for ``bettermemory project ...``."""
    command = args.project_cmd
    if command is None:
        sub_parser.print_help()
        raise SystemExit(2)
    if command == "list":
        _list()
    elif command == "show":
        _show(args.id)
    elif command == "why":
        _why(args.record)
    elif command == "pending":
        _pending()
    elif command == "folder":
        _folder(args.id, sub_parser)
    elif command == "join":
        _join(args.id)
    elif command == "new":
        _new()
    elif command == "answer":
        from ._curate import answer_question

        answer_question(
            question=args.question,
            answer=args.answer,
            project=args.project,
            said=args.said,
            json_out=args.json,
        )
    elif command == "merge":
        from ._curate import merge

        merge(args.id, said=args.said, json_out=args.json)
    elif command == "unjoin":
        from ._curate import unjoin

        unjoin(args.id, json_out=args.json)
    elif command == "init":
        _init(new=args.new, rebind=args.rebind, name=args.name, boundary=args.boundary)
    else:
        sub_parser.error(f"unknown project command: {command!r}")


# ---------------------------------------------------------------------------
# Shared by the declarations (also `bettermemory memory move`)
# ---------------------------------------------------------------------------


def refuse(line: str) -> NoReturn:
    """One line on stderr and exit 2; nothing was declared. The line goes
    through `printable`: a path or a name it quotes is the filesystem's or
    a document's, and a control character in one must not reach the
    terminal as one (ENG-154)."""
    sys.stderr.write(f"bettermemory: {printable(line)}\n")
    raise SystemExit(2)


#: SQLite's primary result codes for a store that could not take a write,
#: whatever the call made (`_store_failed`): busy or locked past the busy
#: timeout, read-only, an I/O error, a permission refused, a file it
#: cannot open, a lock protocol it could not keep, a full disk, and a
#: file that is corrupt or no database (SQLite's own check failing).
_STORE_FAILED_CODES = frozenset(
    {
        sqlite3.SQLITE_BUSY,
        sqlite3.SQLITE_LOCKED,
        sqlite3.SQLITE_READONLY,
        sqlite3.SQLITE_IOERR,
        sqlite3.SQLITE_PERM,
        sqlite3.SQLITE_CANTOPEN,
        sqlite3.SQLITE_PROTOCOL,
        sqlite3.SQLITE_FULL,
        sqlite3.SQLITE_CORRUPT,
        sqlite3.SQLITE_NOTADB,
    }
)


def _store_failed(exc: BaseException) -> bool:
    """Whether `exc`, which a declaration raised, is the store failing its
    write rather than the code: SQLite's word for one of
    `_STORE_FAILED_CODES` (an extended code read as its primary one), the
    store's own that SQLite rolled its transaction back (an
    ``OperationalError`` it raises with no code, `Store._require_open`), or
    a file beneath it failing (an ``OSError``: the key, the disk). An SQL
    error (``SQLITE_ERROR``), a misused connection
    (``sqlite3.ProgrammingError``) and every other class are the code's,
    and end in a traceback (ENG-207's review of round 8)."""
    if isinstance(exc, OSError):
        return True
    if not isinstance(exc, sqlite3.DatabaseError):
        return False
    code = getattr(exc, "sqlite_errorcode", None)
    if isinstance(code, int):
        return code & 0xFF in _STORE_FAILED_CODES
    return type(exc) is sqlite3.OperationalError


def _failure(exc: BaseException) -> str:
    """`exc` named by its class, as a refusal quotes it: SQLite's
    (``sqlite3.OperationalError: disk I/O error``) apart from a file's
    (``OSError: [Errno 28] No space left on device``), so the line says
    which failed, the store or a file the step read (ENG-207's review of
    round 10)."""
    kind = type(exc)
    module = "" if kind.__module__ == "builtins" else f"{kind.__module__}."
    return f"{module}{kind.__qualname__}: {exc}"


def _stored(
    call: Callable[[], _T],
    what: str,
    written: ProjectFile,
    *,
    declared: bool = False,
) -> _T:
    """`call()`, a step of init's that reads or writes the store once it
    wrote the project file `written` (`what`: the folder's first sight, a
    read, the declaration, the report of it): where it fails as the store
    or a file beneath it fails (`_store_failed`, a write's transaction
    rolled back), one line naming the step, the error by its class
    (`_failure`), the file written and whether the declaration stands
    (`declared`, for the report after it), and exit 2, as where the model
    refuses the declaration; any other error goes on (ENG-207's review of
    round 8: a traceback, the file written)."""
    try:
        return call()
    except (OSError, sqlite3.DatabaseError) as exc:
        if not _store_failed(exc):
            raise
        stands = (
            "declared it: `bettermemory project list` shows it"
            if declared
            else "declared nothing: the next session decides"
        )
        refuse(
            f"{what} failed ({_failure(exc)}); wrote "
            f"{quoted(str(written.path))} ({written.id}) and {stands}"
        )


def principal() -> str:
    """The OS user a declaration is logged with.

    On POSIX, the password database's name for this process's real uid:
    the account the OS says is running, which the caller cannot restate.
    `getpass.getuser` reads LOGNAME, USER, LNAME and USERNAME before the
    database, so any caller that sets USER chose the name the log kept.
    A uid with no database entry (a container's arbitrary uid) logs as
    ``uid:<n>``, still the OS's own answer. Where the platform has no
    password database (Windows) getpass is the only source there is."""
    user: str | None = None
    if sys.platform != "win32":
        import pwd

        uid = os.getuid()
        try:
            user = pwd.getpwuid(uid).pw_name
        except KeyError:
            user = f"uid:{uid}"
    if user is None:
        try:
            user = getpass.getuser()
        except (KeyError, OSError, ImportError):
            user = "unknown"
    return f"os:{user}"


def context() -> CliContext:
    from ._common import cli_context

    return cli_context()


def open_model(ctx: CliContext) -> Membership:
    """The membership model of this process's machine over the CLI's store,
    its machine row written first, with a token writer: a declaration that
    separates a checkout re-mints its checkout token (design 1.1;
    `declare.declaring_model`, which the agent's path opens too)."""
    from ..declare import declaring_model

    return declaring_model(ctx.store, ctx.config)


def read_model(ctx: CliContext) -> Membership:
    """The model for the reading commands: this machine's id, nothing
    written."""
    from .. import location
    from ..membership import Membership

    return Membership(ctx.store, location.process_machine().id)


def caller(ctx: CliContext) -> tuple[str, Resolution]:
    """The working directory and its resolution (`location.resolve_here`)."""
    from .. import location

    try:
        cwd = os.getcwd()
    except OSError as exc:
        refuse(
            f"the working directory cannot be read ({exc.strerror}); nothing changed"
        )
    return cwd, location.resolve_here(ctx.store, ctx.config, cwd, session=None)


def named(model: Membership, project_id: str | None) -> str:
    """``"name" (P001)``, or ``every project`` for ``global``: the project as
    the membership lines spell it (`membership_lines._named`), its name quoted
    (ENG-193)."""
    from ..membership import GLOBAL
    from ..membership_lines import _named

    if project_id is None or project_id == GLOBAL:
        return "every project"
    pid = model.canonical(project_id) or project_id
    try:
        return _named(model.project(pid).name, pid)
    except KeyError:
        return pid


def project_or_refuse(model: Membership, project_id: str) -> str:
    """The project `project_id` stands for now (merges followed): an id, or
    the name `project list` shows, when one project has it."""
    from ..membership import GLOBAL

    if project_id != GLOBAL:
        try:
            model.project(project_id)
        except KeyError:
            pass
        else:
            return model.canonical(project_id) or project_id
        ids = [p.id for p in model.projects() if p.name == project_id]
        if len(ids) == 1:
            return ids[0]
        if ids:
            refuse(
                f"{len(ids)} projects are named {quoted(project_id)}: "
                f"{', '.join(ids)}; name one by its id"
            )
    refuse(f"no project {project_id}; `bettermemory project list` shows them")


def _where(k: Checkout) -> str:
    """Where a checkout was last seen, as a line names it: its newest
    view's path quoted (`quoted`, ENG-193), or its id."""
    newest = k.newest_view
    return quoted(newest.path) if newest is not None else k.id


def _said(res: Resolution) -> str:
    """The resolution's lines without their prefix, for a refusal."""
    prefix = "bettermemory: "
    return "; ".join(
        line[len(prefix) :] if line.startswith(prefix) else line for line in res.lines
    )


def _checkout_of(model: Membership, res: Resolution, cwd: str) -> Checkout:
    if res.checkout is None:
        detail = _said(res) or "outside any repository and project file"
        refuse(
            f"{quoted(cwd)} is no checkout ({detail}); `bettermemory project init` "
            "makes a "
            "folder a project; nothing changed"
        )
    return model.checkout(res.checkout)


def _open_on(model: Membership, checkout_id: str) -> list[Proposal]:
    return [pr for pr in model.pending() if pr.checkout == checkout_id]


def _rows_of(ctx: CliContext, done: Declared, kind: str) -> list[dict[str, object]]:
    """The payloads of the rows of `kind` a declaration wrote."""
    if not done.rows:
        return []
    out: list[dict[str, object]] = []
    for row in ctx.store.membership_log([kind], since_seq=min(done.rows) - 1):
        if row.seq in done.rows:
            payload = json.loads(row.payload)
            if isinstance(payload, dict):
                out.append(payload)
    return out


# ---------------------------------------------------------------------------
# Reading
# ---------------------------------------------------------------------------


def _markers(model: Membership, p: Project) -> str:
    from ..membership import UNRESOLVED_STATES

    marks: list[str] = []
    if p.provisional in UNRESOLVED_STATES:
        marks.append(f"unresolved: {p.provisional}")
    elif p.provisional:
        marks.append(f"provisional: {p.provisional}")
    if p.folder:
        marks.append("folder")
    if p.boundary:
        marks.append("boundary")
    if p.parent:
        marks.append(f"part of {named(model, p.parent)}")
    return f" [{'; '.join(marks)}]" if marks else ""


def checkout_line(model: Membership, k: Checkout) -> str:
    """One checkout: its id, kind and where it is now; a retired one says
    so, and names the record it was retired into where it was (a second
    record of a shared git directory, ENG-215; one retired as quiet is
    brought back by its next sighting)."""
    from ..membership import UNRESOLVED

    where = _where(k)
    if k.kind == UNRESOLVED:
        state = f"written at {where} while it could not be read"
    elif k.machine != model.machine:
        state = f"on machine {k.machine}, last seen at {where}"
    else:
        live = model.live_view(k)
        state = (
            f"live at {quoted(live)}" if live else f"no live view, last seen at {where}"
        )
    into = model.retired_into(k)
    retired = f", retired into {into}" if into else ", retired" if k.retired else ""
    return f"{k.id} {k.kind}{retired}, {state}"


def _checkouts_by_project(model: Membership) -> dict[str, list[Checkout]]:
    out: dict[str, list[Checkout]] = {}
    for k in model.checkouts():
        pid = model.canonical(k.project) or k.project
        out.setdefault(pid, []).append(k)
    return out


def _list() -> None:
    ctx = context()
    model = read_model(ctx)
    projects = model.projects()
    if not projects:
        print("bettermemory: no projects yet")
        return
    by_project = _checkouts_by_project(model)
    for p in projects:
        print(f"{p.id} {quoted(p.name)}{_markers(model, p)}")
        checkouts = sorted(by_project.get(p.id, []), key=lambda k: k.id)
        if not checkouts:
            print("  no checkout")
        for k in checkouts:
            print(f"  {checkout_line(model, k)}")


def _show(project_id: str) -> None:
    from ..membership_records import SYNC_NAMES

    ctx = context()
    model = read_model(ctx)
    pid = project_or_refuse(model, project_id)
    p = model.project(pid)
    if project_id not in (pid, p.name):
        print(f"{project_id} is merged into {pid}")
    members = sorted(
        str(r["id"])
        for r in ctx.store.membership_rows("projects")
        if model.canonical(str(r["id"])) == pid
    )
    witnesses = model.witness_commits(pid)
    remotes = sorted(
        {
            str(r["remote_key"])
            for r in ctx.store.membership_rows(
                "project_remotes", column_in=("project", members)
            )
        }
    )
    files = sorted(
        {
            str(r["file_id"])
            for r in ctx.store.membership_rows(
                "project_files", column_in=("project", members)
            )
            if not str(r["file_id"]).startswith(SYNC_NAMES)
        }
    )
    homes = ctx.store.membership_rows("homes", column_in=("project", members))
    memories = sum(1 for r in homes if r["kind"] == "memory")
    print(f"{pid} {quoted(p.name)}{_markers(model, p)}")
    print(f"  witnesses: {len(witnesses)} commits")
    said = ", ".join(quoted(r) for r in remotes)
    print(f"  remotes: {said or '(none)'}")
    print(f"  file ids: {', '.join(files) if files else '(none)'}")
    others = [m for m in members if m != pid]
    if others:
        print(f"  merged into it: {', '.join(others)}")
    print(f"  records: {memories} memories, {len(homes) - memories} episodes")
    checkouts = sorted(_checkouts_by_project(model).get(pid, []), key=lambda k: k.id)
    print(f"  checkouts ({len(checkouts)}):")
    for k in checkouts:
        print(f"    {checkout_line(model, k)}")
    ids = {k.id for k in checkouts}
    asked = [
        pr
        for pr in model.pending()
        if pr.checkout in ids or pid in {model.canonical(c) for c in pr.candidates}
    ]
    print(f"  open questions ({len(asked)}):")
    for pr in asked:
        print(f"    {pr.id} in checkout {pr.checkout}: {pr.line}")


def _why(record_id: str) -> None:
    ctx = context()
    model = read_model(ctx)
    why = model.why(record_id)
    print(why.text)
    for row in why.rows:
        print(f"  seq {row.seq} {row.ts} {row.kind} {_shown_payload(row.payload)}")


def _shown_payload(payload: str) -> str:
    """A log row's payload as ``project why`` prints it: its compact JSON, every
    string, key and value, written through `quoted`, so a path or a name a
    folder chose cannot close its quote, and a line or paragraph separator,
    a NEL or a bidi control in it (which ``json.dumps(ensure_ascii=False)``
    writes raw) stays escaped on its line (ENG-193). A payload that is not
    JSON is quoted whole."""
    try:
        value = json.loads(payload)
    except ValueError:
        return quoted(payload)
    return _shown_json(value)


def _shown_json(value: object) -> str:
    if isinstance(value, str):
        return quoted(value)
    if isinstance(value, dict):
        return (
            "{"
            + ",".join(f"{quoted(str(k))}:{_shown_json(v)}" for k, v in value.items())
            + "}"
        )
    if isinstance(value, list):
        return "[" + ",".join(_shown_json(v) for v in value) + "]"
    return json.dumps(value)


def _pending() -> None:
    ctx = context()
    model = read_model(ctx)
    asked = model.pending()
    if not asked:
        print("bettermemory: no open questions")
        return
    for pr in asked:
        if pr.checkout is not None:
            where = (
                f"in checkout {pr.checkout} at {_where(model.checkout(pr.checkout))}"
            )
        else:
            where = "in no checkout"
        print(f"{pr.id} {where} ({pr.kind}: {pr.reason}), opened {pr.opened}")
        print(f"  {pr.line}")


def _folder(ref: str, parser: argparse.ArgumentParser) -> None:
    """Return a stored working directory as ASCII JSON (ENG-234).

    The display convention is not shell quoting. JSON keeps newlines and
    quotes as data instead of relying on command substitution, which loses
    trailing newlines in POSIX shells and splits lines in PowerShell.
    `path` is null for a name that is not Unicode text; `path_bytes_base64`
    always preserves `os.fsencode`'s exact bytes for a filesystem-aware
    caller. The lookup opens the store read-only and resolves no checkout.
    """
    from .. import location, project_file
    from ..membership import Membership
    from ._common import open_read_only, read_only_store_path

    if ref.startswith(project_file.ID_PREFIX):
        folder = _file_folder(ref)
    else:
        with open_read_only(parser, read_only_store_path(parser)) as store:
            folder = _question_folder(
                Membership(store, location.process_machine().id), ref
            )
    if not os.path.isabs(folder) or "\0" in folder:
        refuse(f"the stored folder {quoted(folder)} is not an absolute directory path")
    try:
        raw = os.fsencode(folder)
    except UnicodeEncodeError:
        refuse(f"the stored folder {quoted(folder)} is not a filesystem path")
    path: str | None = folder
    try:
        folder.encode("utf-8")
    except UnicodeEncodeError:
        path = None
    print(
        json.dumps(
            {"path": path, "path_bytes_base64": base64.b64encode(raw).decode("ascii")}
        )
    )


def _question_folder(model: Membership, qid: str) -> str:
    """The folder an open question's command runs in: a part's folder as
    its row stores it, else its checkout's newest folder on this machine,
    as `answer_question` and the restated line name them."""
    from ..membership import OPEN, SUBPROJECT_CONTRADICTION

    try:
        pr = model.proposal(qid)
    except KeyError:
        refuse(f"no question {quoted(qid)}: it is gone; nothing printed")
    if pr.state != OPEN:
        refuse(f"question {pr.id} is answered ({pr.state}); nothing printed")
    if pr.checkout is None:
        refuse(f"question {pr.id} is on no checkout; nothing printed")
    try:
        k = model.checkout(pr.checkout)
    except KeyError:
        refuse(f"question {pr.id}'s checkout {pr.checkout} is gone; nothing printed")
    if k.retired:
        refuse(f"question {pr.id}'s checkout {k.id} is retired; nothing printed")
    views = k.views_on(model.machine)
    if not views:
        refuse(
            f"question {pr.id}'s checkout {k.id} has no folder on this machine "
            f"(last seen at {_where(k)}); nothing printed"
        )
    if pr.kind == SUBPROJECT_CONTRADICTION:
        part = pr.evidence.get("dir")
        if isinstance(part, str) and part:
            return part
        refuse(f"question {pr.id} records no part folder; nothing printed")
    return _checkout_folder(model, k, views[-1])


def _checkout_folder(model: Membership, checkout: Checkout, view: View) -> str:
    """A folder that still identifies the recorded checkout (ENG-254).

    Older POSIX views lost final backslashes and can name a different,
    existing sibling. A bounded directory read finds only spellings the
    old trim could have produced; the checkout's identity, never the
    similar name, decides whether one can be returned. The read-only
    lookup leaves signed history alone; the next normal sighting records
    the recovered spelling.
    """
    from .. import location
    from ..membership import LIVE

    if not os.path.isabs(view.path) or "\0" in view.path:
        return view.path  # `_folder` refuses it before printing.
    if model.view_state(checkout, view) == LIVE:
        return view.path
    found: set[str] = set()
    if os.name != "nt" and checkout.object_key is not None:
        candidates = location.bounded_read(
            view.path,
            "legacy_backslash_folders",
            lambda: _backslash_folders(view.path),
            location.PROBE_BUDGET,
        )
        if isinstance(candidates, list):
            for path in candidates:
                if model.view_state(checkout, replace(view, path=path)) == LIVE:
                    found.add(location.view_path(path))
    if len(found) == 1:
        return found.pop()
    refuse(
        f"checkout {checkout.id}'s stored folder {quoted(view.path)} does not "
        "identify one local checkout; nothing printed"
    )


def _backslash_folders(path: str) -> list[str]:
    """The local names whose old trailing-separator trim produced `path`.

    A final component containing only backslashes disappeared completely,
    so inspect `path`'s children as well as its siblings. No recursion or
    guessed suffix length: directory entries supply the exact bytes.
    """
    parent, name = os.path.dirname(path), os.path.basename(path)
    found: set[str] = set()
    for directory, child in ((parent, False), (path, True)):
        try:
            with os.scandir(directory) as entries:
                for entry in entries:
                    if child:
                        matches = bool(entry.name) and not entry.name.strip("\\")
                    else:
                        matches = (
                            entry.name.endswith("\\")
                            and entry.name.rstrip("\\") == name
                        )
                    if matches:
                        found.add(entry.path)
        except (OSError, ValueError):
            continue
    return sorted(found)


def _file_folder(file_id: str) -> str:
    """The folder at or above the working directory that holds the
    project file `file_id`, the nearest: the folder a boundary's line names
    (`membership_lines.line_boundary_dropped`), which a sighting there
    found the file in."""
    from .. import project_file

    try:
        here = Path(os.getcwd())
    except OSError as exc:
        refuse(
            f"the working directory cannot be read ({exc.strerror}); nothing printed"
        )
    for directory in (here, *here.parents):
        found = project_file.parse(directory / project_file.PROJECT_FILE_NAME)
        if isinstance(found, project_file.ProjectFile) and found.id == file_id:
            return str(directory)
    refuse(
        f"no project file {quoted(file_id)} at or above {quoted(str(here))}; nothing printed"
    )


# ---------------------------------------------------------------------------
# Declarations
# ---------------------------------------------------------------------------


def _question_for(
    model: Membership, asked: list[Proposal], target: str
) -> Proposal | None:
    """The open question `project join <target>` answers: one naming the
    target (as a candidate, or as the imported project an ``import``
    question is about), else its first checkout-level question. A part's
    question can match its offered project but is never the fallback."""
    from ..membership_declare import _join_question

    return _join_question(model, asked, target)


def _along(model: Membership, k: Checkout, mine: str, target: str) -> str:
    """The checkouts a join takes along with `k`: its whole project's, where
    no other is left, or only its own boundary kept the two apart
    (`_join_checkout`)."""
    from ..membership_declare import _left_there

    others = [x for x in model._checkouts_of(mine) if x.id != k.id]
    if _left_there(model, k) and target not in model._apart_from(mine):
        return ""
    return ", ".join(f"{x.id} at {_where(x)}" for x in others)


def _worktrees_left(model: Membership, k: Checkout) -> str:
    """The linked worktrees of `k` that a join of `k` leaves where they are."""
    from ..membership_records import LINKED
    from ..membership_declare import _left_there

    return ", ".join(
        f"{x.id} at {_where(x)}"
        for x in _left_there(model, k)
        if x.kind == LINKED and x.common_object_key == k.object_key
    )


def _join(project_id: str) -> None:
    from ..handlers.slots import declare
    from ..membership import (
        FILE_CONTRADICTION,
        REMOTE_DIVERGED,
        SUBPROJECT_CONTRADICTION,
        Declaration,
    )

    ctx = context()
    # The resolution first, so the model reads the projects it minted.
    cwd, res = caller(ctx)
    model = open_model(ctx)
    k = _checkout_of(model, res, cwd)
    target = project_or_refuse(model, project_id)
    mine = model.canonical(k.project) or k.project
    pr = _question_for(model, _open_on(model, k.id), target)
    if pr is None and target == mine:
        print(
            f"bettermemory: checkout {k.id} is already project {named(model, target)}"
        )
        return
    if pr is not None:
        print(
            f"bettermemory project join answers question {pr.id} in checkout {k.id} "
            f"at {_where(k)}:"
        )
        print(f"  {pr.line}")
        print(f"  with: the same project as {named(model, target)}")
    # A changed remote asks about the checkout's own project; another one
    # named there moves the checkout, as with no question open.
    moves = pr is None or (pr.kind == REMOTE_DIVERGED and target != mine)
    if moves:
        print(
            f"bettermemory project join: checkout {k.id} at {_where(k)} leaves "
            f"{named(model, mine)} and joins {named(model, target)}; what was "
            "written there goes with it"
        )
        along = _along(model, k, mine, target)
        if along:
            print(f"  as do the project's other checkouts: {along}")
        elif stay := _worktrees_left(model, k):
            print(
                f"  its worktrees stay in {named(model, mine)}: {stay}; the same "
                "command run in one moves that one"
            )
    if moves or (pr is not None and pr.kind == FILE_CONTRADICTION):
        parts = _parts_said(model, k)
        if parts:
            print(parts)
    done, values = declare(
        ctx.store,
        model,
        Declaration(
            "join",
            principal(),
            checkout=k.id,
            proposal=pr.id if pr is not None else None,
            target=target,
        ),
    )
    answered = f"; question {pr.id} answered" if pr is not None else ""
    current = model.checkout(k.id)
    actual = model.canonical(current.project) or current.project
    if pr is not None and pr.kind == SUBPROJECT_CONTRADICTION:
        print(
            f"bettermemory: folder {quoted(str(pr.evidence.get('dir') or cwd))} is project {named(model, done.project)}; checkout {k.id} stays project {named(model, actual)}{answered}"
        )
    else:
        print(
            f"bettermemory: checkout {k.id} is project {named(model, actual)}{answered}"
        )
    for row in _rows_of(ctx, done, "remote_declared"):
        print(
            f"bettermemory: {quoted(str(row.get('remote')))} is declared "
            f"{named(model, target)}'s "
            "remote for shallow clones (D18)"
        )
    if values:
        print(f"bettermemory: {values}")


def _folder_name(k: Checkout, cwd: str) -> str:
    newest = k.newest_view
    path = newest.path if newest is not None else cwd
    return basename(path)


def _token_said(ctx: CliContext, done: Declared) -> str:
    rows = _rows_of(ctx, done, "token_reminted")
    if not rows:
        return ""
    status = rows[-1].get("status")
    if rows[-1].get("written"):
        return "; its checkout token was re-minted"
    if status == "exists":
        # Another session's re-mint of the same token, found in place and
        # recorded as the checkout's (ENG-205).
        return "; its checkout token had just been re-minted by another session"
    return f"; its checkout token was not re-minted ({status})"


def _root_of(model: Membership, k: Checkout) -> str:
    """The checkout's root on this machine: its newest view here, else its
    newest anywhere, else its id."""
    views = k.views_on(model.machine)
    if views:
        return views[-1].path
    newest = k.newest_view
    return newest.path if newest is not None else k.id


def _filed_root(model: Membership, k: Checkout) -> tuple[Path, str] | None:
    """The checkout's root project file and the project its id is bound
    to, when it is bound."""
    from .. import project_file

    path = Path(_root_of(model, k)) / project_file.PROJECT_FILE_NAME
    try:
        found = project_file.parse(path) if path.exists() else None
    except OSError:
        return None
    if not isinstance(found, project_file.ProjectFile):
        return None
    bound = model.file_binding(found.id)
    return (path, bound) if bound is not None else None


def _parts_said(model: Membership, k: Checkout) -> str:
    """The plan's line for the parts a split takes along (B10)."""
    parts = model.parts_in(k.id)
    if not parts:
        return ""
    listed = ", ".join(
        f"{named(model, part.id)}" + (f" at {quoted(folder)}" if folder else "")
        for part, _file, folder in parts
    )
    return f"  and takes its parts along: {listed}"


def _new() -> None:
    from ..handlers.slots import declare
    from .. import location
    from ..membership import (
        LEGACY,
        REMOTE_DIVERGED,
        SUBPROJECT_CONTRADICTION,
        Declaration,
    )

    ctx = context()
    # The resolution first, so the model reads the projects it minted.
    cwd, res = caller(ctx)
    model = open_model(ctx)
    k = _checkout_of(model, res, cwd)
    # A part's question (L7) is answered `init --new` in that folder.
    asked = [x for x in _open_on(model, k.id) if x.kind != SUBPROJECT_CONTRADICTION]
    pr = asked[0] if asked else None
    legacy = (
        pr is not None
        and pr.kind == LEGACY
        and isinstance(pr.evidence.get("unresolved_project"), str)
    )
    name = _folder_name(k, cwd)
    mine = model.canonical(k.project) or k.project
    filed = _filed_root(model, k)
    if filed is not None and (
        pr is None or pr.kind == REMOTE_DIVERGED or filed[1] != mine
    ):
        # The committed file would keep naming the project the checkout
        # leaves (B11): a fresh file makes it a project of its own.
        refuse(
            f"{quoted(str(filed[0]))} names {named(model, filed[1])}; a project "
            "of its own "
            "for this checkout: bettermemory project init --new (a fresh file); "
            "nothing changed"
        )
    if pr is not None:
        print(
            f"bettermemory project new answers question {pr.id} in checkout {k.id} "
            f"at {_where(k)}:"
        )
        print(f"  {pr.line}")
        print("  with: separate, a project of its own")
    else:
        print(
            f"bettermemory project new: checkout {k.id} at {_where(k)} leaves "
            f"{named(model, mine)} and becomes a project of its own, {quoted(name)}; "
            "what "
            "was written there goes with it, and its checkout token is re-minted"
        )
    if pr is None or pr.kind == REMOTE_DIVERGED:
        parts = _parts_said(model, k)
        if parts:
            print(parts)
    done, values = declare(
        ctx.store,
        model,
        Declaration(
            "new",
            principal(),
            checkout=k.id,
            proposal=pr.id if pr is not None else None,
            name=None if legacy else name,
        ),
    )
    location.forget(cwd)
    answered = f"; question {pr.id} answered" if pr is not None else ""
    current = model.checkout(k.id)
    actual = model.canonical(current.project) or current.project
    records = f"; records stay project {named(model, done.project)}" if legacy else ""
    print(
        f"bettermemory: checkout {k.id} is project {named(model, actual)}{records}{answered}{_token_said(ctx, done)}"
    )
    if values:
        print(f"bettermemory: {values}")


def _init_position(
    model: Membership,
    res: Resolution,
    cwd: str,
    existing: ProjectFile | ProjectFileError | None,
    rebind: bool,
    path: Path,
) -> tuple[Checkout | None, bool, str | None]:
    """Place the folder in its checkout, refusing what init cannot; returns the checkout, below-root and binding."""
    from .. import project_file
    from ..membership import GLOBAL, GLOBAL_OUTCOME

    if res.checkout is None and res.outcome != GLOBAL_OUTCOME:
        refuse(f"{_said(res)}; nothing changed")
    k = model.checkout(res.checkout) if res.checkout is not None else None
    # Where the file lies decides what it names (design 2.1, decisions D13
    # and B17), and the model decides it from the folder: at the
    # checkout's root the checkout's project; below it a part of the
    # project enclosing the folder (the caller's project there), the
    # checkout keeping its own; in a plain folder a folder project.
    below = False
    if k is not None:
        where = model.below_root(k, cwd)
        if where is None:
            refuse(
                f"cannot tell where {quoted(cwd)} stands in checkout {k.id} (seen at "
                f"{_where(k)}); nothing changed"
            )
        below = where
    if below and (res.project is None or res.project == GLOBAL):
        refuse(f"{_said(res)}; nothing changed")
    bound = (
        model.file_binding(existing.id)
        if isinstance(existing, project_file.ProjectFile)
        else None
    )
    if below and rebind and bound is not None and bound != res.project:
        # The replaced file names a project off the caller's chain: L7's
        # question, answered in this folder by `join` or `init --new`.
        refuse(
            f"{quoted(str(path))} names {named(model, bound)}, not a part of "
            f"{named(model, res.project)}; that folder is it: bettermemory "
            f"project join {bound}; a part with an id of its own: bettermemory "
            "project init --new; nothing changed"
        )
    return k, below, bound


def _outer_boundary(model: Membership, keeps: str, chain: Sequence[str]) -> str | None:
    """The first boundary on the caller's `chain` outside the chain of the
    project a rebind keeps (`keeps`), which the declaration names as the
    tenant it sits in; None where there is none."""
    own = model.chain_of(keeps)
    return next((c for c in chain if c not in own and model.project(c).boundary), None)


def _init_proposal(
    model: Membership, k: Checkout | None, new: bool, below: bool, cwd: str
) -> Proposal | None:
    """Find the open question ``--new`` answers here; returns it, or None."""
    from ..membership import SUBPROJECT_CONTRADICTION

    pr: Proposal | None = None
    if k is not None and new:
        asked = _open_on(model, k.id)
        if below:
            # Below the root `--new` answers the question about this folder
            # only (L7, E35 g).
            here = [
                x
                for x in asked
                if x.kind == SUBPROJECT_CONTRADICTION
                and os.path.normpath(str(x.evidence.get("dir", "")))
                == os.path.normpath(cwd)
            ]
            pr = here[0] if here else None
        else:
            others = [x for x in asked if x.kind != SUBPROJECT_CONTRADICTION]
            pr = others[0] if others else None
    return pr


def _print_init_plan(
    model: Membership,
    k: Checkout | None,
    *,
    existing: ProjectFile | ProjectFileError | None,
    path: Path,
    names: str,
    display: str,
    cwd: str,
    boundary: bool,
    enclosing: str | None,
    new: bool,
    pr: Proposal | None,
    kept: str | None,
) -> None:
    """Print what ``project init`` is about to write and declare."""
    from ..membership import FOLDER

    verb = "replaces" if existing is not None else "writes"
    shape = f"name {quoted(display)}" + (", a boundary" if boundary else "")
    print(
        f"bettermemory project init {verb} {quoted(str(path))}{names} with a new "
        f"id ({shape})"
    )
    if k is None:
        print(f"  and makes {quoted(cwd)} a folder project")
    elif enclosing is not None and k.kind == FOLDER:
        print(
            f"  and makes {quoted(cwd)} a folder project inside "
            f"{named(model, enclosing)}, "
            f"whose folder {_where(k)} keeps its project"
        )
    elif enclosing is not None:
        print(
            f"  and makes {quoted(cwd)} a sub-project {quoted(display)} of "
            f"{named(model, enclosing)}, in checkout {k.id} at {_where(k)}"
        )
        if new:
            print(
                f"  with an id of its own; checkout {k.id} keeps project "
                f"{named(model, k.project)}"
            )
    elif pr is not None:
        print(f"  and answers question {pr.id} in checkout {k.id}:")
        print(f"  {pr.line}")
        print("  with: a project of its own, with this file's id")
    elif new:
        print(
            f"  and makes checkout {k.id} at {_where(k)} a project of its own; what "
            "was written there goes with it"
        )
        parts = _parts_said(model, k)
        if parts:
            print(parts)
    else:
        print(
            f"  bound to project {named(model, kept or k.project)} of checkout "
            f"{k.id} at {_where(k)}"
        )


def _print_init_done(
    ctx: CliContext,
    model: Membership,
    done: Declared,
    k: Checkout,
    *,
    path: Path,
    written: ProjectFile,
    enclosing: str | None,
    boundary: bool,
    fence: str,
    new: bool,
    pr: Proposal | None,
    lifted: bool,
) -> None:
    """Print what ``project init`` wrote and what it is bound to."""
    from ..membership import FOLDER

    if enclosing is not None:
        kind = "a folder project" if k.kind == FOLDER else "a sub-project"
        print(
            f"bettermemory: wrote {quoted(str(path))} ({written.id}), {kind} "
            f"{named(model, done.project)} of {named(model, enclosing)}"
            + (
                fence
                if boundary
                else ": a session here gets its own and its parents' memories, "
                "never a sibling's"
            )
            + (
                f"; checkout {k.id} keeps project {named(model, k.project)}"
                if new
                else ""
            )
            + "; commit it so every clone and CI runner finds it"
        )
        return
    answered = f"; question {pr.id} answered" if pr is not None else ""
    if lifted:
        fence = ", no longer a boundary"
    print(
        f"bettermemory: wrote {quoted(str(path))} ({written.id}), bound to "
        "project "
        f"{named(model, done.project)}{fence}{answered}{_token_said(ctx, done)}; "
        "commit it so every clone and CI runner finds the project"
    )


def _init(*, new: bool, rebind: bool, name: str | None, boundary: bool) -> None:
    from .. import location, project_file
    from ..handlers.slots import declare
    from ..membership import Declaration

    ctx = context()
    # The resolution first, so the model reads the projects it minted.
    cwd, res = caller(ctx)
    model = open_model(ctx)
    directory = Path(cwd)
    path = directory / project_file.PROJECT_FILE_NAME
    display = name or directory.name or cwd
    existing = project_file.parse(path) if path.exists() else None
    if isinstance(existing, project_file.ProjectFile):
        names = f" (it names {quoted(existing.name)}, {existing.id})"
    elif existing is not None:
        names = f" ({existing.detail})"
    else:
        names = ""
    if rebind and existing is None:
        refuse(
            f"no {quoted(str(path))} to rebind; `bettermemory project init` writes one"
        )
    if existing is not None and not (new or rebind):
        refuse(
            f"{quoted(str(path))} exists{names}; keep this checkout's project: "
            "bettermemory "
            "project init --rebind; a project of its own: bettermemory project init "
            "--new"
        )
    # A replaced file keeps its boundary; `--boundary` sets one anywhere (B9).
    boundary = boundary or (
        isinstance(existing, project_file.ProjectFile) and existing.boundary
    )
    fence = ", a boundary: nothing crosses it" if boundary else ""
    k, below, bound = _init_position(model, res, cwd, existing, rebind, path)
    pr = _init_proposal(model, k, new, below, cwd)
    kept = bound if below and rebind else None
    part = below and pr is None and kept is None
    enclosing = res.project if part else None
    _print_init_plan(
        model,
        k,
        existing=existing,
        path=path,
        names=names,
        display=display,
        cwd=cwd,
        boundary=boundary,
        enclosing=enclosing,
        new=new,
        pr=pr,
        kept=kept,
    )
    keeps = None if part else model.canonical(kept or (k.project if k else None))
    lifted = (
        rebind and not boundary and keeps is not None and model.project(keeps).boundary
    )
    if lifted:
        print(
            f"  and lifts the boundary of {named(model, keeps)}: the fresh file "
            "declares none"
        )
    try:
        written = project_file.write(
            directory, name=display, boundary=boundary, rebind=existing is not None
        )
    except (OSError, ValueError) as exc:
        refuse(f"could not write {quoted(str(path))}: {exc}; nothing changed")
    location.forget(cwd)
    if k is None:
        _, res = _stored(lambda: caller(ctx), "the folder's first sight", written)
        for line in res.lines:
            print(line)
        if res.checkout is None:
            print(
                f"bettermemory: wrote {quoted(str(path))} ({written.id}); the next "
                "session decides"
            )
            return
        # The folder's first sight made it a folder project from this file:
        # the declaration binds the file there, whatever the flags.
        made = res.checkout
        k = _stored(
            lambda: model.checkout(made), "the read of the checkout it made", written
        )
        action = "init"
    else:
        action = "init_new" if new else "init_rebind" if rebind else "init"
    outer: str | None = None
    if rebind and keeps is not None:
        kept_id, chain = keeps, res.chain
        outer = _stored(
            lambda: _outer_boundary(model, kept_id, chain),
            "the read of the boundaries above it",
            written,
        )
    declaration = Declaration(
        action,
        principal(),
        checkout=k.id,
        proposal=pr.id if pr is not None else None,
        target=res.project if below else None,
        file_id=written.id,
        name=display,
        directory=cwd,
        boundary=boundary,
        outer_tenant=outer,
        replaced=(
            existing.id if isinstance(existing, project_file.ProjectFile) else None
        ),
    )
    try:
        done, values = _stored(
            lambda: declare(ctx.store, model, declaration), "the declaration", written
        )
    except ValueError as exc:
        # The model refuses what it cannot place (a folder the checkout the
        # file's first sight made does not hold, ENG-207's round 8), as
        # `_init_position` refuses before the write: here the file is
        # written, and nothing is declared.
        refuse(
            f"{exc}; wrote {quoted(str(path))} ({written.id}) and declared "
            "nothing: the next session decides"
        )
    location.forget(cwd)
    _stored(
        lambda: _print_init_done(
            ctx,
            model,
            done,
            k,
            path=path,
            written=written,
            enclosing=enclosing,
            boundary=boundary,
            fence=fence,
            new=new,
            pr=pr,
            lifted=lifted,
        ),
        "the report of what it declared",
        written,
        declared=True,
    )
    if values:
        print(f"bettermemory: {values}")


__all__ = [
    "add_subparser",
    "caller",
    "checkout_line",
    "context",
    "named",
    "open_model",
    "principal",
    "project_or_refuse",
    "read_model",
    "refuse",
    "run",
]
