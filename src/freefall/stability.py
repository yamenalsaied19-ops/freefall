"""Is the screen still moving? (V3 spec › Goal and evidence contract › Stability watcher)

Two signals, both cheap:

- A perceptual hash of each frame: a 16x16 difference hash (256 bits) of the
  JPEG, decoded at reduced size. A blinking caret or a spinner moves a few
  pixels and no hash bits; a page that loads, a dialog that opens or an
  answer that streams in moves many.
- The accessibility element table (UIA on Windows), when the client sends
  one: its lines as a signature. Text that grows inside a chat answer changes
  it even when the pixels barely move.

The watcher samples the newest frame 4 times a second. "Stable" means
neither signal changed for `quiet` seconds. It is used by the no-effect
repeat guard, the answer reader (wait until the answer stops growing) and
the Waiting for an app timer.
"""

from __future__ import annotations

import asyncio
import hashlib
from dataclasses import dataclass, field
from io import BytesIO
from typing import Callable

from PIL import Image

HASH_SIDE = 16  # a 16x16 difference hash: 256 bits
# Bits that must differ before two frames count as different screens. On
# the synthetic screens in tests/test_stability.py a caret blink flips 0, a
# pointer move 6, a dialog about 29 and a page load about 42.
MOVED_BITS = 10
SAMPLE_HZ = 4.0


def dhash(jpeg: bytes, side: int = HASH_SIDE) -> int:
    """Difference hash of a JPEG: grey, (side+1) x side, each bit = left < right."""
    im = Image.open(BytesIO(jpeg))
    im.draft("L", (im.width // 8 or 1, im.height // 8 or 1))  # decode at 1/8 size: fast
    g = im.convert("L").resize((side + 1, side), Image.Resampling.BILINEAR)
    px = g.tobytes()
    bits = 0
    w = side + 1
    for y in range(side):
        row = px[y * w : (y + 1) * w]
        for x in range(side):
            bits = (bits << 1) | (row[x] < row[x + 1])
    return bits


def distance(a: int, b: int) -> int:
    return (a ^ b).bit_count()


def moved(a: int | None, b: int | None, bits: int = MOVED_BITS) -> bool:
    """Two hashes show different screens. Unknown (None) is not moved."""
    return a is not None and b is not None and distance(a, b) >= bits


def safe_hash(frame) -> int | None:
    """dhash of a Frame, or None when its bytes are not a readable image."""
    if frame is None:
        return None
    cached = frame.meta.get("_dhash") if isinstance(frame.meta, dict) else None
    if isinstance(cached, int):
        return cached
    try:
        h = dhash(frame.jpeg)
    except Exception:
        return None
    if isinstance(frame.meta, dict):
        frame.meta["_dhash"] = h
    return h


def element_signature(lines: list[str] | None) -> str | None:
    """A short digest of an element table's lines (None: no table)."""
    if not lines:
        return None
    return hashlib.sha1("\n".join(lines).encode("utf-8", "replace")).hexdigest()[:16]


@dataclass
class Sample:
    t: float
    hash: int | None
    elements: str | None


@dataclass
class StabilityWatcher:
    """Samples `newest()` (a Frame or None) and `elements()` (lines or None)
    at SAMPLE_HZ; `stable_for(now)` says how long nothing has moved."""

    newest: Callable[[], object]
    elements: Callable[[], list[str] | None] = lambda: None
    clock: Callable[[], float] = field(default=lambda: asyncio.get_event_loop().time())
    bits: int = MOVED_BITS
    _last: Sample | None = None
    _since: float = 0.0
    _seen_seq: int = -1

    def sample(self) -> bool:
        """Take one sample; True when it differs from the last one."""
        now = self.clock()
        f = self.newest()
        seq = getattr(f, "seq", None)
        h = self._last.hash if (self._last and seq == self._seen_seq) else safe_hash(f)
        if seq is not None:
            self._seen_seq = seq
        el = element_signature(self.elements())
        s = Sample(now, h, el)
        changed = (
            self._last is None
            or moved(self._last.hash, h, self.bits)
            or (el is not None and self._last.elements is not None and el != self._last.elements)
        )
        if changed:
            self._since = now
            self._last = s
        elif self._last is not None and self._last.hash is None:
            self._last = s
        return changed

    def stable_for(self) -> float:
        return 0.0 if self._last is None else self.clock() - self._since

    async def wait_stable(self, quiet: float, timeout: float, stop: Callable[[], bool] = lambda: False) -> bool:
        """Sample until nothing moved for `quiet` seconds (True) or `timeout`
        passed (False). `stop()` true ends the wait at once (False)."""
        start = self.clock()
        self.sample()
        while not stop():
            if self.stable_for() >= quiet:
                return True
            if self.clock() - start >= timeout:
                return False
            await asyncio.sleep(1.0 / SAMPLE_HZ)
            self.sample()
        return False
