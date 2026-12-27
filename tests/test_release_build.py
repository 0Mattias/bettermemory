"""The release's files are built with the build backend, and every package
it needs, held to one version and its hashes (`tools/build-requirements.txt`).
`uv build` does not read uv.lock: left to itself it takes them as PyPI serves
them that day."""

from __future__ import annotations

import re
import tomllib
from pathlib import Path
from typing import Any

import yaml

REPO = Path(__file__).resolve().parents[1]
REQUIREMENTS = "tools/build-requirements.txt"


def _build_steps() -> list[dict[str, Any]]:
    text = (REPO / ".github/workflows/release.yml").read_text(encoding="utf-8")
    steps: list[dict[str, Any]] = yaml.safe_load(text)["jobs"]["build"]["steps"]
    return steps


def test_the_release_builds_with_the_pinned_backend() -> None:
    runs = [str(step.get("run", "")) for step in _build_steps()]
    builds = [run.strip() for run in runs if "uv build" in run]
    assert builds == [f"uv build --build-constraint {REQUIREMENTS} --require-hashes"]


def test_the_files_are_built_before_the_dev_packages_are_installed() -> None:
    steps = _build_steps()
    runs = [str(step.get("run", "")) for step in steps]
    (built,) = [i for i, run in enumerate(runs) if "uv build" in run]
    (uploaded,) = [
        i for i, s in enumerate(steps) if "upload-artifact" in str(s.get("uses", ""))
    ]
    gates = [i for i, run in enumerate(runs) if re.search(r"\buv (sync|run)\b", run)]
    assert built < uploaded < min(gates)


def test_the_build_job_names_its_uv_and_restores_no_cache() -> None:
    """uv is what checks every hash, and does not for a cached package."""
    (setup,) = [s for s in _build_steps() if "setup-uv" in str(s.get("uses", ""))]
    assert re.fullmatch(r"\d+\.\d+\.\d+", str(setup["with"]["version"]))
    assert setup["with"]["enable-cache"] is False


def test_every_build_package_is_held_to_its_hashes() -> None:
    """`--require-hashes` stops at a package the file lists without a hash,
    so that is found here instead of on the day of a release."""
    text = (REPO / REQUIREMENTS).read_text(encoding="utf-8").replace("\\\n", " ")
    pinned = {}
    for entry in text.splitlines():
        if not entry.strip() or entry.lstrip().startswith("#"):
            continue
        found = re.fullmatch(
            r"([a-z0-9-]+)==([0-9][0-9A-Za-z.]*)(?:\s+--hash=sha256:[0-9a-f]{64})+\s*",
            entry,
        )
        assert found, f"not `name==version` with its sha256 hashes: {entry!r}"
        pinned[found[1]] = found[2]
    project = tomllib.loads((REPO / "pyproject.toml").read_text(encoding="utf-8"))
    assert set(project["build-system"]["requires"]) <= pinned.keys()
