"""Is each stored key accepted, and does each model still exist? Asked once
when the app starts, so a broken backup shows then and not in the middle of
a task (OpenRouter answered "401 Missing Authentication header" for days,
seen only in the engine log).

One small GET per service, to its own address, with its own key: no prompt,
no screen, nothing billed. Never a key in the result.
"""

from __future__ import annotations

import asyncio
from typing import Any

from .. import engine_log
from ..config import split_spec
from ..redact import error_text

TIMEOUT_S = 8.0
SERVICES = {
    "gemini": "Google Gemini",
    "openrouter": "OpenRouter",
    "groq": "Groq",
    "openai": "OpenAI",
    "anthropic": "Anthropic",
    "deepseek": "DeepSeek",
}


def _request(vendor: str, model: str, key: str, base: str) -> tuple[str, dict[str, str]]:
    if vendor == "gemini":
        return f"{base}/models/{model.removeprefix('models/')}", {"x-goog-api-key": key}
    if vendor == "anthropic":
        return f"{base}/models", {"x-api-key": key, "anthropic-version": "2023-06-01"}
    # OpenRouter's model list is public: only /key says whether the key works.
    return f"{base}/key" if vendor == "openrouter" else f"{base}/models", {"authorization": f"Bearer {key}"}


def specs_to_check(provider: str) -> list[str]:
    """The models behind `provider`: every member of the free pool, else itself."""
    vendor, rest = split_spec(provider)
    if vendor != "pool":
        return [provider]
    from .pool import members_from_env

    named = [m.strip() for m in rest.split(",") if m.strip() and m.strip() != "auto"]
    return named or members_from_env()


async def check_one(spec: str, config: Any) -> dict | None:
    """{"model", "service", "state"}: ok, refused (the key), no_model,
    limited (no credits or quota now) or unreachable. None for a service
    with no key to check."""
    import httpx

    from ._http import client

    vendor, model = split_spec(spec)
    if vendor not in SERVICES:
        return None
    out = {"model": spec, "service": SERVICES[vendor]}
    key = config.api_key(vendor)
    if not key:
        return {**out, "state": "refused", "status": None}
    status = None
    try:
        base = config.base_url(vendor)
        url, headers = _request(vendor, model, key, base)
        status = (await client(base).get(url, headers=headers, timeout=TIMEOUT_S)).status_code
        if status in (400, 401, 403):  # Gemini answers 400 to a malformed key
            state = "refused"
        elif status == 404:
            state = "no_model" if vendor == "gemini" else "ok"
        elif status in (402, 429):
            state = "limited"
        else:
            state = "ok" if status < 400 else "unreachable"
    except (httpx.HTTPError, ValueError, OSError) as exc:
        engine_log.write("keys", spec, error=error_text(exc, limit=160))
        state = "unreachable"
    return {**out, "state": state, "status": status}


async def check(provider: str, config: Any) -> list[dict]:
    found = await asyncio.gather(*(check_one(s, config) for s in specs_to_check(provider)))
    results = [r for r in found if r is not None]
    for r in results:
        engine_log.write("keys", r["model"], state=r["state"], status=r["status"])
    return results
