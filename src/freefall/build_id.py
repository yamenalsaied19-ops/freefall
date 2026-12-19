"""The build id: one hash of this package's files, so the app and the engine
can prove they come from the same source.

The Windows app computes the same hash of the repo's ``src/freefall`` when it
is built (``clients/core/src/build_id.rs``) and refuses an engine whose id
differs. Algorithm: every file under the package except ``__pycache__``
folders and ``.pyc``/``.pyo`` files, sorted by its relative path with ``/``
separators (byte order); each file's bytes with CRLF turned into LF (a
Windows checkout and a Linux one give the same id); SHA-256 over ``b"F\\0" +
path + b"\\0" + length (8 bytes little endian) + contents`` per file; the
first 12 hex digits.
"""

from __future__ import annotations

import functools
import hashlib
import os
from pathlib import Path

LEN = 12

# What this engine can do: the app refuses an engine that lacks what it needs.
CAPABILITIES = ("instant.ar", "resolve.win_roles", "progress", "speech.audio_in")


def of_package(pkg: Path) -> str:
    files: list[tuple[str, str]] = []
    for folder, dirs, names in os.walk(pkg):
        dirs[:] = [d for d in dirs if d != "__pycache__"]
        for name in names:
            if name.endswith((".pyc", ".pyo")):
                continue
            path = os.path.join(folder, name)
            if not os.path.isfile(path):
                continue
            files.append((os.path.relpath(path, pkg).replace(os.sep, "/"), path))
    files.sort(key=lambda f: f[0].encode())
    h = hashlib.sha256()
    for rel, path in files:
        data = Path(path).read_bytes().replace(b"\r\n", b"\n")
        h.update(b"F\0" + rel.encode() + b"\0" + len(data).to_bytes(8, "little") + data)
    return h.hexdigest()[:LEN]


@functools.cache
def build_id() -> str:
    """This engine's build id (computed once per process)."""
    return of_package(Path(__file__).resolve().parent)


def engine_source() -> str:
    """ "dev" when this package is the repo's own source (an editable
    install, ``src/freefall`` beside ``pyproject.toml``), else "installed"."""
    pkg = Path(__file__).resolve().parent
    return "dev" if pkg.parent.name == "src" and (pkg.parent.parent / "pyproject.toml").is_file() else "installed"
