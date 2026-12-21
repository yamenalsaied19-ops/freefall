"""The free pool: several free-tier models behind one name, `pool:auto`.

No single free API is strong and unlimited (Gemini's free tier, OpenRouter's
:free models and Groq each cap requests per minute and per day). The pool
tries the members in order, best first, and when one says "too many
requests", "quota" or "credits" before its first word, it rests that member
(for the time the service asked, else a sensible pause) and the next one
answers the same turn. A member with no first reply within FIRST_REPLY_S
counts as busy too (an overloaded Gemini Flash often neither answers nor
fails). Nothing is paid: only free-tier models are members.

Every attempt goes to the engine log (engine_log.py): the member, what it
returned, how long it took and how long it rests. Never a key.

Members come from FREEFALL_POOL (comma-separated provider specs) or, by
default, from the keys the user stored: Gemini Flash-Lite (fast and rarely
overloaded), Gemini Flash, then OpenRouter's free router, then Groq. A member without image input is skipped while the turn
carries a screenshot, unless no other member is awake.
"""

from __future__ import annotations

import asyncio
import contextlib
import datetime as _dt
import os
import time
from typing import Any, AsyncIterator, Sequence

from .. import engine_log
from ..redact import error_text
from .base import Frame, Message, ProviderError, StreamTiming, ToolSpec, model_problem

POOL_ENV = "FREEFALL_POOL"
# Default members per stored key, strongest first. Text-only members carry
# no screenshot, so the pool prefers the others while one is attached.
DEFAULTS: list[tuple[str, str]] = [
    ("GEMINI_API_KEY", "gemini:gemini-3.5-flash-lite"),
    ("GEMINI_API_KEY", "gemini:gemini-3.5-flash"),
    ("OPENROUTER_API_KEY", "openrouter:openrouter/free"),
    ("GROQ_API_KEY", "groq:openai/gpt-oss-120b"),
]
TEXT_ONLY_VENDORS = {"groq"}
# How long a member rests when the service did not say.
REST_BUSY_S = 60.0  # per-minute limits
REST_DOWN_S = 120.0  # 5xx: the service is having trouble
REST_CREDITS_S = 3600.0  # credits or a quota with no reset time
REST_MAX_S = 26 * 3600.0
# A member's first reply (its first piece of text) must come within this long;
# slower counts as busy: it rests REST_BUSY_S and the next member answers.
FIRST_REPLY_S = 12.0
_DAILY = ("per day", "perday", "requests_per_day", "daily", "rpd")
# Which members rest, shared by every task in this brain: a new task never
# spends a request on a member that just said its quota is gone (OpenRouter
# counts failed free requests against the day).
RESTING: dict[str, float] = {}


def _until_pacific_midnight(now: float) -> float:
    """Seconds until Gemini's daily quotas reset (midnight Pacific time)."""
    utc = _dt.datetime.fromtimestamp(now, _dt.UTC)
    pacific = utc - _dt.timedelta(hours=8)  # PST; PDT resets an hour earlier, never later
    nxt = (pacific + _dt.timedelta(days=1)).replace(hour=0, minute=0, second=0, microsecond=0)
    return (nxt - pacific).total_seconds()


def rest_for(exc: BaseException, vendor: str, now: float) -> float | None:
    """How long to rest a member after `exc`, or None when it is not a quota,
    busy or down problem (a bad request is not the member's fault)."""
    if getattr(exc, "status", None) == 404:
        return REST_MAX_S  # that model is gone from the service: skip it today
    problem = model_problem(exc)
    if problem is None or problem == "key":
        return REST_CREDITS_S if problem == "key" else None
    retry = getattr(exc, "retry_after", None)
    if isinstance(retry, (int, float)) and retry > 0:
        return min(float(retry), REST_MAX_S)
    text = str(exc).lower()
    if any(d in text for d in _DAILY):
        return _until_pacific_midnight(now) if vendor == "gemini" else REST_CREDITS_S * 6
    return {"busy": REST_BUSY_S, "down": REST_DOWN_S, "credits": REST_CREDITS_S}[problem]


def members_from_env(env: dict[str, str] | None = None) -> list[str]:
    env = os.environ if env is None else env
    listed = [m.strip() for m in env.get(POOL_ENV, "").split(",") if m.strip()]
    if listed:
        return listed
    return [spec for key, spec in DEFAULTS if env.get(key)]


class PoolProvider:
    supports_audio_in = False
    supports_images = True  # at least one member usually sees images

    def __init__(
        self,
        members: list[tuple[str, Any]],
        clock=time.time,
        resting: dict[str, float] | None = None,
        first_reply_s: float = FIRST_REPLY_S,
    ):
        if not members:
            raise ProviderError(
                "The free pool has no models: add a free key (Gemini from AI Studio, OpenRouter, or Groq) "
                "in Settings first."
            )
        self.members = members  # (spec, provider)
        self.clock = clock
        self.resting = RESTING if resting is None else resting  # spec -> awake again at (clock)
        self.first_reply_s = first_reply_s
        self.active = members[0][0]
        self.name = f"pool:{self.active}"
        self.timing = StreamTiming()

    def _awake(self, images: bool) -> list[tuple[str, Any]]:
        now = self.clock()
        awake = [(s, p) for s, p in self.members if self.resting.get(s, 0.0) <= now]
        if images:
            # Members that see the screenshot first; text-only ones last.
            seeing = [(s, p) for s, p in awake if getattr(p, "supports_images", True)]
            return seeing + [m for m in awake if m not in seeing]
        return awake

    def status(self) -> list[dict]:
        """Each member and when it is awake again (for logs and the app)."""
        now = self.clock()
        return [{"model": s, "rests_s": max(0, round(self.resting.get(s, 0.0) - now))} for s, _ in self.members]

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        last: BaseException | None = None
        tried = 0
        awake = self._awake(bool(images))
        if not awake:
            engine_log.write("pool", "no member awake", members=len(self.members))
        for spec, provider in awake:
            tried += 1
            self.active, self.name = spec, f"pool:{spec}"
            started = False
            t0 = time.monotonic()
            send = images if getattr(provider, "supports_images", True) else ()
            stream = provider.stream(messages, images=send, tools=tools, max_tokens=max_tokens)
            it = stream.__aiter__()
            try:
                try:
                    async with asyncio.timeout(self.first_reply_s):
                        first = await it.__anext__()
                except TimeoutError:
                    # No first reply in time: busy. It rests, the next one answers.
                    with contextlib.suppress(BaseException):
                        await _close(it)
                    self.resting[spec] = self.clock() + REST_BUSY_S
                    last = ProviderError(f"{spec} gave no first reply within {self.first_reply_s:g} s")
                    engine_log.write(
                        "pool",
                        spec,
                        result="no_first_reply",
                        seconds=time.monotonic() - t0,
                        rests_s=REST_BUSY_S,
                        images=len(send),
                    )
                    continue
                except StopAsyncIteration:
                    first = None
                started = True
                engine_log.write(
                    "pool", spec, result="answering", first_reply_s=time.monotonic() - t0, images=len(send)
                )
                if first is not None:
                    self.timing = getattr(provider, "timing", self.timing)
                    yield first
                    async for text in it:
                        self.timing = getattr(provider, "timing", self.timing)
                        yield text
                self.timing = getattr(provider, "timing", self.timing)
                engine_log.write("pool", spec, result="ok", seconds=time.monotonic() - t0)
                return
            except ProviderError as exc:
                status = getattr(exc, "status", None)
                if started:
                    engine_log.write(
                        "pool",
                        spec,
                        result="failed_mid_answer",
                        status=status,
                        seconds=time.monotonic() - t0,
                        error=error_text(exc, limit=200),
                    )
                    raise  # mid-answer: the turn cannot move to another model
                vendor = spec.split(":", 1)[0]
                rest = rest_for(exc, vendor, self.clock())
                engine_log.write(
                    "pool",
                    spec,
                    result=model_problem(exc) or "error",
                    status=status,
                    seconds=time.monotonic() - t0,
                    rests_s=rest,
                    error=error_text(exc, limit=200),
                )
                if rest is None:
                    raise
                self.resting[spec] = self.clock() + rest
                last = exc
                continue
            except Exception as exc:  # a network error or a bug: logged, then raised as before
                engine_log.write(
                    "pool", spec, result="error", seconds=time.monotonic() - t0, error=error_text(exc, limit=200)
                )
                raise
        if tried == 0 or last is not None:
            wake = min(self.resting.values(), default=self.clock())
            minutes = max(1, round((wake - self.clock()) / 60))
            engine_log.write("pool", "every member resting", soonest_min=minutes)
            err = ProviderError(
                f"HTTP 429: every free model is resting (the soonest is back in about {minutes} min). "
                "Try again then, or add another free key in Settings."
            )
            err.status = 429
            raise err from last


async def _close(it) -> None:
    aclose = getattr(it, "aclose", None)
    if aclose is not None:
        await aclose()


def create(model: str, config: Any) -> PoolProvider:
    """`pool:auto` (members from stored keys) or `pool:<spec>,<spec>`."""
    from . import get_provider

    specs = [m.strip() for m in (model or "").split(",") if m.strip() and m.strip() != "auto"]
    specs = specs or members_from_env()
    members = []
    for spec in specs:
        if spec.startswith("pool:"):
            continue
        try:
            provider = get_provider(spec, config)
        except Exception:  # a member whose key or module is missing is left out
            continue
        if spec.split(":", 1)[0] in TEXT_ONLY_VENDORS:
            provider.supports_images = False
        members.append((spec, provider))
    skipped = [s for s in specs if s not in {m for m, _ in members} and not s.startswith("pool:")]
    engine_log.write(
        "pool",
        "members",
        order=",".join(m for m, _ in members) or "none",
        left_out=",".join(skipped) or None,
    )
    return PoolProvider(members)
