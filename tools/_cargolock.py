"""native/Cargo.lock as `sbom.py` and `audit_lock.py` read it: the crates from
crates.io, and which of them each one depends on.

The lock names the crates the tests use too and does not tell them apart.
"""

from __future__ import annotations

import tomllib
from dataclasses import dataclass
from pathlib import Path

import _uvlock

CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"


@dataclass(frozen=True)
class Crate:
    name: str
    version: str
    #: The SHA-256 of the crate's file on crates.io.
    checksum: str
    needs: tuple[tuple[str, str], ...]

    @property
    def purl(self) -> str:
        return purl(self.name, self.version)

    @property
    def url(self) -> str:
        return f"https://static.crates.io/crates/{self.name}/{self.name}-{self.version}.crate"


def purl(name: str, version: str) -> str:
    return f"pkg:cargo/{name}@{version.replace('+', '%2B')}"


def load(path: Path) -> list[Crate]:
    """Every crate the lock takes from crates.io, by name and version. A crate
    from anywhere else is an error: nothing here could say what it is."""
    try:
        tables = tomllib.loads(path.read_text(encoding="utf-8"))["package"]
        versions: dict[str, list[str]] = {}
        for table in tables:
            versions.setdefault(table["name"], []).append(table["version"])
        crates = []
        for table in tables:
            source = table.get("source")
            if source is None:
                continue
            if source != CRATES_IO:
                raise _uvlock.LockError(f"{path}: {table['name']} comes from {source}")
            needs = []
            for line in table.get("dependencies", ()):
                name, _, rest = line.partition(" ")
                needs.append((name, rest.split(" ")[0] or versions[name][0]))
            crates.append(
                Crate(table["name"], table["version"], table["checksum"], tuple(needs))
            )
    except (OSError, KeyError, TypeError, AttributeError, ValueError) as exc:
        raise _uvlock.LockError(f"{path}: not a Cargo.lock: {exc!r}") from exc
    return sorted(crates, key=lambda c: (c.name, c.version))
