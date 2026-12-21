"""What a task spent: tokens and dollars, for the app's Budget.

Every model request ends in ``StreamTiming.mark_done()``, which records its
tokens (and OpenRouter's exact ``cost`` when the response carried one) in the
meter of the task that made it (a context variable set when the task starts).
The session sends the totals in the task's ``task.updated`` as ``usage``.

Dollars: OpenRouter reports what a request cost. For other services the cost
is estimated from OpenRouter's public price list for the same model
(``https://openrouter.ai/api/v1/models``, cached a day in the data folder) and
marked ``estimated``. A model with no price anywhere leaves ``cost_usd`` null:
the app shows tokens only, never a guess.

The free pool (``pool:...``, providers/pool.py) has only free-tier members:
it costs $0, exactly. A negative price in the list (OpenRouter writes -1 for
routers whose price varies, such as ``openrouter/auto``) is never used: it
once matched ``pool:auto`` and showed a task costing -$7,788.
"""

from __future__ import annotations

import contextvars
import json
import math
import os
import time
import urllib.request
from dataclasses import dataclass, field
from pathlib import Path

PRICES_URL = "https://openrouter.ai/api/v1/models"
PRICES_FILE = "model-prices.json"
PRICES_MAX_AGE_S = 24 * 3600
# Set to "off" to never fetch the price list (tests; offline setups).
PRICES_ENV = "FREEFALL_PRICES"


@dataclass
class Meter:
    """One task's model use."""

    model: str = ""
    calls: int = 0
    input_tokens: int = 0
    output_tokens: int = 0
    # Dollars the service reported (OpenRouter), and the tokens it did not price.
    reported_usd: float = 0.0
    unpriced_in: int = 0
    unpriced_out: int = 0
    models: set[str] = field(default_factory=set)

    def record(self, input_tokens, output_tokens, cost_usd=None, model=None) -> None:
        i, o = int(input_tokens or 0), int(output_tokens or 0)
        if not (i or o or cost_usd):
            return
        self.calls += 1
        self.input_tokens += i
        self.output_tokens += o
        if model:
            self.models.add(model)
        if isinstance(cost_usd, (int, float)) and cost_usd >= 0:
            self.reported_usd += float(cost_usd)
        else:
            self.unpriced_in += i
            self.unpriced_out += o

    def summary(self, prices: dict[str, tuple[float, float]] | None = None) -> dict | None:
        """The ``usage`` object of task.updated, or None when no model ran."""
        if not self.calls:
            return None
        if self.model.startswith("pool:"):
            return {
                "model": self.model,
                "calls": self.calls,
                "input_tokens": self.input_tokens,
                "output_tokens": self.output_tokens,
                "cost_usd": 0.0,
                "estimated": False,
            }
        cost: float | None = self.reported_usd
        estimated = False
        if self.unpriced_in or self.unpriced_out:
            per = lookup(prices or {}, self.model)
            if per is None:
                cost = None if not self.reported_usd else self.reported_usd
                estimated = bool(self.reported_usd)
            else:
                cost = (cost or 0.0) + self.unpriced_in * per[0] + self.unpriced_out * per[1]
                estimated = True
        return {
            "model": self.model,
            "calls": self.calls,
            "input_tokens": self.input_tokens,
            "output_tokens": self.output_tokens,
            "cost_usd": None if cost is None else round(cost, 6),
            "estimated": estimated,
        }


CURRENT: contextvars.ContextVar[Meter | None] = contextvars.ContextVar("freefall_spend_meter", default=None)


def record(timing) -> None:
    """Called by StreamTiming.mark_done(): add one request to the task's meter."""
    meter = CURRENT.get()
    if meter is not None:
        meter.record(timing.input_tokens, timing.output_tokens, getattr(timing, "cost_usd", None))


def _norm(name: str) -> str:
    """A comparable model name: no vendor prefix, lowercase, dots and
    underscores as dashes ("anthropic/claude-haiku-5.5" -> "claude-haiku-5-5")."""
    name = name.split(":", 1)[-1] if ":" in name and "/" not in name.split(":", 1)[0] else name
    return name.rsplit("/", 1)[-1].lower().replace(".", "-").replace("_", "-")


def lookup(prices: dict[str, tuple[float, float]], model: str) -> tuple[float, float] | None:
    """$ per input token and per output token for `model` (a provider spec
    such as "openrouter:anthropic/claude-haiku-5.5" or "claude-haiku-5-5")."""
    if not model:
        return None
    spec = model.split(":", 1)[1] if ":" in model else model

    def usable(per) -> bool:
        return all(isinstance(v, (int, float)) and math.isfinite(v) and v >= 0 for v in per)

    if spec in prices and usable(prices[spec]):
        return prices[spec]
    want = _norm(spec)
    for name, per in prices.items():
        if _norm(name) == want and usable(per):
            return per
    return None


def parse_catalog(data: dict) -> dict[str, tuple[float, float]]:
    """OpenRouter's /models answer -> {id: ($/input token, $/output token)}."""
    out: dict[str, tuple[float, float]] = {}
    for m in data.get("data") or []:
        try:
            p = m["pricing"]
            per = (float(p["prompt"]), float(p["completion"]))
        except (KeyError, TypeError, ValueError):
            continue
        if all(math.isfinite(v) and v >= 0 for v in per):  # -1: "varies" (a router), never a price
            out[m["id"]] = per
    return out


def load_prices(data_dir: str | Path | None, fetch: bool = True) -> dict[str, tuple[float, float]]:
    """The price list: the cached copy when under a day old, else a fresh one
    (5 s at most), else whatever cache there is, else nothing."""
    cache = Path(data_dir) / PRICES_FILE if data_dir else None
    cached: dict[str, tuple[float, float]] = {}
    if cache and cache.is_file():
        try:
            raw = json.loads(cache.read_text(encoding="utf-8"))
            cached = {k: (float(v[0]), float(v[1])) for k, v in raw.get("prices", {}).items()}
            if time.time() - float(raw.get("fetched_at", 0)) < PRICES_MAX_AGE_S:
                return cached
        except (OSError, ValueError, TypeError, IndexError):
            cached = {}
    if not fetch or os.environ.get(PRICES_ENV) == "off":
        return cached
    try:
        req = urllib.request.Request(PRICES_URL, headers={"User-Agent": "freefall"})
        with urllib.request.urlopen(req, timeout=5) as r:  # noqa: S310 (a fixed https URL)
            prices = parse_catalog(json.loads(r.read().decode("utf-8")))
    except Exception:
        return cached
    if cache and prices:
        try:
            cache.parent.mkdir(parents=True, exist_ok=True)
            cache.write_text(json.dumps({"fetched_at": time.time(), "prices": prices}), encoding="utf-8")
        except OSError:
            pass
    return prices or cached
