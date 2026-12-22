"""Password and card fields, and card numbers in text.

Qudra never reads a password field's value to a model, and (G2.2) never types
into a password, card or one-time-code field, nor types text that holds a
card number. The user signs in or pays themselves.
"""

from __future__ import annotations

import re

# Field names (the accessible name: label, placeholder, aria-label), English and Arabic.
_NAME_WORDS = re.compile(
    r"pass(?:word|code|phrase)?\b|\bpwd\b|\bpin\b|\bcvv|\bcvc|\bcsc\b|security code|card ?number|credit card|"
    r"debit card|expir|\botp\b|one[- ]time|verification code|كلمة (?:ال)?(?:مرور|سر)|الرقم السري|رمز التحقق|"
    r"رقم البطاقة|بطاقة (?:ال)?ائتمان|رمز الأمان",
    re.I,
)

# 13-19 digits, maybe split by spaces or dashes in groups.
_CARDISH = re.compile(r"(?<![\d])(?:\d[ -]?){12,18}\d(?![\d])")


def secret_kind(tag: str, attrs: dict[str, str]) -> str:
    """'password', 'code' or 'card' for a field Qudra never reads or types
    into, from its tag and attributes; '' for an ordinary one."""
    a = {k.lower(): (v or "").lower() for k, v in attrs.items()}
    auto = a.get("autocomplete", "")
    if any(w in auto for w in ("password", "cc-", "one-time-code")):
        return kind_of(attrs)
    if tag.lower() != "input":
        return ""
    words = f"{a.get('name', '')} {a.get('id', '')}"
    if (
        a.get("type") == "password"
        or any(w in words for w in ("pass", "card", "cvv", "cvc", "ccnum", "otp"))
        or re.search(r"(?:^|[\W_])pin(?:$|[\W_])", words)  # a PIN, not "shipping"
    ):
        return kind_of(attrs)
    return ""


def kind_of(attrs: dict[str, str]) -> str:
    """Which kind of secret a field known to be one holds."""
    a = {k.lower(): (v or "").lower() for k, v in attrs.items()}
    auto = a.get("autocomplete", "")
    words = " ".join((a.get("name", ""), a.get("id", "")))
    if a.get("type") == "password" or "password" in auto or "pass" in words:
        return "password"
    if "one-time-code" in auto or "otp" in words or "pin" in words:
        return "code"
    return "card"


def sensitive_name(name: str) -> bool:
    """A field whose label says password, PIN, CVV, card number..."""
    return bool(_NAME_WORDS.search(name or ""))


def luhn_ok(digits: str) -> bool:
    total = 0
    for i, ch in enumerate(reversed(digits)):
        d = ord(ch) - 48
        if i % 2:
            d *= 2
            if d > 9:
                d -= 9
        total += d
    return total % 10 == 0


def card_numbers(text: str) -> list[str]:
    """The card numbers in `text` (13-19 digits passing the Luhn check)."""
    out = []
    for m in _CARDISH.finditer(text or ""):
        digits = re.sub(r"\D", "", m.group(0))
        if 13 <= len(digits) <= 19 and luhn_ok(digits) and len(set(digits)) > 1:
            out.append(m.group(0))
    return out


def hide_cards(text: str) -> str:
    """`text` with every card number replaced (a page showing a saved card)."""
    for c in card_numbers(text):
        text = text.replace(c, "[card number hidden]")
    return text
