"""`bettermemory sync` and `bettermemory device`, handed whole to the native
program: by exec on POSIX, and on Windows as a program beside this one that is
told where the store is."""

from __future__ import annotations

import json
import os
import platform
import signal
import subprocess
import sys
import time
from pathlib import Path
from types import SimpleNamespace

import pytest

from bettermemory import config, native_program, store_schema
from bettermemory.native_program import KEYS_ENV, NO_STORE_ENV, STORE_ENV

#: What stands in for the program: Python with a line of its own first.
TELLS = """
import json, os, sys
told = {name: os.environ.get(name) for name in %r}
print(json.dumps([sys.argv[1:], told, sys.stdin.read()]))
sys.stdout.flush()
""" % ((STORE_ENV, KEYS_ENV, NO_STORE_ENV),)


def _runs(
    tmp_path: Path, how: str, words: list[str], script: str = TELLS, **env: str
) -> subprocess.CompletedProcess[str]:
    """`how` with the interpreter as the program, which runs `script` and gets
    `words` after it."""
    file = tmp_path / "program.py"
    file.write_text(script, encoding="utf-8")
    code = (
        "import sys; from pathlib import Path; from bettermemory import native_program\n"
        "native_program.PROGRAM = Path(sys.executable)\n"
        "native_program.subprocess.call = (lambda call: lambda args, **how: call("
        f"[args[0], {str(file)!r}, *args[1:]], **how))(native_program.subprocess.call)\n"
        "native_program.os.execv = (lambda execv: lambda program, args: execv("
        f"program, [args[0], {str(file)!r}, *args[1:]]))(native_program.os.execv)\n"
        f"{how}"
    )
    home = {"HOME": str(tmp_path), "USERPROFILE": str(tmp_path)}
    home["XDG_CONFIG_HOME"] = str(tmp_path)
    unset = ("BETTERMEMORY_DIR", "BETTERMEMORY_KEYS_DIR", STORE_ENV, KEYS_ENV)
    rest = {name: is_ for name, is_ in os.environ.items() if name not in unset}
    return subprocess.run(
        [sys.executable, "-c", code, *words],
        input="a line\n",
        capture_output=True,
        text=True,
        env={**rest, **home, **env},
        cwd=tmp_path,
        timeout=60,
    )


BESIDE = "native_program._run_beside(native_program.PROGRAM, sys.argv[1:])"


@pytest.mark.parametrize("how", ["native_program.run(sys.argv[1:])", BESIDE])
def test_the_program_gets_the_words_and_the_streams_as_they_are(
    how: str, tmp_path: Path
) -> None:
    script = TELLS + "sys.stderr.write('a word\\n')\nsys.exit(7)"
    words = ["sync", "now", "a b", "--x=", "ü", ""]
    done = _runs(tmp_path, how, words, script, PYTHONIOENCODING="utf-8")
    assert (done.returncode, done.stderr) == (7, "a word\n")
    got, _, heard = json.loads(done.stdout)
    assert (got, heard) == (words, "a line\n")


def test_an_install_without_the_program_says_so(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    monkeypatch.setattr(native_program, "PROGRAM", tmp_path / "none")
    with pytest.raises(SystemExit) as ended:
        native_program.run(["sync", "--help"])
    assert ended.value.code == 2
    assert "this install has no sync" in capsys.readouterr().err


def test_a_program_that_does_not_start_is_said_to(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    kept = signal.getsignal(signal.SIGINT)
    try:
        with pytest.raises(SystemExit) as ended:
            native_program._run_beside(tmp_path / "none", ["sync", "--help"])
    finally:
        signal.signal(signal.SIGINT, kept)
    assert ended.value.code == 2
    assert "does not start" in capsys.readouterr().err


def test_the_program_is_told_where_the_store_is(tmp_path: Path) -> None:
    """As the settings say, whatever this process was given, and nothing is
    made for it."""
    old = {STORE_ENV: "/old", KEYS_ENV: "/old", NO_STORE_ENV: "old"}
    chosen = {
        "BETTERMEMORY_DIR": str(tmp_path / "a store"),
        "BETTERMEMORY_KEYS_DIR": str(tmp_path / "keys"),
    }
    done = _runs(tmp_path, BESIDE, ["sync", "now", "hub"], **old, **chosen)
    assert (done.returncode, done.stderr) == (0, "")
    assert json.loads(done.stdout)[1] == {
        STORE_ENV: str((tmp_path / "a store").resolve() / "memory.sqlite"),
        KEYS_ENV: str(tmp_path / "keys"),
        NO_STORE_ENV: None,
    }
    done = _runs(tmp_path, BESIDE, ["device", "list"])
    told = json.loads(done.stdout)[1]
    assert Path(told[STORE_ENV]).name == "memory.sqlite"
    assert Path(told[KEYS_ENV]).name == "keys"
    assert [entry.name for entry in tmp_path.iterdir()] == ["program.py"]


def test_why_there_is_no_store_is_told(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """The program says it, and it alone, so that no other device hears more
    than the program tells it."""
    broken = tmp_path / "config.toml"
    monkeypatch.setattr(config, "default_config_path", lambda: broken)
    broken.write_text("[storage\n", encoding="utf-8")
    for quiet in (True, False):
        told = native_program._place(quiet=quiet)
        assert list(told) == [NO_STORE_ENV]
        assert told[NO_STORE_ENV].startswith("the config does not load: ")
        assert "\n" not in told[NO_STORE_ENV]
    broken.write_text("", encoding="utf-8")
    monkeypatch.setenv("BETTERMEMORY_DIR", "$HOME/x")
    told = native_program._place(quiet=False)
    assert "BETTERMEMORY_DIR" in told[NO_STORE_ENV]
    assert capsys.readouterr() == ("", "")


def test_a_warning_goes_to_the_owner_alone(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    def warns() -> Path:
        sys.stderr.write("a warning about the settings\n")
        return tmp_path / "keys"

    monkeypatch.setattr(store_schema, "resolve_keys_dir", warns)
    for quiet, said in ((True, ""), (False, "a warning about the settings\n")):
        assert native_program._place(quiet=quiet)[KEYS_ENV] == str(tmp_path / "keys")
        assert capsys.readouterr() == ("", said)


def test_a_python_behind_a_link_is_told_of(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """Only where another device is to call this one, and before it waits."""
    if sys.platform == "win32":
        import _winapi

        (tmp_path / "3.13.14").mkdir()
        _winapi.CreateJunction(str(tmp_path / "3.13.14"), str(tmp_path / "3.13"))
    else:
        is_ = SimpleNamespace(st_reparse_tag=0xA0000003)
        linked, lstat = str(tmp_path / "3.13"), os.lstat
        monkeypatch.setattr(os, "lstat", lambda at: is_ if at == linked else lstat(at))
    monkeypatch.setattr(subprocess, "call", lambda *_, **__: 0)
    kept = signal.getsignal(signal.SIGINT)
    try:
        for python, words, is_told in (
            ("3.13", ["device", "join"], True),
            ("3.13", ["device", "list"], False),
            ("3.13", ["sync", "answer"], False),
            ("", ["device", "join"], False),
            ("none", ["device", "join"], False),
        ):
            monkeypatch.setattr(sys, "base_prefix", str(tmp_path / python))
            with pytest.raises(SystemExit):
                native_program._run_beside(tmp_path, words)
            line = f"uv tool install --reinstall --python {platform.python_version()} "
            assert (line in capsys.readouterr().err) == is_told, (python, words)
    finally:
        signal.signal(signal.SIGINT, kept)


@pytest.mark.skipif(sys.platform == "win32", reason="os.kill ends a process there")
def test_ctrl_c_is_left_to_the_program(tmp_path: Path) -> None:
    script = (
        "import os, signal, sys, time\n"
        "os.kill(os.getppid(), signal.SIGINT)\ntime.sleep(0.5)\nsys.exit(5)"
    )
    began = time.monotonic()
    done = _runs(tmp_path, BESIDE, ["device", "join"], script)
    assert (done.returncode, done.stderr) == (5, "")
    assert time.monotonic() - began > 0.5
