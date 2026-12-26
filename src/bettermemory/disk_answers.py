"""Whether a path a memory names is there, asked of the disk.

A search and `memory_show` look at every file a record names. Two answers of
the disk are not "it is gone", and were read so. It may refuse to say: a
folder this account may not open, a share or drive that is not connected, an
error of the device. And it may say nothing: a stat below a network mount
whose server went away blocks, for as long as the mount was told to wait, and
the search with it.

So a path outside the folders that answered a moment ago is looked at on a
thread of its own (`location_reads.bounded_read`), one folder after the other
from the top. When that takes longer than `WAIT_SECONDS`, the folder it stands
at is known to be silent, and nothing below it is asked again while the look
is still waiting there. The look ends when the disk answers, and the folder
with it, so a drive that wakes up is read by the next search.
"""

from __future__ import annotations

import os
import threading
import time
from functools import partial

from . import _caches
from ._location_probe import path_gone
from .location_reads import UNANSWERED, bounded_read

__all__ = ["GONE", "NOT_READABLE", "NO_ANSWER", "WAIT_SECONDS", "absence", "answers"]

#: What `absence` says of a path nothing is at.
GONE = "gone"
#: Why a path is not known to be there or gone: the disk refused to say, or
#: said nothing.
NOT_READABLE = "not_readable"
NO_ANSWER = "no_answer"

#: How long one look waits. A disk that spins up takes longer; what it holds
#: reads `NO_ANSWER` until it did.
WAIT_SECONDS = 1.0

#: How long a folder that answered is taken to answer still. Within it the
#: files of one folder are asked without a thread each.
_ANSWERED_SECONDS = 5.0
_ANSWERED_FOLDERS = 1024

_LOCK = threading.Lock()
#: Folders that answered, by when.
_ANSWERED: dict[str, float] = {}


class _Look:
    """One look on its thread: the folder it stands at, "" when it ended."""

    def __init__(self) -> None:
        self.at = ""


#: The looks still waiting, by the folder each stands at.
_SILENT: dict[str, _Look] = {}


@_caches.register
def _forget() -> None:
    with _LOCK:
        _ANSWERED.clear()
        _SILENT.clear()


def _with_folders(path: str) -> list[str]:
    """`path` and every folder above it, the top one first."""
    out = [path]
    while True:
        above = os.path.dirname(path)
        if not above or above == path:
            return out[::-1]
        out.append(above)
        path = above


def _answered(folder: str, now: float) -> bool:
    at = _ANSWERED.get(folder)
    return at is not None and now - at < _ANSWERED_SECONDS


def _step(look: _Look, folder: str) -> None:
    """`look` leaves the folder it stood at, which so answered, for `folder`."""
    with _LOCK:
        if _SILENT.get(look.at) is look:
            del _SILENT[look.at]
        look.at = folder


def _walk(steps: list[str], look: _Look) -> None:
    """Ask each folder in turn, to the first that is not there."""
    for folder in steps:
        _step(look, folder)
        try:
            os.stat(folder)
        except (OSError, ValueError):
            break
        now = time.monotonic()
        with _LOCK:
            if len(_ANSWERED) >= _ANSWERED_FOLDERS:
                _ANSWERED.clear()
            _ANSWERED[folder] = now
    _step(look, "")


def answers(path: str) -> bool:
    """Whether the disk that holds the absolute `path` says anything about
    it, waited on for `WAIT_SECONDS` at most. A path that is not absolute
    names nothing of its own and is not asked for."""
    if not os.path.isabs(path):
        return True
    now = time.monotonic()
    # A file is no mount: its folder's answer is the file's.
    if not _SILENT and _answered(os.path.dirname(path), now):
        if "." in os.path.basename(path) or _answered(path, now):
            return True
    steps = _with_folders(path)
    with _LOCK:
        if any(folder in _SILENT for folder in steps):
            return False
        steps = [folder for folder in steps if not _answered(folder, now)]
    if not steps:
        return True
    look = _Look()
    done = bounded_read(path, "answers", partial(_walk, steps, look), WAIT_SECONDS)
    if done is not UNANSWERED:
        return True
    with _LOCK:
        if look.at:
            _SILENT[look.at] = look
    return False


def absence(path: str) -> str | None:
    """None when something is at `path`, `GONE` when nothing is, else why
    nobody can tell (`NOT_READABLE`, `NO_ANSWER`)."""
    if not answers(path):
        return NO_ANSWER
    try:
        os.stat(path)
    except ValueError:
        return GONE
    except OSError as exc:
        return GONE if path_gone(exc) else NOT_READABLE
    return None
