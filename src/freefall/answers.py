"""Reading another app's answer (V3 spec › Goal and evidence contract).

After Freefall sends a question to another app or AI site ("ask Gemini X"),
the planner writes `wait_answer "Gemini"`. The brain then:

1. waits for the reply to finish: the stability watcher (stability.py) at
   4 fps sees no change for 1.5 s, at least 2 s after the question went, and
   no busy marker is on screen ("Stop generating", "Stop response", ...);
2. reads it, in this order, stopping at the first that gives text:
   a. UI Automation: the element table's text (Chrome and Edge build theirs
      once queried); the last long text is the reply;
   b. Windows' own OCR on the PC (the client's `ocr` capability);
   c. a vision model reading the screenshot, only when the app allows it
      (session.create `vision_read`: the user consented to share the screen
      and today's spend is under the daily cap);
3. shows it: `task.answer` {text, source} and the outcome "answered".

The question is sent once per task: nothing here ever sends it again.
Waiting stops at `max_wait_s` (90 s), with "Keep waiting" adding one more
period at most twice, and "Cancel" ending at once; both come from the app.
"""

from __future__ import annotations


MAX_WAIT_S = 90.0
MAX_KEEPS = 2
QUIET_S = 1.5
MIN_WAIT_S = 2.0
MAX_ANSWER_CHARS = 8000
MIN_ANSWER_CHARS = 2

# A reply still streaming shows a stop button (or says it is busy).
BUSY_MARKERS = (
    "stop generating",
    "stop response",
    "stop responding",
    "stop streaming",
    "stop answering",
    "stop generation",
    "إيقاف الإنشاء",
    "إيقاف الاستجابة",
    "إيقاف الرد",
    "aria-busy",
)

SOURCES = ("uia", "ocr", "vision")

_NOT_REPLY_ROLES = {"button", "link", "edit", "text field", "combobox", "combo box", "menu item", "tab", "checkbox"}


def pairs(table) -> list[tuple[str, str]]:
    """(role, full text) of every element in an element table (elements.py),
    names and values in full, never the prompt's truncated lines."""
    if table is None:
        return []
    from .elements import element_name, element_role

    out = []
    for el in table.elements.values():
        role = str(element_role(el) or "").lower()
        for text in (element_name(el), el.get("value")):
            if isinstance(text, str) and text.strip():
                out.append((role, " ".join(text.split())))
    return out


def busy(items: list[tuple[str, str]] | None) -> bool:
    """A busy marker on screen (a "Stop generating" button): still streaming."""
    if not items:
        return False
    text = "\n".join(t for _, t in items).lower()
    return any(m in text for m in BUSY_MARKERS)


def from_elements(items: list[tuple[str, str]] | None, question: str = "") -> str | None:
    """The reply: the last long text that is not a control and not the
    question itself (the newest reply is at the bottom)."""
    if not items:
        return None
    q = " ".join(question.split()).lower()
    best = None
    for role, text in items:
        if role in _NOT_REPLY_ROLES or len(text) < 20:
            continue
        if q and text.lower() == q:
            continue
        best = text
    return best[:MAX_ANSWER_CHARS] if best else None


def clean(text: str | None) -> str | None:
    """OCR or vision text, trimmed; None when nothing useful is left."""
    if not text:
        return None
    t = "\n".join(line.rstrip() for line in text.strip().splitlines()).strip()
    return t[:MAX_ANSWER_CHARS] if len(t) >= MIN_ANSWER_CHARS else None


VISION_PROMPT = (
    "Transcribe the most recent reply from the AI assistant or app shown in this screenshot, exactly as written, "
    "in its own language. Only that reply: not the user's question, not buttons or menus. If no reply is visible, "
    "answer NONE."
)


def from_vision(text: str | None) -> str | None:
    t = clean(text)
    return None if t is None or t.strip().upper() == "NONE" else t
