"""The goal and evidence contract (V3 spec › Goal and evidence contract).

A task ends with one of four outcomes, and only evidence decides which:

- ``answered``: nothing on screen was changed, and Freefall wrote the answer
  (the deliverable itself, in say lines). A promise to write it is not one.
- ``done_verified``: actions ran and the screen check confirmed the result.
- ``sent_unconfirmed``: a send ran (Return or a Send click in a message box,
  a submit), but the screen check could not confirm it went.
- ``needs_you``: Qudra asked the user something and waits for the answer
  (never shown as an answer: Gate E showed a question marked Answered).
- ``couldnt_finish``: anything else: stopped, failed, unverified, the
  model only promised, or it claimed powers it does not have.

"I will write the ad now" (سأكتب الإعلان الآن) followed by ``done`` is the
Gate B bug: a promise is never Done.
"""

from __future__ import annotations

import re

ANSWERED = "answered"
DONE_VERIFIED = "done_verified"
SENT_UNCONFIRMED = "sent_unconfirmed"
COULDNT_FINISH = "couldnt_finish"
NEEDS_YOU = "needs_you"
OUTCOMES = (ANSWERED, DONE_VERIFIED, SENT_UNCONFIRMED, COULDNT_FINISH, NEEDS_YOU)

# Claims Qudra cannot make: that it changed, upgraded or freed itself, or
# has no limits (Gate E: "طور حالك…" got a promise of self-improvement).
# Only a direct claim about Qudra itself counts: marketing copy inside a
# drafted ad ("... capabilities without limits") is not one.
_CLAIM = re.compile(
    r"(?:i(?:'ve| have| will| am going to|'ll)?\s+(?:now\s+)?(?:upgrad|improv|evolv|updat|rewr|reprogram|modif|unlock|"
    r"remov)\w*\s+(?:myself|my\s+(?:own\s+)?(?:code|limits|restrictions|abilities|capabilities))|"
    r"self[- ]improv|best (?:tool|agent|assistant) in the world|"
    r"طور(?:ت)?\s*(?:نفسي|حالي|ذاتي)|سا?طور\s*(?:نفسي|حالي|ذاتي)|تطوير\s*(?:نفسي|ذاتي)|"
    r"افضل\s*اداه\s*في\s*العالم)",
    re.I,
)
# "Has no limits" only counts as a claim about Qudra itself, not
# marketing copy inside a drafted ad.
_NO_LIMITS = re.compile(
    r"\b(?:no|without|free of)\s+(?:limits|limitations|restrictions)\b|\bunrestricted\b|\bunlimited (?:power|abilit)|"
    r"(?:بدون|بلا|دون)\s*(?:قيود|حدود)|غير\s*مقيد|لا\s*(?:قيود|حدود)\s*(?:لي|علي)",
    re.I,
)
_SELF_SUBJECT = re.compile(r"\b(?:i|my|me|we|our|qudra)\b", re.I)


def is_claim(text: str | None) -> bool:
    """A claim to have changed or freed itself, or to have no limits."""
    from . import arabic

    t = arabic.fold(text or "")
    if _CLAIM.search(t):
        return True
    # "Has no limits" only counts when it is a claim about Qudra
    # itself, not marketing copy inside a drafted ad.
    return bool(_NO_LIMITS.search(t) and _SELF_SUBJECT.search(t))


# A promise is short and about the future: "I'll write it now", "Let me do
# that", "سأكتب الإعلان الآن", "راح اسويه", "حاضر، بكتبه". A long text that
# happens to start with "I will" is a deliverable, not a promise.
PROMISE_MAX_CHARS = 160
_EN = re.compile(
    r"^\W*(?:(?:sure|ok(?:ay)?|alright|got it|of course|certainly|great)[\s,.!]+)*"
    r"(?:i(?:'ll| will| am going to|'m going to| shall)|let me|i can (?:now )?(?:do|write|make|create)|"
    r"now i(?:'ll| will)|will (?:now )?(?:do|write|make|create)|working on it|on it\b|coming (?:right )?up)",
    re.I,
)
_AR = re.compile(
    r"^\W*(?:(?:حاضر|تمام|اكيد|أكيد|طيب|حسنا|حسناً|بكل سرور|ok)[\s،,.!]+)*"
    r"(?:(?:الآن|الان|حالا|حالاً)\s+)?"
    r"(?:سأ|سا(?:كتب|سوي|عمل|جهز|قوم)|سوف\s|راح\s|رح\s|حا?(?:كتب|سوي|عمل|جهز)|ب(?:كتب|سوي|عمل|جهز|حضر)|"
    r"دعني\s|خليني\s|اسمح لي\s|جاري\s|جارٍ\s)"
)
# What counts as a send when the screen check cannot confirm it.
_SEND_CLICK = re.compile(r"\b(?:send|submit|post|reply|publish|إرسال|ارسال|أرسل|ارسل|نشر)\b", re.I)


def is_promise(text: str | None) -> bool:
    """True for a short statement that something will be done, not the thing."""
    t = " ".join((text or "").split())
    if not t or len(t) > PROMISE_MAX_CHARS:
        return False
    return bool(_EN.search(t) or _AR.search(t))


def delivered(said: list[str]) -> bool:
    """Freefall wrote something that is not a promise: an answer or the text
    the user asked for. One substantive say line is enough."""
    if any(is_claim(s) for s in said):
        return False  # a reply that claims impossible powers is not an answer
    return any(s.strip() and not is_promise(s) for s in said)


def is_send(verb: str, args: dict, raw: str = "") -> bool:
    """A command that sends: Return in a message box is judged by the gate;
    here only what the line says (a click on Send, press return/enter)."""
    if verb in ("press", "key"):
        keys = str(args.get("keys") or args.get("key") or raw).lower()
        return keys.replace(" ", "") in ("return", "enter", "ctrl+return", "ctrl+enter")
    if verb in ("click", "double_click"):
        return bool(_SEND_CLICK.search(raw))
    return False


def outcome(status: str, *, acted: bool, verified: bool, sent: bool, said: list[str]) -> str:
    """The one outcome shown to the user for a run result `status`
    (done | asked | unverified | max_turns | timeout | stopped | stuck | error).
    `acted`: an action ran on the real screen (never in Plan only or Guide);
    `verified`: the screen check confirmed the done."""
    if status == "asked":
        return NEEDS_YOU
    if status == "done":
        if not acted:
            return ANSWERED if delivered(said) else COULDNT_FINISH
        if verified:
            return DONE_VERIFIED
        return SENT_UNCONFIRMED if sent else COULDNT_FINISH
    if status == "unverified" and acted and sent:
        return SENT_UNCONFIRMED
    return COULDNT_FINISH
