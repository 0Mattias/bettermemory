"""Fixtures: the scope-mismatch detectors (``scope_match_detect_posix.jsonl``,
``scope_match_detect_unicode.jsonl``).

The native build reads them in
``native/crates/bettermemory-core/src/scope_match/detect.rs``. This pins
it to `scope_match`'s `_project_name_matches`, `_project_root_matches`,
`detect_scope_mismatch`, `collect_project_scopes`, `collect_project_roots`
and `project_scopes_and_roots`.

The world is `gen_scope_match`'s (its helpers are imported): ``$HOME`` is
the row's ``home`` (removed when null, the running user's password entry
unknown), and `_home_ignores_case` is a table answering True for the
paths of the row's ``folds``; every path it is asked is logged in
``probes``, sorted (the passes iterate the declared scopes as a set, in
the hash seed's order). Both files fold separators by ``os.sep`` and
``os.altsep`` and read the home through the host's ``Path``, so both are
POSIX only; the second, whose bodies run past ASCII (IGNORECASE's folds,
`str.isalnum` and `\\s` past ASCII), is gated on the Unicode data too.

A report is ``{"matches": [[kind, evidence, suggested_scope], ...],
"suggested": [...]}`` (the suggested scopes sorted); a raise is
``{"raise": class name}``. Sets (``declared``, ``scopes``) are listed in
the case's order and passed as sets; ``roots`` is a dict's items. A line
is one of:

- ``{"f": "detect", "body", "declared", "scopes", "roots", "home",
  "folds", "r", "probes"}``: `detect_scope_mismatch`;
- ``{"f": "names", ..., "found", "suggested_in", ...}``:
  `_project_name_matches` with ``found`` (entries) and ``suggested_in``
  (the set) as its ``found`` pair; ``r`` the pair afterwards, as a
  report;
- ``{"f": "rootpass", ...}``: `_project_root_matches` likewise, without
  ``scopes``;
- ``{"f": "collect", "records", "home", "folds", "r", "probes"}``:
  `collect_project_scopes` (``r.scopes``, sorted) and
  `collect_project_roots` (``r.roots``, the dict's items) of the records,
  each ``[scopes]`` (no origin), ``[scopes, null]`` (no cwd) or
  ``[scopes, cwd]``;
- ``{"f": "store", "groups", "records", "mark", "calls", "home",
  "folds", "r", "log", "probes"}``: `project_scopes_and_roots` called
  ``calls`` times on one recording store (`_Store`), each answer
  ``{"scopes", "roots"}`` or a raise, and the store's calls in order;
- ``{"f": "sweep", "seed", "count", "sha256"}``: the draws of `_sweep`
  through `detect_scope_mismatch`, by count and digest.

A text holding a surrogate or two backslashes in a row is
``{"cps": [...]}``; another of 1,000 code points or more is ``{"runs":
[[piece, count], ...]}``, each piece repeated count times, in order
(`_runs`), so the rows of names past the engine's arena stay short.
"""

from __future__ import annotations

import hashlib
import json
from collections.abc import Callable
from types import SimpleNamespace
from typing import Any

from bettermemory import scope_match as sm

from ._common import jsonl
from .gen_scope_match import HOME, _call, _h, _Rng
from .gen_scope_match import _s as _plain

H = HOME
Case = tuple[str, list[str], list[str], list[tuple[str, str]], str | None, list[str]]

#: The length from which a plain text is written as runs.
RUNS_FROM = 1000
#: The fewest code points a repeated unit covers to stand as one run.
RUN_LEAST = 16


def _runs(text: str) -> list[list[Any]]:
    """`text` as ``[[piece, count], ...]``: at each place the unit of one
    to four code points that, repeated, covers the most there, when it
    covers `RUN_LEAST` or more; the code points between, one piece each."""
    out: list[list[Any]] = []
    lit = ""
    i = 0
    while i < len(text):
        unit, count = 1, 1
        for u in range(1, 5):
            if i + u > len(text):
                break
            k = 1
            while text.startswith(text[i : i + u], i + k * u):
                k += 1
            if k * u > unit * count:
                unit, count = u, k
        if unit * count >= RUN_LEAST:
            if lit:
                out.append([lit, 1])
                lit = ""
            out.append([text[i : i + unit], count])
            i += unit * count
        else:
            lit += text[i]
            i += 1
    if lit:
        out.append([lit, 1])
    return out


def _s(text: str) -> Any:
    plain = _plain(text)
    if isinstance(plain, str) and len(text) >= RUNS_FROM:
        return {"runs": _runs(text)}
    return plain


def _texts(items: list[str]) -> list[Any]:
    return [_s(t) for t in items]


def _pairs(items: list[tuple[str, str]]) -> list[Any]:
    return [[_s(a), _s(b)] for a, b in items]


def _entries(matches: Any) -> list[Any]:
    return [[m.kind, _s(m.evidence), _s(m.suggested_scope)] for m in matches]


def _report(rep: Any) -> Any:
    if isinstance(rep, dict):
        return rep
    return {
        "matches": _entries(rep.matches),
        "suggested": _texts(list(rep.suggested_scopes)),
    }


def _row(
    f: str, home: str | None, folds: list[str], fn: Callable[[], Any]
) -> dict[str, Any]:
    got, probes = _call(home, folds, fn)
    return {
        "f": f,
        "home": _h(home),
        "folds": _texts(folds),
        "r": _report(got),
        "probes": _texts(sorted(probes)),
    }


def _detect_row(case: Case) -> dict[str, Any]:
    body, declared, scopes, roots, home, folds = case
    row = _row(
        "detect",
        home,
        folds,
        lambda: sm.detect_scope_mismatch(
            body=body,
            declared_scopes=list(declared),
            project_scopes=set(scopes),
            project_roots=dict(roots),
        ),
    )
    return {
        **row,
        "body": _s(body),
        "declared": _texts(declared),
        "scopes": _texts(scopes),
        "roots": _pairs(roots),
    }


def _pass_row(
    f: str,
    case: Case,
    found: list[tuple[str, str, str]],
    suggested_in: list[str],
) -> dict[str, Any]:
    body, declared, scopes, roots, home, folds = case

    def run() -> Any:
        pair = (
            [
                sm.ScopeMismatchEntry(kind=k, evidence=e, suggested_scope=s)
                for k, e, s in found
            ],
            set(suggested_in),
        )
        if f == "names":
            matches, suggested = sm._project_name_matches(
                body, set(declared), set(scopes), dict(roots), pair
            )
        else:
            matches, suggested = sm._project_root_matches(
                body, set(declared), dict(roots), pair
            )
        return sm.ScopeMismatchReport(
            matches=tuple(matches), suggested_scopes=tuple(sorted(suggested))
        )

    row = _row(f, home, folds, run)
    row.update(
        body=_s(body),
        declared=_texts(declared),
        roots=_pairs(roots),
        found=[[k, _s(e), _s(s)] for k, e, s in found],
        suggested_in=_texts(suggested_in),
    )
    if f == "names":
        row["scopes"] = _texts(scopes)
    return row


# -- the records and the store ------------------------------------------------


def _records(records: list[list[Any]]) -> list[Any]:
    """The fields the collectors read: ``scopes`` and ``origin.cwd``."""
    out = []
    for rec in records:
        origin = None if len(rec) == 1 else SimpleNamespace(cwd=rec[1])
        out.append(SimpleNamespace(scopes=list(rec[0]), origin=origin))
    return out


def _records_out(records: list[list[Any]]) -> list[Any]:
    return [
        [_texts(rec[0])]
        if len(rec) == 1
        else [_texts(rec[0]), None if rec[1] is None else _s(rec[1])]
        for rec in records
    ]


def _answer(got: Any) -> Any:
    scopes, roots = got
    return {"scopes": _texts(sorted(scopes)), "roots": _pairs(list(roots.items()))}


def _collect_row(
    records: list[list[Any]], home: str | None, folds: list[str]
) -> dict[str, Any]:
    def run() -> Any:
        memories = _records(records)
        scopes = _texts(sorted(sm.collect_project_scopes(memories)))
        try:
            roots: Any = _pairs(list(sm.collect_project_roots(memories).items()))
        except Exception as exc:  # noqa: BLE001 - the class is the answer
            roots = {"raise": type(exc).__name__}
        return {"scopes": scopes, "roots": roots}

    got, probes = _call(home, folds, run)
    return {
        "f": "collect",
        "records": _records_out(records),
        "home": _h(home),
        "folds": _texts(folds),
        "r": got,
        "probes": _texts(sorted(probes)),
    }


class _Store:
    """A store as `project_scopes_and_roots` reads it, logging each call:
    `digest_memo` keeps every answer but None while ``mark`` holds (the
    digest is current), and keeps none without it, as `Store.digest_memo`
    does."""

    def __init__(self, groups: Any, records: list[list[Any]], mark: bool) -> None:
        self.groups = groups
        self.records = records
        self.mark = mark
        self.held: dict[Any, Any] = {}
        self.log: list[str] = []

    def digest_scope_groups(self) -> Any:
        self.log.append("groups")
        if self.groups is None:
            return None
        return [(list(s), c, n) for s, c, n in self.groups]

    def digest_memo(self, key: Any, compute: Callable[[], Any]) -> Any:
        self.log.append("memo " + "|".join(key))
        if not self.mark:
            return compute()
        if key in self.held:
            return self.held[key]
        answer = compute()
        if answer is not None:
            self.held[key] = answer
        return answer

    def load_all(self) -> list[SimpleNamespace]:
        self.log.append("load_all")
        return _records(self.records)


def _store_row(
    groups: Any,
    records: list[list[Any]],
    mark: bool,
    calls: int,
    home: str | None,
    folds: list[str],
) -> dict[str, Any]:
    store = _Store(groups, records, mark)

    def run() -> Any:
        out = []
        for _ in range(calls):
            try:
                out.append(_answer(sm.project_scopes_and_roots(store)))
            except Exception as exc:  # noqa: BLE001 - the class is the answer
                out.append({"raise": type(exc).__name__})
        return out

    got, probes = _call(home, folds, run)
    return {
        "f": "store",
        "groups": None
        if groups is None
        else [[_texts(s), _s(c), n] for s, c, n in groups],
        "records": _records_out(records),
        "mark": mark,
        "calls": calls,
        "home": _h(home),
        "folds": _texts(folds),
        "r": got,
        "log": store.log,
        "probes": _texts(sorted(probes)),
    }


# -- the cases ----------------------------------------------------------------

P = "projects:"
FOO = P + "foo"
DP = P + "data-pipeline"
FIVE = [P + n for n in ("aaa", "bbb", "ccc", "ddd", "eee", "fff")]
FIVE_BODY = "aaa bbb ccc ddd eee fff and /w/r/x"
LONG = "x" * 40 + " foo " + "y" * 40
# Names past the engine's arena (about 4,084 code points): the reference
# builds any pattern, so the port walks the name's items. One of `a`, one
# of `ab-` repeated, cited upper-cased with `_` for each `-` and a `.`
# before a space after it.
NAME_4085 = "a" * 4085
NAME_10000 = "ab-" * 3333 + "a"
CITED_10000 = NAME_10000.upper().replace("-", "_")

DETECT: list[Case] = [
    # An empty body: the empty report before anything is read.
    ("", [FOO], [FOO], [(FOO, "/w/foo")], None, []),
    ("", [], [P + "bar"], [(P + "bar", "/w/bar")], H, [H]),
    # An unknown home raises only where a leaf reads it: a declared scope's
    # root (its alias, in the spans) or a root not cited as it is stored.
    ("x", [], [], [], None, []),
    ("see foo here", [], [FOO], [], None, []),
    ("see /w/foo here", [], [], [(FOO, "/w/foo")], None, []),
    ("see nothing", [], [], [(FOO, "/w/foo")], None, []),
    ("see nothing", [FOO], [], [(FOO, "/w/foo")], None, []),
    ("see foo", [FOO], [FOO, P + "bar"], [(FOO, "/w/foo")], None, []),
    # The name: after the first `:`, three code points or more, not in the
    # stoplist after `str.lower`.
    ("ab ab", [], [P + "ab"], [], H, []),
    ("abc ab", [], [P + "ab", P + "abc"], [], H, []),
    ("prefers terse inline docs", [], [P + "docs"], [], H, []),
    ("see DOCS and Docs", [], [P + "DOCS", P + "Docs"], [], H, []),
    ("see docss", [], [P + "docss", P + "doc", P + "tests", P + "src"], [], H, []),
    ("foo and bar", [], ["foo", P, "tools:foo", "x:bar"], [], H, []),
    ("see foo:bar now", [], [P + "foo:bar"], [], H, []),
    ("projects:foo is cited", [], [FOO], [], H, []),
    # `-` in the name matches `-`, `_` and `.`.
    ("the data_pipeline job", [], [DP], [], H, []),
    ("the data.pipeline job", [], [DP], [], H, []),
    ("the DATA-PIPELINE job", [], [DP], [], H, []),
    ("the datapipeline and data pipeline", [], [DP], [], H, []),
    ("see a--b and a-_b", [], [P + "a--b"], [], H, []),
    ("see foo-", [], [P + "foo-"], [], H, []),
    # Escaped: every other character of the name is literal.
    ("x+y and xxy", [], [P + "x+y"], [], H, []),
    ("see a.c and abc", [], [P + "a.c"], [], H, []),
    ("see a b and a#b~c&d", [], [P + "a b", P + "a#b~c&d"], [], H, []),
    # The lookbehind: an alphanumeric, `_`, `.` or `-` before refuses.
    ("xfoo _foo .foo -foo 9foo Xfoo", [], [FOO], [], H, []),
    ("/foo", [], [FOO], [], H, []),
    ("(foo)", [], [FOO], [], H, []),
    ("~foo", [], [FOO], [], H, []),
    ("xfoo then foo", [], [FOO], [], H, []),
    # The lookahead: an alphanumeric, `_` or `-` after refuses, and a `.`
    # before a code point that is not whitespace.
    ("foox foo_ foo- foo9", [], [FOO], [], H, []),
    ("ends foo.", [], [FOO], [], H, []),
    ("ends foo. next", [], [FOO], [], H, []),
    ("see foo.bar", [], [FOO], [], H, []),
    ("see foo..", [], [FOO], [], H, []),
    ("see foo.\nnext", [], [FOO], [], H, []),
    ("see foo.\x1cnext", [], [FOO], [], H, []),
    ("see foo/x and foo: and foo,", [], [FOO], [], H, []),
    ("see FOO now", [], [FOO], [], H, []),
    # A candidate inside a declared root's span is skipped; a later one
    # outside is the match.
    (
        "/w/foo/child/x and then foo",
        [P + "child"],
        [FOO, P + "child"],
        [(P + "child", "/w/foo/child")],
        H,
        [],
    ),
    (
        "/w/foo/child/x only",
        [P + "child"],
        [FOO, P + "child"],
        [(P + "child", "/w/foo/child")],
        H,
        [],
    ),
    # A root that does not start with `/` (`origin.cwd` admits one): a
    # span starting where the candidate starts holds it.
    ("foo/c", [P + "c"], [FOO], [(P + "c", "foo/c")], H, []),
    ("foo/c and foo", [P + "c"], [FOO], [(P + "c", "foo/c")], H, []),
    ("foo/x/y", [P + "c"], [FOO], [(P + "c", "foo/x")], H, []),
    # A name holding `:` overlaps itself; `finditer` resumes at a
    # candidate's end, so the overlapping one outside the span is never
    # seen.
    ("/r/a:a:a x", [P + "c"], [P + "a:a"], [(P + "c", "/r/a:a")], H, []),
    ("see /w/foo", [P + "c"], [FOO], [(P + "c", "/w/foo")], H, []),
    ("see /w/fo", [P + "c"], [FOO], [(P + "c", "/w/fo")], H, []),
    ("~/foo/x and foo", [P + "c"], [FOO], [(P + "c", H + "/foo")], H, []),
    ("~/foo/x only", [P + "c"], [FOO], [(P + "c", H + "/foo")], H, []),
    # The span of a re-cased citation counts only where the root's volume
    # folds case.
    ("/W/FOO/child/x", [P + "child"], [FOO], [(P + "child", "/w/foo/child")], H, []),
    (
        "/W/FOO/child/x",
        [P + "child"],
        [FOO],
        [(P + "child", "/w/foo/child")],
        H,
        ["/w/foo/child"],
    ),
    # The cap: five matches, the names in sorted order; pass 2 not run.
    (FIVE_BODY, [], FIVE[::-1], [(P + "rrr", "/w/r")], H, []),
    (
        FIVE_BODY,
        [],
        FIVE[:3],
        [(P + "rrr", "/w/r"), (P + "qqq", "/w/q"), (P + "sss", "/w/s")],
        H,
        [],
    ),
    (
        "aaa bbb ccc /w/q/x /w/r/x /w/s/x",
        [],
        FIVE[:3],
        [(P + "sss", "/w/s"), (P + "rrr", "/w/r"), (P + "qqq", "/w/q")],
        H,
        [],
    ),
    (
        "aaa bbb ccc ddd /w/r/x",
        [],
        FIVE[:4],
        [(P + "rrr", "/w/r"), (P + "qqq", "/w/q")],
        H,
        [],
    ),
    # A scope pass 1 suggested is skipped by pass 2.
    ("see foo at /w/foo/x", [], [FOO], [(FOO, "/w/foo")], H, []),
    # Suggested scopes sorted, matches in pass order.
    ("zeta then /w/alpha/x", [], [P + "zeta"], [(P + "alpha", "/w/alpha")], H, []),
    # Pass 2: the declared scopes, the empty root, the folded and the
    # re-cased declared roots.
    ("see /w/a/x", [P + "a"], [], [(P + "a", "/w/a")], H, []),
    ("see /w/a/x", [], [], [(P + "a", "")], H, []),
    ("see /w/a/x", [P + "a"], [], [(P + "a", "/w/a"), (P + "b", "/w/a")], H, []),
    ("see /W/A/x", [P + "a"], [], [(P + "a", "/w/a"), (P + "b", "/W/A")], H, []),
    ("see /W/A/x", [P + "a"], [], [(P + "a", "/w/a"), (P + "b", "/W/A")], H, ["/W/A"]),
    ("see /W/A/x", [P + "a"], [], [(P + "a", "/w/a"), (P + "b", "/W/A")], H, ["/w/a"]),
    ("see /w/b/x", [P + "a"], [], [(P + "a", "/w/a"), (P + "b", "/w/b")], H, ["/w/b"]),
    ("see /w/b/x", [P + "a"], [], [(P + "a", ""), (P + "b", "/w/b")], H, []),
    ("see /w/a/x", [P + "z"], [], [(P + "a", "/w/a")], H, []),
    ("see /w/t/x", [], [], [("tools", "/w/t")], H, []),
    # Duplicate keys: the later root wins.
    ("see /w/b/x", [], [], [(P + "a", "/w/a"), (P + "a", "/w/b")], H, []),
    # The root as stored first, the alias only when it is absent.
    ("see ~/p/x", [], [], [(P + "p", H + "/p")], H, []),
    ("see ~/p/x and /hd/u/p/y", [], [], [(P + "p", H + "/p")], H, []),
    ("see ~/p/x", [], [], [(P + "p", "/HD/U/p")], H, [H]),
    ("see ~/p/x", [], [], [(P + "p", "/HD/U/p")], H, []),
    ("see ~/px and ~/p.bak", [], [], [(P + "p", H + "/p")], H, []),
    ("see /w/pp/x", [], [], [(P + "p", "/w/p")], H, []),
    # The cover: a declared root under the candidate at the match.
    ("see /w/p/c/x", [P + "c"], [], [(P + "c", "/w/p/c"), (P + "p", "/w/p")], H, []),
    ("see /w/p/d/x", [P + "c"], [], [(P + "c", "/w/p/c"), (P + "p", "/w/p")], H, []),
    ("see ~/p/c/x", [P + "c"], [], [(P + "c", H + "/p/c"), (P + "p", H + "/p")], H, []),
    ("see ~/p/d/x", [P + "c"], [], [(P + "c", H + "/p/c"), (P + "p", H + "/p")], H, []),
    (
        "see /W/P/C/x",
        [P + "c"],
        [],
        [(P + "c", "/w/p/c"), (P + "p", "/W/P")],
        H,
        ["/w/p/c"],
    ),
    # Names past the engine's arena, cited and beside a short scope the
    # body cites.
    ("x " + NAME_4085 + " y", [], [P + NAME_4085], [], H, []),
    ("see foo", [], [P + NAME_4085, FOO], [], H, []),
    ("see " + CITED_10000 + ". next", [], [P + NAME_10000], [], H, []),
    ("see foo", [], [P + NAME_10000, FOO], [], H, []),
    # Evidence trimmed to 24 code points each side, whitespace collapsed.
    (LONG, [], [FOO], [], H, []),
    ("  foo\n\n\tsits  here  ", [], [FOO], [], H, []),
    ("x" * 30 + "\n/w/r/x\n" + "y" * 30, [], [], [(P + "r", "/w/r")], H, []),
]

NAMES_PASS: list[tuple[Case, list[tuple[str, str, str]], list[str]]] = [
    # The cap is read after each push: five already there take one more.
    (
        ("aaa bbb", [], FIVE[:2], [], H, []),
        [("project_root", "e", P + "q")] * 5,
        [P + "q"],
    ),
    (
        ("aaa bbb", [], FIVE[:2], [], H, []),
        [("project_root", "e", P + "q")] * 4,
        [P + "q"],
    ),
    # The found set is not read by pass 1.
    (("aaa", [], FIVE[:1], [], H, []), [], [P + "aaa"]),
]

ROOT_PASS: list[tuple[Case, list[tuple[str, str, str]], list[str]]] = [
    (
        ("/w/q/x /w/r/x", [], [], [(P + "q", "/w/q"), (P + "r", "/w/r")], H, []),
        [("project_name", "e", P + "z")] * 5,
        [P + "z"],
    ),
    (
        ("/w/q/x /w/r/x", [], [], [(P + "q", "/w/q"), (P + "r", "/w/r")], H, []),
        [("project_name", "e", P + "z")] * 4,
        [P + "z"],
    ),
    (
        ("/w/q/x /w/r/x", [], [], [(P + "q", "/w/q"), (P + "r", "/w/r")], H, []),
        [],
        [P + "q"],
    ),
]

RECORDS_A: list[list[Any]] = [
    [[P + "a"], "/w/x"],
    [[P + "a", "tools"], "/w/y"],
    [[P + "a", P + "a"], "/w/y"],
    [[P + "b"]],
    [[P + "b"], None],
    [[P + "b"], ""],
    [[P + "c", P], "/w/z"],
]

COLLECT: list[tuple[list[list[Any]], str | None, list[str]]] = [
    ([], H, []),
    ([], None, []),
    ([[[P + "a"], "/w/x"]], None, []),
    (RECORDS_A, H, []),
    # Ties: the first counted.
    ([[[P + "a"], "/w/y"], [[P + "a"], "/w/x"]], H, []),
    ([[[P + "a"], "/w/x"], [[P + "a"], "/w/y"], [[P + "a"], "/w/y"]], H, []),
    # The bare prefix: a root key, never a scope.
    ([[[P], "/w/z"]], H, []),
    ([[["tools", "global"], "/w/t"], [["projects"], "/w/u"]], H, []),
    # The home, `/` and the home re-cased; an ancestor root.
    ([[[P + "a"], H], [[P + "b"], "/"], [[P + "c"], "/HD/U"]], H, [H]),
    ([[[P + "c"], "/HD/U"]], H, []),
    ([[[P + "a"], "/w"], [[P + "b"], "/w/b"]], H, []),
    # An empty cwd counts no root, alone or beside a directory.
    ([[[P + "b"], ""]], H, []),
    ([[[P + "b"], ""], [[P + "b"], ""], [[P + "b"], "/w/b"]], H, []),
]

GROUPS_A: list[tuple[list[str], str, int]] = [
    ([P + "a"], "/w/x", 1),
    ([P + "a", "t"], "/w/x", 1),
    ([P + "a", "u"], "/w/y", 5),
    ([P + "b"], "", 9),
    ([P, P + "c"], "/w/z", 2),
    (["tools", "global"], "/w/t", 4),
]

STORE: list[tuple[Any, list[list[Any]], bool, int, str | None, list[str]]] = [
    # No digest: each call scans the records.
    (None, RECORDS_A, True, 2, H, []),
    (None, [], False, 1, H, []),
    (None, [[[P + "b"], ""]], True, 1, H, []),
    # The digest: computed once while the records stand, then kept.
    (GROUPS_A, RECORDS_A, True, 2, H, []),
    # Without a mark nothing is kept.
    (GROUPS_A, [], False, 2, H, []),
    # An empty digest is an answer, kept; it is not None.
    ([], RECORDS_A, True, 2, H, []),
    # Ties and weights.
    ([([P + "a"], "/w/x", 2), ([P + "a", "t"], "/w/y", 2)], [], True, 1, H, []),
    ([([P + "a"], "/w/y", 1), ([P + "a", "t"], "/w/x", 3)], [], True, 1, H, []),
    ([([P + "a"], "", 3), ([P + "a"], "/w/x", 1)], [], True, 1, H, []),
    # The home dropped, probed once.
    ([([P + "h"], "/HD/U", 3), ([P + "g"], "/hd/U", 1)], [], True, 1, H, [H]),
    # An unknown home: the computation raises, nothing is kept.
    (GROUPS_A, [], True, 2, None, []),
    (None, RECORDS_A, True, 1, None, []),
    (None, [[[P + "b"]]], True, 1, None, []),
]


# -- the sweep ----------------------------------------------------------------

SWEEP_SEED = 0x5C0BE_DE7EC7
SWEEP_COUNT = 2000
SWEEP_HOME = "/hd/u"
SWEEP_SCOPES = [
    "projects:foo",
    "projects:foo-bar",
    "projects:bar",
    "projects:ab",
    "projects:docs",
    "projects:abc-d",
    "projects:q1",
    "tools:foo",
]
SWEEP_ROOTS = [
    "/w/foo",
    "/w/foo/bar",
    "/w/bar",
    "/hd/u/foo",
    "/W/FOO",
    "/hd/u/bar",
    "/w/abc_d",
    "",
]
SWEEP_PIECES = [
    "foo",
    "Foo",
    "FOO",
    "foo-bar",
    "foo_bar",
    "foo.bar",
    "bar",
    "ab",
    "docs",
    "abc-d",
    "abc_d",
    "q1",
    "/w/foo",
    "/w/foo/bar",
    "/W/FOO",
    "~/foo",
    "~/bar",
    "/hd/u/foo",
    "/w/bar",
    "/w/abc_d",
    " ",
    " ",
    ".",
    "-",
    "_",
    "x",
    "\n",
    "/",
]


def _sweep_draw(rng: _Rng) -> Case:
    """One draw: the body, the declared scopes, the project scopes, the
    roots (a dict's items), the home and the probe's table."""
    n = len(SWEEP_SCOPES)
    body = "".join(
        SWEEP_PIECES[rng.next(len(SWEEP_PIECES))] for _ in range(rng.next(16))
    )
    scopes = [SWEEP_SCOPES[rng.next(n)] for _ in range(rng.next(6))]
    roots = [
        (SWEEP_SCOPES[rng.next(n)], SWEEP_ROOTS[rng.next(len(SWEEP_ROOTS))])
        for _ in range(rng.next(5))
    ]
    declared_mask = rng.next(1 << n)
    declared = [SWEEP_SCOPES[i] for i in range(n) if declared_mask >> i & 1]
    folds_mask = rng.next(1 << len(SWEEP_ROOTS))
    folds = [SWEEP_ROOTS[i] for i in range(len(SWEEP_ROOTS)) if folds_mask >> i & 1]
    home = None if rng.next(16) == 0 else SWEEP_HOME
    return body, declared, scopes, roots, home, folds


def _sweep_line(case: Case) -> str:
    row = _detect_row(case)
    return json.dumps(
        [row["r"], row["probes"]], separators=(",", ":"), ensure_ascii=True
    )


def _sweep() -> dict[str, Any]:
    rng = _Rng(SWEEP_SEED)
    digest = hashlib.sha256()
    for _ in range(SWEEP_COUNT):
        digest.update((_sweep_line(_sweep_draw(rng)) + "\n").encode("ascii"))
    return {
        "f": "sweep",
        "seed": SWEEP_SEED,
        "count": SWEEP_COUNT,
        "sha256": digest.hexdigest(),
    }


def generate_posix() -> dict[str, bytes]:
    rows: list[dict[str, Any]] = [_detect_row(c) for c in DETECT]
    rows += [_pass_row("names", c, f, s) for c, f, s in NAMES_PASS]
    rows += [_pass_row("rootpass", c, f, s) for c, f, s in ROOT_PASS]
    rows += [_collect_row(*c) for c in COLLECT]
    rows += [_store_row(*c) for c in STORE]
    rows.append(_sweep())
    header = {"cases": len(rows), "home": HOME, "max_matches": sm._MAX_MATCHES}
    return {"scope_match_detect_posix.jsonl": jsonl([header, *rows])}


# -- past ASCII ---------------------------------------------------------------

KELVIN = "\u212a"
LONG_S = "\u017f"
DOTTED_I = "\u0130"
DOTLESS_I = "\u0131"
I_DOT = "i\u0307"

UNICODE_DETECT: list[Case] = [
    # IGNORECASE folds one code point onto one: the Kelvin sign onto `k`,
    # the long s onto `s`, `İ` (lowered simply) and `ı` onto `i`.
    ("see " + KELVIN + "it now", [], [P + "kit"], [], H, []),
    ("see " + LONG_S + LONG_S + "h now", [], [P + "ssh"], [], H, []),
    ("see v" + DOTTED_I + "m and v" + DOTLESS_I + "m", [], [P + "vim"], [], H, []),
    ("see v" + I_DOT + "m", [], [P + "vim"], [], H, []),
    ("see stra\u00dfe", [], [P + "strasse"], [], H, []),
    # The lookbehind's ASCII class takes what folds into it, and nothing
    # else: an `é` before does not refuse.
    (
        KELVIN + "foo " + LONG_S + "foo " + DOTTED_I + "foo " + DOTLESS_I + "foo",
        [],
        [FOO],
        [],
        H,
        [],
    ),
    ("\u00e9foo", [], [FOO], [], H, []),
    ("\u00c9foo", [], [FOO], [], H, []),
    ("\u0663foo", [], [FOO], [], H, []),
    # The lookahead likewise; `.` before Unicode whitespace is a boundary.
    ("foo" + KELVIN + " foo" + LONG_S, [], [FOO], [], H, []),
    ("foo\u00e9", [], [FOO], [], H, []),
    ("foo\u03c2 and", [], [FOO], [], H, []),
    ("foo\u0663", [], [FOO], [], H, []),
    ("foo.\u3000next", [], [FOO], [], H, []),
    ("foo.\u00a0next", [], [FOO], [], H, []),
    ("foo.\u200bnext", [], [FOO], [], H, []),
    ("foo.\u0085next", [], [FOO], [], H, []),
    # A name past ASCII (no scope the grammar admits): its literals fold
    # under IGNORECASE too.
    ("see CAF\u00c9 now", [], [P + "caf\u00e9"], [], H, []),
    ("see \U00010428AB now", [], [P + "\U00010400ab"], [], H, []),
    # Dashes match only `-`, `_` and `.`.
    ("data\u2010pipeline data\uff3fpipeline", [], [DP], [], H, []),
    # A lone surrogate beside the name.
    ("\ud800foo\udfff", [], [FOO], [], H, []),
    # Evidence: Unicode whitespace collapsed and stripped.
    ("\u2003\u2003foo\u3000\u3000bar\u0085", [], [FOO], [], H, []),
    ("\u00e9" * 30 + " foo " + "\u00e9" * 30, [], [FOO], [], H, []),
    # Pass 2: `str.isalnum` past ASCII after a root, re-cased roots past
    # ASCII, and a lowering that lengthens.
    ("see /w/caf\u00e9/x", [], [], [(P + "c", "/w/caf\u00e9")], H, []),
    (
        "see /w/caf\u00e9e and /w/caf\u00e9\u0663",
        [],
        [],
        [(P + "c", "/w/caf\u00e9")],
        H,
        [],
    ),
    ("see \u00e9/w/c/x", [], [], [(P + "c", "/w/c")], H, []),
    (
        "see /w/\u00c9/x",
        [P + "a"],
        [],
        [(P + "a", "/w/\u00e9"), (P + "b", "/w/\u00c9")],
        H,
        ["/w/\u00c9"],
    ),
    (
        "see /w/\u00c9/x",
        [P + "a"],
        [],
        [(P + "a", "/w/\u00e9"), (P + "b", "/w/\u00c9")],
        H,
        [],
    ),
    (
        "see /w/" + I_DOT + "/x",
        [P + "a"],
        [],
        [(P + "a", "/w/" + DOTTED_I), (P + "b", "/w/" + I_DOT)],
        H,
        ["/w/" + I_DOT],
    ),
    (
        "see /W/" + KELVIN + "/x",
        [P + "a"],
        [],
        [(P + "a", "/w/k"), (P + "b", "/W/" + KELVIN)],
        H,
        ["/W/" + KELVIN],
    ),
    # A span over a re-cased citation past ASCII keeps the name inside it.
    (
        "/w/" + KELVIN + "it/child/x",
        [P + "child"],
        [P + "kit"],
        [(P + "child", "/w/kit/child")],
        H,
        ["/w/kit/child"],
    ),
    (
        "/w/" + KELVIN + "it/child/x",
        [P + "child"],
        [P + "kit"],
        [(P + "child", "/w/kit/child")],
        H,
        [],
    ),
]


def generate_unicode() -> dict[str, bytes]:
    rows = [_detect_row(c) for c in UNICODE_DETECT]
    header = {"cases": len(rows), "home": HOME}
    return {"scope_match_detect_unicode.jsonl": jsonl([header, *rows])}
