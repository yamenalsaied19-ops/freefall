"""The engine's own log file, next to the app's: engine-YYYYMMDD.log.

One line per event, in the app's format (`2026-12-21 03:01:26.753 [pool] ...`),
so a stuck "thinking" can be read after the fact: which model was asked, what
it answered, how long it took, and whether it was rested.

Never a key: callers log model names, statuses, times and categories; error
text goes through redact.error_text, which scrubs keys and token shapes and
cuts URLs to their host. Writing never raises: a log that cannot be written is
skipped, the task goes on.

Folder: FREEFALL_LOG_DIR, else %LOCALAPPDATA%\\Freefall\\logs on Windows,
else ~/.freefall/logs.
"""

from __future__ import annotations

import os
import sys
import threading
import time
from pathlib import Path

LOG_DIR_ENV = "FREEFALL_LOG_DIR"
_lock = threading.Lock()


def log_dir() -> Path:
    raw = os.environ.get(LOG_DIR_ENV, "").strip()
    if raw:
        return Path(raw)
    local = os.environ.get("LOCALAPPDATA", "").strip()
    if sys.platform == "win32" and local:
        return Path(local) / "Freefall" / "logs"
    return Path.home() / ".freefall" / "logs"


def log_path(now: float | None = None) -> Path:
    return log_dir() / time.strftime("engine-%Y%m%d.log", time.localtime(now))


def _value(v) -> str:
    if isinstance(v, float):
        return f"{v:.1f}"
    s = " ".join(str(v).split())  # one line per event
    return f'"{s}"' if (" " in s or not s) else s


def write(tag: str, message: str = "", **fields) -> None:
    """Append one line: `<time> [tag] message key=value ...`."""
    now = time.time()
    stamp = time.strftime("%Y-%m-%d %H:%M:%S", time.localtime(now)) + f".{int(now % 1 * 1000):03d}"
    parts = [f"{stamp} [{tag}]"]
    if message:
        parts.append(" ".join(message.split()))
    parts += [f"{k}={_value(v)}" for k, v in fields.items() if v is not None]
    line = " ".join(parts) + "\n"
    try:
        path = log_path(now)
        with _lock:
            path.parent.mkdir(parents=True, exist_ok=True)
            with open(path, "a", encoding="utf-8") as f:
                f.write(line)
    except OSError:
        pass
