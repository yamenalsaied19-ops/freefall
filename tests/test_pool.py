"""The free pool and the OpenCode CLI's errors (G0)."""

import asyncio

import pytest

from freefall.providers import opencode, pool
from freefall.providers.base import ProviderError


class Member:
    def __init__(self, name, fail=None, images=True):
        self.name, self.fail, self.supports_images, self.calls = name, fail, images, 0
        self.seen_images = None

    async def stream(self, messages, *, images=(), tools=(), max_tokens=800):
        self.calls += 1
        self.seen_images = list(images)
        if self.fail:
            raise self.fail
        yield f'done "{self.name}"'


def err(status, text="", retry=None):
    return ProviderError(f"HTTP {status}: {text}", status=status, retry_after=retry)


def run(p, images=()):
    async def go():
        return [t async for t in p.stream([], images=images)]

    return asyncio.run(go())


def test_a_resting_member_hands_the_turn_to_the_next():
    clock = [1000.0]
    a, b = Member("a", err(429, "Resource exhausted", retry=30)), Member("b")
    p = pool.PoolProvider([("gemini:a", a), ("openrouter:b", b)], clock=lambda: clock[0], resting={})
    assert run(p) == ['done "b"']
    assert p.resting["gemini:a"] == 1030.0 and p.name == "pool:openrouter:b"
    run(p)
    assert a.calls == 1, "a resting member is not asked again"
    clock[0] = 1031.0
    a.fail = None
    assert run(p) == ['done "a"'], "awake again after the wait"


def test_text_only_members_wait_while_a_screenshot_is_attached():
    text, seeing = Member("groq", images=False), Member("gemini")
    p = pool.PoolProvider([("groq:x", text), ("gemini:y", seeing)], resting={})
    assert run(p, images=["frame"]) == ['done "gemini"'] and text.calls == 0
    seeing.fail = err(429, "quota")
    assert run(p, images=["frame"]) == ['done "groq"'], "with nobody else awake it still answers"
    assert text.seen_images == [], "and never gets the image"


def test_every_member_resting_is_one_clear_busy_error():
    p = pool.PoolProvider([("gemini:a", Member("a", err(429, "per day")))], resting={})
    with pytest.raises(ProviderError) as e:
        run(p)
    assert e.value.status == 429 and "every free model is resting" in str(e.value)


def test_a_bad_request_is_not_hidden_by_the_pool():
    p = pool.PoolProvider([("gemini:a", Member("a", err(400, "bad image"))), ("x:b", Member("b"))], resting={})
    with pytest.raises(ProviderError):
        run(p)


def test_daily_quotas_rest_until_the_reset():
    assert pool.rest_for(err(429, "GenerateRequestsPerDayPerProjectPerModel"), "gemini", 0.0) > 3600
    assert pool.rest_for(err(429, "slow down"), "groq", 0.0) == pool.REST_BUSY_S
    assert pool.rest_for(err(400, "bad"), "groq", 0.0) is None
    assert pool.rest_for(err(404, "model not found"), "groq", 0.0) == pool.REST_MAX_S, "a retired model is skipped"


def test_members_come_from_the_stored_free_keys():
    env = {"GEMINI_API_KEY": "k", "GROQ_API_KEY": "g"}
    assert pool.members_from_env(env) == [
        "gemini:gemini-3.5-flash",
        "gemini:gemini-3.5-flash-lite",
        "groq:openai/gpt-oss-120b",
    ]
    assert pool.members_from_env({"FREEFALL_POOL": "groq:a, gemini:b"}) == ["groq:a", "gemini:b"]


def test_opencode_errors_are_429_with_their_wait_not_a_stuck_thinking():
    raw = (
        '{"type":"step_start"}\n{"type":"error","error":{"name":"provider.free-limit","data":{"retryAfterMs":3841000}}}'
    )
    e = opencode.cli_error(raw)
    assert e is not None and e.status == 429 and e.retry_after == 3841.0
    assert opencode.cli_error('{"type":"text","part":{"text":"hi"}}') is None
    lines = '{"type":"step_start"}\n{"type":"text","part":{"text":"done \\"ok\\""}}'
    assert opencode.reply_text(opencode.parse_reply(lines)) == 'done "ok"'
