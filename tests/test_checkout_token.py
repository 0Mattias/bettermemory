"""Tests for checkout_token.py: the one file bettermemory writes into a
repository, `info/bettermemory` in the git directory (design 1.1, decisions
D10 and D11).

Every repository is built with git under ``tmp_path`` with a neutral git
configuration (an empty global file, no system file, a fixed identity), the
shape of the round 2 experiments' lab. Tests that name a design section 7
row carry it in their name (I16, I19, I22, I23, I34, X7, X8, X9); the git
checks of E19 a (status, clone, maintenance) close the file.
"""

from __future__ import annotations

import errno
import hashlib
import multiprocessing
import os
import shutil
import stat
import subprocess
import sys
import threading
import time
from pathlib import Path
from typing import Any

import pytest

from bettermemory import checkout_token
from bettermemory._fsutil import replace_atomic
from bettermemory.checkout_token import (
    CROCKFORD,
    TOKEN_HEADER,
    TOKEN_LENGTH,
    TOKEN_NAME,
    TokenRead,
    TokenWrite,
    mint,
    random_crockford,
    read,
    remint,
    render,
    token_path,
    write,
)

pytestmark = pytest.mark.skipif(shutil.which("git") is None, reason="git not on PATH")

_POSIX_PERMISSIONS = pytest.mark.skipif(
    sys.platform == "win32" or getattr(os, "geteuid", lambda: -1)() == 0,
    reason="POSIX permission bits, not enforced for root",
)
_WRITERS = 8


@pytest.fixture(autouse=True)
def neutral_git(
    tmp_path_factory: pytest.TempPathFactory, monkeypatch: pytest.MonkeyPatch
) -> None:
    """No user or system git configuration, no inherited repository
    variables, a fixed identity: the lab's environment."""
    empty = tmp_path_factory.mktemp("gitconfig") / "empty"
    empty.write_text("")
    for name in (
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CEILING_DIRECTORIES",
    ):
        monkeypatch.delenv(name, raising=False)
    monkeypatch.setenv("GIT_CONFIG_GLOBAL", str(empty))
    monkeypatch.setenv("GIT_CONFIG_NOSYSTEM", "1")
    for role in ("AUTHOR", "COMMITTER"):
        monkeypatch.setenv(f"GIT_{role}_NAME", "Fixture")
        monkeypatch.setenv(f"GIT_{role}_EMAIL", "fixture@example.invalid")


def _git(cwd: Path, *args: str) -> str:
    result = subprocess.run(
        ["git", *args], cwd=cwd, capture_output=True, text=True, check=False
    )
    assert result.returncode == 0, result.stderr
    return result.stdout.strip()


def _repo(path: Path, *, commits: int = 1) -> Path:
    """A repository at `path` with `commits` commits; returns its git
    directory."""
    path.mkdir(parents=True)
    _git(path, "init", "-q", "-b", "main")
    for i in range(commits):
        (path / f"file{i}.txt").write_text(f"{path.name} {i}\n")
        _git(path, "add", "-A")
        _git(path, "commit", "-q", "-m", f"rev {i}")
    return path / ".git"


def _info_listing(git_dir: Path) -> list[str]:
    return sorted(p.name for p in (git_dir / "info").iterdir())


def _plant(git_dir: Path, body: bytes) -> Path:
    path = token_path(git_dir)
    path.parent.mkdir(exist_ok=True)
    path.write_bytes(body)
    return path


def _refuse_links(monkeypatch: pytest.MonkeyPatch) -> None:
    def refused(src: Any, dst: Any) -> None:
        raise OSError(errno.ENOTSUP, "Operation not supported")

    monkeypatch.setattr(os, "link", refused)


# ---------------------------------------------------------------------------
# The format
# ---------------------------------------------------------------------------


def test_token_file_is_a_header_line_and_26_crockford_characters(
    tmp_path: Path,
) -> None:
    git_dir = _repo(tmp_path / "proj")
    result = write(git_dir, policy=True, bare=False)
    assert result.status == "written" and result.ok
    assert result.token is not None
    body = token_path(git_dir).read_bytes()
    assert body == f"{TOKEN_HEADER}\n{result.token}\n".encode("ascii")
    header, value = body.decode("ascii").splitlines()
    assert header == "bettermemory checkout token v1"
    assert len(value) == TOKEN_LENGTH == 26
    assert set(value) <= set(CROCKFORD)
    assert not set(CROCKFORD) & set("ILOU")
    # Only git's own file and the token: no temporary file is left.
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]


def test_minted_values_are_random_crockford() -> None:
    values = {mint() for _ in range(200)}
    assert len(values) == 200
    for value in values:
        assert len(value) == 26 and set(value) <= set(CROCKFORD)
    assert len(random_crockford(12)) == 12
    # 130 bits: every character position takes every symbol over enough draws.
    firsts = {mint()[0] for _ in range(2000)}
    assert firsts == set(CROCKFORD)


@pytest.mark.parametrize(
    "body",
    [
        f"{TOKEN_HEADER}\r\n0XNK4RY1ZCMBN31P1J2EN2STQP\r\n".encode("ascii"),
        f"{TOKEN_HEADER}\n0XNK4RY1ZCMBN31P1J2EN2STQP".encode("ascii"),
    ],
    ids=["crlf", "no-final-line-end"],
)
def test_line_end_variants_still_read(tmp_path: Path, body: bytes) -> None:
    git_dir = _repo(tmp_path / "proj")
    _plant(git_dir, body)
    assert read(git_dir) == TokenRead("present", token="0XNK4RY1ZCMBN31P1J2EN2STQP")


def test_render_and_parse_round_trip() -> None:
    value = mint()
    assert checkout_token.parse(render(value).decode("ascii")) == value


# ---------------------------------------------------------------------------
# Write, read, keep, remint
# ---------------------------------------------------------------------------


def test_write_then_read(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    assert read(git_dir) == TokenRead("absent")
    written = write(git_dir, policy=True, bare=False)
    assert read(git_dir) == TokenRead("present", token=written.token)


def test_read_without_a_git_directory_is_absent(tmp_path: Path) -> None:
    assert read(tmp_path / "nothing-here") == TokenRead("absent")


def test_an_existing_token_is_kept(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    first = write(git_dir, policy=True, bare=False)
    before = token_path(git_dir).read_bytes()
    second = write(git_dir, policy=True, bare=False)
    assert second == TokenWrite("exists", token=first.token)
    assert token_path(git_dir).read_bytes() == before


def test_a_planted_token_is_kept_and_reported(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    planted = mint()
    _plant(git_dir, render(planted))
    assert write(git_dir, policy=True, bare=False) == TokenWrite(
        "exists", token=planted
    )


def test_remint_replaces_the_token(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    first = write(git_dir, policy=True, bare=False)
    again = remint(git_dir, policy=True, bare=False)
    assert again.status == "written"
    assert again.token not in (None, first.token)
    assert read(git_dir) == TokenRead("present", token=again.token)
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]


def test_a_re_mint_names_the_lineage_it_replaces(tmp_path: Path) -> None:
    """ENG-205: a re-mint given the lineage the store records (the token
    and its git directory's device and inode number) writes a token that
    names it, in the version 1 form every reader reads. `succeeds` knows it
    for that lineage's and for no other: not the token replaced, not that
    token in another git directory (a copy that carried it and was
    re-minted there), not another token, and not a token `mint` made or
    one planted without knowledge of the recorded token."""
    git_dir = _repo(tmp_path / "proj")
    first = write(git_dir, policy=True, bare=False)
    assert first.token is not None
    st = os.stat(git_dir)
    was = checkout_token.Lineage(first.token, str(st.st_dev), str(st.st_ino))

    again = remint(git_dir, policy=True, bare=False, replacing=was)

    assert again.status == "written" and again.token not in (None, first.token)
    assert read(git_dir) == TokenRead("present", token=again.token)
    assert token_path(git_dir).read_bytes() == render(str(again.token))
    assert checkout_token.succeeds(again.token, was)
    assert not checkout_token.succeeds(first.token, was)
    assert not checkout_token.succeeds(again.token, None)
    assert not checkout_token.succeeds(None, was)
    for other in (
        was._replace(device=was.device + "1"),
        was._replace(inode=was.inode + "1"),
        was._replace(token=mint()),
    ):
        assert not checkout_token.succeeds(again.token, other)
    assert not any(checkout_token.succeeds(mint(), was) for _ in range(200))
    elsewhere = checkout_token.successor(was._replace(inode=was.inode + "1"))
    assert not checkout_token.succeeds(elsewhere, was)
    assert len({checkout_token.successor(was) for _ in range(200)}) == 200


def test_a_lineage_is_read_only_whole() -> None:
    """A lineage a question names, or a token and an object key make, is
    read only whole and well formed: anything else names none, and the
    re-mint is then a fresh random token."""
    token = mint()
    want = checkout_token.Lineage(token, "16777220", "1234")
    assert checkout_token.Lineage.read([token, "16777220", "1234"]) == want
    assert checkout_token.lineage(token, ("16777220", "1234", None)) == want
    for value in (
        None,
        True,
        [token, "16777220"],
        [token, "16777220", "1234", "x"],
        ["not a token", "16777220", "1234"],
        [token, "", "1234"],
        [token, "16777220", 1234],
        {"token": token},
    ):
        assert checkout_token.Lineage.read(value) is None, value
    assert checkout_token.lineage(None, ("16777220", "1234", None)) is None
    assert checkout_token.lineage(token, None) is None


def test_a_lineages_fields_cannot_stand_for_one_another() -> None:
    """ENG-205: the link reads each field of a lineage whole, so fields
    that join to one text still name two lineages; and a device or inode
    number that is not the decimal text of an integer names none."""
    token = mint()
    joined = checkout_token.Lineage(token, "1\n2", "3")
    split = checkout_token.Lineage(token, "1", "2\n3")
    assert not checkout_token.succeeds(checkout_token.successor(joined), split)
    assert not checkout_token.succeeds(checkout_token.successor(split), joined)
    for bad in ("1\n2", "2\n", "", "12a", " 12", "0x1f", "1.5", "１"):
        assert checkout_token.lineage(token, (bad, "3", None)) is None, bad
        assert checkout_token.lineage(token, ("3", bad, None)) is None, bad
    wide = ("-5", str(2**64 - 1), None)
    assert checkout_token.lineage(token, wide) == checkout_token.Lineage(
        token, "-5", str(2**64 - 1)
    )


@pytest.mark.parametrize("only_siblings", [False, True], ids=["read", "declared"])
def test_a_re_mint_leaves_what_its_caller_did_not_read(
    tmp_path: Path, only_siblings: bool
) -> None:
    """ENG-205: a re-mint naming its lineage leaves another re-mint of that
    lineage in place (another session's, made first) and reports it
    (`exists`), so two re-mints of one token leave one. A caller that read
    the file moments ago (the default: a hook client, a resolution) leaves
    any other token too, as a re-mint by a client before 9.0.0rc18 makes
    one, naming nothing; a declaration (`only_siblings`) replaces it, as
    one copied in from another checkout, which the checkout must not keep.
    Both replace the token replaced, no token, and a file that is no
    token. The claim is gone after each."""
    git_dir = _repo(tmp_path / "proj")
    first = write(git_dir, policy=True, bare=False)
    assert first.token is not None
    st = os.stat(git_dir)
    was = checkout_token.Lineage(first.token, str(st.st_dev), str(st.st_ino))

    def again() -> TokenWrite:
        return remint(
            git_dir,
            policy=True,
            bare=False,
            replacing=was,
            only_siblings=only_siblings,
        )

    ahead = again()
    behind = again()

    assert ahead.status == "written" and checkout_token.succeeds(ahead.token, was)
    assert behind == TokenWrite("exists", token=ahead.token)
    assert read(git_dir) == TokenRead("present", token=ahead.token)
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]
    foreign = mint()
    _plant(git_dir, render(foreign))
    other = again()
    if only_siblings:
        assert other.status == "written" and checkout_token.succeeds(other.token, was)
        assert read(git_dir).token == other.token
    else:
        assert other == TokenWrite("exists", token=foreign)
        assert read(git_dir).token == foreign
    _plant(git_dir, render(first.token))
    own = again()
    assert own.status == "written" and checkout_token.succeeds(own.token, was)
    token_path(git_dir).unlink()
    gone = again()
    assert gone.status == "written" and checkout_token.succeeds(gone.token, was)
    _plant(git_dir, b"garbage\n")
    garbage = again()
    assert garbage.status == "written" and read(git_dir).token == garbage.token
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]


def test_a_re_mint_waits_for_another_re_mints_claim(tmp_path: Path) -> None:
    """ENG-205: two re-mints naming one lineage are ordered by the claim.
    One that finds another's claim waits; when that re-mint has replaced
    the token and let the claim go, it finds that token and writes
    nothing (`exists`)."""
    git_dir = _repo(tmp_path / "proj")
    first = write(git_dir, policy=True, bare=False)
    assert first.token is not None
    st = os.stat(git_dir)
    was = checkout_token.Lineage(first.token, str(st.st_dev), str(st.st_ino))
    claim = git_dir / "info" / checkout_token._CLAIM_NAME
    claim.write_bytes(b"")
    other = checkout_token.successor(was)

    def the_other_re_mint() -> None:
        time.sleep(0.2)
        _plant(git_dir, render(other))
        claim.unlink()

    holder = threading.Thread(target=the_other_re_mint)
    holder.start()
    try:
        waited = remint(git_dir, policy=True, bare=False, replacing=was)
    finally:
        holder.join()

    assert waited == TokenWrite("exists", token=other)
    assert read(git_dir) == TokenRead("present", token=other)
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]


def test_a_claim_a_killed_re_mint_left_is_broken(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ENG-205: a claim found unchanged through the whole wait was left by
    a re-mint killed holding it; the next re-mint breaks it and writes."""
    monkeypatch.setattr(checkout_token, "_CLAIM_WAIT_SECONDS", 0.05)
    git_dir = _repo(tmp_path / "proj")
    first = write(git_dir, policy=True, bare=False)
    assert first.token is not None
    st = os.stat(git_dir)
    was = checkout_token.Lineage(first.token, str(st.st_dev), str(st.st_ino))
    (git_dir / "info" / checkout_token._CLAIM_NAME).write_bytes(b"")

    again = remint(git_dir, policy=True, bare=False, replacing=was)

    assert again.status == "written" and checkout_token.succeeds(again.token, was)
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]


def _lineage_of(git_dir: Path) -> checkout_token.Lineage:
    first = write(git_dir, policy=True, bare=False)
    assert first.token is not None
    st = os.stat(git_dir)
    return checkout_token.Lineage(first.token, str(st.st_dev), str(st.st_ino))


def test_a_re_mint_removes_only_its_own_claim(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ENG-205: a claim holds its holder's nonce, and a holder removes the
    claim only while it holds its own. A holder stalled past the wait, its
    claim broken and taken by another re-mint meanwhile, leaves that one's
    claim in place."""
    git_dir = _repo(tmp_path / "proj")
    was = _lineage_of(git_dir)
    claim = git_dir / "info" / checkout_token._CLAIM_NAME

    def broken_and_taken_meanwhile(src: Path, dst: Path) -> None:
        claim.unlink()
        claim.write_bytes(b"ANOTHERHOLDR")
        replace_atomic(src, dst)

    monkeypatch.setattr(checkout_token, "replace_atomic", broken_and_taken_meanwhile)
    stalled = remint(git_dir, policy=True, bare=False, replacing=was)

    assert stalled.status == "written"
    assert claim.read_bytes() == b"ANOTHERHOLDR"


def test_a_claim_others_hold_through_the_wait_writes_nothing(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ENG-205: where other re-mints hold the claim through the whole wait
    (here a stale claim another waiter is breaking), a re-mint writes
    nothing and says so (`CONTENDED`), not a failure, so the store keeps
    the checkout superseded and asks again."""
    monkeypatch.setattr(checkout_token, "_CLAIM_WAIT_SECONDS", 0.05)
    git_dir = _repo(tmp_path / "proj")
    was = _lineage_of(git_dir)
    info = git_dir / "info"
    (info / checkout_token._CLAIM_NAME).write_bytes(b"")
    breaking = hashlib.blake2b(b"", digest_size=8).hexdigest()
    (info / f"{checkout_token._BREAK_PREFIX}{breaking}-0").write_bytes(b"")

    held = remint(git_dir, policy=True, bare=False, replacing=was)

    assert held.status == checkout_token.CONTENDED and held.token is None
    assert read(git_dir).token == was.token


def test_a_claim_is_never_read_empty_while_it_is_made(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ENG-205: a waiter reading the claim while a re-mint makes it never
    finds it empty, which is how a claim whose holder was killed making
    it reads: the claim is a file already holding its nonce, linked to
    its name. Were it created and then written, a waiter that found a
    killed holder's empty claim through its wait could read a new one in
    that gap as the same claim and break it: two writes."""
    git_dir = _repo(tmp_path / "proj")
    was = _lineage_of(git_dir)
    claim = git_dir / "info" / checkout_token._CLAIM_NAME
    seen: list[str | None] = []
    real = os.write

    def write(fd: int, data: Any) -> int:
        seen.append(checkout_token._holder(claim))
        return real(fd, data)

    monkeypatch.setattr(os, "write", write)
    made = remint(git_dir, policy=True, bare=False, replacing=was)
    monkeypatch.setattr(os, "write", real)

    assert made.status == "written"
    assert seen and "" not in seen


def test_a_break_mark_a_killed_breaker_left_is_passed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ENG-205: a breaker killed between creating its break mark and
    removing it leaves the mark. A waiter that finds the claim stale and
    that mark older than `_STALE_BREAK_SECONDS`, by the filesystem's clock,
    takes the next generation's mark and breaks the claim: the re-mint
    writes, and no claim or mark is left. Were the mark never passed,
    every re-mint would give way (`CONTENDED`) until `_sweep` removed both
    an hour on."""
    monkeypatch.setattr(checkout_token, "_CLAIM_WAIT_SECONDS", 0.05)
    git_dir = _repo(tmp_path / "proj")
    was = _lineage_of(git_dir)
    info = git_dir / "info"
    (info / checkout_token._CLAIM_NAME).write_bytes(b"STALENONCE00")
    digest = hashlib.blake2b(b"STALENONCE00", digest_size=8).hexdigest()
    mark = info / f"{checkout_token._BREAK_PREFIX}{digest}-0"
    mark.write_bytes(b"")
    old = time.time() - 60
    os.utime(mark, (old, old))

    made = remint(git_dir, policy=True, bare=False, replacing=was)

    assert made.status == "written" and read(git_dir).token == made.token
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]


def test_a_claim_name_holding_no_file_fails_at_once(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ENG-205: something other than a regular file at the claim's name (a
    directory) can never be taken or broken: a re-mint says so at once
    (`CLAIM_BLOCKED`), writes nothing and waits for nothing. Were it
    waited on, every sighting would wait out the claim's wait and give way
    (`CONTENDED`), for good."""
    monkeypatch.setattr(checkout_token, "_CLAIM_WAIT_SECONDS", 5.0)
    git_dir = _repo(tmp_path / "proj")
    was = _lineage_of(git_dir)
    (git_dir / "info" / checkout_token._CLAIM_NAME).mkdir()

    started = time.monotonic()
    made = remint(git_dir, policy=True, bare=False, replacing=was)

    assert time.monotonic() - started < 1.0
    assert (made.status, made.token) == (checkout_token.CLAIM_BLOCKED, None)
    assert read(git_dir).token == was.token
    assert [n for n in _info_listing(git_dir) if n.startswith(TOKEN_NAME)] == [
        "bettermemory",
        checkout_token._CLAIM_NAME,
    ]


def test_temporary_files_are_aged_by_the_filesystems_clock(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ENG-205: `_sweep` ages a temporary file against one this writer just
    made, both stamped by the filesystem, so a machine whose clock runs two
    hours ahead of a network share's leaves another writer's live file and
    still removes one a killed writer left over an hour before. Before, it
    read this machine's clock, and removed the live one."""
    git_dir = _repo(tmp_path / "proj")
    was = _lineage_of(git_dir)
    info = git_dir / "info"
    live = info / f"{checkout_token._TEMP_PREFIX}LIVEWRITER00"
    left = info / f"{checkout_token._TEMP_PREFIX}KILLEDWRITER"
    live.write_bytes(b"")
    left.write_bytes(b"")
    old = time.time() - 2 * 3600
    os.utime(left, (old, old))
    real = time.time
    monkeypatch.setattr(time, "time", lambda: real() + 2 * 3600)

    made = remint(git_dir, policy=True, bare=False, replacing=was)
    monkeypatch.setattr(time, "time", real)

    assert made.status == "written"
    assert live.exists() and not left.exists()


def test_a_breaker_removes_only_the_stale_claim_it_found(tmp_path: Path) -> None:
    """ENG-205: a waiter breaking a stale claim removes it only while it
    still holds the nonce the waiter found through its wait: a claim
    another waiter broke and took since is left to its holder, and the
    breaker's mark is gone either way."""
    git_dir = _repo(tmp_path / "proj")
    info = git_dir / "info"
    claim = info / checkout_token._CLAIM_NAME
    claim.write_bytes(b"TAKENSINCE00")

    checkout_token._break(info, "STALENONCE00", time.time())

    assert claim.read_bytes() == b"TAKENSINCE00"
    checkout_token._break(info, "TAKENSINCE00", time.time())
    assert not claim.exists()
    assert _info_listing(git_dir) == ["exclude"]


def test_a_claim_a_waiter_reads_meanwhile_is_removed_on_windows(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ENG-205: Windows refuses to remove a file a reader holds open, and a
    waiter reads the claim for a moment at a time, so a holder's release
    that met such a read left its claim, for the next re-mint to wait out
    and break (CI run 41729532022's Windows leg, in the concurrent re-mints
    test). The removal is tried again."""
    git_dir = _repo(tmp_path / "proj")
    claim = git_dir / "info" / checkout_token._CLAIM_NAME
    claim.write_bytes(b"HOLDERNONCE0")
    monkeypatch.setattr(sys, "platform", "win32")
    monkeypatch.setattr(time, "sleep", lambda _s: None)
    real_unlink = os.unlink
    calls: list[int] = []

    def read_meanwhile(path: Any) -> None:
        calls.append(1)
        if len(calls) < 3:
            raise PermissionError(13, "The process cannot access the file")
        real_unlink(path)

    monkeypatch.setattr(os, "unlink", read_meanwhile)
    checkout_token._release(claim, "HOLDERNONCE0")

    assert len(calls) == 3
    assert _info_listing(git_dir) == ["exclude"]


@pytest.mark.parametrize("platform", ["win32", "linux"])
def test_a_name_still_being_removed_reads_as_held_on_windows(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, platform: str
) -> None:
    """ENG-205: Windows refuses a create at a name still being removed as a
    PermissionError. A waiter's create meeting another's release or break
    of the claim, or a breaker's meeting the mark another breaker is
    removing, failed its re-mint (`failed:readonly`; CI run 41739958465's
    Windows repeat of the concurrent re-mints test, stale case). There the
    claim reads as not yet gone and the mark as a live breaker's; elsewhere
    a PermissionError is the folder's and is raised."""
    git_dir = _repo(tmp_path / "proj")
    info = git_dir / "info"
    claim = info / checkout_token._CLAIM_NAME
    own = info / f"{checkout_token._TEMP_PREFIX}OWNNONCE0000"
    own.write_bytes(b"OWNNONCE0000")
    real_open = os.open

    def link_refused(*_args: Any) -> None:
        raise PermissionError(13, "Access is denied")

    def being_removed(path: Any, flags: int, mode: int = 0o777) -> int:
        name = Path(path).name
        if name == claim.name or name.startswith(checkout_token._BREAK_PREFIX):
            raise PermissionError(13, "Access is denied")
        return real_open(path, flags, mode)

    monkeypatch.setattr(sys, "platform", platform)
    monkeypatch.setattr(os, "link", link_refused)
    monkeypatch.setattr(os, "open", being_removed)
    if platform == "win32":
        assert checkout_token._take(claim, "OWNNONCE0000", own) is False
        assert checkout_token._break_marks(info, "STALENONCE00", time.time()) is None
    else:
        with pytest.raises(PermissionError):
            checkout_token._take(claim, "OWNNONCE0000", own)
        with pytest.raises(PermissionError):
            checkout_token._break_marks(info, "STALENONCE00", time.time())
    assert not claim.exists()


@pytest.mark.parametrize("by", ["holder", "breaker"])
def test_a_claim_taken_while_its_removal_waits_is_left(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, by: str
) -> None:
    """ENG-205: a removal tried again on Windows first asks whether the
    claim still holds the nonce it is removed for, as the first try did: a
    claim broken and taken by another re-mint during the pause is that
    one's, and is left, whether a holder releases or a waiter breaks."""
    git_dir = _repo(tmp_path / "proj")
    info = git_dir / "info"
    claim = info / checkout_token._CLAIM_NAME
    claim.write_bytes(b"HOLDERNONCE0")
    monkeypatch.setattr(sys, "platform", "win32")
    real_unlink = os.unlink
    calls: list[int] = []

    def read_once(path: Any) -> None:
        calls.append(1)
        if Path(path) == claim and len(calls) == 1:
            raise PermissionError(13, "The process cannot access the file")
        real_unlink(path)

    def taken_meanwhile(_s: float) -> None:
        real_unlink(claim)
        claim.write_bytes(b"ANOTHERHOLDR")

    monkeypatch.setattr(os, "unlink", read_once)
    monkeypatch.setattr(time, "sleep", taken_meanwhile)
    if by == "holder":
        checkout_token._release(claim, "HOLDERNONCE0")
    else:
        checkout_token._break(info, "HOLDERNONCE0", None)

    assert claim.read_bytes() == b"ANOTHERHOLDR"


def _remove_as(by: str, info: Path, claim: Path) -> None:
    """A holder's release of its claim, or a breaker's removal of the claim
    it found stale, of a claim holding ``HOLDERNONCE0``."""
    if by == "holder":
        checkout_token._release(claim, "HOLDERNONCE0")
    else:
        checkout_token._break(info, "HOLDERNONCE0", None)


@pytest.mark.parametrize("code", ["EINVAL", "ESTALE", "EBUSY", "EIO"])
@pytest.mark.parametrize("by", ["holder", "breaker"])
def test_a_claim_a_removal_cannot_read_is_read_again(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, by: str, code: str
) -> None:
    """ENG-228: an open of the claim the filesystem refuses says nothing of
    whose claim it is: on SMB the server refuses the client's lease key
    while it holds it for the claim's other name (``EINVAL``), a handle
    goes stale as the name is replaced (``ESTALE``), an open meets the
    share mode of a removal in hand (``EBUSY``). A holder's release that
    met one read the claim as another's and left it, as did a breaker's
    removal: the claim is read again, and removed."""
    git_dir = _repo(tmp_path / "proj")
    info = git_dir / "info"
    claim = info / checkout_token._CLAIM_NAME
    claim.write_bytes(b"HOLDERNONCE0")
    err = getattr(errno, code, errno.EIO)
    real_open = os.open
    refused: list[int] = []

    def open_refused(path: Any, flags: int, mode: int = 0o777) -> int:
        if Path(path) == claim and len(refused) < 2:
            refused.append(1)
            raise OSError(err, os.strerror(err))
        return real_open(path, flags, mode)

    monkeypatch.setattr(os, "open", open_refused)
    monkeypatch.setattr(time, "sleep", lambda _s: None)
    _remove_as(by, info, claim)

    assert len(refused) == 2
    assert _info_listing(git_dir) == ["exclude"]


@pytest.mark.parametrize("code", ["EIO", "EBUSY", "ESTALE"])
@pytest.mark.parametrize("by", ["holder", "breaker"])
def test_a_removal_the_filesystem_refuses_is_tried_again(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, by: str, code: str
) -> None:
    """ENG-228: the SMB client removes a name another thread has in hand
    (a waiter's read or lookup of the claim) by renaming it away, and a
    rename the server refuses fails the removal as ``EIO``. A holder's
    release swallowed that and left its claim, as did a breaker's removal
    of a stale one: the claim is read again and its removal tried again
    while it holds the nonce."""
    git_dir = _repo(tmp_path / "proj")
    info = git_dir / "info"
    claim = info / checkout_token._CLAIM_NAME
    claim.write_bytes(b"HOLDERNONCE0")
    err = getattr(errno, code, errno.EIO)
    real_unlink = os.unlink
    refused: list[int] = []

    def unlink_refused(path: Any, *args: Any, **kwargs: Any) -> None:
        if Path(path) == claim and not refused:
            refused.append(1)
            raise OSError(err, os.strerror(err))
        real_unlink(path, *args, **kwargs)

    monkeypatch.setattr(os, "unlink", unlink_refused)
    monkeypatch.setattr(time, "sleep", lambda _s: None)
    _remove_as(by, info, claim)

    assert refused == [1]
    assert _info_listing(git_dir) == ["exclude"]


@pytest.mark.parametrize("refused", ["read", "removal"])
@pytest.mark.parametrize("by", ["holder", "breaker"])
def test_a_claim_taken_while_a_refused_removal_pauses_is_left(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, by: str, refused: str
) -> None:
    """ENG-228: a removal read or tried again reads the claim first: a
    claim broken and taken by another re-mint during the pause is that
    one's, and is left, whether a holder releases or a waiter breaks."""
    git_dir = _repo(tmp_path / "proj")
    info = git_dir / "info"
    claim = info / checkout_token._CLAIM_NAME
    claim.write_bytes(b"HOLDERNONCE0")
    real_open, real_unlink = os.open, os.unlink
    once: list[int] = []

    def open_refused(path: Any, flags: int, mode: int = 0o777) -> int:
        if refused == "read" and Path(path) == claim and not once:
            once.append(1)
            raise OSError(errno.EBUSY, os.strerror(errno.EBUSY))
        return real_open(path, flags, mode)

    def unlink_refused(path: Any, *args: Any, **kwargs: Any) -> None:
        if refused == "removal" and Path(path) == claim and not once:
            once.append(1)
            raise OSError(errno.EIO, os.strerror(errno.EIO))
        real_unlink(path, *args, **kwargs)

    def taken_meanwhile(_s: float) -> None:
        real_unlink(claim)
        claim.write_bytes(b"ANOTHERHOLDR")

    monkeypatch.setattr(os, "open", open_refused)
    monkeypatch.setattr(os, "unlink", unlink_refused)
    monkeypatch.setattr(time, "sleep", taken_meanwhile)
    _remove_as(by, info, claim)

    assert once == [1]
    assert claim.read_bytes() == b"ANOTHERHOLDR"


def test_a_claim_no_read_can_name_is_never_broken(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """ENG-228: a waiter whose every read of the claim the filesystem
    refuses alike has not found one claim through its wait: the error
    names no holder. It broke the claim for it, a live holder's on SMB
    (a lease key the server holds for the claim's other name, a share
    mode), and both wrote; it gives way (`CONTENDED`) and the claim is
    left."""
    monkeypatch.setattr(checkout_token, "_CLAIM_WAIT_SECONDS", 0.05)
    git_dir = _repo(tmp_path / "proj")
    was = _lineage_of(git_dir)
    claim = git_dir / "info" / checkout_token._CLAIM_NAME
    claim.write_bytes(b"LIVEHOLDER00")
    real_open = os.open

    def open_refused(path: Any, flags: int, mode: int = 0o777) -> int:
        if Path(path) == claim:
            raise OSError(errno.EINVAL, os.strerror(errno.EINVAL))
        return real_open(path, flags, mode)

    with monkeypatch.context() as m:
        m.setattr(os, "open", open_refused)
        held = remint(git_dir, policy=True, bare=False, replacing=was)

    assert held.status == checkout_token.CONTENDED and held.token is None
    assert claim.read_bytes() == b"LIVEHOLDER00"
    assert read(git_dir).token == was.token


def test_a_claim_first_read_late_in_the_wait_is_not_broken(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """The first look at the claim refused, a later one read: the claim may
    have been made in between, so it did not stand through the wait and is
    no killed holder's. It is left."""
    monkeypatch.setattr(checkout_token, "_CLAIM_WAIT_SECONDS", 0.05)
    git_dir = _repo(tmp_path / "proj")
    was = _lineage_of(git_dir)
    claim = git_dir / "info" / checkout_token._CLAIM_NAME
    claim.write_bytes(b"LIVEHOLDER00")
    real, looks = checkout_token._holder, []

    def holder(path: Path) -> str | None:
        looks.append(path)
        return None if len(looks) == 1 else real(path)

    monkeypatch.setattr(checkout_token, "_holder", holder)
    held = remint(git_dir, policy=True, bare=False, replacing=was)

    assert held.status == checkout_token.CONTENDED and held.token is None
    assert claim.read_bytes() == b"LIVEHOLDER00"


@pytest.mark.skipif(sys.platform == "win32", reason="links need a privilege")
def test_a_token_name_that_links_to_nothing_answers_at_once(
    local_tmp_path: Path,
) -> None:
    """It reads as no file and no writer can take the name. The write went
    round for its whole wait, then blamed another writer."""
    git_dir = _repo(local_tmp_path / "proj")
    token = token_path(git_dir)
    token.parent.mkdir(exist_ok=True)
    token.symlink_to(local_tmp_path / "nowhere")

    started = time.monotonic()
    written = write(git_dir, policy=True, bare=False)

    assert (written.status, written.detail) == ("malformed", "a link to nothing")
    assert time.monotonic() - started < 1
    assert token.is_symlink() and not (local_tmp_path / "nowhere").exists()


def test_a_close_that_fails_keeps_what_was_read(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    git_dir = _repo(tmp_path / "proj")
    was = write(git_dir, policy=True, bare=False).token
    real = os.close

    def close(fd: int) -> None:
        real(fd)
        raise OSError(errno.EIO, os.strerror(errno.EIO))

    with monkeypatch.context() as m:
        m.setattr(os, "close", close)
        found = read(git_dir)
    assert found.token == was


class _ClaimInHand:
    """The SMB client's view of the claim's name, for two re-mints, a
    holder `H` and a waiter `W` (thread names): each open, stat and link of
    the claim's name has it in hand until it returns (an open until its
    descriptor is closed). The waiter's first read of the claim stays in
    hand until the holder's release has met it; the holder's release
    waits for that read (`_meet`). Where `refused` is ``removal``, a removal of the
    name another thread has in hand fails as ``EIO`` (the client's rename
    of it, refused); where ``read``, the holder's first read at its
    release is refused as ``EINVAL`` (its lease key, held for the
    claim's other name). Each claim taken and removed is checked against
    one holder at a time, removed by the one holding it."""

    def __init__(self, claim: Path, refused: str) -> None:
        self.claim = os.fspath(claim)
        self.refused = refused
        self.lock = threading.Lock()
        self.hands: dict[str, int] = {}
        self.fds: dict[int, str] = {}
        self.waiter_in_hand = threading.Event()
        self.release_met = threading.Event()
        self.holder: str | None = None
        self.violations: list[str] = []
        self.met: list[str] = []
        self.real = (os.open, os.close, os.unlink, os.link, os.lstat, os.stat)

    def _meet(self) -> None:
        """The holder's release waits for the waiter's read of the claim,
        and past the waiter's wait, so the waiter, once its read returns,
        takes the claim or gives way, and breaks nothing."""
        if not self.met:
            self.waiter_in_hand.wait(5)
            time.sleep(4 * checkout_token._CLAIM_WAIT_SECONDS)

    def _is_claim(self, path: Any) -> bool:
        return isinstance(path, (str, os.PathLike)) and os.fspath(path) == self.claim

    def _hand(self, delta: int) -> None:
        me = threading.current_thread().name
        with self.lock:
            self.hands[me] = self.hands.get(me, 0) + delta

    def _others(self) -> bool:
        me = threading.current_thread().name
        with self.lock:
            return any(n > 0 for name, n in self.hands.items() if name != me)

    def open(self, path: Any, flags: int, mode: int = 0o777) -> int:
        real_open = self.real[0]
        if not self._is_claim(path):
            return real_open(path, flags, mode)
        me = threading.current_thread().name
        if me == "H" and self.refused == "read" and len(self.met) < 2:
            self._meet()
            self.met.append("read")
            if len(self.met) == 2:
                self.release_met.set()
            raise OSError(errno.EINVAL, os.strerror(errno.EINVAL))
        self._hand(1)
        try:
            fd = real_open(path, flags, mode)
        except BaseException:
            self._hand(-1)
            raise
        with self.lock:
            self.fds[fd] = me
        if me == "W" and not self.waiter_in_hand.is_set():
            self.waiter_in_hand.set()
            self.release_met.wait(5)
        return fd

    def close(self, fd: int) -> None:
        with self.lock:
            mine = self.fds.pop(fd, None)
        self.real[1](fd)
        if mine is not None:
            self._hand(-1)

    def unlink(self, path: Any, *args: Any, **kwargs: Any) -> None:
        if not self._is_claim(path):
            self.real[2](path, *args, **kwargs)
            return
        me = threading.current_thread().name
        if me == "H" and self.refused == "removal" and not self.met:
            self._meet()
        if self.refused == "removal" and self._others():
            if me == "H" and not self.met:
                self.met.append("removal")
                self.release_met.set()
            raise OSError(errno.EIO, os.strerror(errno.EIO))
        self.real[2](path, *args, **kwargs)
        with self.lock:
            if self.holder != me:
                self.violations.append(f"{me} removed {self.holder}'s claim")
            self.holder = None

    def link(self, src: Any, dst: Any, *args: Any, **kwargs: Any) -> None:
        if not self._is_claim(dst):
            self.real[3](src, dst, *args, **kwargs)
            return
        self._hand(1)
        try:
            self.real[3](src, dst, *args, **kwargs)
        finally:
            self._hand(-1)
        me = threading.current_thread().name
        with self.lock:
            if self.holder is not None:
                self.violations.append(f"{me} took {self.holder}'s claim")
            self.holder = me

    def lstat(self, path: Any, *args: Any, **kwargs: Any) -> os.stat_result:
        return self._stat(self.real[4], path, *args, **kwargs)

    def stat(self, path: Any, *args: Any, **kwargs: Any) -> os.stat_result:
        return self._stat(self.real[5], path, *args, **kwargs)

    def _stat(self, real: Any, path: Any, *args: Any, **kwargs: Any) -> os.stat_result:
        if not self._is_claim(path):
            return real(path, *args, **kwargs)
        self._hand(1)
        try:
            return real(path, *args, **kwargs)
        finally:
            self._hand(-1)

    def install(self, monkeypatch: pytest.MonkeyPatch) -> None:
        for name in ("open", "close", "unlink", "link", "lstat", "stat"):
            monkeypatch.setattr(os, name, getattr(self, name))


@pytest.mark.parametrize("refused", ["read", "removal"])
def test_a_release_meeting_a_waiters_read_of_the_claim_removes_it(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, refused: str
) -> None:
    """ENG-228, the interleaving of CI run 41965490499's SMB leg: a holder
    releases its claim while a waiter, at the end of its wait, has the
    claim's name in hand (`_ClaimInHand`). The SMB client's removal of
    that name fails (``EIO``), or the holder's read of its claim is
    refused (``EINVAL``); the waiter, finding the claim still there, gives
    way, and no re-mint was left to break it: the claim stayed in
    `info/`. The holder reads its claim again and removes it; one
    re-mint writes, the claim is held by one at a time and removed by its
    holder, and none is left."""
    monkeypatch.setattr(checkout_token, "_CLAIM_WAIT_SECONDS", 0.05)
    git_dir = _repo(tmp_path / "proj")
    was = _lineage_of(git_dir)
    claim = git_dir / "info" / checkout_token._CLAIM_NAME
    hand = _ClaimInHand(claim, refused)
    out: dict[str, TokenWrite] = {}

    def re_mint() -> None:
        name = threading.current_thread().name
        out[name] = remint(git_dir, policy=True, bare=False, replacing=was)

    with monkeypatch.context() as m:
        hand.install(m)
        holder = threading.Thread(target=re_mint, name="H")
        waiter = threading.Thread(target=re_mint, name="W")
        taken = threading.Event()

        def link_then_tell(src: Any, dst: Any, *args: Any, **kwargs: Any) -> None:
            hand.link(src, dst, *args, **kwargs)
            if hand._is_claim(dst):
                taken.set()

        m.setattr(os, "link", link_then_tell)
        holder.start()
        assert taken.wait(5)
        waiter.start()
        holder.join(10)
        waiter.join(10)

    assert hand.met and hand.met[0] == refused
    assert out["H"].status == "written"
    assert out["W"].status in ("exists", checkout_token.CONTENDED)
    assert read(git_dir).token == out["H"].token
    assert hand.violations == []
    ours = [n for n in _info_listing(git_dir) if n.startswith(TOKEN_NAME)]
    assert ours == [TOKEN_NAME]


def _rounds() -> int:
    """The rounds of the concurrent re-mints test: 30, or as many as
    ``BETTERMEMORY_TEST_REMINT_ROUNDS`` names (the SMB and NFS legs run
    many more, ENG-228)."""
    return int(os.environ.get("BETTERMEMORY_TEST_REMINT_ROUNDS") or 30)


@pytest.mark.parametrize("stale", [False, True], ids=["live", "stale"])
def test_one_of_concurrent_re_mints_of_a_lineage_writes(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, stale: bool
) -> None:
    """ENG-205: four re-mints of one lineage at once, many times over, with
    the claim free or left by a re-mint killed holding it: in every run
    exactly one writes and the file holds its token; the others find it
    (`exists`) or give way (`CONTENDED`), so none writes a second
    re-mint. Of the waiters that find one claim stale, one breaks it
    (`_break`), and none removes a claim another took; no claim or break
    mark is left in `info/`."""
    monkeypatch.setattr(checkout_token, "_CLAIM_WAIT_SECONDS", 0.05)
    for run in range(_rounds()):
        git_dir = _repo(tmp_path / f"proj{run}")
        was = _lineage_of(git_dir)
        if stale:
            (git_dir / "info" / checkout_token._CLAIM_NAME).write_bytes(b"")
        gate = threading.Barrier(4)
        out: list[TokenWrite] = []

        def re_mint(git_dir: Path = git_dir, gate: threading.Barrier = gate) -> None:
            gate.wait()
            out.append(remint(git_dir, policy=True, bare=False, replacing=was))

        threads = [threading.Thread(target=re_mint) for _ in range(4)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()

        written = [w for w in out if w.status == "written"]
        assert len(written) == 1, (run, out)
        assert {w.status for w in out} <= {
            "written",
            "exists",
            checkout_token.CONTENDED,
        }, (run, out)
        assert read(git_dir).token == written[0].token
        # Only bettermemory's own names: git may write `info/refs` here
        # meanwhile (`update-server-info`, from a gc it runs on its own).
        ours = [n for n in _info_listing(git_dir) if n.startswith(TOKEN_NAME)]
        assert ours == [TOKEN_NAME], run


def test_remint_replaces_a_malformed_file(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    _plant(git_dir, b"garbage\n")
    result = remint(git_dir, policy=True, bare=False)
    assert result.status == "written"
    assert read(git_dir).token == result.token


def test_remint_keeps_the_same_skips(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    write(git_dir, policy=True, bare=False)
    before = token_path(git_dir).read_bytes()
    assert remint(git_dir, policy=False, bare=False) == TokenWrite("skipped:policy")
    assert remint(git_dir, policy=True, bare=True) == TokenWrite("skipped:bare")
    assert token_path(git_dir).read_bytes() == before


def _leftovers(git_dir: Path) -> tuple[Path, Path, Path]:
    """A temporary file a killed writer left two hours ago, a concurrent
    writer's fresh one, and an old file of another name in `info/`."""
    info = git_dir / "info"
    old = info / "bettermemory.tmp-OLDLEFTOVER0"
    fresh = info / "bettermemory.tmp-FRESHWRITER0"
    other = info / "other.tmp-OLD"
    for path in (old, fresh, other):
        path.write_bytes(b"x")
    two_hours_ago = time.time() - 2 * 3600
    for path in (old, other, info / "exclude"):
        os.utime(path, (two_hours_ago, two_hours_ago))
    return old, fresh, other


@pytest.mark.parametrize("call", [write, remint], ids=["write", "remint"])
def test_a_killed_writers_old_temporary_file_is_swept(
    tmp_path: Path, call: Any
) -> None:
    git_dir = _repo(tmp_path / "proj")
    old, fresh, other = _leftovers(git_dir)
    result = call(git_dir, policy=True, bare=False)
    assert result.status == "written"
    assert not old.exists()
    assert fresh.exists() and other.exists()
    assert read(git_dir).token == result.token
    assert _info_listing(git_dir) == sorted(
        ["bettermemory", "bettermemory.tmp-FRESHWRITER0", "exclude", "other.tmp-OLD"]
    )


def test_the_sweep_ignores_os_errors(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    git_dir = _repo(tmp_path / "proj")
    old, _fresh, _other = _leftovers(git_dir)
    real_unlink = os.unlink

    def refuse_the_leftover(path: Any) -> None:
        if Path(path) == old:
            raise PermissionError(errno.EACCES, "Permission denied")
        real_unlink(path)

    monkeypatch.setattr(os, "unlink", refuse_the_leftover)
    assert write(git_dir, policy=True, bare=False).status == "written"
    assert old.exists()


def test_nothing_is_swept_when_nothing_is_written(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    old, _fresh, _other = _leftovers(git_dir)
    assert write(git_dir, policy=False, bare=False).status == "skipped:policy"
    assert old.exists()


# ---------------------------------------------------------------------------
# Concurrent writers (E28 c)
# ---------------------------------------------------------------------------


def _race(git_dir: Path) -> list[TokenWrite]:
    results: list[TokenWrite | None] = [None] * _WRITERS
    start = threading.Barrier(_WRITERS)

    def run(i: int) -> None:
        start.wait()
        results[i] = write(git_dir, policy=True, bare=False)

    threads = [threading.Thread(target=run, args=(i,)) for i in range(_WRITERS)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    assert all(result is not None for result in results)
    return [result for result in results if result is not None]


def _assert_one_token(
    git_dir: Path, results: list[tuple[str, str | None, str]]
) -> None:
    """One writer wrote, every other found its token; a failure names each
    writer's status and detail."""
    statuses = [status for status, _, _ in results]
    tokens = {token for _, token, _ in results}
    said = [(status, detail) for status, _, detail in results]
    assert statuses.count("written") == 1, said
    assert statuses.count("exists") == len(results) - 1, said
    assert len(tokens) == 1 and None not in tokens
    assert read(git_dir).token in tokens
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]


def test_i34_concurrent_writers_in_threads_leave_one_token(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    results = _race(git_dir)
    _assert_one_token(git_dir, [(r.status, r.token, r.detail) for r in results])


def _write_in_child(git_dir: str, start: Any, out: Any) -> None:
    start.wait()
    result = write(git_dir, policy=True, bare=False)
    out.put((result.status, result.token, result.detail))


@pytest.mark.skipif(
    "fork" not in multiprocessing.get_all_start_methods(), reason="no fork here"
)
@pytest.mark.filterwarnings(
    "ignore:.*use of fork\\(\\) may lead to deadlocks:DeprecationWarning"
)
def test_i34_concurrent_writers_in_processes_leave_one_token(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    context: Any = multiprocessing.get_context("fork")
    start = context.Barrier(_WRITERS)
    out = context.Queue()
    children = [
        context.Process(target=_write_in_child, args=(str(git_dir), start, out))
        for _ in range(_WRITERS)
    ]
    for child in children:
        child.start()
    results = [out.get(timeout=60) for _ in children]
    for child in children:
        child.join(timeout=60)
        assert child.exitcode == 0
    _assert_one_token(git_dir, results)


def test_x9_links_refused_falls_back_to_an_exclusive_create(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    git_dir = _repo(tmp_path / "proj")
    _refuse_links(monkeypatch)
    result = write(git_dir, policy=True, bare=False)
    assert result.status == "written"
    assert token_path(git_dir).read_bytes() == render(result.token or "")
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]
    assert write(git_dir, policy=True, bare=False) == TokenWrite(
        "exists", token=result.token
    )


def test_x9_concurrent_writers_without_links_leave_one_token(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    git_dir = _repo(tmp_path / "proj")
    _refuse_links(monkeypatch)
    results = _race(git_dir)
    _assert_one_token(git_dir, [(r.status, r.token, r.detail) for r in results])


def test_x9_exclusive_create_losing_the_race_reports_the_winner(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Another writer creates the token between this writer's refused link
    and its exclusive create: the create fails and the winner's token is
    reported."""
    git_dir = _repo(tmp_path / "proj")
    winner = mint()

    def refused_after_another_writer(src: Any, dst: Any) -> None:
        Path(dst).write_bytes(render(winner))
        raise OSError(errno.ENOTSUP, "Operation not supported")

    monkeypatch.setattr(os, "link", refused_after_another_writer)
    assert write(git_dir, policy=True, bare=False) == TokenWrite("exists", token=winner)
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]


def test_a_link_losing_the_race_reports_the_winner(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    git_dir = _repo(tmp_path / "proj")
    winner = mint()
    real_link = os.link

    def link_after_another_writer(src: Any, dst: Any) -> None:
        Path(dst).write_bytes(render(winner))
        real_link(src, dst)

    monkeypatch.setattr(os, "link", link_after_another_writer)
    assert write(git_dir, policy=True, bare=False) == TokenWrite("exists", token=winner)
    assert _info_listing(git_dir) == ["bettermemory", "exclude"]


def test_a_winner_that_vanishes_is_a_failure_not_an_exception(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    git_dir = _repo(tmp_path / "proj")

    def exists_then_gone(src: Any, dst: Any) -> None:
        raise FileExistsError(errno.EEXIST, "File exists")

    monkeypatch.setattr(os, "link", exists_then_gone)
    result = write(git_dir, policy=True, bare=False)
    assert result.status == "failed:io" and not result.ok
    assert result.detail == "the token another writer placed was removed"
    assert not token_path(git_dir).exists()


class _Clock:
    """`time.monotonic` and `time.sleep` for one writer: a pause moves the
    clock on by its length and is kept, so a test reads every pause the
    writer took without waiting for it."""

    def __init__(self) -> None:
        self.now = 1000.0
        self.pauses: list[float] = []

    def monotonic(self) -> float:
        return self.now

    def sleep(self, seconds: float) -> None:
        self.pauses.append(seconds)
        self.now += seconds


def _losing(monkeypatch: pytest.MonkeyPatch, seen: list[TokenWrite | None]) -> _Clock:
    """A writer that loses the race: its link finds the name taken, its
    first look (before it writes) finds nothing, and each read after the
    race finds the next of `seen`, the last one from then on. Returns the
    writer's clock."""
    clock = _Clock()
    monkeypatch.setattr(time, "monotonic", clock.monotonic)
    monkeypatch.setattr(time, "sleep", clock.sleep)
    looks = iter([None, *seen])
    last = seen[-1]

    def existing(path: Path) -> TokenWrite | None:
        return next(looks, last)

    def taken(src: Any, dst: Any) -> None:
        raise FileExistsError(errno.EEXIST, "File exists")

    monkeypatch.setattr(checkout_token, "_existing", existing)
    monkeypatch.setattr(os, "link", taken)
    return clock


@pytest.mark.parametrize(
    "unfinished",
    [
        None,
        TokenWrite("malformed", detail="empty"),
        TokenWrite("malformed", detail="cut short"),
    ],
    ids=["no-file-yet", "empty", "cut-short"],
)
def test_i34_a_loser_reads_the_winners_token_once_it_shows(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, unfinished: TokenWrite | None
) -> None:
    """I34 on an SMB mount (cache=strict, actimeo=1): the loser's link is
    refused because the winner's name exists, and its reads still find no
    file there, or one empty or cut short. It reads again in short pauses
    until the winner's token shows, and reports it."""
    git_dir = _repo(tmp_path / "proj")
    winner = mint()
    clock = _losing(
        monkeypatch, [unfinished, unfinished, unfinished, TokenWrite("exists", winner)]
    )
    assert write(git_dir, policy=True, bare=False) == TokenWrite("exists", winner)
    assert clock.pauses == [0.01, 0.02, 0.04]
    assert _info_listing(git_dir) == ["exclude"]


def test_i34_a_loser_gives_up_once_the_bound_is_spent(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Nothing shows within the bound: the loser reports the winner's token
    removed, having paused no longer than the bound in all, the pauses
    growing to their longest."""
    git_dir = _repo(tmp_path / "proj")
    clock = _losing(monkeypatch, [None])
    result = write(git_dir, policy=True, bare=False)
    assert result == TokenWrite(
        "failed:io", detail="the token another writer placed was removed"
    )
    assert sum(clock.pauses) == pytest.approx(checkout_token._RACE_READ_SECONDS)
    assert max(clock.pauses) == checkout_token._RACE_PAUSE_MAX_SECONDS


@pytest.mark.parametrize("ids", [1, 3], ids=["once", "three-times"])
def test_i34_a_loser_whose_read_is_refused_reads_again(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, ids: int
) -> None:
    """The loser's read of the winner's file refused by the filesystem for
    the moment (a cifs client answering EINVAL just after the race): read
    again in the same pauses until it answers, then the token reported."""
    git_dir = _repo(tmp_path / "proj")
    winner = mint()
    refused = TokenWrite(
        "failed:io",
        detail="the existing token cannot be read: read: Invalid argument (EINVAL)",
    )
    clock = _losing(monkeypatch, [*([refused] * ids), TokenWrite("exists", winner)])
    assert write(git_dir, policy=True, bare=False) == TokenWrite("exists", winner)
    assert len(clock.pauses) == ids


@pytest.mark.skipif(not hasattr(os, "O_NONBLOCK"), reason="no non-blocking open here")
def test_a_non_blocking_open_refused_with_einval_is_made_again_plainly(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A filesystem client that refuses the non-blocking open with EINVAL:
    once a stat says a regular file is there, the open is made again
    without the flag and the token is read."""
    git_dir = _repo(tmp_path / "proj")
    written = write(git_dir, policy=True, bare=False)
    real_open = os.open
    opens: list[int] = []

    nonblock = getattr(os, "O_NONBLOCK", 0)

    def refusing(path: Any, flags: int, *args: Any, **kw: Any) -> int:
        opens.append(flags)
        if flags & nonblock:
            raise OSError(errno.EINVAL, "Invalid argument")
        return real_open(path, flags, *args, **kw)

    monkeypatch.setattr(os, "open", refusing)
    assert read(git_dir) == TokenRead("present", token=written.token)
    assert len(opens) == 2 and not opens[1] & nonblock


@pytest.mark.skipif(sys.platform == "win32", reason="no fcntl to clear the flag with")
def test_a_read_refused_with_einval_is_made_again_with_the_flag_cleared(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A filesystem client that refuses a read on the non-blocking
    descriptor with EINVAL: the flag is cleared on that descriptor and
    the read made again. Windows has no fcntl, so the read stays refused
    there (`test_a_read_refused_where_the_flag_cannot_be_cleared`)."""
    git_dir = _repo(tmp_path / "proj")
    written = write(git_dir, policy=True, bare=False)
    real_read = os.read
    reads = {"n": 0}

    def refusing(fd: int, n: int) -> bytes:
        reads["n"] += 1
        if reads["n"] == 1:
            raise OSError(errno.EINVAL, "Invalid argument")
        return real_read(fd, n)

    monkeypatch.setattr(os, "read", refusing)
    assert read(git_dir) == TokenRead("present", token=written.token)
    assert reads["n"] >= 2


def test_a_read_refused_where_the_flag_cannot_be_cleared(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Where the flag cannot be cleared (Windows, or an fcntl the
    filesystem refuses), the refused read is reported as it is, naming
    the call."""
    git_dir = _repo(tmp_path / "proj")
    write(git_dir, policy=True, bare=False)
    reads = {"n": 0}

    def refusing(fd: int, n: int) -> bytes:
        reads["n"] += 1
        raise OSError(errno.EINVAL, "Invalid argument")

    monkeypatch.setattr(os, "read", refusing)
    monkeypatch.setattr(checkout_token, "_clear_nonblock", lambda fd: False)
    found = read(git_dir)
    assert found.state == "unreadable" and found.detail.startswith("read: ")
    assert reads["n"] == 1


def test_an_open_refused_for_good_names_the_call(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Refused twice, the detail says which call failed."""
    git_dir = _repo(tmp_path / "proj")
    write(git_dir, policy=True, bare=False)

    def refusing(path: Any, flags: int, *args: Any, **kw: Any) -> int:
        raise OSError(errno.EIO, "Input/output error")

    monkeypatch.setattr(os, "open", refusing)
    found = read(git_dir)
    assert found.state == "unreadable" and found.detail.startswith("open: ")


def test_i34_a_loser_finding_another_file_reports_it_at_once(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A file at the token's name that is no token, and none a writer is
    making: reported as it is, without a pause."""
    git_dir = _repo(tmp_path / "proj")
    other = TokenWrite("malformed", detail=f"not a {TOKEN_HEADER} file")
    clock = _losing(monkeypatch, [other])
    assert write(git_dir, policy=True, bare=False) == other
    assert clock.pauses == []


def test_an_exclusive_create_cut_short_is_removed(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Links refused, and the disk fills while the token's bytes go out:
    the half-made file is removed and the failure carries the OS text."""
    git_dir = _repo(tmp_path / "proj")
    _refuse_links(monkeypatch)
    real_write = os.write
    calls = {"n": 0}

    def write_then_disk_full(fd: int, data: Any) -> int:
        calls["n"] += 1
        if calls["n"] > 1:
            raise OSError(errno.ENOSPC, "No space left on device")
        return real_write(fd, data)

    monkeypatch.setattr(os, "write", write_then_disk_full)
    result = write(git_dir, policy=True, bare=False)
    assert result.status == "failed:io"
    assert "ENOSPC" in result.detail
    assert _info_listing(git_dir) == ["exclude"]


# ---------------------------------------------------------------------------
# Reading a file a writer has not finished, and malformed files
# ---------------------------------------------------------------------------


def test_reader_reads_an_empty_file_again_once(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A writer using the exclusive create has made the file and not yet
    written it: the reader pauses, reads again, and finds the token."""
    git_dir = _repo(tmp_path / "proj")
    path = _plant(git_dir, b"")
    value = mint()
    pauses: list[float] = []

    def writer_finishes(seconds: float) -> None:
        pauses.append(seconds)
        path.write_bytes(render(value))

    monkeypatch.setattr(time, "sleep", writer_finishes)
    assert read(git_dir) == TokenRead("present", token=value)
    assert len(pauses) == 1


@pytest.mark.parametrize(
    ("body", "detail"),
    [
        (b"", "empty"),
        (f"{TOKEN_HEADER}\n".encode("ascii"), "cut short"),
        (f"{TOKEN_HEADER}\n0XNK4RY".encode("ascii"), "cut short"),
        (b"bettermemory che", "cut short"),
    ],
    ids=["empty", "header-only", "token-partial", "header-partial"],
)
def test_reader_gives_up_after_one_more_read(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, body: bytes, detail: str
) -> None:
    git_dir = _repo(tmp_path / "proj")
    _plant(git_dir, body)
    pauses: list[float] = []
    monkeypatch.setattr(time, "sleep", pauses.append)
    assert read(git_dir) == TokenRead("malformed", detail=detail)
    assert len(pauses) == 1
    # write never replaces it; it reports what is there.
    assert write(git_dir, policy=True, bare=False) == TokenWrite(
        "malformed", detail=detail
    )
    assert token_path(git_dir).read_bytes() == body


@pytest.mark.parametrize(
    "body",
    [
        b"hello\n",
        b"bettermemory checkout token v2\n0XNK4RY1ZCMBN31P1J2EN2STQP\n",
        f"{TOKEN_HEADER}\n0xnk4ry1zcmbn31p1j2en2stqp\n".encode("ascii"),
        f"{TOKEN_HEADER}\n0XNK4RY1ZCMBN31P1J2EN2STQ\n".encode("ascii"),
        f"{TOKEN_HEADER}\n0XNK4RY1ZCMBN31P1J2EN2STQPP\n".encode("ascii"),
        f"{TOKEN_HEADER}\nIXNK4RY1ZCMBN31P1J2EN2STQP\n".encode("ascii"),
        f"{TOKEN_HEADER}\n0XNK4RY1ZCMBN31P1J2EN2STQP\nmore\n".encode("ascii"),
        f" {TOKEN_HEADER}\n0XNK4RY1ZCMBN31P1J2EN2STQP\n".encode("ascii"),
        "bettermemory checkout token v1\n0XNK4RY1ZCMBN31P1J2EN2STQÅ\n".encode(),
        b"x" * 5000,
    ],
    ids=[
        "other-text",
        "other-version",
        "lower-case",
        "short",
        "long",
        "non-crockford",
        "extra-line",
        "leading-space",
        "non-ascii",
        "oversized",
    ],
)
def test_malformed_files_are_reported_not_raised(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, body: bytes
) -> None:
    git_dir = _repo(tmp_path / "proj")
    _plant(git_dir, body)
    pauses: list[float] = []
    monkeypatch.setattr(time, "sleep", pauses.append)
    found = read(git_dir)
    assert found.state == "malformed" and found.token is None and found.detail
    assert pauses == []
    result = write(git_dir, policy=True, bare=False)
    assert result.status == "malformed" and not result.ok
    assert token_path(git_dir).read_bytes() == body


def test_a_directory_at_the_token_name_is_not_a_token(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    token_path(git_dir).mkdir()
    assert read(git_dir).state in ("malformed", "unreadable")
    assert not write(git_dir, policy=True, bare=False).ok
    assert token_path(git_dir).is_dir()


@pytest.mark.skipif(not hasattr(os, "mkfifo"), reason="no FIFOs here")
def test_a_fifo_at_the_token_name_does_not_block_the_reader(
    local_tmp_path: Path,
) -> None:
    """The repository on local disk: the reader's answer to a FIFO is the
    point, and an SMB mount makes none (EOPNOTSUPP)."""
    git_dir = _repo(local_tmp_path / "proj")
    make_fifo = getattr(os, "mkfifo")
    make_fifo(token_path(git_dir))
    assert read(git_dir) == TokenRead("malformed", detail="not a regular file")


@_POSIX_PERMISSIONS
def test_an_unreadable_token_is_reported(local_tmp_path: Path) -> None:
    """The repository on local disk: the reader's answer to a refused read
    is the point, and an SMB mount without the unix extensions ignores chmod."""
    git_dir = _repo(local_tmp_path / "proj")
    path = _plant(git_dir, render(mint()))
    path.chmod(0)
    try:
        found = read(git_dir)
        result = write(git_dir, policy=True, bare=False)
    finally:
        path.chmod(0o644)
    assert found.state == "unreadable" and "EACCES" in found.detail
    assert result.status == "failed:io" and "EACCES" in result.detail


# ---------------------------------------------------------------------------
# Where nothing is written (design 1.1, 8.7)
# ---------------------------------------------------------------------------


def test_i23_bare_repository_is_never_written(tmp_path: Path) -> None:
    source = _repo(tmp_path / "source").parent
    bare = tmp_path / "served.git"
    # A cifs mount whose inode numbers the client makes up (noserverino)
    # makes git refuse a hard-linked local clone ("hardlink different from
    # source"), and a clone's objects are not what this test reads.
    _git(tmp_path, "clone", "-q", "--bare", "--no-hardlinks", str(source), str(bare))
    before = sorted(p.name for p in (bare / "info").iterdir())
    assert write(bare, policy=True, bare=True) == TokenWrite("skipped:bare")
    assert sorted(p.name for p in (bare / "info").iterdir()) == before
    assert read(bare) == TokenRead("absent")


def test_x7_policy_off_writes_nothing(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    assert write(git_dir, policy=False, bare=False) == TokenWrite("skipped:policy")
    assert _info_listing(git_dir) == ["exclude"]


@pytest.mark.skipif(sys.platform == "win32", reason="Windows has no uid to compare")
def test_i19_another_owners_git_directory_is_never_written(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    git_dir = _repo(tmp_path / "proj")
    owner = git_dir.stat().st_uid
    monkeypatch.setattr(os, "geteuid", lambda: owner + 1)
    assert write(git_dir, policy=True, bare=False) == TokenWrite(
        "skipped:foreign_owner"
    )
    assert remint(git_dir, policy=True, bare=False) == TokenWrite(
        "skipped:foreign_owner"
    )
    assert _info_listing(git_dir) == ["exclude"]


@_POSIX_PERMISSIONS
def test_x8_read_only_info_records_failed_readonly(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    info = git_dir / "info"
    info.chmod(0o555)
    try:
        result = write(git_dir, policy=True, bare=False)
        reminted = remint(git_dir, policy=True, bare=False)
    finally:
        info.chmod(0o755)
    assert result.status == "failed:readonly" and not result.ok
    assert "EACCES" in result.detail and "Permission denied" in result.detail
    assert reminted.status == "failed:readonly"
    assert _info_listing(git_dir) == ["exclude"]


@_POSIX_PERMISSIONS
def test_x8_read_only_git_directory_without_info_records_failed_readonly(
    tmp_path: Path,
) -> None:
    git_dir = _repo(tmp_path / "proj")
    shutil.rmtree(git_dir / "info")
    git_dir.chmod(0o555)
    try:
        result = write(git_dir, policy=True, bare=False)
    finally:
        git_dir.chmod(0o755)
    assert result.status == "failed:readonly"
    assert not (git_dir / "info").exists()


def test_a_missing_git_directory_fails_without_raising(tmp_path: Path) -> None:
    missing = tmp_path / "gone" / ".git"
    result = write(missing, policy=True, bare=False)
    assert result.status == "failed:io" and "ENOENT" in result.detail
    assert remint(missing, policy=True, bare=False).status == "failed:io"
    assert not missing.exists()


# ---------------------------------------------------------------------------
# Linked worktrees and separate git directories (I16, I22)
# ---------------------------------------------------------------------------


def test_i16_linked_worktree_token_sits_in_its_own_git_directory(
    tmp_path: Path,
) -> None:
    primary = _repo(tmp_path / "main").parent
    worktree = tmp_path / "feat"
    _git(primary, "worktree", "add", "-q", "-b", "feat", str(worktree))
    wt_git_dir = Path(_git(worktree, "rev-parse", "--absolute-git-dir"))
    assert wt_git_dir.parent.name == "worktrees"
    assert wt_git_dir.parent.parent.resolve() == (primary / ".git").resolve()

    mine = write(wt_git_dir, policy=True, bare=False)
    assert mine.status == "written"
    assert (wt_git_dir / "info" / "bettermemory").is_file()
    assert read(primary / ".git") == TokenRead("absent")
    assert _git(worktree, "status", "--porcelain", "--untracked-files=all") == ""

    theirs = write(primary / ".git", policy=True, bare=False)
    assert theirs.token != mine.token
    assert read(wt_git_dir).token == mine.token


def test_i22_separate_git_directory_holds_the_token(tmp_path: Path) -> None:
    store = tmp_path / "store" / "proj.git"
    store.parent.mkdir()
    work = tmp_path / "work" / "proj"
    work.parent.mkdir()
    _git(tmp_path, "init", "-q", "-b", "main", f"--separate-git-dir={store}", str(work))
    (work / "a.txt").write_text("a\n")
    _git(work, "add", "-A")
    _git(work, "commit", "-q", "-m", "one")

    result = write(store, policy=True, bare=False)
    assert result.status == "written"
    assert read(store).token == result.token
    assert sorted(p.name for p in work.iterdir()) == [".git", "a.txt"]
    assert (work / ".git").is_file()
    assert _git(work, "status", "--porcelain", "--untracked-files=all") == ""


# ---------------------------------------------------------------------------
# git leaves the token alone (E19 a)
# ---------------------------------------------------------------------------


def test_git_status_stays_clean_after_the_write(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj")
    write(git_dir, policy=True, bare=False)
    status = _git(
        git_dir.parent, "status", "--porcelain", "--untracked-files=all", "--ignored"
    )
    assert status == ""


@pytest.mark.parametrize("how", ["path", "file-url"])
def test_git_clone_carries_no_token(tmp_path: Path, how: str) -> None:
    git_dir = _repo(tmp_path / "proj")
    write(git_dir, policy=True, bare=False)
    clone = tmp_path / "clone"
    source = str(git_dir.parent) if how == "path" else git_dir.parent.as_uri()
    _git(tmp_path, "clone", "-q", "--no-hardlinks", source, str(clone))
    assert (clone / "file0.txt").is_file()
    assert read(clone / ".git") == TokenRead("absent")


def test_git_maintenance_leaves_the_token_as_it_was(tmp_path: Path) -> None:
    git_dir = _repo(tmp_path / "proj", commits=3)
    write(git_dir, policy=True, bare=False)
    path = token_path(git_dir)
    before = path.read_bytes()
    mode_before = stat.S_IMODE(path.stat().st_mode)
    worktree = tmp_path / "wt"
    _git(git_dir.parent, "worktree", "add", "-q", "-b", "wt", str(worktree))
    shutil.rmtree(worktree)
    _git(git_dir.parent, "worktree", "prune")
    _git(git_dir.parent, "gc", "-q", "--prune=now", "--aggressive")
    _git(git_dir.parent, "repack", "-a", "-d", "-q")
    _git(git_dir.parent, "update-server-info")
    assert path.read_bytes() == before
    assert stat.S_IMODE(path.stat().st_mode) == mode_before


def test_release_rechecks_after_a_windows_unlink_retry_loses_its_read(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A refused retry predicate is unknown ownership, not successful cleanup."""
    from types import SimpleNamespace

    from bettermemory import _fsutil

    claim = tmp_path / "claim"
    claim.write_text("our-nonce")
    real_read = checkout_token._claim_read
    real_unlink = os.unlink
    reads = unlinks = 0

    def read(path: Path) -> Any:
        nonlocal reads
        reads += 1
        if reads == 2:
            return checkout_token.TokenRead(
                "unreadable", detail="open: sharing violation"
            )
        return real_read(path)

    def unlink(path: Any, *args: Any, **kwargs: Any) -> None:
        nonlocal unlinks
        unlinks += 1
        if unlinks == 1:
            raise PermissionError(errno.EACCES, "sharing violation")
        real_unlink(path, *args, **kwargs)

    with monkeypatch.context() as patch:
        patch.setattr(_fsutil, "sys", SimpleNamespace(platform="win32"))
        patch.setattr(_fsutil, "time", SimpleNamespace(sleep=lambda _seconds: None))
        patch.setattr(checkout_token, "_claim_read", read)
        patch.setattr(os, "unlink", unlink)
        checkout_token._release(claim, "our-nonce")
    assert not claim.exists()
    assert unlinks >= 2
