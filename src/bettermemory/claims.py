"""Structured claims — declared at write time, checked at declaration,
watched by the commit-drift leg.

The extraction problem this module refuses to solve
---------------------------------------------------
Every earlier attempt to know WHAT a memory asserts read the prose:
`symbols.py` parses a two-token docstring convention and stays advisory
because widening it would multiply guesses; the path leg stats files a
regex scraped out of sentences; the commit leg counts commits touching
those files, never knowing which line the memory cares about. On the
30-repository corpus that file-level signal costs **3.4 alerts per
genuine catch** (`bench/rot/results/multirepo-anchored-2026-07-30.json`,
`pooled.file_level_incumbent`). The claim-level `weak` tier measured on
the same corpus costs **1.1 at 94% precision** — but it needs a claim,
and a real-prose claim extractor is an open problem.

It is only an open problem post-hoc. The AUTHOR of a memory knows what
it is claiming at the moment of writing. This module gives that
knowledge a wire shape: the caller passes `claims=[...]` to
`memory_write` / `memory_verify`, each entry naming one checkable
assertion. No extractor, no guessing — the firewall that kept the
bench's detector honest (`build_binding_index` cannot see a claim;
the claim side entered only as rendered prose) inverts into a product
guarantee: the structure the detector consumes is structure the author
supplied.

The wire syntax
---------------
One string per claim, four shapes. The first three are the kinds
`bench/rot`'s corpus measured; the fourth is their polarity mirror,
scoped by T1's live-store census
(the T2 absence-claim declaration):

- ``src/pkg/mod.py`` — a PATH claim: the file exists.
- ``src/pkg/mod.py::name`` — a SYMBOL claim: `name` is a top-level
  `def`/`class` in that module. Names are read with Python's own parser,
  so this kind and the next hold only in Python files.
- ``src/pkg/mod.py::NAME=value`` — a LITERAL claim: module-level
  constant `NAME` is assigned that literal (compared in canonical
  `repr` space after `ast.literal_eval`: `30` and `30.0` stay
  distinct, while `{8, 16}` and `{16, 8}` are one claim — see
  `_canonical_repr`).
- ``!src/pkg/mod.py`` — an ABSENCE claim: nothing exists at that
  path. Declaration refuses while anything — file or directory —
  occupies it, and the drift polarity inverts: reappearance is the
  drift. Path-only; ``!path::x`` is refused, because symbol- and
  literal-absence have no measured evidence base (T-P4's cohort is
  paths) and loosening an oracle without re-running the bench ships
  an unmeasured detector wearing measured numbers.

Paths are stored repo-relative with forward slashes. `::` was chosen
because coding agents already read it as file-scoped addressing
(pytest node ids); `=` binds looser than `::` so a value may contain
`::` but a symbol name may not — names are identifiers. `!` was chosen
for absence because it cannot begin a Python identifier (no collision
with the symbol/literal shapes) and the old grammar would only ever
have admitted a `!`-prefixed path if a file literally so named passed
the existence gate — the live store held 0 such claims in 595 when the
marker was declared.

Checked at declaration, not trusted
-----------------------------------
`check_claim` re-implements the bench ORACLE (`label_claim`): path
existence, a top-level AST lookup, a literal comparison — the dullest
possible checks, promoted verbatim rather than re-derived so the
shipped gate stays the measured one. A claim that fails RIGHT NOW is
refused at declaration; `memory_verify` re-runs the same oracle over
STORED claims and refuses to stamp `last_verified_at` over a false
one. The declare-time gate is what makes the read-side signal cheap:
drift detection never has to wonder whether the claim was ever true.

Two deliberate narrownesses, inherited from the measured oracle: a
symbol claim is about `ast.Module.body` — a method, a nested def, or a
name bound under `if TYPE_CHECKING:` is NOT a top-level binding (claim
the class, or the module path, instead); a literal claim reads plain
`ast.Assign` with one `ast.Name` target — an annotated assignment
(`X: Final = 3`) is invisible to it. Loosening either half without
re-running the bench would ship an unmeasured detector wearing measured
numbers. One thing the oracle read otherwise: a name bound twice holds its
last value, as it does once the module is imported, where the bench took
the first and refused the true claim.

The read side
-------------
`build_binding_index` / `claim_level_drift` are the bench detector,
moved here so `bench/rot/run.py` imports the SHIPPED functions (its
stated ethos — "the shipped function, not a reimplementation").
`verify.resolve_commit_drift_count` composes them: for a memory
carrying claims, commits that touched a claim-governed file escalate
the staleness verdict only when the `weak` tier says the touched lines
implicate a claimed binding. Files the memory cites but never claims
keep the incumbent any-touch rule — declaring a claim narrows the
alarm for that file, silence keeps the conservative default.
"""

from __future__ import annotations

import ast
import io
import itertools
import logging
import math
import os
import re
import threading
import time
import tokenize
import unicodedata
from collections import OrderedDict
from collections.abc import Callable, Iterable
from dataclasses import dataclass, replace
from pathlib import Path
from typing import Any, NamedTuple

from . import _caches
from ._location_probe import path_missing
from .credentials import secret_spans

_LOG = logging.getLogger(__name__)

__all__ = [
    "MAX_CLAIMS",
    "MAX_CLAIM_LEN",
    "COMMIT_MARK",
    "Claim",
    "parse_claim",
    "parse_claims",
    "control_character",
    "lone_surrogate",
    "load_claims",
    "check_claim",
    "claims_gone_false",
    "FalseClaim",
    "claim_reason_is_indeterminate",
    "refused_claim",
    "claim_paths",
    "claim_is_addressable",
    "governed_claim_paths",
    "MAX_SPELLINGS",
    "path_key",
    "spellings_capped",
    "stored_spellings",
    "build_binding_index",
    "hunk_lines",
    "claim_level_drift",
    "string_fragment",
    "anchors_from_value",
    "claim_false_in",
]

# Caps mirror the `verified_*` attestation caps at the memory_verify
# handler boundary (`handlers/verify._MAX_VERIFIED_ENTRIES` /
# `_MAX_VERIFIED_ITEM_LEN`): a memory claims a handful of facts, not a
# manifest, and a claim is a short address, not prose.
MAX_CLAIMS = 64
MAX_CLAIM_LEN = 1024
#: The longest a claim of `MAX_CLAIM_LEN` is once kept: an invisible character
#: is written with up to ten (`\U000e0001`). A store may hold such claims.
_MAX_KEPT_LEN = 10 * MAX_CLAIM_LEN

# Record separator for `git log` patch streams. A control character
# rather than a text marker so it can never collide with source content
# — note this makes the stream binary to `grep` and friends when
# debugging. Same constant the bench used; exported so the git plumbing
# in `origin.py` and the bench emit the exact stream this parser reads.
COMMIT_MARK = "\x01"

# Column-0 binding shapes. No `lstrip`: an indented `def` is a method or
# nested function, which is not what a top-level-symbol claim asserts —
# matching indented lines would flag every method edit in a class as
# drift on the class's own claim. The assign pattern tolerates an
# annotation and augmented operators so a `NAME: int = 3` or `NAME += 1`
# edit still reads as touching the binding.
_DEF_RE = re.compile(r"^(?:async[ \t]+)?(?:def|class)[ \t]+([A-Za-z_]\w*)[ \t]*[(\[:]")
_ASSIGN_RE = re.compile(
    r"^([A-Za-z_]\w*)[ \t]*(?::[^=\n]+)?"
    r"(?:\+|-|\*|/|//|%|\*\*|>>|<<|&|\^|\|)?=(?!=)"
)
_HUNK_RE = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")
#: What a record mark carries: a full commit hash, 40 hex digits for a
#: SHA-1 repository and 64 for a SHA-256 one, as ``%H`` prints it.
_MARK_HASH_RE = re.compile(r"(?:[0-9a-f]{40}|[0-9a-f]{64})")

# An anchor line must carry this many non-whitespace characters to be
# treated as a content address. Short interior lines (`}`, `],`,
# `"name",`) recur all over a file and would attribute unrelated edits
# to the literal.
_MIN_ANCHOR_CHARS = 12

_IDENT_RE = re.compile(r"^[A-Za-z_]\w*$")

# Same ceiling `symbols.py` uses before refusing to parse a cited
# module: a multi-megabyte file is not where module-level claims live,
# and `ast.parse` on one inside a write handler is a latency cliff.
_MAX_MODULE_BYTES = 2 * 1024 * 1024


@dataclass(frozen=True)
class Claim:
    """One declared assertion. What the drift detector is allowed to know.

    Field-compatible with the bench's `Citation` on purpose — the bench
    now constructs THIS class, so the detector the corpus measured and
    the detector production runs cannot drift apart structurally.
    `value` is `_canonical_repr`-normalized for literal claims and `""`
    otherwise.
    """

    kind: str
    rel_path: str
    name: str
    value: str

    def render(self) -> str:
        """The canonical wire string — what gets stored and displayed."""
        if self.kind == "absent":
            return f"!{self.rel_path}"
        if self.kind == "path":
            return self.rel_path
        if self.kind == "symbol":
            return f"{self.rel_path}::{self.name}"
        return f"{self.rel_path}::{self.name}={self.value}"


def _canonical_repr(value: Any) -> str:
    """`repr`, with unordered containers rendered in one fixed order.

    Plain `repr` is not canonical for sets (iteration order follows the
    per-process hash seed and insertion/collision layout) or dicts (key
    insertion order), so the same value can render two ways — refusing a
    true claim at declaration and flapping a stored claim at verify once
    a new server process rolls a new seed. Sets render their elements
    sorted by canonical repr, dicts sort items the same way, sequences
    keep their order (it is semantic) and recurse. Scalars stay bare
    `repr`, so `30` and `30.0` remain distinct claims.
    """
    if isinstance(value, set):
        if not value:
            return "set()"
        return "{" + ", ".join(sorted(_canonical_repr(v) for v in value)) + "}"
    if isinstance(value, dict):
        items = sorted(
            (_canonical_repr(k), _canonical_repr(v)) for k, v in value.items()
        )
        return "{" + ", ".join(f"{k}: {v}" for k, v in items) + "}"
    if isinstance(value, tuple):
        if len(value) == 1:
            return "(" + _canonical_repr(value[0]) + ",)"
        return "(" + ", ".join(_canonical_repr(v) for v in value) + ")"
    if isinstance(value, list):
        return "[" + ", ".join(_canonical_repr(v) for v in value) + "]"
    return repr(value)


def parse_claim(raw: str, *, cap: int = MAX_CLAIM_LEN) -> Claim:
    """Parse one wire string into a `Claim`, or raise ValueError.

    The error messages name the exact defect — these surface verbatim in
    the memory_write / memory_verify refusal, which is the only place a
    caller learns the syntax beyond the one-line tool description.

    `raw` is already type-validated at the handler boundary (the same
    explicit isinstance loop the `verified_*` lists go through); this
    function owns syntax, not typing.
    """
    text = raw.strip()
    if not text:
        raise ValueError("a claim cannot be empty")
    if len(text) > cap:
        raise ValueError(
            f"claim is {len(text)} chars — cap is {cap}. Claims "
            "are short path/symbol addresses, not prose."
        )
    absent = text.startswith("!")
    if absent:
        text = text[1:].lstrip()
        if not text:
            raise ValueError(
                "an absence claim needs a path after '!' (`!src/gone.py` "
                "asserts nothing exists at that path)"
            )
    path_part, sep, rest = text.partition("::")
    path_part = path_part.strip()
    # A folder is often written `src/old/`; the slash names nothing more.
    path_part = path_part.rstrip("/") or path_part
    if not path_part:
        raise ValueError(f"claim {text!r} has no path before '::'")
    if "\\" in path_part:
        raise ValueError(f"claim path {path_part!r} must use forward slashes")
    if absent:
        if sep:
            raise ValueError(
                f"claim {raw.strip()!r}: absence claims are path-only — "
                "`!path` asserts nothing exists at that path; symbol and "
                "literal absence are not claimable kinds"
            )
        return Claim("absent", path_part, path_part, "")
    if not sep:
        return Claim("path", path_part, path_part, "")
    rest = rest.strip()
    if not rest:
        raise ValueError(
            f"claim {text!r} ends at '::' — name a symbol "
            "(`path::name`) or a constant (`path::NAME=value`)"
        )
    name, eq, value = rest.partition("=")
    name = name.strip()
    if not _IDENT_RE.match(name):
        raise ValueError(f"claim symbol {name!r} is not a Python identifier")
    if not eq:
        return Claim("symbol", path_part, name, "")
    value = value.strip()
    if not value:
        raise ValueError(
            f"claim {text!r} ends at '=' — write the literal value, "
            "quoting strings (`path::NAME='foo'`)"
        )
    try:
        normalized = _canonical_repr(ast.literal_eval(value))
    except Exception:
        raise ValueError(
            f"claim value {value!r} is not a Python literal — quote "
            "strings (`path::NAME='foo'`), and claim the path alone for "
            "values that aren't literals"
        ) from None
    try:
        ast.literal_eval(normalized)
    except Exception:
        # `1e999` reads as infinity and `...` as Ellipsis, which no literal
        # spells: the stored claim could never be read back.
        raise ValueError(
            f"claim value {value!r} cannot be kept: Python writes it as "
            f"{normalized}, which is no literal — claim the path alone"
        ) from None
    return Claim("literal", path_part, name, normalized)


def control_character(path: str) -> str | None:
    """The first control character `path` holds, or None: a C0 control or
    DEL, which git quotes in every name it prints, ``core.quotePath``
    notwithstanding (ENG-220's re-review). A patch's header then spells the
    name quoted, which is never a claim's path, and one naming a line
    break stays quoted (`origin_gitfiles._dequote_patch_headers`)."""
    return next((ch for ch in path if ch < " " or ch == "\x7f"), None)


def lone_surrogate(path: str) -> str | None:
    """The first surrogate code point `path` holds, or None. A lone
    surrogate spells no character: no file name git stores as UTF-8 holds
    one, and the text git reads a pathspec from cannot carry one, so a
    claim on it cannot be read (ENG-220's review, round D)."""
    return next((ch for ch in path if "\ud800" <= ch <= "\udfff"), None)


def parse_claims(raw: list[str]) -> list[Claim]:
    """Parse a wire list, enforcing the count cap and per-entry syntax.

    Duplicates (after normalization) collapse silently — attesting the
    same fact twice is redundancy, not an error. The length cap holds for
    the form that is kept too, which can be the longer one. A path holding a control
    character (`control_character`) or a lone surrogate (`lone_surrogate`)
    is refused: the declaration's rule, which `load_claims` leaves to the
    read side for a claim stored before it, since the drift readers
    decline on one.
    """
    if len(raw) > MAX_CLAIMS:
        raise ValueError(
            f"claims capped at {MAX_CLAIMS} entries (got {len(raw)}); "
            "a memory claims a handful of facts, not a manifest"
        )
    out: list[Claim] = []
    seen: set[str] = set()
    for entry in raw:
        claim = parse_claim(entry)
        control = control_character(claim.rel_path)
        if control is not None:
            raise ValueError(
                f"claim path {claim.rel_path!r} holds a control character "
                f"(U+{ord(control):04X}): git quotes such a name in every "
                "patch it prints, so claim drift could not read the claim. "
                "Claim a path whose name holds none."
            )
        surrogate = lone_surrogate(claim.rel_path)
        if surrogate is not None:
            raise ValueError(
                f"claim path {claim.rel_path!r} holds a lone surrogate "
                f"(U+{ord(surrogate):04X}), which spells no character: no "
                "file name holds one, so claim drift could not read the "
                "claim. Claim the path as its name is spelled."
            )
        rendered = claim.render()
        if len(rendered) > MAX_CLAIM_LEN:
            raise ValueError(
                f"claim on `{claim.name}` is {len(rendered)} chars as it is "
                "kept, each line break and invisible character written out — "
                f"cap is {MAX_CLAIM_LEN}. Claim the path alone "
                f"(`{claim.rel_path}`)."
            )
        if rendered in seen:
            continue
        seen.add(rendered)
        out.append(claim)
    return out


def load_claims(raw: list[str] | tuple[str, ...]) -> list[Claim]:
    """Parse STORED claim strings, skipping entries that no longer parse.

    The lenient mirror of `parse_claims`: declaration refuses a bad
    entry, but the read side never crashes on a hand-edited frontmatter
    list — an invalid entry contributes nothing to drift detection
    rather than poisoning retrieval for the whole record. A claim kept
    longer than one may be declared is read, not dropped: dropped, it would
    never be asked again and its memory would read fresh.
    """
    out: list[Claim] = []
    for entry in raw:
        if not isinstance(entry, str):
            continue
        try:
            out.append(parse_claim(entry, cap=_MAX_KEPT_LEN))
        except ValueError:
            continue
    return out


#: The most spellings a path is looked for under (`stored_spellings`).
MAX_SPELLINGS = 64


def path_key(path: str) -> str:
    """`path` composed (NFC): the spelling two names that differ only by
    Unicode normalisation share, as a claim spelled one way and a tree
    storing the other do (ENG-220's re-review)."""
    return unicodedata.normalize("NFC", path)


def _component_forms(path: str) -> list[tuple[str, ...]]:
    """Each component of `path` as written, composed and decomposed."""
    return [
        tuple(
            dict.fromkeys(
                (
                    part,
                    unicodedata.normalize("NFC", part),
                    unicodedata.normalize("NFD", part),
                )
            )
        )
        for part in path.split("/")
    ]


def spellings_capped(path: str) -> bool:
    """Whether `path` has more spellings than `MAX_SPELLINGS`, so
    `stored_spellings` gives its whole forms alone, and a tree that mixes
    the forms across its components is not looked for."""
    if path.isascii():
        return False
    return math.prod(len(form) for form in _component_forms(path)) > MAX_SPELLINGS


def stored_spellings(path: str) -> tuple[str, ...]:
    """`path` as written, then each other spelling a tree may store the same
    name under by Unicode normalisation: every component as written,
    composed (NFC) and decomposed (NFD), in every combination, so a folder
    a decomposing filesystem named and a file another tool did are both
    found. A tree stores a name as the git that committed it read it: on
    macOS a git that did not precompose read it decomposed, where the user
    typed it composed (ENG-220's re-review). Past `MAX_SPELLINGS`
    combinations (`spellings_capped`), the whole path in each form; an
    ASCII path has the one."""
    if path.isascii():
        return (path,)
    if spellings_capped(path):
        whole = (path, path_key(path), unicodedata.normalize("NFD", path))
        return tuple(dict.fromkeys(whole))
    forms = _component_forms(path)
    return tuple(dict.fromkeys("/".join(parts) for parts in itertools.product(*forms)))


def claim_paths(claims: list[Claim]) -> list[str]:
    """Distinct rel_paths across `claims`, declaration order preserved."""
    seen: dict[str, None] = {}
    for claim in claims:
        seen.setdefault(claim.rel_path, None)
    return list(seen)


def claim_is_addressable(claim: Claim) -> bool:
    """Whether `claim_level_drift` can attribute an edit to this binding.

    Declaring a claim NARROWS its file: `verify._resolve_with_claims`
    takes the claimed path out of the incumbent any-touch leg and scores
    it through the claim tiers instead. That trade is only honest while
    the detector can actually see the binding move. Where it cannot, the
    narrowing removes the file's alarm and puts nothing in its place,
    and the memory reads FRESH across the very commit that falsified its
    own claim — worse than never declaring the claim at all, which
    inverts the entire point of declaring one.

    One kind is structurally unaddressable: a literal claim whose value
    is a CONTAINER (dict/list/set/tuple). Its source may span physical
    lines, and all three literal routes in `claim_level_drift` are blind
    to an interior one — `anchors_from_value` returns () for a non-`str`
    (it addresses triple-quoted text, which containers are not), the
    `changed_fragments` route is gated on `isinstance(claimed, str)`,
    and `_binding_token` matches at column 0 only, which an indented
    element never is. Edit `"read": 30` to `"read": 300` inside a
    multi-line dict and the detector reports `strict=False, weak=False`
    while `check_claim` calls the same claim false.

    Non-container literals remain candidates for narrowing here. Their
    source layout is not in the claim record: even an integer can span
    physical lines, and a short string continuation can miss the content
    anchor floor. `verify_layout.literal_floor` checks every source blob
    in the scored commit window. A binding not on one column-zero line
    throughout that window keeps its file's any-touch floor (ENG-258).

    The cost of the conservative direction is bounded and known: a
    container that happens to occupy a single source line is addressable
    in fact, and this predicate cannot tell — the claim record stores
    the canonical repr, not the source layout — so its file falls back
    to any-touch and pays the incumbent alert rate. That is a precision
    cost on a file the caller already cited; the alternative is a
    silent false-fresh on the trust surface, which is not a trade this
    project makes. The layout check reads immutable objects, not the
    worktree: a dirty edit cannot change a HEAD-keyed drift result.

    Deliberately NOT a `claim_level_drift` change: the bench imports
    that function and `docs/api.md` publishes its measured alert rate,
    so its scoring stays byte-identical here. The detector was never
    wrong — it reported "I saw nothing", honestly. What was wrong is the
    product reading that as "nothing happened."
    """
    if claim.kind != "literal":
        return True
    try:
        value = ast.literal_eval(claim.value)
    except Exception:
        # Unparseable values never reached `check_claim`'s comparison
        # either; treat as unaddressable rather than inventing coverage.
        return False
    return not isinstance(value, (dict, list, set, frozenset, tuple))


def governed_claim_paths(claims: list[Claim]) -> list[str]:
    """The subset of `claim_paths` whose narrowing the detector can back.

    A path is governed only when EVERY claim on it is addressable. One
    unaddressable claim is enough to disqualify the file: the narrowing
    promise is per-file ("commits escalate only when a claimed binding
    is implicated"), and it cannot be kept for a file holding a binding
    nothing can implicate. The path stays in the ungoverned any-touch
    leg, which is precisely the floor — never worse than not declaring.
    A claim blocks every spelling of its path by Unicode normalisation
    (`path_key`), since each names the one file a tree stores.
    """
    blocked = {path_key(c.rel_path) for c in claims if not claim_is_addressable(c)}
    return [p for p in claim_paths(claims) if path_key(p) not in blocked]


def _resolve_claim_path(root: Path, rel_path: str) -> Path | None:
    """Resolve a claimed path under `root`, or None when it escapes.

    Same discipline as `symbols._resolve_module`: plain relative paths
    only, no `..`/`~`/drive-letter escapes, containment checked AFTER
    symlink resolution so a link pointing out of the tree is caught.
    Unlike that function, a bare basename is allowed — `README.md` at
    the repo root is a legitimate claim — because here the path is
    resolved against a DECLARED root, not searched for.
    """
    if rel_path.startswith(("/", "~")):
        return None
    if len(rel_path) > 1 and rel_path[1] == ":":
        return None
    parts = rel_path.split("/")
    if any(part in ("", ".", "..") for part in parts):
        return None
    try:
        resolved_root = root.resolve(strict=False)
        target = (resolved_root / rel_path).resolve(strict=False)
        if not target.is_relative_to(resolved_root):
            return None
        return target
    except (OSError, ValueError, RuntimeError):
        # RuntimeError: a ring of links, before Python 3.13.
        return None


#: ERROR_INVALID_NAME, which CPython raises as a plain OSError (EINVAL).
_INVALID_NAME = 123


def _occupancy(target: Path) -> bool | None:
    """Three-valued: True occupied, False nothing there, None cannot tell.

    `Path.exists()` cannot express the third state and gets it wrong in
    both directions depending on the interpreter — it RE-RAISES EACCES
    and friends on 3.11 through 3.13, and on 3.14 folds them into the
    same False it uses for "nothing is there". Neither is an answer, and
    the absence branch of `check_claim` AFFIRMS its claim on False, so
    the difference is the difference between a verdict and a guess.

    `os.lstat` rather than `stat`, though here the two agree:
    `_resolve_claim_path` has already called `.resolve()`, which follows
    every link, so the target this receives is never itself a symlink.
    lstat is the primitive that matches the question — is anything AT
    this path — and picking it means the answer does not change if
    resolution ever stops following links.
    """
    try:
        os.lstat(target)
    except OSError as exc:
        # Only ENOENT and ENOTDIR are the OS answering that nothing is
        # here, and on Windows only by the error's own code: a share that
        # does not answer is ENOENT there too (`path_missing`, ENG-217).
        # Every other error is a failure to determine, which holds the
        # boundary instead of opening it.
        # A name Windows cannot hold (``pkg/*.py``) names nothing either.
        if path_missing(exc) or getattr(exc, "winerror", None) == _INVALID_NAME:
            return False
        return None
    except ValueError:
        return None
    return True


def _is_regular_file(target: Path) -> bool:
    """`is_file()` without the re-raise, for a target already known to
    be occupied. Follows symlinks, as the claim kinds intend: a claim
    names the module the tree resolves to, not the link that points at
    it."""
    return os.path.isfile(target)


# The phrase every "could not determine" reason carries. `check_claim`
# answers three ways — None (the claim holds), a reason the tree
# CONTRADICTS the claim, and a reason the tree could not be READ — and
# a caller acting on a non-None reason (the verify refusal, the restore
# strip, the declared-claims gate) has to tell the last two apart: an
# unreadable claim is not a counterexample. Carried in the string rather
# than as a third return type so `bench/rot`, which constructs and reads
# the same reasons, stays byte-identical; the three sites below bind it
# by name so the marker and the prose cannot drift apart.
INDETERMINATE_REASON_MARKER = "could not be read"
#: What stands before a value in a reason. The value is the file's own text,
#: and can hold any of these phrases.
_CURRENTLY = " is currently `"


def claim_reason_is_indeterminate(reason: str) -> bool:
    """True when `reason` says the oracle could not look — never that it
    looked and the claim failed."""
    return _reason_says(reason, INDETERMINATE_REASON_MARKER)


def _reason_says(reason: str, *phrases: str) -> bool:
    """Whether `reason` holds one of `phrases` in its own words, before the
    value it quotes."""
    own = reason.partition(_CURRENTLY)[0]
    return any(phrase in own for phrase in phrases)


#: What a byte that is no UTF-8 reads as (`module_text`).
_UNDECODED = "\ufffd"

#: The other reasons that say nothing of the claim itself: the file was not
#: read for its names. `claims_gone_false` drops them, as an edit half done
#: leaves a file that does not parse for a moment.
_NOT_PARSED = "does not parse as Python"
_TOO_LARGE = "is too large to AST-check"
_NAMES_UNREAD = "names after `::` are checked only in Python files"
_SAYS_NOTHING = (INDETERMINATE_REASON_MARKER, _NOT_PARSED, _TOO_LARGE, _NAMES_UNREAD)

#: How much source one call of `claims_gone_false` parses, over all its
#: records (`_Parsed`). It takes about a second for 2 MiB, and a search waits.
_GONE_FALSE_BYTES = 1024 * 1024

_PYTHON_SUFFIXES = (".py", ".pyi", ".pyw")


def _not_one_file(rel_path: str) -> bool:
    """Whether a path reads as a pattern or as a line in a file (`a.py:12`),
    the two spellings that name no file though one is there."""
    _, colon, line = rel_path.rpartition(":")
    return (
        "*" in rel_path
        or "?" in rel_path
        or (colon == ":" and line.isascii() and line.isdigit())
    )


def _names_unread(rel_path: str) -> str | None:
    """Why no `path::name` claim can hold on a file whose extension is not
    Python's, or None. Read only where the name was not found: some files
    of another extension parse as Python, and a name found there holds. A
    file with no extension may be a Python script."""
    if rel_path.endswith(_PYTHON_SUFFIXES) or "." not in rel_path.rpartition("/")[2]:
        return None
    return (
        f"{_NAMES_UNREAD}, and {rel_path!r} "
        f"is not one — claim the path alone (`{rel_path}`)"
    )


def check_claim(claim: Claim, root: Path, *, annotated: bool = False) -> str | None:
    """The declare-time oracle: None when the claim holds, else why not.

    Promoted from `bench/rot`'s `label_claim` — existence, a top-level
    AST lookup, a literal comparison, and never an inference. The one
    addition is the reason string: the bench needed a label, a refused
    caller needs to know what the tree actually says.

    The `absent` kind is the same oracle with the existence check
    inverted: it holds when NOTHING occupies the resolved path — a
    directory defeats an absence claim exactly as it fails a path
    claim's `is_file()`. Resolution and containment are unchanged, so
    escapes refuse identically for both polarities. Deliberately no
    git-history requirement at the gate: a never-existed path is a
    weaker but not a false absence claim, and history enters on the
    read side, where it already lives.

    `annotated` reads an annotated assignment (``PORT: int = 25``) by its
    value too, for a claim that is stored already: none can be declared on
    one, but an annotation added since makes no claim false.
    """
    target = _resolve_claim_path(root, claim.rel_path)
    if target is None:
        return (
            f"path {claim.rel_path!r} is outside the memory's worktree, and "
            "a claim names a file inside it: leave this claim out"
        )
    occupancy = _occupancy(target)
    if claim.kind == "absent":
        if occupancy is True:
            return (
                f"path {claim.rel_path!r} exists in the worktree — an "
                "absence claim (`!path`) asserts it stays deleted; "
                "remove it, or drop the claim if it is meant to be back"
            )
        if occupancy is None:
            # An absence claim is AFFIRMED by the negative arm, so a
            # stat this process could not complete must never reach it.
            # `Path.exists()` used to: on 3.14 it answers False for
            # EACCES/ESTALE/EIO alike, so a deleted-then-restored file
            # under a directory that later became unreadable kept its
            # `!path` claim affirmed while the file sat on disk — a
            # false clean on the trust path, not a missed alarm.
            return (
                f"path {claim.rel_path!r} {INDETERMINATE_REASON_MARKER} in the "
                "worktree, so its absence cannot be confirmed — an "
                "absence claim is only as good as a stat that answered"
            )
        return None
    if occupancy is None:
        return (
            f"path {claim.rel_path!r} {INDETERMINATE_REASON_MARKER} in the "
            "worktree — the claim may well hold, but nothing here can say so"
        )
    if os.path.isdir(target):
        return (
            f"path {claim.rel_path!r} is a folder — a claim names one file; "
            "claim a file in it, or leave the claim out"
        )
    if not _is_regular_file(target):
        reason = f"path {claim.rel_path!r} does not exist in the worktree"
        if _not_one_file(claim.rel_path):
            reason += " — a claim names one file, not a pattern or a line in a file"
        return reason
    if claim.kind == "path":
        return None
    parsed = _parsed_module(target, claim.rel_path)
    if isinstance(parsed, str):
        return parsed
    return _check_bindings(claim, parsed, annotated=annotated)


def _parsed_module(target: Path, rel_path: str) -> ast.Module | str:
    """The file `target` parsed, or why no name in it can be checked."""
    try:
        if target.stat().st_size > _MAX_MODULE_BYTES:
            return f"{rel_path!r} {_TOO_LARGE} (> {_MAX_MODULE_BYTES} bytes)"
        source = module_text(target.read_bytes())
    except (OSError, ValueError):
        return f"{rel_path!r} {INDETERMINATE_REASON_MARKER}"
    try:
        return ast.parse(source)
    except (SyntaxError, ValueError, RecursionError):
        # Not just SyntaxError: a NUL byte raised ValueError before
        # 3.12, and deeply nested literals raise RecursionError. A file
        # that does not parse cannot support a claim about its bindings.
        return _names_unread(rel_path) or (
            f"{rel_path!r} {_NOT_PARSED}, so no name in it "
            f"can be checked — claim the path alone (`{rel_path}`)"
        )


def claim_false_in(claim: Claim, source: bytes) -> bool:
    """Whether `source`, a file's text as git stores it, contradicts `claim`,
    one on a name (`check_claim`, for a text that is in no working tree, an
    annotated assignment read by its value). A
    text that does not parse or is over the size read contradicts nothing."""
    if len(source) > _MAX_MODULE_BYTES:
        return False
    try:
        parsed = ast.parse(module_text(source))
    except (SyntaxError, ValueError, RecursionError):
        return False
    return _check_bindings(claim, parsed, annotated=True) is not None


def _check_bindings(
    claim: Claim, parsed: ast.Module, *, annotated: bool = False
) -> str | None:
    """The part of `check_claim` that reads the parsed file: None where the
    claimed name is bound as the claim says, else why not."""
    if claim.kind == "symbol":
        for node in parsed.body:
            if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
                if node.name == claim.name:
                    return None
        if any(
            isinstance(node, ast.Assign)
            and len(node.targets) == 1
            and isinstance(node.targets[0], ast.Name)
            and node.targets[0].id == claim.name
            for node in parsed.body
        ):
            return (
                f"`{claim.name}` in {claim.rel_path!r} is a constant, not a "
                "def/class — claim it with its value "
                f"(`{claim.rel_path}::{claim.name}=<value>`), or the path alone"
            )
        return _names_unread(claim.rel_path) or (
            f"`{claim.name}` is not a top-level def/class in "
            f"{claim.rel_path!r} — methods and nested defs are not "
            "top-level bindings; claim the enclosing class or the path"
        )
    # Literal claim. The last binding is what the module holds: `DEBUG = False`
    # with `DEBUG = True` further down is on.
    bound: ast.expr | None = None
    for node in parsed.body:
        targ: ast.expr | None = None
        value: ast.expr | None = None
        if isinstance(node, ast.Assign) and len(node.targets) == 1:
            targ, value = node.targets[0], node.value
        elif annotated and isinstance(node, ast.AnnAssign):
            targ, value = node.target, node.value
        if value is not None and isinstance(targ, ast.Name) and targ.id == claim.name:
            bound = value
    if bound is not None:
        try:
            current = _canonical_repr(ast.literal_eval(bound))
        except Exception:
            return (
                f"`{claim.name}` in {claim.rel_path!r} is not a "
                "literal assignment — claim the path alone instead"
            )
        if current == claim.value:
            return None
        if _UNDECODED in current and _UNDECODED not in claim.value:
            return (
                f"`{claim.name}` in {claim.rel_path!r} "
                f"{INDETERMINATE_REASON_MARKER}: the file is not UTF-8 and names "
                "no encoding"
            )
        return (
            f"`{claim.name}` in {claim.rel_path!r}{_CURRENTLY}"
            f"{current}`, not `{claim.value}` — update the "
            "claim (and the body, if it states the old value)"
        )
    return _names_unread(claim.rel_path) or (
        f"`{claim.name}` is not assigned at module level in "
        f"{claim.rel_path!r} (annotated assignments like "
        f"`{claim.name}: T = ...` are not readable as literal claims; "
        "claim the path alone instead)"
    )


#: What `check_claim` said of a claim on a name, by the claim, its file and the
#: file's stat, the newest last. Every search asks again for its hits, and
#: parsing holds the interpreter: 1 MiB of source stopped every session of the
#: daemon for a second or more, each time.
_CHECKED: OrderedDict[tuple[object, ...], str | None] = OrderedDict()
_CHECKED_CLAIMS = 2_000
_CHECKED_LOCK = threading.Lock()
#: A file changed this shortly ago may change again without a new stat.
_SETTLED_NS = 2_000_000_000


@_caches.register
def _forget_checked() -> None:
    with _CHECKED_LOCK:
        _CHECKED.clear()


def module_text(data: bytes) -> str:
    """A module's bytes as the text Python reads: a byte order mark, which
    editors on Windows write, taken off, and the coding line followed. What
    is in no encoding it names reads as UTF-8, each byte that is none as
    U+FFFD: the names around it are still there to be read."""
    try:
        encoding, _lines = tokenize.detect_encoding(io.BytesIO(data).readline)
        text = data.decode(encoding)
    except (SyntaxError, LookupError, UnicodeDecodeError):
        text = data.decode("utf-8", errors="replace").removeprefix("\ufeff")
    return text.replace("\r\n", "\n").replace("\r", "\n")


class _Parsed:
    """The files one `claims_gone_false` parsed: each once, however many
    claims and records ask of it, and `_GONE_FALSE_BYTES` in all. The first
    is read whatever its size, as one over that would never be."""

    def __init__(self) -> None:
        self._left = _GONE_FALSE_BYTES
        self._files: dict[tuple[object, ...], ast.Module | str] = {}

    def module(
        self, file: tuple[object, ...], target: Path, size: int, rel_path: str
    ) -> ast.Module | str | None:
        """`_parsed_module`, or None where no more is read in this call."""
        if file not in self._files:
            if self._files and size > self._left:
                return None
            self._left -= size
            self._files[file] = _parsed_module(target, rel_path)
        return self._files[file]


def _checked(
    claim: Claim, target: Path, st: os.stat_result, parsed: _Parsed
) -> str | None:
    """What `check_claim` says of a stored claim on a name in the file
    `target`, whose stat was `st` before; kept while the file keeps that stat.
    None too where `parsed` reads no more."""
    file = (
        str(target),
        *(st.st_dev, st.st_ino, st.st_size, st.st_mtime_ns, st.st_ctime_ns),
    )
    key = (claim.render(), *file)
    with _CHECKED_LOCK:
        if key in _CHECKED:
            _CHECKED.move_to_end(key)
            return _CHECKED[key]
    settled = time.time_ns() - max(st.st_mtime_ns, st.st_ctime_ns) > _SETTLED_NS
    module = parsed.module(file, target, st.st_size, claim.rel_path)
    if module is None:
        return None
    reason = (
        module
        if isinstance(module, str)
        else _check_bindings(claim, module, annotated=True)
    )
    if settled and not (reason and claim_reason_is_indeterminate(reason)):
        with _CHECKED_LOCK:
            _CHECKED[key] = reason
            while len(_CHECKED) > _CHECKED_CLAIMS:
                _CHECKED.popitem(last=False)
    return reason


#: What a read says of a claim whose file is not there.
FILE_GONE = "the file is gone"


class FalseClaim(NamedTuple):
    """A claim the tree contradicts: ``<claim>: <what the tree says>``, and
    the whole path of its file when that is what is gone."""

    said: str
    gone: str | None = None


#: The most characters of a value a read quotes: it is the file's, and a table
#: in it can be any size.
_VALUE_SHOWN = 80


def _says(claim: Claim, reason: str) -> str:
    """What the tree says of `claim`, out of `check_claim`'s `reason`: without
    the advice to whoever declares it, with the start of a long value alone,
    and with no credential the file holds under that name now."""
    head, quotes, rest = reason.partition(_CURRENTLY)
    if claim.kind != "literal" or not quotes:
        return reason.partition(" — ")[0].partition(" (annotated")[0]
    value = rest.rpartition(f"`, not `{claim.value}`")[0]
    if secret_spans(f"{claim.name} = {value}"):
        return f"{head} has another value, which reads as a credential"
    return f"{head}{_CURRENTLY}{_clipped(value)}`, not `{_clipped(claim.value)}`"


def _clipped(value: str) -> str:
    return value if len(value) <= _VALUE_SHOWN else value[:_VALUE_SHOWN] + "…"


def _stated(claim: Claim) -> str:
    """`claim` as it is declared, with the start of a long value alone."""
    return replace(claim, value=_clipped(claim.value)).render()


def refused_claim(claim: Claim, reason: str) -> tuple[str, str]:
    """`claim` and `check_claim`'s `reason` as the refusal of a check quotes
    them: a value as a read says it (`_says`), and the advice kept."""
    if claim.kind == "literal" and _CURRENTLY in reason:
        reason = f"{_says(claim, reason)} — {reason.rpartition(' — ')[2]}"
    return _stated(claim), reason


def claims_gone_false(
    records: Iterable[tuple[str, list[str], str | Path]],
    *,
    left_out: Callable[[str], bool] = lambda _path: False,
) -> dict[str, list[FalseClaim]]:
    """The claims the tree contradicts, by record: `records` gives each
    record's id, its stored claims and the root they are read at, and the
    answer gives, for each id with any, what it says (`FalseClaim`).

    The commit leg has nothing to count from for a record no verify has
    stamped, and for a stamped one it does not say whether a claim still
    holds, so the claim is asked again. A file that is
    not there convicts, unless `left_out` says that the checkout leaves it
    out; the path drift names one only where the text cites it. A file that
    is there convicts a name when it was read for its names: one that could
    not be read, does not parse, is over the size `check_claim` reads or past
    this call's `_GONE_FALSE_BYTES` says nothing. The next call goes on from
    there, since what was asked is kept (`_CHECKED`)."""
    parsed = _Parsed()
    found: dict[str, list[FalseClaim]] = {}
    for record_id, stored, base in records:
        try:
            claims = load_claims(stored)
            said = _gone_false(claims, Path(base), parsed, left_out)
        except Exception:  # noqa: BLE001 - one record's, never the whole read's
            _LOG.warning("a memory's claims could not be read again", exc_info=True)
            continue
        if said:
            found[record_id] = said
    return found


def _gone_false(
    claims: list[Claim],
    root: Path,
    parsed: _Parsed,
    left_out: Callable[[str], bool],
) -> list[FalseClaim]:
    """`claims_gone_false` for one record: what the tree at `root` says
    against its claims."""
    said: list[FalseClaim] = []
    for claim in claims:
        if claim.kind == "absent":
            continue
        target = _resolve_claim_path(root, claim.rel_path)
        if target is None:
            continue
        if _occupancy(target) is False:
            path = str(root / claim.rel_path)
            if not left_out(path):
                said.append(FalseClaim(f"{claim.render()}: {FILE_GONE}", path))
            continue
        if claim.kind == "path":
            continue
        try:
            if not _is_regular_file(target):
                continue
            st = target.stat()
        except (OSError, ValueError):
            continue
        reason = _checked(claim, target, st, parsed)
        if reason is None or _reason_says(reason, *_SAYS_NOTHING):
            continue
        said.append(FalseClaim(f"{_stated(claim)}: {_says(claim, reason)}"))
    return said


def _binding_token(content: str) -> tuple[str, str] | None:
    """Map a changed line to at most one column-0 binding, or None.

    No `lstrip` — see `_DEF_RE`'s note. This discipline (column-0
    matching on the changed lines themselves) is the entire difference
    between the measured detector and a name-grep; it is what excludes
    methods, nested defs, keyword arguments (`foo(TIMEOUT=30)`) and
    dict entries (`"TIMEOUT": 30`).
    """
    match = _DEF_RE.match(content)
    if match:
        return ("def", match.group(1))
    match = _ASSIGN_RE.match(content)
    if match:
        return ("assign", match.group(1))
    return None


def _rhs_repr(content: str) -> str | None:
    """The assignment's right-hand side, normalised to canonical repr.

    Matching `Claim.value`, which is itself
    `_canonical_repr(ast.literal_eval(...))`, is what makes the
    comparison type-sensitive: `30` and `30.0` must not compare equal —
    the bench treats that change as genuine drift.
    """
    _, sep, rhs = content.partition("=")
    if not sep:
        return None
    try:
        return _canonical_repr(ast.literal_eval(rhs.strip()))
    except Exception:
        return None


def string_fragment(content: str) -> str | None:
    """The decoded text of a source line that is a bare string literal.

    Python implicit concatenation means a long constant's LOGICAL lines
    and the file's PHYSICAL lines are different objects — a logical line
    routinely spans several physical ones. Measured on the bench corpus,
    whole-line anchors missed 12 of the 20 literal claims that actually
    went false, every one a multi-line tool description. So invert it:
    decode each changed physical line back to the text it contributes,
    and ask whether that text appears ANYWHERE in the claimed value.
    `ast.literal_eval` rather than string surgery because the source
    carries escapes (`\\"`, `\\n`) the value does not.

    Returns None for a line that is not a self-contained string literal.
    """
    stripped = content.strip().rstrip(",")
    # A trailing `)` closes the enclosing parenthesised concatenation,
    # not the string; leading `(` opens it. Neither belongs to the
    # literal.
    stripped = stripped.removesuffix(")").removeprefix("(").strip()
    if not stripped or stripped[0] not in "\"'":
        return None
    try:
        decoded = ast.literal_eval(stripped)
    except Exception:
        return None
    return decoded if isinstance(decoded, str) else None


def anchors_from_value(value: str) -> tuple[str, ...]:
    """Whole-line content addresses for a multi-line literal.

    Kept alongside `string_fragment` because it catches the case that
    one misses: a value whose physical and logical lines DO coincide (a
    triple-quoted block), where the changed line is not a self-contained
    string literal and so decodes to nothing. Derived from the claimed
    VALUE, which is in the memory record, so drift detection has the
    same material the bench's firewall allowed.
    """
    try:
        literal = ast.literal_eval(value)
    except Exception:
        return ()
    if not isinstance(literal, str) or "\n" not in literal:
        return ()
    seen: dict[str, None] = {}
    for line in literal.split("\n"):
        stripped = line.strip()
        if len(stripped) >= _MIN_ANCHOR_CHARS:
            seen[stripped] = None
    return tuple(seen)


#: Extended header lines that change the header's own path: a deletion, a
#: creation, a mode change.
_PATH_HEADERS = ("deleted file mode ", "new file mode ", "old mode ", "new mode ")
#: Extended header lines that name their path (a rename's source is gone).
#: The streams `origin` reads print no renames (`diff.renames=false`); a
#: stream that does is read all the same.
_NAMED_HEADERS = ("rename from ", "rename to ", "copy to ")


def _header_path(rest: str) -> str:
    """P, where `rest`, what follows ``diff --git ``, is ``a/P b/P``; ""
    where the two sides name different paths (a rename's own lines name
    them) or the line is not that shape."""
    n, odd = divmod(len(rest) - 5, 2)
    if n < 1 or odd or not rest.startswith("a/") or rest[2 + n : 5 + n] != " b/":
        return ""
    return rest[2 : 2 + n] if rest[2 : 2 + n] == rest[5 + n :] else ""


class _Headers:
    """The extended header of each ``diff --git`` section, between its
    ``diff --git`` line and its ``---``/``+++`` lines or first hunk. A
    section that deletes or creates an empty file, changes only a file's
    mode, or renames a file whole has no ``---``/``+++`` lines and no hunk,
    so its header is all that says the path changed: the path is touched
    (deleted, too, for a deletion or a rename's source), and the commit is
    kept in `only` for the path, since no line of it carries the commit."""

    def __init__(self) -> None:
        self.only: dict[str, set[str]] = {}
        self._path = ""
        self._open = False
        self._touched: set[str] = set()

    def start(self, line: str, sha: str) -> None:
        """A ``diff --git`` line or a commit mark: the open section ends."""
        self.close(sha)
        self._open = line.startswith("diff --git ")
        self._path = _header_path(line[11:]) if self._open else ""

    def close(self, sha: str) -> None:
        for path in self._touched:
            self.only.setdefault(path, set()).add(sha)
        self._open = False
        self._touched = set()

    def body(self) -> None:
        """A ``---``, ``+++`` or hunk line: the section carries lines."""
        self._open = False
        self._touched = set()

    def read(self, line: str, files: set[str], deleted: set[str]) -> bool:
        """Whether `line` is an extended header line that touches a path,
        which it records."""
        if not self._open:
            return False
        if line.startswith(_PATH_HEADERS):
            path, gone = self._path, line.startswith("deleted ")
        else:
            prefix = next((p for p in _NAMED_HEADERS if line.startswith(p)), "")
            path, gone = line[len(prefix) :], prefix == "rename from "
            if not prefix:
                return False
        if path:
            files.add(path)
            if gone:
                deleted.add(path)
            self._touched.add(path)
        return True


def hunk_lines(line: str) -> int | None:
    """The lines a ``-U0`` hunk whose header is `line` holds, removed and
    added together, or None where `line` is no hunk header: the count
    `build_binding_index` reads a hunk's lines by, which the producer
    (`origin_gitfiles._dequote_patch_headers`) reads them past by too."""
    match = _HUNK_RE.match(line)
    if match is None:
        return None
    return int(match.group(2) or 1) + int(match.group(4) or 1)


def _patch_header_path(
    line: str, path: str, files: set[str], deleted: set[str]
) -> str | None:
    """Read a file header into the path sets; None for another record."""
    if line.startswith("+++ "):
        target = line[4:].strip()
        if target == "/dev/null":
            if path:
                deleted.add(path)
        else:
            path = target[2:] if target.startswith("b/") else target
            files.add(path)
        return path
    if line.startswith("--- "):
        if line.startswith("--- a/"):
            path = line[6:].strip()
            files.add(path)
        return path
    return None


def build_binding_index(diff_text: str) -> dict[str, Any]:
    """Parse one `git log -p -U0` stream into a claim-agnostic index.

    THE SIGNATURE IS THE GUARANTEE: one argument, the diff text. This
    function cannot see a claim, so it cannot be accused of looking one
    up. Every claim-specific decision happens later, against this index.

    At `-U0` a hunk contains exactly `b` removed and `d` added lines and
    no context, so consumption is exact rather than greedy, and the
    `minus == b and plus == d` check turns a malformed parse into a loud
    failure instead of a quietly under-counting detector. That matters
    because file content can itself contain `diff --git` and `@@` lines.
    A ``\\ No newline at end of file`` marker is not a hunk line and is
    not counted as one: it follows the removed side's last line, mid-hunk,
    wherever an edit reaches a last line without a newline, and counted
    there it ended the hunk one line early and read as a mismatch. A
    section whose header alone says its path changed (an empty file
    deleted or created, a mode changed, a file renamed whole) touches the
    path all the same (`_Headers`), and `header_only` names the commit. A
    record mark is read only with the full hash ``%H`` prints; any other
    is a mismatch, and names no commit (ENG-220's re-review).
    `unindexed_commits` preserves records with no ordinary diff, such as
    a merge, beside records whose files were indexed (ENG-260).
    """
    bindings: dict[tuple[str, str, str], dict[str, Any]] = {}
    changed_text: dict[str, dict[str, set[str]]] = {}
    changed_fragments: dict[str, dict[str, set[str]]] = {}
    deleted: set[str] = set()
    files: set[str] = set()
    commits: set[str] = set()
    file_commits: set[str] = set()
    hunks = 0
    mismatches = 0

    sha = ""
    path = ""
    headers = _Headers()
    lines = diff_text.split("\n")
    i = 0
    while i < len(lines):
        line = lines[i]
        i += 1
        if line.startswith(COMMIT_MARK):
            headers.start(line, sha)
            path = ""
            mark = line[1:].strip()
            if not _MARK_HASH_RE.fullmatch(mark):
                mismatches += 1
                continue
            sha = mark
            commits.add(sha)
            continue
        if line.startswith("diff --git "):
            headers.start(line, sha)
            file_commits.add(sha)
            path = ""
            continue
        if headers.read(line, files, deleted):
            continue
        if line.startswith(("--- ", "+++ ", "@@")):
            headers.body()
        header_path = _patch_header_path(line, path, files, deleted)
        if header_path is not None:
            path = header_path
            continue
        if not line.startswith("@@"):
            continue
        match = _HUNK_RE.match(line)
        if not match or not path:
            continue
        hunks += 1
        removed = int(match.group(2) or 1)
        added = int(match.group(4) or 1)
        minus = plus = 0
        while minus + plus < removed + added and i < len(lines):
            body_line = lines[i]
            i += 1
            if body_line.startswith("\\"):
                continue
            if body_line.startswith("-"):
                minus += 1
                side = "removed"
            elif body_line.startswith("+"):
                plus += 1
                side = "added"
            else:
                # Not a hunk body line at -U0 — the stream is not shaped
                # the way this parser assumes. Back up and let the outer
                # loop resynchronise on the next header.
                i -= 1
                break
            content = body_line[1:]
            stripped = content.strip()
            if len(stripped) >= _MIN_ANCHOR_CHARS:
                changed_text.setdefault(path, {}).setdefault(stripped, set()).add(sha)
            fragment = string_fragment(content)
            if fragment is not None and len(fragment.strip()) >= _MIN_ANCHOR_CHARS:
                changed_fragments.setdefault(path, {}).setdefault(fragment, set()).add(
                    sha
                )
            token = _binding_token(content)
            if token is None:
                continue
            key = (path, token[0], token[1])
            entry = bindings.setdefault(
                key,
                {
                    "commits": set(),
                    "adds": 0,
                    "removes": 0,
                    "edit_lines": 0,
                    "rhs_added": set(),
                    "rhs_removed": set(),
                },
            )
            entry["commits"].add(sha)
            entry["edit_lines"] += 1
            if side == "added":
                entry["adds"] += 1
            else:
                entry["removes"] += 1
            if token[0] == "assign":
                rhs = _rhs_repr(content)
                if rhs is not None:
                    entry[f"rhs_{side}"].add(rhs)
        if minus != removed or plus != added:
            mismatches += 1
    headers.close(sha)

    return {
        "bindings": bindings,
        "changed_text": changed_text,
        "changed_fragments": changed_fragments,
        "deleted": deleted,
        "files": files,
        "header_only": headers.only,
        "commits": len(commits),
        "unindexed_commits": commits - file_commits,
        "hunks": hunks,
        "parse_mismatches": mismatches,
    }


def claim_level_drift(cite: Claim, index: dict[str, Any]) -> dict[str, Any]:
    """Score one claim against the index. Two tiers, both reported.

    STRICT is the verdict channel: the binding NET-DISAPPEARED (more
    removals than re-additions), the asserted value was removed and not
    put back, a content anchor moved, or the file is gone. Every route by
    which the bench oracle can return "false" — rename, delete,
    de-top-level by indentation, move-and-re-export — puts the
    `def`/`class` line itself into a hunk, so narrowing this far costs
    no recall.

    WEAK is "the binding was touched at all". On the 30-repository
    corpus it costs 1.1 alerts per catch at 94% precision — the tier
    `verify.resolve_commit_drift_count` escalates on, because a touched
    binding is exactly the spot-check-this signal, while STRICT alone
    would go quiet on in-place edits that changed what the line says.

    The ABSENT kind inverts both tiers' polarity: weak = the claimed
    path was touched at all in the window, strict = touched and NOT
    net-deleted — the window re-created a path the claim asserts stays
    gone. Additive branch on a kind the measured corpus never contains;
    the three measured kinds' code paths are untouched.

    A BODY-ONLY EDIT IS DELIBERATELY NOT DRIFT. The oracle matches a
    definition by `.name` and never inspects its contents, so a body
    edit leaves the label `still_true` BY CONSTRUCTION — pinned by
    `test_pure_reformat_is_not_drift` in the bench. Counting body churn
    could therefore only manufacture false positives, never a catch.
    """
    path_gone = cite.rel_path in index["deleted"]
    empty: dict[str, Any] = {
        "commits": set(),
        "adds": 0,
        "removes": 0,
        "edit_lines": 0,
        "rhs_added": set(),
        "rhs_removed": set(),
    }
    anchor_commits = 0
    value_gone = False
    anchor_shas: set[str] = set()

    if cite.kind == "path":
        entry = empty
        strict = path_gone
        weak = path_gone
    elif cite.kind == "absent":
        # Polarity mirror of the path kind. The window STARTS absent
        # (the declare-time oracle gated on absence), so a window
        # showing both a touch and a deletion can only be
        # add-then-delete — it ends absent, and weak-only is correct.
        # The set-based index cannot order events, but the invariant
        # closes the gap; the one degradation (add-delete-add in a
        # single window reads weak-only) is caught by the verify gate
        # on the next stamp attempt.
        entry = empty
        touched = [
            path
            for path in index["files"]
            if path == cite.rel_path or path.startswith(cite.rel_path.rstrip("/") + "/")
        ]
        strict = any(path not in index["deleted"] for path in touched)
        weak = bool(touched)
    elif cite.kind == "symbol":
        entry = index["bindings"].get((cite.rel_path, "def", cite.name), empty)
        strict = path_gone or (entry["removes"] - entry["adds"]) > 0
        weak = path_gone or bool(entry["commits"])
    else:
        entry = index["bindings"].get((cite.rel_path, "assign", cite.name), empty)
        value_gone = (
            cite.value in entry["rhs_removed"] and cite.value not in entry["rhs_added"]
        )
        per_file = index["changed_text"].get(cite.rel_path, {})
        hit = anchor_shas
        for anchor in anchors_from_value(cite.value):
            hit |= per_file.get(anchor, set())
        # Substring containment, the direction that survives implicit
        # concatenation — see `string_fragment`.
        try:
            claimed = ast.literal_eval(cite.value)
        except Exception:
            claimed = None
        if isinstance(claimed, str):
            for fragment, shas in (
                index["changed_fragments"].get(cite.rel_path, {}).items()
            ):
                if fragment in claimed:
                    hit |= shas
        anchor_commits = len(hit)
        strict = path_gone or value_gone or anchor_commits > 0
        weak = path_gone or bool(entry["commits"]) or anchor_commits > 0

    # `binding_shas` / `anchor_shas` are additive keys the product's
    # commit counting reads (`verify.resolve_commit_drift_count` unions
    # them into an exact distinct-commit count); the bench scores only
    # the original keys. A path claim carries neither — the caller
    # attributes a gone path to the post-since commits touching it,
    # since the deletion commit's identity never entered this index.
    return {
        "cite_commits": len(entry["commits"]) + anchor_commits,
        "cite_edit_lines": entry["edit_lines"],
        "anchor_commits": anchor_commits,
        "value_gone": value_gone,
        "strict": strict,
        "weak": weak,
        "binding_shas": set(entry["commits"]),
        "anchor_shas": anchor_shas,
    }
