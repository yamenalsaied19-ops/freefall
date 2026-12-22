"""Local-only JSONL log of timings and events. Nothing ever leaves the machine.

One file per session under `runs/`, made with its first event (a session that
did nothing leaves no file). Each line is a JSON object with `t` (session
seconds), `type` and fields. Frames are not stored, only their sizes and
timestamps. Typed text is stored, so treat runs/ as private.

`private=True` (the app's traces, %LOCALAPPDATA%\\Freefall\\runs): typed text
is stored as its length only, keys and tokens are scrubbed, and only the
newest KEEP_TRACES files are kept.

`frames=True` (off by default, a switch in the app's Settings): the exact
screenshots the model got are kept beside the traces in `frames/`, on this PC
only, and deleted after FRAMES_TTL_S.
"""

from __future__ import annotations

import json
import os
import re
import time
import uuid
from codecs import BOM_UTF8
from collections.abc import Iterator
from pathlib import Path
from typing import Any

from .clock import SessionClock


KEEP_TRACES = 60
FRAMES_DIR = "frames"
FRAMES_TTL_S = 24 * 3600
# The quoted text of a typing line, wherever the line is quoted (a command, a
# reply, the "Confirmed commands" of the context, feedback).
_TYPED = re.compile(r"""\b(type|web_type|insert)\b([^"\n]{0,80})(\\?")((?:(?!\3)(?:\\.|[^\n]))*)""", re.S)


# The name of a pressed control: the app's own words, never kept.
_PRESSED = re.compile(r"""\b((?:press|click|focus) #\d+) (\\?")(?:(?!\2)(?:\\.|[^\n]))*\2""")


def mask_typed(text: str) -> str:
    """`type #3 "hello"` as `type #3 "<5 chars>`."""
    return _TYPED.sub(lambda m: f"{m.group(1)}{m.group(2)}{m.group(3)}<{len(m.group(4))} chars>", text)


def _private(value: Any) -> Any:
    from .redact import redact

    if isinstance(value, str):
        return redact(_PRESSED.sub(r"\1", mask_typed(value)))
    if isinstance(value, dict):
        return {k: _private(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [_private(v) for v in value]
    return value


def prune_frames(runs_dir: str | Path, now: float | None = None) -> int:
    """Delete debug screenshots older than FRAMES_TTL_S. Only the files this
    module names (`*.jpg` in `frames/`). Returns how many went."""
    old = (time.time() if now is None else now) - FRAMES_TTL_S
    gone = 0
    for p in (Path(runs_dir) / FRAMES_DIR).glob("*.jpg"):
        try:
            if p.stat().st_mtime < old:
                p.unlink()
                gone += 1
        except OSError:
            pass
    return gone


class Telemetry:
    def __init__(
        self,
        runs_dir: str | Path,
        clock: SessionClock,
        session_id: str | None = None,
        enabled: bool = True,
        private: bool = False,
        frames: bool = False,
    ):
        self.clock = clock
        self.session_id = session_id or time.strftime("%Y%m%d-%H%M%S-") + uuid.uuid4().hex[:6]
        self.enabled = enabled
        self.path: Path | None = None
        self._fh = None
        self.private = private
        self.frames = frames
        self.runs_dir = Path(runs_dir)
        if enabled:
            self.path = Path(runs_dir) / f"{self.session_id}.jsonl"

    def _open(self) -> None:
        assert self.path is not None
        try:
            d = self.path.parent
            # Typed text lands here: a new runs dir and every log are owner-only.
            # An existing dir keeps the mode its owner gave it.
            d.mkdir(mode=0o700, parents=True, exist_ok=True)
            if self.private:
                self._prune(d)
            fd = os.open(self.path, os.O_CREAT | os.O_APPEND | os.O_WRONLY, 0o600)
            self._fh = os.fdopen(fd, "a", encoding="utf-8")
        except OSError:
            if not self.private:
                raise
            self.enabled = False  # the app's trace is optional: the task goes on without it

    @staticmethod
    def _prune(folder: Path) -> None:
        """Drop the oldest traces, so at most KEEP_TRACES stay with the new one."""
        files = sorted(folder.glob("*-s_*.jsonl"), key=lambda p: p.stat().st_mtime)
        for old in files[: max(0, len(files) - KEEP_TRACES + 1)]:
            try:
                old.unlink()
            except OSError:
                pass

    def frame(self, name: str, jpeg: bytes) -> str | None:
        """Keep one debug screenshot; None when they are off or cannot be written."""
        if not (self.frames and self.enabled and jpeg):
            return None
        folder = self.runs_dir / FRAMES_DIR
        path = folder / f"{self.session_id}-{name}.jpg"
        try:
            folder.mkdir(mode=0o700, parents=True, exist_ok=True)
            fd = os.open(path, os.O_CREAT | os.O_TRUNC | os.O_WRONLY | getattr(os, "O_BINARY", 0), 0o600)
            with os.fdopen(fd, "wb") as fh:
                fh.write(jpeg)
        except OSError:
            return None
        return path.name

    def event(self, type_: str, **fields: Any) -> None:
        if self._fh is None and self.enabled and self.path is not None:
            self._open()
        if self._fh is None:
            return
        if self.private:
            fields = _private(fields)
        rec = {"t": round(self.clock.now(), 4), "type": type_, **fields}
        self._fh.write(json.dumps(rec, default=str) + "\n")
        self._fh.flush()

    def close(self) -> None:
        self.enabled = False  # an event after close never opens the file again
        if self._fh:
            self._fh.close()
            self._fh = None


class RunRecordError(ValueError):
    def __init__(self, line: int, message: str, *, unterminated: bool = False) -> None:
        super().__init__(f"line {line}: {message}")
        self.unterminated = unterminated


def iter_run(path: str | Path) -> Iterator[dict[str, Any]]:
    """Read events in order, identifying a possibly interrupted final write."""
    path = Path(path)
    if path.exists() and not path.is_file():
        # A device such as /dev/zero, or a FIFO: reading it never ends, so it
        # is not a run log. Reported like any other unreadable record.
        raise RunRecordError(0, "not a regular file")
    with path.open("rb") as fh:
        for lineno, row in enumerate(fh, 1):
            # Windows PowerShell may prepend a BOM to the file, never to each record.
            if lineno == 1:
                row = row.removeprefix(BOM_UTF8)
            if not row.strip():
                continue
            unterminated = not row.endswith(b"\n")
            # Decode each record separately so a partial UTF-8 sequence at EOF
            # does not prevent earlier records from being read.
            try:
                line = row.decode("utf-8")
            except UnicodeDecodeError as exc:
                raise RunRecordError(
                    lineno,
                    "invalid UTF-8",
                    unterminated=unterminated and exc.reason == "unexpected end of data",
                ) from None
            try:
                record = json.loads(line)
            except json.JSONDecodeError:
                raise RunRecordError(lineno, "invalid JSON record", unterminated=unterminated) from None
            if not isinstance(record, dict) or not isinstance(record.get("type"), str):
                raise RunRecordError(lineno, "expected an event object with a string type")
            yield record


def read_run(path: str | Path) -> list[dict[str, Any]]:
    return list(iter_run(path))
