"""Never type the planner's own words into an app (the Canva bug).

A `type` line is for the user's content: a message, a search, a headline.
The model sometimes typed its instructions instead ("Now I will click
Export", its checklist, its own command lines, or the user's whole request)
into an editor field. Those lines are refused here, before they reach the
app, with feedback so the model types the content itself."""

from __future__ import annotations

import re
import unicodedata

# Planner command lines inside typed text: `click 120 300`, `done "..."`.
_COMMAND = re.compile(
    r"(?im)^\s*(?:click|double|right_click|move|drag|scroll|press|hold|release|wait|open|focus|"
    r"checklist|done|say|note|answer|point|inspect|el_\w+)\b\s*(?:\"|#\d|\d)"
)
# The model narrating its own next step, in English or Arabic.
_NARRATION = re.compile(
    r"(?i)^\s*(?:now\s+)?(?:i\s+will|i'll|i\s+need\s+to|i\s+am\s+going\s+to|let\s+me|next,?\s+i|"
    r"step\s+\d+\s*[:.)-]|task\s*:|plan\s*:|my\s+plan|checklist\s*:|"
    r"سأقوم|سوف\s+أقوم|الآن\s+سأ|دعني|الخطوة\s+\d+|المهمة\s*:|الخطة\s*:)"
)
_CHECKBOX = re.compile(r"\[\s*[xX✓> ]?\s*\]")
# A whole request typed back is a self-prompt only when it is a real
# sentence, not a short word the user also wants typed.
MIN_TASK_CHARS = 24


def _norm(text: str) -> str:
    text = unicodedata.normalize("NFKC", text or "").casefold()
    text = "".join(c for c in text if not unicodedata.category(c).startswith("M"))  # Arabic diacritics
    return " ".join(re.sub(r"[^\w\s]", " ", text).split())


def why(text: str, task: str = "") -> str | None:
    """The reason this typed text is the planner's own words, else None."""
    if not text or not text.strip():
        return None
    if _COMMAND.search(text):
        return "it holds your own command lines"
    if _NARRATION.search(text):
        return "it is you describing your next step"
    if len(_CHECKBOX.findall(text)) >= 2:
        return "it is your checklist"
    t, typed = _norm(task), _norm(text)
    if len(t) >= MIN_TASK_CHARS and t in typed:
        return "it is the user's whole request, not the content it asks for"
    return None


FEEDBACK = (
    "Your type line was refused: {why}. Never type instructions, plans or notes to yourself into an app. "
    "Type only the content the user wants there (the message, the headline, the search words) and act "
    "with click/press lines. The rest of that turn was skipped."
)
