"""The product's name in what the models say about themselves. The Windows
app sets FREEFALL_BRAND=Qudra (قُدرة); anything else keeps "Freefall"."""

from __future__ import annotations

import os

BRAND_ENV = "FREEFALL_BRAND"
KNOWN = {"Freefall": "Freefall", "Qudra": "Qudra (قُدرة)"}


def name() -> str:
    b = os.environ.get(BRAND_ENV, "")
    return b if b in KNOWN else "Freefall"


def identity(text: str) -> str:
    """`text` with "You are Freefall" naming the product the user sees."""
    n = name()
    return text if n == "Freefall" else text.replace("You are Freefall", f"You are {KNOWN[n]}")
