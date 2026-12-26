"""`bettermemory sync` and `bettermemory device` go whole to the native program."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

import pytest

from bettermemory import _entry, native_program


@pytest.mark.parametrize("word", ["sync", "device"])
def test_an_install_without_the_program_says_so(
    word: str,
    tmp_path: Path,
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    monkeypatch.setattr(native_program, "PROGRAM", tmp_path / "none")
    monkeypatch.setattr(sys, "argv", ["bettermemory", word, "--help"])
    with pytest.raises(SystemExit) as ended:
        _entry.main()
    assert ended.value.code == 2
    assert "this install has no sync" in capsys.readouterr().err


@pytest.mark.skipif(sys.platform == "win32", reason="the program is not built there")
def test_the_program_gets_the_words_as_they_stand(tmp_path: Path) -> None:
    program = tmp_path / "bettermemory-native"
    program.write_text('#!/bin/sh\nprintf "%s|" "$@"\nexit 7\n', encoding="utf-8")
    program.chmod(0o755)
    code = (
        "import sys; from pathlib import Path; from bettermemory import _entry, native_program\n"
        f"native_program.PROGRAM = Path({str(program)!r})\n"
        "sys.argv = ['bettermemory', 'sync', 'now', 'a b', '--x=']; _entry.main()"
    )
    done = subprocess.run([sys.executable, "-c", code], capture_output=True, text=True)
    assert (done.returncode, done.stdout) == (7, "sync|now|a b|--x=|")
