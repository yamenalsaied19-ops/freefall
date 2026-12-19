"""Arabic text as the matchers compare it.

Spoken and typed Arabic varies in ways that do not change meaning: short
vowels and shadda (diacritics), the tatweel stretch, the hamza forms of alef,
alef maqsura for ya, ta marbuta for ha, and Arabic-Indic digits. `fold`
removes those differences so one pattern matches every spelling. It is for
matching only: text that gets typed or shown keeps its original form.
"""

from __future__ import annotations

import re
import unicodedata

_DIACRITICS = re.compile("[\u0610-\u061a\u064b-\u065f\u0670\u06d6-\u06ed\u0640]")
_FOLD = str.maketrans(
    {
        "أ": "ا",
        "إ": "ا",
        "آ": "ا",
        "ٱ": "ا",
        "ى": "ي",
        "ة": "ه",
        "ؤ": "و",
        "ئ": "ي",
        "ک": "ك",
        "ی": "ي",
        "٠": "0",
        "١": "1",
        "٢": "2",
        "٣": "3",
        "٤": "4",
        "٥": "5",
        "٦": "6",
        "٧": "7",
        "٨": "8",
        "٩": "9",
        "۰": "0",
        "۱": "1",
        "۲": "2",
        "۳": "3",
        "۴": "4",
        "۵": "5",
        "۶": "6",
        "۷": "7",
        "۸": "8",
        "۹": "9",
        "،": ",",
        "؛": ";",
        "؟": "?",
    }
)
_ARABIC = re.compile("[\u0600-\u06ff]")


def has_arabic(text: str) -> bool:
    return bool(_ARABIC.search(text or ""))


def fold(text: str) -> str:
    """`text` for comparison: NFC, no diacritics or tatweel, one spelling of
    alef, ya, ta marbuta and digits, whitespace collapsed, lowercase Latin."""
    t = unicodedata.normalize("NFC", text or "")
    t = _DIACRITICS.sub("", t).translate(_FOLD)
    return " ".join(t.split()).lower()
