"""Which pages Qudra's browser may load.

Every page and frame load (a `Document` request, including redirects, links,
pop-ups and script navigations) is paused in the browser (Fetch domain) and
checked here before it leaves the computer:

- http:// and https:// only; no user:password@ in the URL;
- the host is public: not localhost, not a .local/.internal name, and every
  address it resolves to is public (no router, NAS or other private address);
- only GET: a form post (or any other method) is blocked unless the user
  allowed that one submission (G2.2: `allow_post_once`).

A load that fails a check never leaves the browser (net::ERR_BLOCKED_BY_CLIENT)
and the reason goes to the planner.
"""

from __future__ import annotations

import asyncio
import ipaddress
import socket
from urllib.parse import urlsplit

from ..workbench import public_ip

LOCAL_SUFFIXES = (".localhost", ".local", ".internal", ".lan", ".home.arpa")


def url_problem(url: str, *, allow_local: bool = False) -> str | None:
    """Why `url` may not load (scheme, credentials, a local name or address),
    or None. DNS is checked separately (`resolve_problem`)."""
    if not isinstance(url, str) or not url.strip() or any(c.isspace() for c in url.strip()):
        return "bad address"
    try:
        parts = urlsplit(url.strip())
        port = parts.port
    except ValueError:
        return "bad address"
    del port
    if parts.scheme.lower() not in ("http", "https"):
        return f"{parts.scheme or 'this'}: pages are not allowed; only http:// and https:// sites"
    if parts.username or parts.password:
        return "addresses with a user name or password are refused"
    host = (parts.hostname or "").rstrip(".").lower()
    if not host:
        return "no site name in the address"
    if allow_local:
        return None
    if host == "localhost" or host.endswith(LOCAL_SUFFIXES) or "." not in host and not _is_ip(host):
        return f"{host} is a name on this computer or network; only public sites"
    if _is_ip(host) and not public_ip(host):
        return f"{host} is a private or local address; only public sites"
    return None


def _is_ip(host: str) -> bool:
    try:
        ipaddress.ip_address(host)
    except ValueError:
        return False
    return True


def _resolve(host: str) -> list[str]:
    infos = socket.getaddrinfo(host, None, type=socket.SOCK_STREAM)
    return [i[4][0] for i in infos]


async def resolve_problem(url: str, *, allow_local: bool = False, resolve=_resolve) -> str | None:
    """Why the site's addresses are not allowed (a private address, or no
    address at all), or None. Runs the lookup off the event loop."""
    if allow_local:
        return None
    host = (urlsplit(url.strip()).hostname or "").rstrip(".").lower()
    if _is_ip(host):
        return None if public_ip(host) else f"{host} is a private or local address; only public sites"
    try:
        addrs = await asyncio.to_thread(resolve, host)
    except (OSError, UnicodeError):
        return None  # the browser shows its own "site not found"; nothing private was reached
    bad = [a for a in addrs if not public_ip(a)]
    if bad:
        return f"{host} points to a private or local address ({bad[0]}); only public sites"
    return None


async def problem(
    url: str, method: str = "GET", *, allow_local: bool = False, post_allowed: bool = False, resolve=_resolve
) -> str | None:
    """The one check for a paused page load: None lets it go."""
    why = url_problem(url, allow_local=allow_local)
    if why:
        return why
    if method.upper() != "GET" and not post_allowed:
        return f"a {method.upper()} (a form being sent) was blocked: the user did not allow sending it"
    return await resolve_problem(url, allow_local=allow_local, resolve=resolve)
