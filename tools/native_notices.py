#!/usr/bin/env python3
"""The licenses of what is compiled into the native program.

    python3 tools/native_notices.py --target TRIPLE [--manifest native/Cargo.toml]
        [--policy tools/license-policy.toml] [--out FILE]

A platform wheel carries a program with other people's code compiled in, and
their licenses ask that the notice goes with it. This writes that file: every
crate the program is built from on `--target` with its version and license, then
each license text its source holds, once. release.yml runs it beside the build,
and hatch_build.py packs it next to the program.

It also holds each crate's declared license to tools/license-policy.toml, as
tools/sbom.py does for the Python packages. Exit status 0 when written, 1 when a
license fails the policy or a crate ships no text, 2 when cargo or the policy
cannot be read. Stdlib only.
"""

from __future__ import annotations

import argparse
import json
import subprocess
import sys
from collections.abc import Mapping, Sequence
from pathlib import Path
from typing import Any

import sbom

PROGRAM = "bettermemory"
_NAMES = ("LICEN", "COPYING", "NOTICE", "COPYRIGHT", "UNLICENSE")


def _said(command: Sequence[str], where: Path) -> str:
    try:
        done = subprocess.run(command, cwd=where, capture_output=True, text=True)
    except OSError as exc:
        raise sbom.UsageError(f"{command[0]}: {exc}") from exc
    if done.returncode:
        raise sbom.UsageError(f"{' '.join(command)}: {done.stderr.strip()}")
    return done.stdout


def compiled_in(metadata: Mapping[str, Any]) -> list[Mapping[str, Any]]:
    """The registry crates that the program's normal and build dependencies
    reach. A crate only the tests use is not in the program."""
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    seen = {
        p["id"]
        for p in metadata["packages"]
        for target in p["targets"]
        if target["name"] == PROGRAM and "bin" in target["kind"]
    }
    if not seen:
        raise sbom.UsageError(f"no program named {PROGRAM} in the workspace")
    waiting = list(seen)
    while waiting:
        for dep in nodes[waiting.pop()]["deps"]:
            used = any(kind["kind"] != "dev" for kind in dep["dep_kinds"])
            if used and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                waiting.append(dep["pkg"])
    found = [packages[key] for key in seen if packages[key]["source"]]
    return sorted(found, key=lambda p: (p["name"], p["version"]))


def texts(package: Mapping[str, Any]) -> list[str]:
    beside = Path(package["manifest_path"]).parent
    files = [
        path
        for path in sorted(beside.iterdir())
        if path.is_file() and path.name.upper().startswith(_NAMES)
    ]
    read = (path.read_text(encoding="utf-8", errors="replace") for path in files)
    return [text.replace("\r\n", "\n").strip("\n") for text in read if text.strip()]


def problems(packages: Sequence[Mapping[str, Any]], policy: sbom.Policy) -> list[str]:
    wrong = []
    for package in packages:
        label = f"{package['name']} {package['version']}"
        # `MIT/Apache-2.0` is how crates wrote OR before SPDX.
        said = (package["license"] or "").replace("/", " OR ")
        try:
            verdict = policy.judge(sbom.parse_expression(said))
        except sbom.LicenseSyntaxError:
            verdict = sbom.UNKNOWN
        if verdict != sbom.ALLOWED:
            wrong.append(f"{label}: license {said or 'none'} is {verdict}")
        if not texts(package):
            wrong.append(f"{label}: its source holds no license text")
    return wrong


def render(packages: Sequence[Mapping[str, Any]], standard: Sequence[str]) -> str:
    holders: dict[str, list[str]] = {}
    for text in standard:
        holders.setdefault(text, []).append("the Rust standard library")
    for package in packages:
        for text in dict.fromkeys(texts(package)):
            holders.setdefault(text, []).append(
                f"{package['name']} {package['version']}"
            )
    lines = [
        "The program beside this file is built from bettermemory's own source, SQLite",
        "(public domain), the Rust standard library (MIT OR Apache-2.0) and these crates:",
        "",
        *(f"  {p['name']} {p['version']}: {p['license']}" for p in packages),
    ]
    for text, names in holders.items():
        lines += ["", "=" * 78, "", *(f"{name}" for name in names), "", text]
    return "\n".join(lines) + "\n"


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").partition("\n")[0])
    parser.add_argument("--target", required=True)
    parser.add_argument("--manifest", type=Path, default=Path("native/Cargo.toml"))
    parser.add_argument(
        "--policy", type=Path, default=Path(__file__).with_name("license-policy.toml")
    )
    parser.add_argument("--out", default="-")
    args = parser.parse_args(argv)
    try:
        where = args.manifest.resolve().parent
        asked = ["cargo", "metadata", "--format-version", "1", "--locked"]
        metadata = json.loads(_said([*asked, "--filter-platform", args.target], where))
        root = Path(_said(["rustc", "--print", "sysroot"], where).strip())
        standard = [
            path.read_text(encoding="utf-8").strip("\n")
            for path in sorted((root / "share/doc/rust/licenses").glob("MIT*"))
        ]
        packages = compiled_in(metadata)
        wrong = problems(packages, sbom.load_policy(args.policy))
    except (sbom.UsageError, OSError, ValueError) as exc:
        print(f"native_notices: {exc}", file=sys.stderr)
        return 2
    for line in wrong:
        print(f"native_notices: {line}", file=sys.stderr)
    text = render(packages, standard)
    if args.out == "-":
        sys.stdout.write(text)
    else:
        Path(args.out).write_text(text, encoding="utf-8", newline="\n")
        print(
            f"native_notices: wrote {args.out} ({len(packages)} crates)",
            file=sys.stderr,
        )
    return 1 if wrong else 0


if __name__ == "__main__":
    raise SystemExit(main())
