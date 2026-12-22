"""What a web click or typing may do on its own, what must ask, and what is refused.

Decided in code from what the page says about the element (`Facts`, read in the
browser right before acting), never by a model and never by the page's text
alone:

- refused: typing into a password, one-time-code or card field (or one whose
  label says so), typing a card number or one of Qudra's own keys anywhere,
  clicking a file-upload field, acting on a hidden, disabled or covered element;
- asks (Deny by default, every time): anything that submits a form (a submit
  button, Enter in a field), Enter anywhere (it can send a message), and any
  click whose element or its surroundings says send, post, pay, buy, order,
  delete, remove, confirm, subscribe... (English and Arabic), or whose own
  words say save, create, record or approve (business apps save this way, by
  script and without a form);
- everything else (opening links, ticking boxes, typing a search) runs.

The network guard (guard.py) blocks any form post the user did not allow, so
a submission the checks here miss still never leaves the browser as a form.
A page's script can still send data on an ordinary-looking click (fetch/XHR):
that case is covered only by the words above.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, field
from urllib.parse import urlsplit

from . import sensitive

# Words on (or around) an element that mean it sends, pays, deletes or commits.
RISK_WORDS = re.compile(
    r"\b(?:send|submit|post|publish|share|tweet|reply|comment|pay|payment|buy|purchase|order|checkout|check out|"
    r"place order|book|reserve|donate|transfer|withdraw|subscribe|unsubscribe|sign up|register|apply|"
    r"delete|remove|erase|discard|cancel (?:order|subscription|account)|close account|confirm|agree|accept|"
    r"save changes|update (?:payment|account)|invite|upload)\b"
    r"|إرسال|أرسل|ارسل|نشر|انشر|مشاركة|شارك|دفع|ادفع|شراء|اشتر|اطلب|طلب|حجز|احجز|تبرع|تحويل|حوّل|اشتراك|اشترك|"
    r"إلغاء الاشتراك|تسجيل|سجّل|حذف|احذف|إزالة|أزل|تأكيد|أكّد|اكد|موافق|أوافق|حفظ التغييرات|رفع|تحميل الملف",
    re.I,
)

# Words on the element itself that commit work in a business app ("Save and
# close", "Create invoice", "Record payment", "Approve"). Judged on its own
# words only: an "Add line" button beside a Save button does not ask.
COMMIT_WORDS = re.compile(
    r"\b(?:save|create|record|approve)\b"
    r"|(?<!\w)(?:و|ال)?(?:حفظ|احفظ|إحفظ|إنشاء|انشاء|أنشئ|انشئ|أنشيء|سجل|اعتماد|إعتماد|اعتمد|إعتمد|وافق)(?!\w)",
    re.I,
)


@dataclass
class Facts:
    """The element as the page has it now (browser.FACTS_JS)."""

    tag: str = ""
    type: str = ""
    role: str = ""
    text: str = ""  # its own words: label, value of a button, aria-label, title
    around: str = ""  # the nearest heading or dialog title, and the form's own button words
    editable: bool = False
    hidden: bool = False
    disabled: bool = False
    covered_by: str = ""  # what is on top of it at its centre, if anything
    in_form: bool = False
    submits: bool = False  # clicking it submits its form
    form_method: str = ""
    form_action: str = ""
    href: str = ""
    autocomplete: str = ""
    name_attr: str = ""
    id_attr: str = ""
    fields: list[dict] = field(default_factory=list)  # the form's fields: label, type, value
    link_target: str = ""  # a link's target ("_blank": a new tab)
    x: float = 0.0  # its centre in the page's viewport (CSS pixels), after scrolling it into view
    y: float = 0.0

    @classmethod
    def of(cls, d: dict) -> Facts:
        known = {k: d[k] for k in cls.__dataclass_fields__ if k in d}
        return cls(**known)


@dataclass
class Decision:
    action: str  # "run", "ask" or "refuse"
    reason: str = ""


def _secret_field(f: Facts, name: str) -> str:
    """'password', 'code' or 'card' when this field is one Qudra never types into."""
    attrs = {"type": f.type, "autocomplete": f.autocomplete, "name": f.name_attr, "id": f.id_attr}
    a = {k: (v or "").lower() for k, v in attrs.items()}
    words = f"{a['name']} {a['id']}"
    if (
        a["type"] == "password"
        or any(w in a["autocomplete"] for w in ("password", "cc-", "one-time-code"))
        or any(w in words for w in ("pass", "card", "cvv", "cvc", "ccnum", "otp"))
        or re.search(r"(?:^|[\W_])pin(?:$|[\W_])", words)
    ):
        return sensitive.kind_of(attrs)
    if sensitive.sensitive_name(name) or sensitive.sensitive_name(f.text):
        return "password" if re.search(r"pass|مرور|سر", f"{name} {f.text}", re.I) else "card"
    return ""


def _usable(f: Facts) -> Decision | None:
    if f.hidden:
        return Decision("refuse", "it is hidden now: web_read, and use what is shown")
    if f.disabled:
        return Decision("refuse", "it is disabled")
    if f.covered_by:
        return Decision("refuse", f"something is on top of it ({f.covered_by}); close that first")
    return None


def decide_click(f: Facts, name: str) -> Decision:
    bad = _usable(f)
    if bad:
        return bad
    if f.tag == "input" and f.type == "file":
        return Decision("refuse", "it opens a file chooser; Qudra cannot upload files")
    if f.submits:
        return Decision("ask", "it submits a form")
    if RISK_WORDS.search(f"{name} {f.text}"):
        return Decision("ask", "it may send, pay, delete or confirm something")
    own = f"{name} {f.text}".strip()
    if COMMIT_WORDS.search(own):
        return Decision("ask", "it may save, create, record or approve something")
    button = f.tag == "button" or f.role == "button" or (f.tag == "input" and f.type in ("button", "submit", "image"))
    if button and f.in_form and RISK_WORDS.search(f.around):
        return Decision("ask", "it is a button in a form that sends something")
    if button and not own and COMMIT_WORDS.search(f.around):
        return Decision("ask", "it is a button without words, beside one that saves")
    return Decision("run")


def decide_type(f: Facts, name: str, text: str, enter: bool, secrets: list[str] = ()) -> Decision:
    bad = _usable(f)
    if bad:
        return bad
    if not f.editable:
        return Decision("refuse", "it is not a field you can type in")
    kind = _secret_field(f, name)
    if kind:
        what = {"password": "a password field", "code": "a one-time code or PIN field", "card": "a card field"}[kind]
        return Decision("refuse", f"it is {what}: the user types there themselves, never Qudra")
    if sensitive.card_numbers(text):
        return Decision("refuse", "the text holds a card number: the user types that themselves, never Qudra")
    if any(s and len(s) >= 8 and s in text for s in secrets):
        return Decision("refuse", "the text holds one of Qudra's own keys")
    if enter:
        return Decision("ask", "Enter submits the form" if f.in_form else "Enter can send what was typed")
    return Decision("run")


def host_of(url: str) -> str:
    try:
        return (urlsplit(url).hostname or url).removeprefix("www.")
    except ValueError:
        return url


def _clip(s: str, n: int) -> str:
    s = " ".join(str(s).split())
    return s if len(s) <= n else s[: n - 1] + "…"


def _fields(f: Facts, typed: tuple[str, str] | None = None) -> list[str]:
    out = []
    for fd in f.fields[:10]:
        label = _clip((fd.get("label") or fd.get("name") or fd.get("type") or "field").rstrip(" :："), 40)
        if typed and label == _clip(typed[0].rstrip(" :："), 40):
            continue  # the field Qudra types into: shown below with its new text
        kind = (fd.get("type") or "").lower()
        value = fd.get("value") or ""
        if kind in ("checkbox", "radio"):
            if value:
                out.append(f"  {label}: ticked")
            continue  # an unticked option says nothing
        if kind == "password" or fd.get("secret"):
            shown = "••••" if value else "(empty)"
        else:
            shown = f'"{_clip(sensitive.hide_cards(value), 60)}"' if value else "(empty)"
        out.append(f"  {label}: {shown}")
    if typed:
        out.append(f'  {_clip(typed[0].rstrip(" :："), 40)}: "{_clip(typed[1], 60)}" (Qudra is typing this)')
    return out


def ask_text(
    verb: str, name: str, f: Facts, page_url: str, language: str = "", typed: str | None = None, frame_url: str = ""
) -> str:  # fmt: skip
    """The question for the drawer: what, where, and the form's contents.
    `frame_url`: the address of the frame the element is in, if any."""
    host = ar_host = host_of(page_url)
    inner = host_of(frame_url) if frame_url.lower().startswith("http") else ""
    if inner and inner != host:
        host, ar_host = f"{inner} (a frame inside {host})", f"{inner} (إطار داخل {host})"
    target = _clip(name or f.text or f.tag or "this element", 60)
    if verb == "web_type":
        en_what = f'press Enter in "{target}" (this can submit or send it)'
        ar_what = f"الضغط على Enter في «{target}» (قد يرسل هذا)"
    elif f.submits:
        en_what = f'submit a form by clicking "{target}"'
        ar_what = f"إرسال نموذج بالضغط على «{target}»"
    else:
        en_what = f'click "{target}"'
        ar_what = f"الضغط على «{target}»"
    fields = _fields(f, (name, typed) if typed is not None else None)
    body = ("\n" + "\n".join(fields)) if fields else ""
    en = f"Qudra wants to {en_what} on {host}. This may send, save, pay, delete or confirm something.{body}\nAllow?"
    if not (language or "").lower().startswith("ar"):
        return en
    ar = f"تريد قُدرة {ar_what} على {ar_host}. قد يرسل هذا شيئاً أو يحفظ أو يدفع أو يحذف أو يؤكّد.{body}\nهل تسمح؟"
    return f"{en}\n{ar}"
