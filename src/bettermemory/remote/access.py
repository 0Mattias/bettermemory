"""Who may connect: one owner, a code for each connection, and its tokens.

There is no password and no account page. On the machine that holds the store an
agent asks for a code (`bettermemory remote connect NAME`), and the owner types
it into the page their app opens. The code names the connection, works once and
for an hour; 100 random bits need no limit on tries. What the app gets for it is
a pair of tokens of that connection alone, which `remote disconnect NAME` ends.
Until a code was typed, nothing that arrives from the network is written here.

A pair replaces the one before it at its first use, not when it is given: an
answer that got lost on the way must not lock the app out. A token replaced
longer ago than `GRACE` that comes back was copied, and so was an authorization
code used twice: either ends the connection.

Beside the tokens the file keeps what a connection has used up today, what was
removed through one and waits to be erased (`leave`), and what the owner should
hear once (`news`). None of it belongs in a backup: a copy of this file is no
way in, since it holds hashes, but an old one would bring ended ones back.
"""

from __future__ import annotations

import base64
import hashlib
import hmac
import json
import re
import secrets
import sqlite3
import time
from collections.abc import Callable, Iterable, Iterator, Mapping, Sequence
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path

from .._fsutil import ensure_owner_only_dir
from .places import folded

__all__ = [
    "ACCESS_SECONDS",
    "ERASED_AFTER",
    "READS",
    "WRITES",
    "Access",
    "Connection",
    "Held",
    "check_name",
]

DAY = 24 * 3600
ACCESS_SECONDS = 3600
#: A connection nobody used for this long is over, and any one after a year.
IDLE_SECONDS = 30 * DAY
LAST_SECONDS = 365 * DAY
CODE_SECONDS = 3600
#: An authorization code's life, between the page and the app's server.
GRANT_SECONDS = 120
#: How long after its replacement was first used an older token still counts:
#: two of the app's servers can refresh at once.
GRACE = 120
#: Different memories a connection may read in a day, and changes it may make.
READS, WRITES = 300, 300
#: How long a removed memory can be brought back before its text is erased.
ERASED_AFTER = 3 * DAY
NEWS_SECONDS = 14 * DAY
_SEEN_EVERY = 60

_ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
_NAME = re.compile(r"[a-z0-9][a-z0-9-]{0,31}")

_TABLES = """
CREATE TABLE IF NOT EXISTS code (
  hash TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, ends REAL NOT NULL,
  projects TEXT, reads INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS connection (
  id TEXT PRIMARY KEY, name TEXT NOT NULL UNIQUE, app TEXT NOT NULL,
  client TEXT NOT NULL, made REAL NOT NULL, seen REAL NOT NULL,
  pair INTEGER NOT NULL DEFAULT 0, projects TEXT, reads INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS answer (
  hash TEXT PRIMARY KEY, connection TEXT NOT NULL, ends REAL NOT NULL,
  request TEXT NOT NULL, spent INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS token (
  hash TEXT PRIMARY KEY, connection TEXT NOT NULL, kind TEXT NOT NULL,
  pair INTEGER NOT NULL, ends REAL NOT NULL, replaced REAL);
CREATE INDEX IF NOT EXISTS token_of ON token (connection, pair);
CREATE TABLE IF NOT EXISTS used (
  name TEXT NOT NULL, day INTEGER NOT NULL, what TEXT NOT NULL,
  PRIMARY KEY (name, day, what)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS leaving (memory TEXT PRIMARY KEY, due REAL NOT NULL);
CREATE TABLE IF NOT EXISTS news (
  id INTEGER PRIMARY KEY, made REAL NOT NULL, about TEXT NOT NULL, text TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS told (
  news INTEGER NOT NULL, name TEXT NOT NULL, PRIMARY KEY (news, name)) WITHOUT ROWID;
"""


def check_name(name: str) -> str:
    """`name` as a connection's: it is printed beside what the connection
    saves, so it is a plain word."""
    word = name.strip().casefold()
    if not _NAME.fullmatch(word) or word == "local":
        raise ValueError(
            "a connection's name is up to 32 letters, digits and hyphens, like personal"
        )
    return word


def _digest(secret: str) -> str:
    return hashlib.sha256(secret.encode("utf-8", "surrogatepass")).hexdigest()


def challenge(verifier: str) -> str:
    """The S256 challenge of a PKCE verifier."""
    digest = hashlib.sha256(verifier.encode("utf-8", "surrogatepass")).digest()
    return base64.urlsafe_b64encode(digest).decode().rstrip("=")


@dataclass(frozen=True)
class Connection:
    name: str
    app: str
    made: float
    seen: float
    #: The projects it was given by name, None for every one.
    projects: list[str] | None
    reads: int


@dataclass(frozen=True)
class Held:
    """What a token stands for."""

    connection: str
    name: str
    projects: frozenset[str] | None
    reads: int


class Access:
    """The file the service and the commands beside it share."""

    def __init__(self, path: Path, clock: Callable[[], float] = time.time) -> None:
        self.path = path
        self._clock = clock
        ensure_owner_only_dir(path.parent)
        if not path.exists():
            path.touch(mode=0o600)
        with self._open() as db:
            for statement in _TABLES.split(";\n"):
                db.execute(statement)

    @contextmanager
    def _open(self, write: bool = True) -> Iterator[sqlite3.Connection]:
        db = sqlite3.connect(self.path, timeout=10, isolation_level=None)
        try:
            db.execute("PRAGMA journal_mode = WAL")
            db.execute("BEGIN IMMEDIATE" if write else "BEGIN")
            yield db
            db.execute("COMMIT")
        except BaseException:
            if db.in_transaction:
                db.execute("ROLLBACK")
            raise
        finally:
            db.close()

    # -- the owner's side -----------------------------------------------------

    def code(
        self, name: str, projects: Iterable[str] | None = None, reads: int = READS
    ) -> str:
        """A new code for the connection `name`, in place of an unused one."""
        name = check_name(name)
        code = "".join(secrets.choice(_ALPHABET) for _ in range(20))
        given = None if projects is None else json.dumps(list(projects))
        with self._open() as db:
            db.execute("DELETE FROM code WHERE name = ?", (name,))
            db.execute(
                "INSERT INTO code VALUES (?, ?, ?, ?, ?)",
                (_digest(code), name, self._clock() + CODE_SECONDS, given, reads),
            )
        return "-".join(code[i : i + 5] for i in range(0, 20, 5))

    def connections(self) -> list[Connection]:
        with self._open() as db:
            self._sweep(db)
            rows = db.execute(
                "SELECT name, app, made, seen, projects, reads FROM connection "
                "ORDER BY name"
            ).fetchall()
        return [
            Connection(
                name, app, made, seen, json.loads(given) if given else None, reads
            )
            for name, app, made, seen, given, reads in rows
        ]

    def disconnect(self, name: str) -> bool:
        """End a connection, and an unused code for it; whether there was one."""
        with self._open() as db:
            found = db.execute(
                "SELECT id FROM connection WHERE name = ?", (name,)
            ).fetchone()
            codes = db.execute("DELETE FROM code WHERE name = ?", (name,)).rowcount
            if found is not None:
                _end(db, found[0])
        return found is not None or codes > 0

    def close(self) -> int:
        """End every connection and every unused code; how many ended."""
        with self._open() as db:
            count = db.execute("SELECT count(*) FROM connection").fetchone()[0]
            for table in ("code", "answer", "token", "connection"):
                db.execute(f"DELETE FROM {table}")  # noqa: S608
        return int(count)

    # -- the app's side -------------------------------------------------------

    def connect(
        self, code: str, *, client: str, app: str, request: Mapping[str, str]
    ) -> str | None:
        """Spend a typed code: make its connection, ending an older one of that
        name, and return the authorization code for the app. None when the code
        is wrong, spent or too old."""
        typed = re.sub(r"[^0-9A-Z]", "", code.upper()).translate(
            str.maketrans("OIL", "011")
        )
        now = self._clock()
        with self._open() as db:
            self._sweep(db)
            found = db.execute(
                "DELETE FROM code WHERE hash = ? AND ends > ? "
                "RETURNING name, projects, reads",
                (_digest(typed), now),
            ).fetchall()
            if not found:
                return None
            name, projects, reads = found[0]
            old = db.execute(
                "SELECT id FROM connection WHERE name = ?", (name,)
            ).fetchone()
            if old is not None:
                _end(db, old[0])
            made = secrets.token_hex(8)
            db.execute(
                "INSERT INTO connection VALUES (?, ?, ?, ?, ?, ?, 0, ?, ?)",
                (made, name, app, _digest(client), now, now, projects, reads),
            )
            answer = secrets.token_urlsafe(32)
            db.execute(
                "INSERT INTO answer VALUES (?, ?, ?, ?, 0)",
                (_digest(answer), made, now + GRANT_SECONDS, json.dumps(dict(request))),
            )
            self._say(db, name, f"a new connection, {name}, was made ({app})")
        return answer

    def spend(
        self, answer: str, *, client: str, verifier: str, redirect: str
    ) -> tuple[str, str] | None:
        """The first pair of tokens for an authorization code, once and for
        the app that asked for it."""
        with self._open() as db:
            row = db.execute(
                "SELECT a.connection, a.ends, a.request, a.spent, c.name "
                "FROM answer a JOIN connection c ON c.id = a.connection "
                "WHERE a.hash = ? AND c.client = ?",
                (_digest(answer), _digest(client)),
            ).fetchone()
            if row is None:
                return None
            connection, ends, request, spent, name = row
            asked = json.loads(request)
            if spent:
                _end(db, connection)
                self._say(
                    db, name, f"{name} was ended: its sign-in was used a second time"
                )
                return None
            if (
                ends <= self._clock()
                or redirect != asked["redirect"]
                or not hmac.compare_digest(challenge(verifier), asked["challenge"])
            ):
                return None
            db.execute("UPDATE answer SET spent = 1 WHERE hash = ?", (_digest(answer),))
            return self._pair(db, connection)

    def _pair(self, db: sqlite3.Connection, connection: str) -> tuple[str, str]:
        now = self._clock()
        number = db.execute(
            "UPDATE connection SET pair = pair + 1 WHERE id = ? RETURNING pair",
            (connection,),
        ).fetchall()[0][0]
        access, refresh = secrets.token_urlsafe(32), secrets.token_urlsafe(48)
        for kind, token, lasts in (
            ("access", access, ACCESS_SECONDS),
            ("refresh", refresh, IDLE_SECONDS),
        ):
            db.execute(
                "INSERT INTO token VALUES (?, ?, ?, ?, ?, NULL)",
                (_digest(token), connection, kind, number, now + lasts),
            )
        return access, refresh

    def held(self, kind: str, token: str) -> Held | None:
        """What `token` stands for now, None when it stands for nothing. Its
        first use replaces the pairs given before it."""
        now = self._clock()
        with self._open(write=False) as db:
            # Most tries of a stranger end here, with nothing written.
            row = db.execute(
                "SELECT t.connection, c.name, t.ends, t.pair, t.replaced, c.seen, "
                "c.made, c.projects, c.reads "
                "FROM token t JOIN connection c ON c.id = t.connection "
                "WHERE t.hash = ? AND t.kind = ?",
                (_digest(token), kind),
            ).fetchone()
        if row is None:
            return None
        connection, name, ends, pair, replaced, seen, made, projects, reads = row
        if ends <= now or made + LAST_SECONDS <= now or seen + IDLE_SECONDS <= now:
            return None
        if replaced is not None and now - replaced > GRACE:
            if kind == "refresh":
                with self._open() as db:
                    _end(db, connection)
                    self._say(
                        db, name, f"{name} was ended: an old token of it was used again"
                    )
            return None
        if replaced is None or now - seen > _SEEN_EVERY:
            with self._open() as db:
                db.execute(
                    "UPDATE token SET replaced = ? "
                    "WHERE connection = ? AND pair < ? AND replaced IS NULL "
                    "AND (SELECT replaced FROM token WHERE hash = ?) IS NULL",
                    (now, connection, pair, _digest(token)),
                )
                db.execute(
                    "UPDATE connection SET seen = max(seen, ?) WHERE id = ?",
                    (now, connection),
                )
        return Held(
            connection,
            name,
            None if projects is None else frozenset(map(folded, json.loads(projects))),
            reads,
        )

    def renew(self, refresh: str, *, client: str) -> tuple[str, str] | None:
        """A new pair for a refresh token that still counts."""
        held = self.held("refresh", refresh)
        if held is None:
            return None
        with self._open() as db:
            there = db.execute(
                "SELECT 1 FROM connection WHERE id = ? AND client = ?",
                (held.connection, _digest(client)),
            ).fetchone()
            return self._pair(db, held.connection) if there else None

    def revoke(self, token: str) -> None:
        """End the connection a token of either kind belongs to."""
        with self._open(write=False) as db:
            row = db.execute(
                "SELECT connection FROM token WHERE hash = ?", (_digest(token),)
            ).fetchone()
        if row is not None:
            with self._open() as db:
                _end(db, row[0])

    # -- what a connection used, removed, made ---------------------------------

    def give(self, held: Held, project: str) -> None:
        """Add a project the connection made to those it reaches."""
        with self._open() as db:
            row = db.execute(
                "SELECT projects FROM connection WHERE id = ?", (held.connection,)
            ).fetchone()
            if row is not None and row[0] is not None:
                db.execute(
                    "UPDATE connection SET projects = ? WHERE id = ?",
                    (json.dumps([*json.loads(row[0]), project]), held.connection),
                )

    def use(self, name: str, kind: str, what: Sequence[str], most: int) -> bool:
        """Count `what` as used today; False, and nothing counted, when it
        would be more than `most`."""
        day = int(self._clock() // DAY)
        with self._open() as db:
            db.execute("DELETE FROM used WHERE day < ?", (day,))
            for one in what:
                db.execute(
                    "INSERT OR IGNORE INTO used VALUES (?, ?, ?)",
                    (name, day, f"{kind}:{one}"),
                )
            count = db.execute(
                "SELECT count(*) FROM used WHERE name = ? AND day = ? AND what GLOB ?",
                (name, day, f"{kind}:*"),
            ).fetchone()[0]
            if count <= most:
                return True
            # What was counted stays counted, so a caller cannot probe with
            # smaller questions, and the owner hears of it once.
            mark = (name, day, f"told-{kind}")
            if db.execute("INSERT OR IGNORE INTO used VALUES (?, ?, ?)", mark).rowcount:
                did = "read" if kind == "read" else "changed"
                self._say(
                    db, name, f"{name} {did} as much as it may in a day and was stopped"
                )
        return False

    def leave(self, memory_id: str) -> float:
        """Have a removed memory's text erased later; when."""
        due = self._clock() + ERASED_AFTER
        with self._open() as db:
            db.execute("INSERT OR REPLACE INTO leaving VALUES (?, ?)", (memory_id, due))
        return due

    def due(self) -> list[str]:
        with self._open(write=False) as db:
            return [
                str(row[0])
                for row in db.execute(
                    "SELECT memory FROM leaving WHERE due <= ?", (self._clock(),)
                )
            ]

    def left(self, memory_id: str) -> None:
        with self._open() as db:
            db.execute("DELETE FROM leaving WHERE memory = ?", (memory_id,))

    def news(self, name: str) -> list[str]:
        """What the owner has not heard yet through the connection `name`."""
        with self._open(write=False) as db:
            rows = db.execute(
                "SELECT id, text FROM news WHERE made > ? AND about != ? AND id NOT IN "
                "(SELECT news FROM told WHERE name = ?) ORDER BY id LIMIT 5",
                (self._clock() - NEWS_SECONDS, name, name),
            ).fetchall()
        if rows:
            with self._open() as db:
                db.executemany(
                    "INSERT OR IGNORE INTO told VALUES (?, ?)",
                    [(row[0], name) for row in rows],
                )
        return [str(row[1]) for row in rows]

    def _say(self, db: sqlite3.Connection, about: str, text: str) -> None:
        db.execute(
            "INSERT INTO news (made, about, text) VALUES (?, ?, ?)",
            (self._clock(), about, text),
        )

    def _sweep(self, db: sqlite3.Connection) -> None:
        """Drop what is over. Spent authorization codes stay until then, since
        one that comes back ends its connection."""
        now = self._clock()
        db.execute("DELETE FROM code WHERE ends <= ?", (now,))
        db.execute("DELETE FROM answer WHERE ends + ? <= ?", (DAY, now))
        db.execute("DELETE FROM token WHERE ends <= ?", (now,))
        db.execute("DELETE FROM news WHERE made <= ?", (now - NEWS_SECONDS,))
        db.execute("DELETE FROM told WHERE news NOT IN (SELECT id FROM news)")
        for (connection,) in db.execute(
            "SELECT id FROM connection WHERE made <= ? OR seen <= ?",
            (now - LAST_SECONDS, now - IDLE_SECONDS),
        ).fetchall():
            _end(db, connection)


def _end(db: sqlite3.Connection, connection: str) -> None:
    for table, column in (
        ("token", "connection"),
        ("answer", "connection"),
        ("connection", "id"),
    ):
        db.execute(f"DELETE FROM {table} WHERE {column} = ?", (connection,))  # noqa: S608
