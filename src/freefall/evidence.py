"""The goal and evidence contract (V3 spec › Goal and evidence contract).

A task ends with one of these outcomes, and only evidence decides which:

- ``answered``: nothing on screen was changed, and Freefall wrote the answer
  (the deliverable itself, in say lines). A promise to write it is not one.
- ``done_verified``: actions ran and the screen check confirmed the result.
- ``sent_unconfirmed``: a send ran (Return or a Send click in a message box,
  a submit), but the screen check could not confirm it went.
- ``needs_you``: Qudra asked the user something and waits for the answer
  (never shown as an answer: Gate E showed a question marked Answered).
- ``not_confirmed``: actions ran and the model says it is done, but no check
  could confirm it, or the check did not agree. Never shown as a success.
- ``couldnt_finish``: anything else: stopped, failed, the model only
  promised, or it claimed powers it does not have.

"I will write the ad now" (سأكتب الإعلان الآن) followed by ``done`` is the
Gate B bug: a promise is never Done.
"""

from __future__ import annotations

import re

from .arabic import fold

ANSWERED = "answered"
DONE_VERIFIED = "done_verified"
SENT_UNCONFIRMED = "sent_unconfirmed"
COULDNT_FINISH = "couldnt_finish"
NEEDS_YOU = "needs_you"
NOT_CONFIRMED = "not_confirmed"
OUTCOMES = (ANSWERED, DONE_VERIFIED, SENT_UNCONFIRMED, NOT_CONFIRMED, COULDNT_FINISH, NEEDS_YOU)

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


# "Opened the chat", "تم الفتح بنجاح": a statement that the work succeeded.
# Only the check at the end may tell the user that (say_after_check).
_SUCCESS_EN = re.compile(
    r"\b(?:done|completed?|finished|success(?:ful(?:ly)?)?|all set|opened|sent|saved|created|deleted|added|"
    r"submitted|posted|played|is (?:now )?(?:open|ready|playing|saved|sent)|"
    r"(?:have|has|i've) (?:\w+ly )?\w+(?:ed|nt|wn|et))\b",
    re.I,
)
_SUCCESS_AR = re.compile(
    r"(?<!\w)(?:و?تم(?:ت|ام)?|بنجاح|انتهيت|انتهت|اكتمل(?:ت)?|خلصت|نجحت|فتحت(?:ها|ه)?|ارسلت(?:ها|ه)?|بعتت|بعثت|"
    r"حفظت(?:ها|ه)?|كتبت(?:ها|ه)?|شغلت(?:ها|ه)?|سويت(?:ها|ه)?|عملت(?:ها|ه)?|جاهز(?:ه)?|مفتوح(?:ه)? الان)(?!\w)"
)
# What a step on a web page is told as ("typed it into the field").
_CHANGE = re.compile(
    r"\b(?:typed|wrote|written|entered|filled|selected|chose|clicked)\b|"
    r"(?<!\w)(?:اخترت(?:ها|ه)?|ضغطت|عبيت(?:ها|ه)?)(?!\w)",
    re.I,
)
_SENTENCE = re.compile(r"[^.!?؟\n]+[.!?؟]*\s*")


def is_success(text: str | None) -> bool:
    from . import arabic

    return bool(_SUCCESS_EN.search(text or "") or _SUCCESS_AR.search(arabic.fold(text or "")))


def claims_change(text: str | None) -> bool:
    from . import arabic

    return is_success(text) or bool(_CHANGE.search(arabic.fold(text or "")))


def without_success(text: str) -> str:
    """`text` without the sentences that claim success ("" when nothing is
    left): a question after a claim is still asked, the claim is not made."""
    return "".join(s for s in _SENTENCE.findall(text) if not is_success(s)).strip()


# "Don't stop until I tell you", "ولا توقف لحتى قلك": the user ends the task,
# not the model. First person only: "wait until it loads" is an ordinary step.
_STAND_BY_EN = re.compile(
    r"\b(?:don['’]?t|do not|never)\s+(?:stop|finish|end|quit|close|leave)\b.{0,60}\b(?:until|till|unless|before)\s+i\b|"
    r"\b(?:keep|stay|wait|continue|remain)\b.{0,60}\b(?:until|till|unless)\s+i\s+(?:say|tell|ask|stop|come|give|let)\b|"
    r"\bwait for my (?:next |further )?(?:instructions?|command|orders?|word)\b",
    re.I | re.S,
)
_UNTIL_AR = r"(?:ل?حتي|لحد|لغايه|ا?لين|الي ان|الا (?:لما|اذا|عندما)|قبل (?:ما|ان)|لما)(?: ما| ان)?"
_I_SAY_AR = r"(?:قلك|ا?قول|ا?قل|ا?حكي|ا?خبر|ا?طلب|ا?وقف|ا?بلغ|ا?عطي|ا?رجع|ا?امر|اذن)"
_STAND_BY_AR = re.compile(
    rf"(?:لا|ما|بدون ما)\s*(?:ت?و?قف|ت?توقف|تنهي|تنتهي|تخلص|تسكر|تطلع|تغلق)\w*.{{0,60}}?{_UNTIL_AR}\s*(?:انا\s*)?{_I_SAY_AR}|"
    rf"(?:استن|انتظر|خليك|ابق|ضل|استمر|كمل|اترك|خلي)\w*.{{0,60}}?{_UNTIL_AR}\s*(?:انا\s*)?{_I_SAY_AR}|"
    r"(?:انتظر|استني|بانتظار)\s+(?:تعليماتي|اوامري|كلمتي)",
    re.S,
)
_WAITS_FOR_USER = re.compile(
    r"\b(?:wait(?:ing)?|await(?:ing)?|stand(?:ing)? ?by|ready)\b.{0,30}\b(?:you|your|user|instructions?|command)\b|"
    r"(?:انتظار|بانتظار|انتظر|استن\w*)\s.{0,30}(?:تعليمات|اوامر|امر|رد|كلم|المستخدم|طلب)",
    re.I,
)
_ENDS_IT = re.compile(
    r"^\W*(?:(?:ok(?:ay)?|thanks?|thank you|شكرا|اوك|تمام)\W+)*"
    r"(?:stop|end|finish|quit|that'?s (?:all|it|enough)|you can (?:stop|finish)|enough|"
    r"خلص|خلاص|توقف|وقف|بس|كفايه|يكفي|انهي|انتهي)(?:\s+(?:now|here|الان|هلا|هون))?\W*$",
    re.I,
)


def stands_by(task: str | None) -> bool:
    """The user said the task ends when they say so."""
    from . import arabic

    return bool(_STAND_BY_EN.search(task or "") or _STAND_BY_AR.search(arabic.fold(task or "")))


def waits_for_user(step: str) -> bool:
    """A checklist step that is only waiting for the user: a state, not work."""
    from . import arabic

    return bool(_WAITS_FOR_USER.search(arabic.fold(step)))


def ends_it(text: str) -> bool:
    """The user's words end a task that waits for them ("stop", "خلاص")."""
    from . import arabic

    return bool(_ENDS_IT.search(arabic.fold(text)))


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


_SENDING = re.compile(
    r"\b(?:send|sent|post|posted|reply|replied|publish|submit|message|email|e-mail|text|tell|whatsapp)\b"
    r"|(?:ارسل|ابعث|بعث|رساله|رد على|انشر|نشر|راسل|واتساب|اكتب ل)",
    re.I,
)


def about_sending(*texts: str) -> bool:
    """The task or the claim is about something that goes to somebody."""
    return any(_SENDING.search(fold(t)) for t in texts if t)


def outcome(status: str, *, acted: bool, verified: bool, sent: bool, said: list[str], worked: bool = False) -> str:
    """The one outcome shown to the user for a run result `status`
    (done | asked | unverified | max_turns | timeout | stopped | stuck | error).
    `acted`: an action ran on the real screen (never in Plan only or Guide);
    `worked`: files, code or web steps ran, whose results came back checked;
    `verified`: the screen check confirmed the done."""
    if status == "asked":
        return NEEDS_YOU
    if status == "done":
        if not acted:
            if any(is_claim(s) for s in said):
                return COULDNT_FINISH
            if any(is_success(s) for s in said[-1:]) and not verified and not worked:
                return NOT_CONFIRMED  # "I opened it", and nothing ran
            return ANSWERED if delivered(said) else COULDNT_FINISH
        if verified:
            return DONE_VERIFIED
        return SENT_UNCONFIRMED if sent else NOT_CONFIRMED
    if status == "unverified" and (acted or any(is_success(s) for s in said[-1:])):
        return SENT_UNCONFIRMED if sent else NOT_CONFIRMED
    return COULDNT_FINISH
