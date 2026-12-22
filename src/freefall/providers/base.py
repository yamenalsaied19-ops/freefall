"""Provider contract shared by every model adapter.

A provider streams plain text. The brain parses complete command lines out of
that text while the model is still writing, so adapters must yield text
deltas as soon as they arrive and never buffer the whole reply.

Adapter conventions (all providers, including the OpenAI ones):

- Module exposes `create(model: str, config) -> Provider`. `config` is an
  `freefall.config.Config`; use `config.api_key(vendor)` and
  `config.base_url(vendor)` instead of reading env vars directly.
- Set `self.timing` (a `StreamTiming`) at the start of every `stream()` call so
  the brain can split transport time from inference time. Optional: the brain
  falls back to first-token time if it is missing.
- Use httpx directly. No vendor SDKs.
- Never log or raise with the API key in the message.
- An adapter that can see the same text twice (a retried turn, a reconnect
  that resends, a tool call delivered again) yields `Delta`s: text with its
  position in the reply and the attempt it belongs to. The brain then runs
  each line once (`brain/stream_guard.py`). Plain `str` deltas are taken as
  they come.
"""

from __future__ import annotations

import math
import random
import re
import time
from dataclasses import dataclass, field
from typing import AsyncIterator, Protocol, Sequence, runtime_checkable

from ..types import Frame, Message, ToolSpec

__all__ = [
    "Frame",
    "Message",
    "ToolSpec",
    "Provider",
    "StreamTiming",
    "ProviderError",
    "Delta",
]


class Delta(str):
    """A text delta that says where it belongs: `offset` is its position in
    the reply's text for this `attempt`. A provider that starts the reply over
    (a retried turn, a reconnect that resends) counts `attempt` up and starts
    again at offset 0. The text is the str itself."""

    offset: int
    attempt: int

    def __new__(cls, text: str, offset: int, attempt: int = 0) -> Delta:
        d = super().__new__(cls, text)
        d.offset = offset
        d.attempt = attempt
        return d


class ProviderError(RuntimeError):
    """Raised for HTTP or protocol errors. The message is scrubbed of
    configured keys and token shapes (`freefall.redact`) as a backstop;
    adapters should still never put a key in it."""

    def __init__(self, *args: object, status: int | None = None, retry_after: float | None = None) -> None:
        from ..redact import redact

        super().__init__(*(redact(a) if isinstance(a, str) else a for a in args))
        # The HTTP status of the reply that failed, and its Retry-After in
        # seconds, when there was one (pause_delay and next_step read them).
        self.status = status
        self.retry_after = retry_after


# A model blip: the server was busy or failed, or the connection did. The
# planner loop pauses and asks again. Anything else (a refused key, a bad
# request, a missing model) is not retried.
BLIP_STATUS = frozenset({429, 500, 502, 503, 504})
_HTTP_STATUS = re.compile(r"\bHTTP (\d{3})\b")
# While a model is out, the task pauses and asks again after these waits
# (seconds, the last one repeated), instead of ending.
BACKOFF_S = (2.0, 5.0, 15.0, 30.0, 60.0)
# A service that says "come back in longer than this" is not a short outage.
PAUSE_RETRY_MAX_S = 300.0
# Overloaded or a proxy in front of the service failed: also short outages.
_PAUSE_STATUS = frozenset({408, 520, 521, 522, 523, 524, 529})
_DAILY_QUOTA = ("per day", "perday", "requests_per_day", "daily", "rpd")


def parse_retry_after(value: str | None) -> float | None:
    """Retry-After in seconds (the delta form; an HTTP date is ignored)."""
    try:
        s = float((value or "").strip())
    except ValueError:
        return None
    return s if s >= 0 and math.isfinite(s) else None


def _chain(exc: BaseException):
    seen: set[int] = set()
    e: BaseException | None = exc
    while e is not None and id(e) not in seen:
        seen.add(id(e))
        yield e
        e = e.__cause__ or e.__context__


def _status(e: BaseException) -> int | None:
    status = getattr(e, "status", None) if isinstance(e, ProviderError) else None
    if status is None and isinstance(e, ProviderError):
        m = _HTTP_STATUS.search(str(e))  # adapters that raise "HTTP 503 from host: ..."
        status = int(m.group(1)) if m else None
    return status


def _network(e: BaseException) -> bool:
    # Timeouts (connect, read, write, pool), a refused or failed connection,
    # and a stream the server dropped part way. Imported here: the safety
    # gate imports this module, and the parity fixture generators import the
    # gate with the standard library only.
    import httpx

    return isinstance(e, (httpx.TimeoutException, httpx.ConnectError, httpx.ReadError, httpx.RemoteProtocolError))


def daily_quota(text: str) -> bool:
    """The refusal names a quota that comes back once a day."""
    low = text.lower()
    return any(d in low for d in _DAILY_QUOTA)


def backoff_s(failures: int, steps: Sequence[float] = BACKOFF_S) -> float:
    """The wait after the `failures`-th failure in a row (0: the first)."""
    return steps[min(max(0, failures), len(steps) - 1)]


def pause_delay(exc: BaseException, failures: int = 0, jitter: float | None = None) -> float | None:
    """Seconds to pause the task before it asks the model again, or None when
    waiting will not help (no credits, a refused key, a daily quota, a bad
    request, or a service that asked for longer than PAUSE_RETRY_MAX_S).
    Never earlier than the service's own Retry-After; up to 20% later, so
    many clients do not come back in the same instant."""
    if model_problem(exc) in ("credits", "key"):
        return None
    for e in _chain(exc):
        status = _status(e)
        if status in BLIP_STATUS or status in _PAUSE_STATUS or _network(e):
            retry = getattr(e, "retry_after", None)
            if retry is None and daily_quota(str(e)):
                return None
            if retry is not None and retry > PAUSE_RETRY_MAX_S:
                return None
            wait = max(backoff_s(failures), retry or 0.0)
            return wait * (1 + 0.2 * (random.random() if jitter is None else jitter))
    return None


def next_step(exc: BaseException) -> str | None:
    """What the user can do about a failed model call, in one sentence."""
    for e in _chain(exc):
        status = _status(e)
        if status in (401, 403):
            return "Re-enter the key in Settings > Models (or check the key variable for the command line)."
        if status == 429:
            return "Wait a minute or pick another model."
        if status in BLIP_STATUS:
            return "Try again in a minute or pick another model."
        if _network(e):
            return "Check your connection or proxy, then try again."
    return None


_CREDITS = re.compile(r"credit|quota|insufficient|billing|balance|payment required|exceeded your", re.I)

# The plain sentence the app shows for each model problem (V3 spec › Model
# problems). `{service}` is the service's own name.
MODEL_PROBLEMS = {
    "credits": "Your {service} credits ran out.",
    "busy": "The model is busy right now.",
    "down": "The model's service is having trouble.",
    "key": "Your {service} key was refused.",
    "slow": "The model is slow today.",
}


def model_problem(exc: BaseException) -> str | None:
    """credits (HTTP 402, or credits or quota wording), busy (429), down
    (5xx, 529), key (401, 403), or None for anything else."""
    for e in _chain(exc):
        status = _status(e)
        text = str(e)
        retry = getattr(e, "retry_after", None)
        if status == 429 and retry is not None and retry <= PAUSE_RETRY_MAX_S:
            return "busy"  # "quota exceeded, retry in 34 s" is a per-minute limit, not spent credits
        if status == 402 or (status in (400, 403, 429) and _CREDITS.search(text)):
            return "credits"
        if status in (401, 403):
            return "key"
        if status == 429:
            return "busy"
        if status is not None and (500 <= status <= 599):
            return "down"
    return None


def unreadable_reply(exc: BaseException) -> bool:
    """The model server ended the stream because it could not parse the
    model's own reply (public #1060): Ollama runs its Qwen tool-call parser
    over every reply, even with no tools sent, and a line that looks like
    `<tool_call>` XML ends the stream with an error event such as "XML syntax
    error on line 3: unexpected EOF" ("qwen tool call parsing failed" in its
    log). The request itself was fine, so planning the turn once more can
    work. Any other provider error is not this."""
    if not isinstance(exc, ProviderError):
        return False
    text = str(exc).lower()
    return "xml syntax error" in text or "tool call parsing failed" in text


@dataclass
class StreamTiming:
    """Wall-clock marks (time.monotonic seconds) for one streamed request."""

    request_start: float = field(default_factory=time.monotonic)
    headers_at: float | None = None  # response headers received (transport done)
    first_token_at: float | None = None  # first non-empty text delta
    done_at: float | None = None
    input_tokens: int | None = None
    output_tokens: int | None = None
    # Dollars the service reported for this request (OpenRouter's usage.cost).
    cost_usd: float | None = None
    # Counted in the task's spend already (mark_done may run twice).
    counted: bool = False
    # The reply stopped at the output token limit (max_tokens): its last
    # line may be cut in the middle, so the loop does not run it.
    truncated: bool = False

    def mark_headers(self) -> None:
        if self.headers_at is None:
            self.headers_at = time.monotonic()

    def mark_token(self) -> None:
        if self.first_token_at is None:
            self.first_token_at = time.monotonic()

    def mark_done(self) -> None:
        self.done_at = time.monotonic()
        # The running task's spend (freefall/spend.py); nothing outside a task.
        if not self.counted:
            self.counted = True
            from .. import spend

            spend.record(self)


@runtime_checkable
class Provider(Protocol):
    name: str  # "openai:gpt-6.1-terra"
    supports_images: bool
    supports_audio_in: bool

    def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        """Yield text deltas. Implemented as `async def ... yield`."""
        ...
