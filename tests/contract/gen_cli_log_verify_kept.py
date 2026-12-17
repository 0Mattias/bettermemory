"""``bettermemory log verify`` when a writer commits while it runs (POSIX).

A closed WAL store is read through a private copy (`store_schema._snapshot`
inside `connect_read_only`), and the head file beside the store is read
later, when the chain is checked (`Store.log_verify`). A writer that
commits between the two moves the head past the copy's last row. The reference reports that as a
removed tail: status ``tampered`` on stdout and exit 1. This build ends
with its one kept-changing line on stderr and exit 1 (stated difference
D1, Linear ENG-320; `StoreFile::copy_is_behind`).

Each case rebuilds a case of `store_files.jsonl` under a fresh root, as
`gen_cli_log_verify_process` does, and runs ``python -m bettermemory log
verify`` as a child with the root as its home, config, store, keys and
state directories. In the child `store_schema._snapshot` is wrapped to
note the copy it took, and `Store.log_verify` to run first, for a case
with ``writer`` and once a copy was taken, a writer that opens the source
store and commits one record through `Store.put_memory`; then the check
goes on over the copy and reads the head file the writer moved. The write
lands after the open read the key ring's state and before the head is
read, where `cli::log_verify::verify_with` runs its ``between`` in this
build (a write inside `_snapshot` itself would land before that state
read too, and the reference would also warn that the key ring holds a
history the file does not carry). A case without ``writer`` runs both
wrappers with nothing in them, so the wrappers are shown to change no
report.

The row holds this build's answer (``code``, ``out``, ``err``, the root
spelled ``<root>``). Where the two differ the row also holds the
reference's own answer, recorded from the child's run, under
``reference`` and ``"difference": "D1"``; `eng_320` computes the corrected
answer from the reference's run. Every other row is the reference's answer
as recorded.

POSIX only, as its sibling is: the store is selected by the POSIX
configuration rules.
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path
from typing import Any

from . import gen_store_files
from ._common import jsonl
from .gen_cli_log_verify_process import ROOT, _environment

NAME = "cli_log_verify_kept_posix"

#: The line `cli::log_verify::unread` writes for
#: `StoreError::KeptChanging` (store/mod.rs).
KEPT_CHANGING = (
    "bettermemory: log verify stopped: the store's log could not be read: "
    "the store kept changing while it was checked; nothing was found wrong; "
    "run the check again\n"
)

STATED_DIFFERENCES = {
    "D1": (
        "ENG-320: a writer commits between the read-only copy and the head "
        "read; the reference reports tampered on stdout, this build prints "
        "the kept-changing line on stderr; both exit 1"
    ),
}

#: A head file naming a row past the intact store's last (seq 8), written
#: before the copy is taken: the head is ahead and nobody wrote the store.
_HEAD_AHEAD = [
    {"write": ".head", "hex": ('{"seq": 9, "mac": "' + "0" * 64 + '"}').encode().hex()}
]

#: Each case: its name, the case of `store_files.jsonl` it starts from, the
#: edits made to it before the command runs (`gen_store_files.apply`), and
#: whether a writer commits one record once the copy is taken.
CASES: tuple[tuple[str, str, list[dict[str, Any]], bool], ...] = (
    ("write_after_the_copy", "intact", [], True),
    ("quiet", "intact", [], False),
    ("tail_removed_before_the_copy", "truncated_tail", [], False),
    ("head_ahead_before_the_copy", "intact", _HEAD_AHEAD, False),
)

#: The child: `_snapshot` wrapped, then the module run as ``python -m``.
#: The record is fixed (id, times, body), so the writer's row is the same
#: on every run; no row of the file holds its bytes.
_CHILD = """
import os
import runpy
import sys
from datetime import UTC, datetime
from pathlib import Path

from bettermemory import store_schema

_taken = store_schema._snapshot
_writes = [int(os.environ.pop("BM_GEN_WRITES"))]


def _write(path):
    from bettermemory.models import Memory
    from bettermemory.store import Store

    when = datetime(2001, 2, 3, 4, 5, 6, tzinfo=UTC)
    store = Store.open(path, keys_dir=Path(os.environ["BETTERMEMORY_KEYS_DIR"]))
    try:
        store.put_memory(
            Memory(
                id="01HZZZZZZZZZZZZZZZZZZZZZZZ",
                scopes=["global"],
                body="a record written after the copy was taken",
                confidence="high",
                source="explicit-statement",
                created=when,
                updated=when,
            )
        )
    finally:
        store.close()


_copied = []


def _snapshot(path):
    taken = _taken(path)
    if taken is not None:
        _copied.append(path)
    return taken


store_schema._snapshot = _snapshot

from bettermemory.store import Store

_verify = Store.log_verify


def _log_verify(self, *args, **kwargs):
    if _copied and _writes[0]:
        _writes[0] -= 1
        _write(_copied[-1])
    return _verify(self, *args, **kwargs)


Store.log_verify = _log_verify
sys.argv = ["bettermemory", *sys.argv[1:]]
runpy.run_module("bettermemory", run_name="__main__", alter_sys=True)
"""


def eng_320(reference: dict[str, Any]) -> dict[str, Any]:
    """D1: this build's answer where the reference read a head a writer
    moved past the copy as a removed tail. The status stays the
    reference's; nothing is written on stdout; stderr holds the one
    kept-changing line."""
    if reference["code"] != 1 or "log verify: tampered\n" not in reference["out"]:
        raise AssertionError(f"the reference did not report tampered: {reference}")
    return {"code": reference["code"], "out": "", "err": KEPT_CHANGING}


def _run(
    bases: dict[str, Any],
    case: tuple[str, str, list[dict[str, Any]], bool],
    scratch: Path,
) -> dict[str, Any]:
    name, store, ops, writer = case
    root = scratch / name
    for part in ("me", "xdg", "state"):
        (root / part).mkdir(parents=True)
    _, base, recipe = gen_store_files.cases(bases)[store]
    gen_store_files._materialize(bases, base, recipe, root / "store")
    gen_store_files.apply(ops, root / "store")
    env = _environment(root, {})
    env["BM_GEN_WRITES"] = "1" if writer else "0"
    done = subprocess.run(
        [sys.executable, "-S", "-c", _CHILD, "log", "verify"],
        cwd=root / "me",
        env=env,
        capture_output=True,
        timeout=300,
        check=False,
    )

    def scrubbed(raw: bytes) -> str:
        return raw.decode("utf-8").replace(str(root), ROOT)

    answer: dict[str, Any] = {
        "code": done.returncode,
        "out": scrubbed(done.stdout),
        "err": scrubbed(done.stderr),
    }
    if "Traceback (most recent call last)" in answer["err"]:
        raise AssertionError(f"{name}: the reference raised: {answer['err']}")
    row: dict[str, Any] = {"case": name, "store": store, "writer": writer}
    if ops:
        row["ops"] = ops
    if writer:
        row.update(eng_320(answer))
        row["reference"] = answer
        row["difference"] = "D1"
    else:
        row.update(answer)
    return row


def generate() -> dict[str, bytes]:
    bases = gen_store_files.load_bases()
    with tempfile.TemporaryDirectory() as tmp:
        scratch = Path(tmp).resolve()
        rows = [_run(bases, case, scratch) for case in CASES]
    header = {
        "fixture": NAME,
        "cases": len(rows),
        "argv": ["log", "verify"],
        "stated_differences": STATED_DIFFERENCES,
    }
    return {f"{NAME}.jsonl": jsonl([header, *rows])}
