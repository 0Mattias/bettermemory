"""Remote addresses: the one name a hosted repository's addresses share
(`one_spelling`), and an address without its login (`without_login`).

It imports only the standard library; `location`, `origin` and
`origin_model` import it.
"""

from __future__ import annotations

import re

#: The other names a hosting service documents for its one host: SSH over the
#: HTTPS port, for a network that lets nothing else out, and the site's
#: address with ``www.``. No names of the user's own (``github.com-work``):
#: those stand in their SSH config, which nothing here reads.
HOST_ALIASES = {
    "ssh.github.com": "github.com",
    "www.github.com": "github.com",
    "altssh.gitlab.com": "gitlab.com",
    "www.gitlab.com": "gitlab.com",
    "altssh.bitbucket.org": "bitbucket.org",
    "www.bitbucket.org": "bitbucket.org",
}

#: What a host's web addresses put before the owner, by its first segment,
#: with the word its host name has to hold: Bitbucket Server's ``/scm/`` and
#: Gerrit's ``/a/``. On any other host such a segment can be a real group
#: (``gitlab.com/scm/team/proj``), and dropping it would join two projects.
#: So can any other prefix (a server mounted at ``/git/``), which stays: its
#: SSH and its web address are then two names.
_VENDOR_ROUTE_PREFIXES: dict[str, str] = {"scm": "bitbucket", "a": "gerrit"}


# What stands before the host: a user and a password, or a token in either
# place. It never holds a slash, and the last at sign ends it. A scheme's
# length is bounded, so a long dotted text is not read again at every dot.
_WEB_LOGIN_RE = re.compile(r"(\bhttps?://)[^/?#\s\"\\]*@", re.IGNORECASE)
_PASSWORD_RE = re.compile(
    r"(\b[a-z][a-z0-9+.-]{0,30}://[^/?#\s\"\\:@]*):[^/?#\s\"\\]*@", re.IGNORECASE
)


def without_login(text: str) -> str:
    """`text` with each address in it less its login: the user name too in
    an http(s) address, where a token often stands in its place, and the
    password alone elsewhere (``ssh://git@host/...`` keeps its ``git``).
    None of it says which project a remote is (`location.remote_key`)."""
    if "://" not in text or "@" not in text:
        return text
    return _PASSWORD_RE.sub(r"\1@", _WEB_LOGIN_RE.sub(r"\1", text))


def one_spelling(host: str, path: str, *, web: bool) -> tuple[str, str]:
    """`host` and `path` of a hosted remote, both lower case, under the one
    name `location.remote_key` keys every address of that repository by:
    the host's own name (`HOST_ALIASES`), a routing prefix gone from a web
    address (`_VENDOR_ROUTE_PREFIXES`), and Azure DevOps' clone addresses
    as ``dev.azure.com/{org}/{project}/{repo}``:

      git@ssh.dev.azure.com:v3/{org}/{project}/{repo}
      https://{org}@dev.azure.com/{org}/{project}/_git/{repo}
      https://{org}.visualstudio.com/[DefaultCollection/]{project}/_git/{repo}
      {org}@vs-ssh.visualstudio.com:v3/{org}/{project}/{repo}

    A path of any other shape stays as it is, so two repositories never
    share a name."""
    host = HOST_ALIASES.get(host, host)
    parts = path.split("/")
    if not all(parts):
        return host, path
    vendor = _VENDOR_ROUTE_PREFIXES.get(parts[0])
    if web and vendor is not None and vendor in host and len(parts) > 2:
        return host, "/".join(parts[1:])
    # The older host names the organization, and its path a collection or not.
    old, domain, tail = host.partition(".visualstudio.com")
    if old and domain and not tail and "." not in old and old != "vs-ssh":
        rest = parts[1:] if parts[0] == "defaultcollection" else parts
        parts = ["dev.azure.com", old, *rest]
    else:
        parts = [host, *parts]
    match parts:
        case ["dev.azure.com", org, project, "_git", repo]:
            pass
        case [
            "ssh.dev.azure.com" | "vs-ssh.visualstudio.com",
            "v3",
            org,
            project,
            repo,
        ]:
            pass
        case _:
            return host, path
    return "dev.azure.com", f"{org}/{project}/{repo}"


def spelled_now(key: str) -> str:
    """The key `location.remote_key` gives now to the address that it keyed
    `key` before it read `one_spelling`: a store keeps the keys it was given."""
    host, _, path = key.partition("/")
    return "/".join(one_spelling(host, path, web=True))
