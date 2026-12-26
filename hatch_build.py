"""The build hook that puts the native program into a platform wheel.

Without the two variables below a build is what it always was: one
`py3-none-any` wheel and the sdist. With them the same project builds a
wheel for one platform that also holds the program built from `native/`:

    BETTERMEMORY_NATIVE_BINARY    the built program
    BETTERMEMORY_NATIVE_PLATFORM  the wheel's platform tag, for example
                                  manylinux_2_17_x86_64, win_amd64

Beside the program lies THIRD-PARTY-LICENSES (tools/native_notices.py), and the
two are packed together.

pip and uv take the platform wheel where its tag fits and the pure one
everywhere else, so a platform without a build installs as before and has
no sync. Only release.yml sets the variables.
"""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any

from hatchling.builders.hooks.plugin.interface import BuildHookInterface

PROGRAM = "bettermemory/_bin/bettermemory-native"  # and `.exe` on Windows
NOTICES = "THIRD-PARTY-LICENSES"


class NativeProgramHook(BuildHookInterface):  # type: ignore[misc]
    PLUGIN_NAME = "custom"

    def initialize(self, version: str, build_data: dict[str, Any]) -> None:
        if self.target_name != "wheel" or version == "editable":
            return
        binary = os.environ.get("BETTERMEMORY_NATIVE_BINARY")
        platform = os.environ.get("BETTERMEMORY_NATIVE_PLATFORM")
        if not binary and not platform:
            return
        if not binary or not platform:
            raise RuntimeError(
                "set both BETTERMEMORY_NATIVE_BINARY and BETTERMEMORY_NATIVE_PLATFORM, or neither"
            )
        path = Path(binary).resolve()
        if not path.is_file() or not os.access(path, os.X_OK):
            raise RuntimeError(f"no program to pack at {path}")
        notices = path.with_name(NOTICES)
        if not notices.is_file():
            raise RuntimeError(f"no {NOTICES} beside {path}")
        build_data["pure_python"] = False
        build_data["tag"] = f"py3-none-{platform}"
        ending = ".exe" if platform.startswith("win") else ""
        build_data["force_include"][str(path)] = PROGRAM + ending
        build_data["force_include"][str(notices)] = f"bettermemory/_bin/{NOTICES}"
