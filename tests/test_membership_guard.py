"""The guard on membership decisions (design 8.2): every site that decides
whether a record reaches a caller decides through `membership.admitted`.

The guard reads the source of every module under src/bettermemory and
src/bettermemory/handlers. It fails when a membership site of
design 8.2 does not import `admitted` from membership or `Admission` from
admission. Unit RS-F7 adds two (P12): a global record's named projects
are read in membership.py and admission.py alone, and the walk over a
record's ``supersedes`` and ``extends`` links is `in_force`'s alone.
A site that takes its Admission from another module's decision names
that import in `_SITE_IMPORTS` (hook.py's Stop reads
`recall.caller_admission`) and the guard accepts it there.
"""

from __future__ import annotations

import ast
from pathlib import Path

import pytest

_SRC = Path(__file__).resolve().parents[1] / "src" / "bettermemory"

#: The membership sites of design 8.2. Each imports `membership.admitted`
#: or the `admission.Admission` that caches its answers, except where
#: `_SITE_IMPORTS` names the import that carries the site's decision.
_SITES = (
    "recall.py",
    "brief_select.py",
    "search.py",
    "handlers/search.py",
    "hook.py",
    "review.py",
    "handlers/write_settle.py",
    "audit.py",
    "_response.py",
    "handlers/show.py",
)


#: A site whose `Admission` arrives through another module's resolver.
#: `hook.py`'s Stop ranks its probe and settles interrupted turns on the
#: caller's admission, which it takes from `recall.caller_admission` since
#: the probe and the settlement moved out of `hook` into `recall_settle`
#: (the recall/hook import cycle, open-list item 16); that import is the
#: site's evidence.
_SITE_IMPORTS: dict[str, frozenset[tuple[str, str]]] = {
    "hook.py": frozenset({("recall", "caller_admission")}),
    "recall.py": frozenset({("recall_admission", "admission_for")}),
}


def _modules() -> list[Path]:
    return sorted([*_SRC.glob("*.py"), *(_SRC / "handlers").glob("*.py")])


def _name(path: Path) -> str:
    return path.relative_to(_SRC).as_posix()


def _called(node: ast.Call) -> str | None:
    func = node.func
    if isinstance(func, ast.Name):
        return func.id
    if isinstance(func, ast.Attribute):
        return func.attr
    return None


def _imports(module: str) -> set[tuple[str, str]]:
    """``(module the import names, name)`` for every ``from`` import of
    `module`, at any depth (a local or a TYPE_CHECKING import counts)."""
    tree = ast.parse((_SRC / module).read_text(encoding="utf-8"))
    out: set[tuple[str, str]] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.ImportFrom) and node.module:
            for alias in node.names:
                out.add((node.module.rsplit(".", 1)[-1], alias.name))
    return out


@pytest.mark.parametrize("module", _SITES)
def test_every_membership_site_decides_through_admitted(module: str) -> None:
    """Each site of design 8.2 imports `membership.admitted` or the
    `admission.Admission` that caches its answers, or the resolver
    `_SITE_IMPORTS` names for it."""
    found = _imports(module)
    accepted = {("membership", "admitted"), ("admission", "Admission")}
    accepted |= _SITE_IMPORTS.get(module, frozenset())
    assert found & accepted, (
        f"{module} decides membership through none of {sorted(accepted)}"
    )


def test_the_store_readers_take_the_home() -> None:
    """The store's admission readers join the ``homes`` table and never
    read the origin columns to decide."""
    tree = ast.parse((_SRC / "store.py").read_text(encoding="utf-8"))
    readers = {
        "brief_rows",
        "scope_counts",
        "category_rows",
        "document_frequencies",
        "_read_doc_freq_inputs",
    }
    seen: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.FunctionDef) and node.name in readers:
            seen.add(node.name)
            text = ast.unparse(node)
            assert "origin_repo" not in text, node.name
            assert "origin_worktree" not in text, node.name
    assert seen == readers


def _callers(name: str) -> set[str]:
    """The modules that call `name` (a function or a method), anywhere."""
    out: set[str] = set()
    for path in _modules():
        tree = ast.parse(path.read_text(encoding="utf-8"))
        if any(
            isinstance(node, ast.Call) and _called(node) == name
            for node in ast.walk(tree)
        ):
            out.add(_name(path))
    return out


def test_a_global_records_named_projects_are_read_in_one_place() -> None:
    """RS-F7 part 2: which projects a global record's scopes name is
    `Membership.named`'s answer, read by the homes reader, the request's
    admission and whose slot a ``key:`` is (handlers/slots.py), which
    admits nothing."""
    assert _callers("named") == {
        "membership.py",
        "admission.py",
        "handlers/slots.py",
    }


def test_what_is_in_force_is_decided_in_one_place() -> None:
    """RS-F7 part 3: the walk over inbound ``supersedes`` and ``extends``
    links is `in_force`'s, and the surfaces that deliver (the brief and
    the prompt recall, in recall.py; the rule lines restated at the tool
    call, in rule_check.py, ENG-430) and the standing set (standing.py,
    part 1: a superseded record stands no more) call it, as does the
    settlement of a write, which disputes nothing already replaced, and
    the write itself, for the records it can repeat
    (handlers/write_matches.py), a rule read against the ones in force about
    the same thing (handlers/standing_review.py), the doors that could give a ``key:`` slot a
    second holder (handlers/slots.py), a removal, which names the memories
    whose mark of a changed value went with it (handlers/uncovered.py), and the
    newest change that search and show name (_response_objections.py)."""
    assert _callers("inbound_links") == {"in_force.py"}
    assert _callers("in_force") == {
        "_response_objections.py",
        "brief_select.py",
        "handlers/slots.py",
        "handlers/standing_review.py",
        "handlers/uncovered.py",
        "handlers/write_matches.py",
        "handlers/write_settle.py",
        "recall.py",
        "rule_check.py",
        "standing.py",
    }
    assert ("in_force", "in_force") in _imports("recall.py")
    assert ("in_force", "in_force") in _imports("rule_check.py")
