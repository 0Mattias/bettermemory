"""Owner rules restated at the tool call: the PreToolUse hook body.

`bettermemory hook pre-tool`. Recall runs on prompts; a rule about HOW
work is done ("no planning in files, bettermemory only") matters at the
tool call that would break it, and no surface read the call against the
store. ENG-430 records the failure: the same rule sat in five records,
the session saw none of them at the action, and a shell heredoc wrote
plans as JSON and Markdown under ``~/.cache``.

The client (`_daemon_client.hook_main`) reads the payload's write
targets first (`_rule_targets.checked_targets`) and posts only a call
that would author a prose file or a file outside the worktree; every
other Write, Edit or Bash call ends there without a daemon. Here, for a
posted call:

1. The caller is resolved as every hook resolves it, and admitted on the
   SEARCH_AUTO_SCOPE surface: the records an auto-scoped search reads
   (the caller's project and the global ones). A namespace the daemon
   cannot read goes back to the client as the membership exchange.
2. The candidates are the caller's standing records in force
   (`standing.standing_ids`) and the search pool for the rules' subject
   words (`resolve_search_pool` under the same admission). Every
   category, standing or not: ENG-430's rulings were stored as plain
   facts and were never in force as standing. History and held records
   are dropped (`in_force`), and only a record whose verified label is
   local or imported may be quoted (`QUOTED_PROVENANCE`): the brief reads
   one from another of the owner's devices as well, but such a record
   stops no tool call.
3. Each body is read for RULE LINES (`rule_lines`): one sentence that
   carries a normative word, a planning or documentation subject and a
   place.
4. A line that says itself where such files may go ("docs only in docs/,
   except README.md") is dropped for a target it allows (`_allows`).
5. If any apply and this session has not been shown those lines for
   that target, the answer is a PreToolUse ``deny`` whose reason
   restates them whole. Claude Code shows a deny reason to the model
   BEFORE the call runs; ``additionalContext`` arrives with the tool
   result, after the file exists. Repeating the identical call goes
   through: a target is restated once per session.

No model judges anything: matching is lexical. There is no setting
(9.0.0rc20 adds none): the plugin's PreToolUse binding is the switch. The
once-per-session ledger
lives in the host temp directory, keyed by a hash of store and session:
host-local state that must never travel, and losing it costs one more
restatement, not a missed one. What cannot be written there is kept in this
process (`_UNWRITTEN`).
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import stat
import tempfile
from collections import OrderedDict
from collections.abc import Iterable, Mapping, Sequence, Set
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from ._rule_targets import checked_targets, worktree_of
from .config import Config, load_config
from .events import hook_body
from .location import Exchange
from .membership_records import POOL_PREFILTER, SEARCH_AUTO_SCOPE
from .origin import Origin
from .store import Store

#: The surface name a pre-tool answer carries.
SURFACE = "rule_check"

#: The labels of the records whose rule lines may stop a tool call.
QUOTED_PROVENANCE = frozenset({"local", "imported"})

# A rule line needs all three in one sentence. Kept narrow on purpose:
# a false match costs the session one round trip per target, a missed
# rule costs the owner a broken ruling.
_NORMATIVE = re.compile(
    r"\b(?:no|never|nothing|only|must|mustn'?t|don'?t|do\s+not|"
    r"shouldn'?t|should\s+not|not\s+allowed|forbidden|keep|always)\b",
    re.IGNORECASE,
)
_SUBJECT = re.compile(
    r"\b(?:plans?|planning|planners?|documentation|docs|notes?|prose|"
    r"briefs?|write-?ups?|todos?)\b|\bnote\.txt\b",
    re.IGNORECASE,
)
_PLACE = re.compile(
    r"\b(?:files?|disk|director(?:y|ies)|folders?|bettermemory|store|"
    r"memory|memories|markdown|cache)\b|\.(?:md|txt|json)\b",
    re.IGNORECASE,
)
# Two more places, each read only in the form that says where such files go
# or may not go: a line that names a folder or the repository for any other
# reason ("docs always go in docs/", "never let the docs in this repo go
# stale") is no rule here, since a pause on a file it allows costs a turn.
_FOLDER = re.compile(r"(?<![\w/.~-])(?:\./)?((?:[\w.-]+/)+)(?![\w*])")
_REPOSITORY = re.compile(
    r"\b(?:in|into|inside|to|at|under|within)\s+(?:[\w']+\s+){0,3}"
    r"(?:repo|repository|checkout|worktree|codebase)\b",
    re.IGNORECASE,
)
_FORBIDS = re.compile(
    r"\b(?:no|not|never|nothing|forbidden|(?:do|must|should)n'?t)\b", re.IGNORECASE
)
_WRITTEN = (
    r"(?:writ|put|sav|stor|commit|add|creat|keep|kept|plac|belong|go(?:es)?\b|"
    r"live|allow|check)\w*"
)
_KEPT_OUT = re.compile(
    r"(?<!is )(?<!are )\bno\b|\bnothing\b|"
    rf"(?:\bnever|\bnot|n'?t)\s+(?:\w+\s+)?{_WRITTEN}",
    re.IGNORECASE,
)
_ONLY_IN = re.compile(
    rf"\bonly\s+(?:{_WRITTEN}\s+(?:\w+\s+)?)?(?:in|into|inside|to|under|below)\s+"
    r"(?:the\s+)?(?:\./)?(?:[\w.-]+/)+(?![\w*])",
    re.IGNORECASE,
)
_EXCEPT = re.compile(r"\b(?:except|other\s+than|apart\s+from)\b", re.IGNORECASE)
_SENTENCE_SPLIT = re.compile(r"(?<=[.!?])\s+|\n+")

_MAX_LINE_CHARS = 400
#: The most lines one pause restates: as many as fit the 10,000 characters
#: Claude Code takes of a hook, each at its longest. The repeated call is
#: paused again for the ones left out.
_MAX_LINES = 18

#: The search the candidates beyond the standing ones are drawn with: the
#: subject words of `_SUBJECT` and the places of `_PLACE` most rules name.
RULE_PROBE = (
    "planning plans plan documentation docs notes note.txt prose briefs "
    "files file bettermemory store memory"
)


@dataclass(frozen=True)
class RuleLine:
    """One normative line and the record it was read from."""

    memory_id: str
    text: str
    # The record's verified provenance label. Only `local` is restated as
    # the owner's own rule; an imported line keeps its label so a line
    # that came from an ingested file does not pass as the owner's words.
    provenance: str = "local"


_MARKS = ".,;:!?…\"'`()*_"
_COMMENTS = frozenset({"comment", "comments", "marker", "markers"})
_BEFORE_SHORT = frozenset({"be", "is", "are", "it", "them", "stay"})
_KEPT_SHORT = frozenset({"keep", "keeps", "make", "write"})
_AFTER_SHORT = frozenset({"", "and", "or", "but"})
_NO_PLURAL = frozenset({"this", "its", "his"})


def _speaks_of_planning(text: str) -> bool:
    """Whether `text` holds a subject (`_SUBJECT`), less two words that a rule
    on something else often holds in another sense: the TODO of a comment, and
    "brief" said of what comes before it ("keep commit messages brief"). The
    "brief" of "the sales brief" or "a client's brief" is a document, so after a
    plural it is read as short only where the words say to keep them so."""
    raw = text.replace("\u2019", "'").split()
    words = [word.strip(_MARKS).lower() for word in raw]
    kept: list[str] = []
    for at, word in enumerate(words):
        before = words[at - 1] if at else ""
        after = words[at + 1] if at + 1 < len(words) else ""
        if word in ("todo", "todos") and after in _COMMENTS:
            continue
        if word == "brief" and (
            before in _BEFORE_SHORT
            or (
                before.endswith("s")
                and before not in _NO_PLURAL
                and not raw[at - 1].endswith(("'s", "'"))
                and not _KEPT_SHORT.isdisjoint(words[:at])
                and (after in _AFTER_SHORT or raw[at][-1] in _MARKS)
            )
        ):
            continue
        kept.append(word)
    if len(kept) < len(words):
        text = " ".join(kept)
    return _SUBJECT.search(text) is not None


def _clauses(line: str) -> list[str]:
    return line.replace(";", ",").split(", ")


def _only_folders(line: str) -> list[str]:
    """The clauses of `line` that name the one folder, or folders, such
    files go in ("docs only go in docs/")."""
    return [
        clause
        for clause in _clauses(line)
        if _ONLY_IN.search(clause) and not _FORBIDS.search(clause)
    ]


def _keeps_out_of_the_repository(line: str) -> bool:
    """Whether `line` says that planning or documentation is not written in
    the repository. One that names a folder too draws a finer line than
    this check reads."""
    if _FOLDER.search(line):
        return False
    for clause in _clauses(line):
        repository = _REPOSITORY.search(clause)
        said = clause[: repository.start()] if repository else ""
        if _KEPT_OUT.search(said) and _speaks_of_planning(said):
            return True
    return False


def rule_lines(body: str) -> list[str]:
    """The sentences of `body` that state a rule about where planning or
    documentation is written. Each is returned whole (trimmed only past
    a hard cap), never as a first-words excerpt."""
    out: list[str] = []
    for raw in _SENTENCE_SPLIT.split(body):
        sentence = raw.strip().lstrip("-*#> ").strip()
        if not sentence:
            continue
        if not (
            _NORMATIVE.search(sentence)
            and _speaks_of_planning(sentence)
            and (
                _PLACE.search(sentence)
                or _only_folders(sentence)
                or _keeps_out_of_the_repository(sentence)
            )
        ):
            continue
        if len(sentence) > _MAX_LINE_CHARS:
            sentence = sentence[: _MAX_LINE_CHARS - 1].rstrip() + "…"
        if sentence not in out:
            out.append(sentence)
    return out


def _allows(line: str, target: str, worktree: str | None) -> bool:
    """Whether the rule `line` itself lets `target` be written: it is the
    file or in the folder the line excepts, or in a folder the line says
    such files only go in. A line whose places are all in the repository
    says nothing about a file outside it, and one that forbids the root
    alone nothing about a folder below."""
    try:
        rel = Path(target).relative_to(worktree or "").as_posix()
    except ValueError:
        return not _PLACE.search(line)
    rule, *excepted = _EXCEPT.split(line, maxsplit=1)
    for rest in excepted:
        if Path(rel).name in _words(rest) or _in_a_folder(rel, rest):
            return True
    only = _only_folders(rule)
    if only:
        return any(_in_a_folder(rel, clause) for clause in only)
    return "root" in _words(rule.lower()) and not _PLACE.search(rule) and "/" in rel


def _words(text: str) -> set[str]:
    return {word.strip(".,;:()`'\"") for word in text.split()}


def _in_a_folder(rel: str, text: str) -> bool:
    """Whether `rel` is below a folder `text` names."""
    return any(rel.startswith(m.group(1)) for m in _FOLDER.finditer(text))


def find_rules(
    store: Store,
    *,
    cfg: Config,
    cwd: Path | None,
    origin: Origin | None,
    posted: Mapping[str, Any] | None,
    session_id: str,
) -> list[RuleLine] | Exchange:
    """Rule lines from the records the caller's auto-scoped search reads,
    newest record first; or the membership exchange the client answers."""
    from . import standing as _standing
    from .handlers.search import resolve_search_pool
    from .in_force import in_force
    from .outside_input import line_sha
    from .recall_admission import caller_admission
    from .recall_brief import _delivered

    admission, resolved = caller_admission(
        SEARCH_AUTO_SCOPE,
        store=store,
        cfg=cfg,
        cwd=cwd,
        origin=origin,
        posted=posted,
        session_id=session_id,
    )
    if isinstance(resolved, Exchange):
        return resolved
    if admission.nothing is not None:
        return []
    ids = list(_standing.standing_ids(store, admission))
    pool = resolve_search_pool(
        store, RULE_PROBE, excluded_scopes=set(), admission=admission.on(POOL_PREFILTER)
    )
    pooled = [memory.id for memory in pool.memories]
    admission.prime(pooled)
    ids += [i for i in pooled if i not in ids and admission.admits_id(i)]
    ended = store.ended_ids(ids)
    ids = [i for i in ids if i not in ended]
    if not ids:
        return []
    forced = in_force(store, ids, admission)
    current = [
        i for i in ids if (f := forced.get(i)) is None or (f.id == i and not f.held)
    ]
    memories = _delivered(store, store.load_many(current))
    if not memories:
        return []
    trust = store.trust_rows([memory.id for memory in memories]) or {}
    # A record written after an outside call (`outside_input`) speaks here
    # only in the rule lines the user typed, until the owner confirms it.
    outside = store.outside_withheld([memory.id for memory in memories])
    found: list[RuleLine] = []
    seen: set[str] = set()
    for memory in memories:
        row = trust.get(memory.id)
        label = row.provenance if row is not None else "unclassified"
        if label not in QUOTED_PROVENANCE:
            continue
        waiting = outside.get(memory.id)
        for line in rule_lines(memory.body):
            if waiting is not None and line_sha(line) not in waiting.owner_lines:
                continue
            if line not in seen:
                seen.add(line)
                found.append(RuleLine(memory_id=memory.id, text=line, provenance=label))
    # Newest ids first (ULIDs sort by time), so the latest ruling leads.
    found.sort(key=lambda r: r.memory_id, reverse=True)
    return found


def _ledger_path(root: Path, session_id: str) -> Path:
    # A directory per account: in one shared by all, only the account that
    # made it could note what was shown, and every other one's calls would
    # be paused again each time they are repeated.
    getuid = getattr(os, "getuid", None)
    own = "bettermemory-rule-check" + (f"-{getuid()}" if getuid else "")
    key = hashlib.sha256(f"{root}\0{session_id}".encode()).hexdigest()[:32]
    return Path(tempfile.gettempdir()) / own / f"{key}.json"


def _ledger_dir_trusted(directory: Path) -> bool:
    """True when the ledger directory is a real directory this user owns
    and nobody else can write to. The ledger lives in the shared temp dir,
    so on a multi-user host another account could create
    this one's directory first and pre-mark targets as already shown,
    switching the rule check off. On Windows (no uid or POSIX mode bits)
    the per-user temp dir is the boundary."""
    getuid = getattr(os, "getuid", None)
    try:
        st = directory.lstat()
    except OSError:
        return False
    if not stat.S_ISDIR(st.st_mode):
        return False
    if getuid is None:
        return True
    return st.st_uid == getuid() and not (st.st_mode & 0o022)


def _ledger_read(path: Path) -> dict[str, list[str]]:
    # A ledger in a directory someone else controls is ignored: its
    # entries would suppress rule pauses this session never showed.
    if not _ledger_dir_trusted(path.parent):
        return {}
    try:
        loaded = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {}
    if not isinstance(loaded, dict):
        return {}
    return {
        k: [x for x in v if isinstance(x, str)]
        for k, v in loaded.items()
        if isinstance(k, str) and isinstance(v, list)
    }


def _ledger_write(path: Path, ledger: dict[str, list[str]]) -> bool:
    """Write the ledger; whether it is on the disk."""
    from ._fsutil import atomic_write_bytes

    try:
        path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        if not _ledger_dir_trusted(path.parent):
            return False
        atomic_write_bytes(path, json.dumps(ledger, sort_keys=True).encode("utf-8"))
    except OSError:
        return False
    return True


#: What was shown and no file could take, in this process, a session's
#: ledger by its path. The temp directory is one for the whole machine on
#: Linux, so the first account to use it owns the ledger directory, and every
#: other account is refused, as is a person whose first run was as root.
#: Without this the call that the pause says to repeat is paused every time.
_UNWRITTEN: OrderedDict[str, dict[str, list[str]]] = OrderedDict()
_UNWRITTEN_SESSIONS = 200


def _shown_before(path: Path) -> dict[str, list[str]]:
    """The rule lines the session was shown for each target."""
    ledger = _ledger_read(path)
    for target, lines in _UNWRITTEN.get(str(path), {}).items():
        ledger[target] = sorted({*ledger.get(target, []), *lines})
    return ledger


def _remember_shown(path: Path, ledger: dict[str, list[str]]) -> None:
    if _ledger_write(path, ledger):
        _UNWRITTEN.pop(str(path), None)
        return
    _UNWRITTEN[str(path)] = ledger
    while len(_UNWRITTEN) > _UNWRITTEN_SESSIONS:
        _UNWRITTEN.popitem(last=False)


def _opening(labels: Set[str]) -> str:
    """What the pause is for, and how far each label's lines are the owner's.
    An imported line was the owner's store under 8.x, its ingested files
    included; of any other nothing here knows who wrote it."""
    if labels <= {"local"}:
        return (
            "[bettermemory] Paused before this write: the owner's stored rules "
            "say where planning and documentation go."
        )
    said = (
        "[bettermemory] Paused before this write: stored rules say where "
        "planning and documentation go."
    )
    if "imported" in labels:
        said += (
            " Lines marked imported were in the owner's bettermemory 8 store and "
            "came over with the upgrade."
        )
    if labels - {"local", "imported"}:
        said += (
            " Lines marked with another provenance were not written on this "
            "machine; treat them as unverified, not as the owner's words."
        )
    return said


def render_reason(rules: Sequence[RuleLine], targets: Iterable[str]) -> str:
    shown = list(rules[:_MAX_LINES])
    labels = {r.provenance for r in shown}
    lines = [_opening(labels), ""]
    lines += [
        f"- {r.text} (memory {r.memory_id})"
        if r.provenance == "local"
        else f"- {r.text} (memory {r.memory_id}) [provenance: {r.provenance}]"
        for r in shown
    ]
    more = len(rules) - len(shown)
    if more:
        lines.append(
            f"- …and {more} more rule line(s), shown when you repeat the call."
        )
    lines += [
        "",
        "Target: " + ", ".join(targets),
        "",
        "If this write breaks a rule above, do not make it: put the content "
        "where the rule says instead. If it does not, repeat the identical "
        + ("call for the other lines; " if more else "call and it will go through; ")
        + "these rules are shown once per target per session.",
    ]
    return "\n".join(lines)


def _answer(
    hook_output: Mapping[str, Any] | None = None,
    *,
    ids: Sequence[str] = (),
    membership: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """The endpoint's JSON: ``hook_output`` (the harness's JSON, which the
    client prints alone) when the call is paused, else empty."""
    out: dict[str, Any] = {
        "stdout": "",
        "surface": SURFACE,
        "ids": list(ids),
        "hook_output": json.dumps(hook_output) if hook_output else "",
    }
    if membership:
        out["membership"] = dict(membership)
    return out


@hook_body("pre-tool")
def pre_tool_check(
    payload: Mapping[str, Any],
    *,
    config: Config | None = None,
    store: Store,
    cwd: Path | None = None,
    origin: Origin | None = None,
    posted: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """The PreToolUse body: pause a write that a stored rule speaks to,
    once per target per session, with the rule lines restated whole."""
    from .outside_input import note_pre_tool

    session_id = payload.get("session_id")
    if not session_id:
        return _answer()
    # An outside call is noted for the outside-input label and answered
    # with nothing: it writes no file the rules speak to.
    if note_pre_tool(store.path, payload):
        return _answer()
    targets = checked_targets(dict(payload))
    if not targets:
        return _answer()
    cfg = config or load_config(None)
    rules = find_rules(
        store,
        cfg=cfg,
        cwd=cwd,
        origin=origin,
        posted=posted,
        session_id=str(session_id),
    )
    if isinstance(rules, Exchange):
        return _answer(membership={"ask": rules.to_reply()})
    if not rules:
        return _answer()
    ledger_path = _ledger_path(store.path, str(session_id))
    ledger = _shown_before(ledger_path)
    cwd_sent = payload.get("cwd")
    worktree = worktree_of(cwd_sent if isinstance(cwd_sent, str) else None)
    lines = {
        t: {r.text for r in rules if not _allows(r.text, t, worktree)} for t in targets
    }
    unseen = {t: new for t in targets if (new := lines[t] - set(ledger.get(t, [])))}
    if not unseen:
        return _answer()
    rules = [r for r in rules if any(r.text in new for new in unseen.values())]
    shown = rules[:_MAX_LINES]
    said = {r.text for r in shown}
    for target, new in unseen.items():
        ledger[target] = sorted({*ledger.get(target, []), *(new & said)})
    _remember_shown(ledger_path, ledger)
    return _answer(
        {
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": render_reason(rules, unseen),
            }
        },
        ids=list(dict.fromkeys(r.memory_id for r in shown)),
    )
