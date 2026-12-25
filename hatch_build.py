"""The build hook that puts the native program into a platform wheel.

Without the two variables below a build is what it always was: one
`py3-none-any` wheel and the sdist. With them the same project builds a
wheel for one platform that also holds the program built from `native/`:

    BETTERMEMORY_NATIVE_BINARY    the built program
    BETTERMEMORY_NATIVE_PLATFORM  the wheel's platform tag, for example
                                  manylinux_2_17_x86_64 or macosx_11_0_arm64

pip and uv take the platform wheel where its tag fits and the pure one
everywhere else, so a platform without a build installs as before and has
no sync. Only release.yml sets the variables.
"""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any

from hatchling.builders.hooks.plugin.interface import BuildHookInterface

PROGRAM = "bettermemory/_bin/bettermemory-native"


class NativeProgramHook(BuildHookInterface):  # type: ignore[type-arg]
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
        build_data["pure_python"] = False
        build_data["tag"] = f"py3-none-{platform}"
        build_data["force_include"][str(path)] = PROGRAM
