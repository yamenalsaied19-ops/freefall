"""What the OCR reader sees and what it may report.

- crop: only the part of the screen that changed while the app answered
  (the reply), never the taskbar, tabs or notifications around it.
- language: Arabic OCR for an Arabic task.
- usable: garbled OCR (stray symbols, broken letters, the wrong script) is
  never reported as the answer."""

from __future__ import annotations

import re
import unicodedata
from io import BytesIO

from PIL import Image

GRID = 48  # the change map: GRID x GRID cells
CELL_DIFF = 18  # mean grey difference (0..255) that marks a cell as changed
PAD = 0.02  # padding around the reply, as a share of the frame
MIN_AREA = 0.01  # a smaller change is no reply: keep the whole frame
EDGE = 0.07  # bands at the top and bottom (tabs, taskbar) never start a reply on their own
JPEG_QUALITY = 90

_ARABIC = re.compile(r"[\u0600-\u06FF\u0750-\u077F\uFB50-\uFDFF\uFE70-\uFEFF]")


def has_arabic(text: str) -> bool:
    return bool(_ARABIC.search(text or ""))


def language(task: str, configured: str = "") -> str:
    """ar for an Arabic task, else the configured language (ar/en/'')."""
    if has_arabic(task):
        return "ar"
    return configured if configured in ("ar", "en") else ""


def _grey(jpeg: bytes) -> Image.Image:
    return Image.open(BytesIO(jpeg)).convert("L").resize((GRID, GRID), Image.Resampling.BOX)


def changed_box(before: bytes, after: bytes) -> tuple[float, float, float, float] | None:
    """The largest block of changed cells between two frames, as shares of the
    frame (left, top, right, bottom); None when too little changed."""
    a, b = _grey(before).tobytes(), _grey(after).tobytes()
    hot = [[abs(a[y * GRID + x] - b[y * GRID + x]) >= CELL_DIFF for x in range(GRID)] for y in range(GRID)]
    edge = max(1, int(GRID * EDGE))
    seen = [[False] * GRID for _ in range(GRID)]
    best: tuple[int, tuple[int, int, int, int]] | None = None
    for y0 in range(edge, GRID - edge):  # a reply starts inside, not in a band
        for x0 in range(GRID):
            if not hot[y0][x0] or seen[y0][x0]:
                continue
            stack, n = [(x0, y0)], 0
            l, t, r, btm = x0, y0, x0, y0
            seen[y0][x0] = True
            while stack:
                x, y = stack.pop()
                n += 1
                l, t, r, btm = min(l, x), min(t, y), max(r, x), max(btm, y)
                # Neighbours up to two cells away: a reply's lines join up.
                for dy in (-2, -1, 0, 1, 2):
                    for dx in (-2, -1, 0, 1, 2):
                        nx, ny = x + dx, y + dy
                        if 0 <= nx < GRID and edge <= ny < GRID - edge and hot[ny][nx] and not seen[ny][nx]:
                            seen[ny][nx] = True
                            stack.append((nx, ny))
            if best is None or n > best[0]:
                best = (n, (l, t, r + 1, btm + 1))
    if best is None:
        return None
    l, t, r, btm = best[1]
    if (r - l) * (btm - t) / (GRID * GRID) < MIN_AREA:
        return None
    return (
        max(0.0, l / GRID - PAD),
        max(0.0, t / GRID - PAD),
        min(1.0, r / GRID + PAD),
        min(1.0, btm / GRID + PAD),
    )


def crop(jpeg: bytes, box: tuple[float, float, float, float] | None) -> bytes:
    """The JPEG cut to `box` (shares of the frame); unchanged without one."""
    if box is None:
        return jpeg
    im = Image.open(BytesIO(jpeg))
    w, h = im.size
    l, t, r, b = box
    out = BytesIO()
    im.convert("RGB").crop((int(l * w), int(t * h), int(r * w), int(b * h))).save(out, "JPEG", quality=JPEG_QUALITY)
    return out.getvalue()


def usable(text: str | None, expect_arabic: bool) -> bool:
    """False for OCR that is mostly noise, or in the wrong script."""
    if not text or not text.strip():
        return False
    chars = [c for c in text if not c.isspace()]
    if not chars:
        return False
    letters = sum(1 for c in chars if unicodedata.category(c)[0] in "LN")
    if letters / len(chars) < 0.7:
        return False  # stray symbols: "|~_¦ ="
    words = text.split()
    singles = sum(1 for w in words if len(w) == 1)
    if len(words) >= 6 and singles / len(words) > 0.4:
        return False  # broken letters: "l i k e t h i s"
    if expect_arabic:
        arabic = sum(1 for c in chars if _ARABIC.match(c))
        if arabic / len(chars) < 0.3:
            return False  # an Arabic reply read as Latin shapes
    return True
