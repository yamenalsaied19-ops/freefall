"""The opencode CLI as a local provider: no API key, no cost.

`opencode:` runs the OpenCode CLI the user already installed, with
`opencode run --format json <prompt>`. The CLI plans on its own (it can
act on the screen), so Freefall receives the reply as text. No key, no
cost: the CLI's own model runs it. A clear error when the CLI is missing.
"""

from __future__ import annotations

import asyncio
import json
import os
import shutil
from typing import Any, AsyncIterator, Sequence

from .base import Frame, Message, ProviderError, StreamTiming, ToolSpec

INSTALL_HINT = (
    "Freefall could not find the opencode CLI. Install it (see https://opencode.ai), "
    "or set opencode_bin / FREEFALL_OPENCODE_BIN to its absolute path."
)


def find_opencode() -> str | None:
    """Absolute path to the opencode CLI, or None. An explicit
    FREEFALL_OPENCODE_BIN must be absolute; otherwise PATH is used."""
    explicit = os.environ.get("FREEFALL_OPENCODE_BIN", "").strip()
    if explicit:
        return explicit if os.path.isabs(explicit) else None
    return shutil.which("opencode")


def reply_text(data: Any) -> str:
    """Pull the reply text out of what `opencode run --format json` printed."""
    if data is None:
        return ""
    if isinstance(data, str):
        return data
    if isinstance(data, dict):
        for key in ("output", "message", "text", "response", "result", "content"):
            if key in data:
                return reply_text(data[key])
        for value in data.values():
            if isinstance(value, (str, dict, list)):
                return reply_text(value)
        return ""
    if isinstance(data, list):
        return "\n".join(part for part in (reply_text(item) for item in data) if part)
    return ""


# Windows caps a whole command line near 32,767 characters; the prompt is
# one argument, so a longer one could never start.
MAX_PROMPT_CHARS = 30_000


def cli_error(raw: str) -> ProviderError | None:
    """An error the CLI printed as JSON lines (`{"type":"error","error":...}`),
    e.g. the free tier's account-wide limit, as a ProviderError the brain
    understands (429 with its retry time), else None."""
    for line in (raw or "").splitlines():
        try:
            data = json.loads(line)
        except ValueError:
            continue
        if not isinstance(data, dict) or data.get("type") != "error":
            continue
        err = data.get("error")
        text = json.dumps(err)[:400] if not isinstance(err, str) else err[:400]
        retry_ms = None
        if isinstance(err, dict):
            retry_ms = err.get("retryAfterMs") or (err.get("data") or {}).get("retryAfterMs")
        limited = "limit" in text.lower() or "429" in text or retry_ms is not None
        exc = ProviderError(
            f"HTTP {429 if limited else 502} from opencode: {text}",
            status=429 if limited else 502,
            retry_after=(float(retry_ms) / 1000.0) if isinstance(retry_ms, (int, float)) else None,
        )
        return exc
    return None


def parse_reply(raw: str) -> Any:
    """The JSON the CLI printed, or the raw text when it was not JSON."""
    try:
        return json.loads(raw)
    except ValueError:
        pass
    # `--format json` prints one JSON event per line: keep the text events.
    events = []
    for line in raw.splitlines():
        try:
            data = json.loads(line)
        except ValueError:
            continue
        if isinstance(data, dict) and data.get("type") in (None, "text", "message", "result", "output"):
            events.append(data.get("part", data))
    return events or raw


class OpenCodeProvider:
    supports_images = False
    supports_audio_in = False

    def __init__(self, model: str = "", bin: str | None = None):
        if bin is None:
            bin = find_opencode()
        if not bin:
            raise ProviderError(INSTALL_HINT)
        self.bin = bin
        self.model = model
        self.name = f"opencode:{model}" if model else "opencode"
        self.timing = StreamTiming()

    @staticmethod
    def prompt(messages: Sequence[Message]) -> str:
        return "\n\n".join(m.content for m in messages if m.content)

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        self.timing = StreamTiming()
        self.timing.cost_usd = 0.0  # the CLI's own model, no key, no cost
        prompt = self.prompt(messages)
        if len(prompt) > MAX_PROMPT_CHARS:
            raise ProviderError(
                f"the request is too long for the opencode CLI ({len(prompt)} characters; Windows allows about "
                f"{MAX_PROMPT_CHARS}). Use another model for this task."
            )
        argv = [self.bin, "run", "--format", "json", prompt]
        try:
            proc = await asyncio.create_subprocess_exec(
                *argv,
                stdin=asyncio.subprocess.DEVNULL,
                stdout=asyncio.subprocess.PIPE,
                stderr=asyncio.subprocess.PIPE,
            )
        except OSError as exc:
            raise ProviderError(f"could not start the opencode CLI ({exc})") from exc
        out, err = await proc.communicate()
        raw = (out or b"").decode("utf-8", "replace").strip()
        if (problem := cli_error(raw)) is not None:
            raise problem  # e.g. the free tier's 429: never a stuck "Thinking"
        text = reply_text(parse_reply(raw))
        if proc.returncode != 0 and not text:
            message = (err or b"").decode("utf-8", "replace").strip()
            raise ProviderError(f"the opencode CLI failed: {message or 'no output'}")
        self.timing.mark_headers()
        if text:
            self.timing.mark_token()
            yield text
        self.timing.mark_done()


def create(model: str, config: Any) -> OpenCodeProvider:
    """`opencode` or `opencode:<model>`: the CLI's own model is used."""
    bin = getattr(config, "opencode_bin", "") or find_opencode()
    return OpenCodeProvider(model, bin or None)
