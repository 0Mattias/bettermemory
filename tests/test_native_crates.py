"""The native program's crates in the SBOM, the audit and the notices that a
platform wheel carries."""

from __future__ import annotations

import datetime as dt
import json
from pathlib import Path
from types import ModuleType
from typing import Any

import pytest

from tests.test_audit_lock import _load

REPO = Path(__file__).resolve().parents[1]
_load("_uvlock")
cargolock: ModuleType = _load("_cargolock")
audit_lock: ModuleType = _load("audit_lock")
sbom: ModuleType = _load("sbom")
notices: ModuleType = _load("native_notices")

LOCK = """
version = 4
[[package]]
name = "own"
version = "0.1.0"
dependencies = ["two_words 1.0.0", "one"]
[[package]]
name = "one"
version = "2.0.0+7"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "aa"
[[package]]
name = "two_words"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "bb"
dependencies = ["one"]
[[package]]
name = "two_words"
version = "2.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "cc"
"""


def test_a_cargo_lock_reads_as_its_crates(tmp_path: Path) -> None:
    lock = tmp_path / "Cargo.lock"
    lock.write_text(LOCK, encoding="utf-8")
    crates = cargolock.load(lock)
    assert [c.purl for c in crates] == [
        "pkg:cargo/one@2.0.0%2B7",
        "pkg:cargo/two_words@1.0.0",
        "pkg:cargo/two_words@2.0.0",
    ]
    assert crates[1].needs == (("one", "2.0.0+7"),)


@pytest.mark.parametrize(
    "text",
    [
        LOCK.replace("registry+https://github.com/rust-lang/", "git+https://x/"),
        LOCK.replace('checksum = "bb"', ""),
        "[[package]",
        "package = 3",
    ],
)
def test_a_lock_that_cannot_be_vouched_for_is_refused(
    tmp_path: Path, text: str
) -> None:
    lock = tmp_path / "Cargo.lock"
    lock.write_text(text, encoding="utf-8")
    with pytest.raises(cargolock._uvlock.LockError):
        cargolock.load(lock)


def test_the_sbom_lists_every_crate_of_the_real_lock(tmp_path: Path) -> None:
    out = tmp_path / "sbom.json"
    cargo = REPO / "native" / "Cargo.lock"
    args = ["--lock", str(REPO / "uv.lock"), "--cargo-lock", str(cargo)]
    assert sbom.main([*args, "--out", str(out)]) == 0
    document = json.loads(out.read_text(encoding="utf-8"))
    listed = {c["bom-ref"] for c in document["components"]}
    assert {c.purl for c in cargolock.load(cargo)} <= listed
    listed.add(document["metadata"]["component"]["bom-ref"])
    assert {need for g in document["dependencies"] for need in g["dependsOn"]} <= listed


def test_the_audit_asks_about_the_crates(
    tmp_path: Path, capsys: pytest.CaptureFixture[str]
) -> None:
    lock = tmp_path / "Cargo.lock"
    lock.write_text(LOCK, encoding="utf-8")
    vuln: dict[str, Any] = {
        "id": "RUSTSEC-2026-0001",
        "summary": "bad",
        "affected": [
            {
                "package": {"ecosystem": ecosystem, "name": "two_words"},
                "ranges": [{"events": [{"introduced": "0"}, {"fixed": fixed}]}],
            }
            for ecosystem, fixed in (("crates.io", "1.0.1"), ("PyPI", "9"))
        ],
    }
    fixture = tmp_path / "osv.json"
    results = {"two-words@1.0.0": {"vulns": [{"id": vuln["id"]}]}}
    fixture.write_text(json.dumps({"results": results, "vulns": {vuln["id"]: vuln}}))
    ignore = tmp_path / "ignore.toml"
    ignore.write_text("")
    args = ["--lock", str(REPO / "uv.lock"), "--cargo-lock", str(lock)]
    args += ["--offline", str(fixture), "--ignore-file", str(ignore)]
    assert audit_lock.main([*args, "--format", "json"]) == 1
    report = json.loads(capsys.readouterr().out)
    assert report["packages"]["native"] == 3
    (found,) = report["findings"]
    assert (found["package"], found["set"], found["fixed"]) == (
        "two_words",
        "native",
        ["1.0.1"],
    )
    ignore.write_text(
        '[[ignore]]\nid = "RUSTSEC-2026-0001"\npackage = "two_words"\n'
        'reason = "test"\nexpires = 2026-12-31\n'
    )
    assert audit_lock.main(args, today=dt.date(2026, 12, 30)) == 0


def test_osv_is_asked_by_the_crates_own_ecosystem() -> None:
    asked: list[dict[str, Any]] = []

    class Osv:
        def querybatch(self, queries: list[dict[str, Any]]) -> list[dict[str, Any]]:
            asked.extend(queries)
            return [{} for _ in queries]

    audit_lock.query(Osv(), [audit_lock.Locked("a_b", "1", "native", "crates.io")])
    assert asked == [
        {"package": {"name": "a_b", "ecosystem": "crates.io"}, "version": "1"}
    ]


def _crate(at: Path, name: str, license_text: str | None, text: str) -> dict[str, Any]:
    folder = at / name
    folder.mkdir()
    if text:
        (folder / "LICENSE").write_text(text, encoding="utf-8")
    return {
        "id": name,
        "name": name,
        "version": "1.0.0",
        "license": license_text,
        "manifest_path": str(folder / "Cargo.toml"),
        "source": "registry",
        "targets": [],
    }


def test_the_notices_hold_what_is_compiled_in_and_nothing_else(tmp_path: Path) -> None:
    program = _crate(tmp_path, "own", "MIT", "")
    program |= {"source": None, "targets": [{"name": "bettermemory", "kind": ["bin"]}]}
    packages = [
        program,
        _crate(tmp_path, "used", "MIT/Apache-2.0", "the text"),
        _crate(tmp_path, "below", "MIT", "the text"),
        _crate(tmp_path, "only-tests", "MIT", "other"),
        _crate(tmp_path, "copyleft", "GPL-3.0-only", ""),
    ]

    def dep(name: str, kind: str | None = None) -> dict[str, Any]:
        return {"pkg": name, "dep_kinds": [{"kind": kind}]}

    own = [dep("used"), dep("only-tests", "dev"), dep("copyleft", "build")]
    needs = {"own": own, "used": [dep("below")]}
    nodes = [{"id": p["id"], "deps": needs.get(p["id"], [])} for p in packages]
    metadata = {"packages": packages, "resolve": {"nodes": nodes}}
    found = notices.compiled_in(metadata)
    assert [p["name"] for p in found] == ["below", "copyleft", "used"]
    text = notices.render(found, ["std text"])
    assert text.count("the text") == 1
    assert "below 1.0.0\nused 1.0.0\n\nthe text" in text
    assert "only-tests" not in text
    policy = sbom.load_policy(REPO / "tools" / "license-policy.toml")
    assert notices.problems(found, policy) == [
        "copyleft 1.0.0: license GPL-3.0-only is denied",
        "copyleft 1.0.0: its source holds no license text",
    ]
