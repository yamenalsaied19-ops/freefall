"""The planner's living checklist: one `checklist "..."` line, handled in the
brain and never sent to the client.

    checklist "[x] Open Chrome | [>] Go to gemini.google.com | [ ] Send the message"

`[x]` done, `[>]` doing, `[ ]` (or no mark) to do. The whole list is replaced
each time the line comes. The app shows it as text only; nothing reads it for
safety (the gate never sees it, and it posts no input).
"""

from __future__ import annotations

import re

from .redact import redact

MAX_ITEMS = 12
MAX_TEXT = 120
_MARK = re.compile(r"^\[\s*([xX✓>]?)\s*\]\s*")
_SPACE = re.compile(r"\s+")


def parse(text: str) -> list[dict]:
    """Items as {text, state}; empty when the line holds none."""
    items: list[dict] = []
    for part in redact(text or "").split("|"):
        part = part.strip()
        mark = _MARK.match(part)
        state = "todo"
        if mark:
            state = {"x": "done", "X": "done", "✓": "done", ">": "doing"}.get(mark.group(1), "todo")
            part = part[mark.end() :]
        part = "".join(c for c in _SPACE.sub(" ", part).strip() if c.isprintable())
        if not part:
            continue
        if len(part) > MAX_TEXT:
            part = part[: MAX_TEXT - 1].rstrip() + "…"
        items.append({"text": part, "state": state})
        if len(items) == MAX_ITEMS:
            break
    return items
