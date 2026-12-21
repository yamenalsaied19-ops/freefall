"""Find Microsoft Edge and start it with Qudra's own profile.

The profile lives in %LOCALAPPDATA%\\Freefall\\web-profile (FREEFALL_WEB_PROFILE
overrides it, for tests). It is never the user's Edge or Chrome profile:
`check_profile` refuses those folders and anything inside them. Before each
launch the profile's settings are set so Edge saves no passwords, cards or
addresses, offers no sign-in and syncs nothing.

DevTools listens on 127.0.0.1 only, on a port Edge picks (port 0); Edge writes
it to the profile's DevToolsActivePort file, which only this user can read.
"""

from __future__ import annotations

import json
import os
import sys
from pathlib import Path

PROFILE_ENV = "FREEFALL_WEB_PROFILE"
EDGE_ENV = "FREEFALL_EDGE"
PORT_FILE = "DevToolsActivePort"

# What the profile's Preferences must say before Edge starts (Chromium prefs).
PREFS = {
    "credentials_enable_service": False,  # no "save password?"
    "credentials_enable_autosignin": False,
    "profile": {"password_manager_enabled": False},
    "autofill": {"profile_enabled": False, "credit_card_enabled": False, "enabled": False},
    "signin": {"allowed": False},  # no Microsoft-account sign-in, so no sync of anything
    "sync": {"requested": False},
}


class ProfileRefused(RuntimeError):
    pass


def _local_appdata() -> Path:
    return Path(os.environ.get("LOCALAPPDATA") or Path.home() / "AppData" / "Local")


def users_profiles() -> list[Path]:
    """The user's own browser data folders: Qudra never uses these."""
    la = _local_appdata()
    out = [
        la / "Microsoft" / "Edge" / "User Data",
        la / "Microsoft" / "Edge Beta" / "User Data",
        la / "Microsoft" / "Edge Dev" / "User Data",
        la / "Microsoft" / "Edge SxS" / "User Data",
        la / "Google" / "Chrome" / "User Data",
        la / "Chromium" / "User Data",
        Path.home() / "Library" / "Application Support" / "Microsoft Edge",
        Path.home() / "Library" / "Application Support" / "Google" / "Chrome",
        Path.home() / ".config" / "microsoft-edge",
        Path.home() / ".config" / "google-chrome",
    ]
    return out


def profile_dir() -> Path:
    env = os.environ.get(PROFILE_ENV, "").strip()
    if env:
        return Path(env)
    return _local_appdata() / "Freefall" / "web-profile"


def _norm(p: Path) -> str:
    try:
        p = p.resolve()
    except OSError:
        p = p.absolute()
    return os.path.normcase(str(p))


def check_profile(path: Path) -> Path:
    """`path` if it is not (inside, or around) one of the user's own browser
    profiles; ProfileRefused otherwise."""
    p = _norm(path)
    for own in users_profiles():
        o = _norm(own)
        if p == o or p.startswith(o + os.sep) or o.startswith(p + os.sep):
            raise ProfileRefused(f"refusing to use {path}: that is your own browser's profile")
    return Path(path)


def find_edge() -> str | None:
    """msedge.exe (FREEFALL_EDGE overrides), or None."""
    env = os.environ.get(EDGE_ENV, "").strip()
    if env:
        return env if Path(env).is_file() else None
    if sys.platform != "win32":
        return None
    roots = [os.environ.get("ProgramFiles(x86)"), os.environ.get("ProgramFiles"), str(_local_appdata())]
    for root in roots:
        if not root:
            continue
        p = Path(root) / "Microsoft" / "Edge" / "Application" / "msedge.exe"
        if p.is_file():
            return str(p)
    return None


def _merge(into: dict, add: dict) -> None:
    for k, v in add.items():
        if isinstance(v, dict):
            node = into.get(k)
            if not isinstance(node, dict):
                node = into[k] = {}
            _merge(node, v)
        else:
            into[k] = v


def write_prefs(profile: Path) -> None:
    """Set PREFS in the profile's Default/Preferences (Edge is not running)."""
    f = profile / "Default" / "Preferences"
    f.parent.mkdir(parents=True, exist_ok=True)
    try:
        prefs = json.loads(f.read_text(encoding="utf-8"))
        if not isinstance(prefs, dict):
            prefs = {}
    except (OSError, ValueError):
        prefs = {}
    _merge(prefs, PREFS)
    tmp = f.with_suffix(".qudra-tmp")
    tmp.write_text(json.dumps(prefs), encoding="utf-8")
    os.replace(tmp, f)


def args(edge: str, profile: Path, *, headless: bool = False) -> list[str]:
    out = [
        edge,
        f"--user-data-dir={profile}",
        "--remote-debugging-address=127.0.0.1",
        "--remote-debugging-port=0",
        "--no-first-run",
        "--no-default-browser-check",
        "--disable-sync",
        "--disable-extensions",
        "--disable-background-mode",
        "--disable-features=msImplicitSignin,msEdgeAutofillServerCommunication,AutofillServerCommunication",
        "--new-window",
    ]
    if headless:
        out += ["--headless=new", "--window-size=1280,900"]
    return [*out, "about:blank"]


def read_port(profile: Path) -> tuple[int, str] | None:
    """(port, browser WebSocket path) from DevToolsActivePort, or None."""
    try:
        lines = (profile / PORT_FILE).read_text(encoding="utf-8").split()
        port, path = int(lines[0]), lines[1]
    except (OSError, ValueError, IndexError):
        return None
    if not (0 < port < 65536) or not path.startswith("/devtools/browser/"):
        return None
    return port, path
