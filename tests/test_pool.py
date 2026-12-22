"""The free pool and the OpenCode CLI's errors (G0)."""

import asyncio
import os
import time

import pytest

from freefall import engine_log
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
    assert pool.rest_for(err(429, "slow down"), "groq", 0.0) == 2.0
    assert pool.rest_for(err(400, "bad"), "groq", 0.0) is None
    assert pool.rest_for(err(404, "model not found"), "groq", 0.0) == pool.REST_MAX_S, "a retired model is skipped"


def test_members_come_from_the_stored_free_keys():
    env = {"GEMINI_API_KEY": "k", "GROQ_API_KEY": "g"}
    assert pool.members_from_env(env) == [
        "gemini:gemini-3.5-flash-lite",
        "gemini:gemini-3.5-flash",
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


class Slow(Member):
    """Says nothing for `wait` seconds, then answers."""

    def __init__(self, name, wait):
        super().__init__(name)
        self.wait, self.closed = wait, False

    async def stream(self, messages, *, images=(), tools=(), max_tokens=800):
        self.calls += 1
        try:
            await asyncio.sleep(self.wait)
            yield f'done "{self.name}"'
        finally:
            self.closed = True


def test_flash_lite_is_first_then_flash():
    env = {"GEMINI_API_KEY": "k"}
    assert pool.members_from_env(env)[:2] == ["gemini:gemini-3.5-flash-lite", "gemini:gemini-3.5-flash"]
    assert pool.FIRST_REPLY_S == 12.0


def test_a_member_with_no_first_reply_in_time_rests_and_the_next_answers():
    clock = [1000.0]
    slow, fast = Slow("slow", wait=30), Member("fast")
    p = pool.PoolProvider(
        [("gemini:slow", slow), ("gemini:fast", fast)], clock=lambda: clock[0], resting={}, first_reply_s=0.2
    )
    t = time.monotonic()
    assert run(p) == ['done "fast"']
    assert time.monotonic() - t < 5, "the slow member was given up on, not waited for"
    assert slow.closed, "its request was closed"
    assert p.resting["gemini:slow"] == 1000.0 + pool.REST_SLOW_S[0]
    run(p)
    assert slow.calls == 1, "a slow member rests like a busy one"


def test_a_member_that_answers_in_time_streams_its_whole_reply():
    class Chunks(Member):
        async def stream(self, messages, *, images=(), tools=(), max_tokens=800):
            for piece in ("done ", '"a', '"'):
                await asyncio.sleep(0.05)  # later pieces may take longer than the limit in total
                yield piece

    p = pool.PoolProvider([("gemini:a", Chunks("a"))], resting={}, first_reply_s=0.12)
    assert "".join(run(p)) == 'done "a"'


def test_every_member_too_slow_is_the_clear_busy_error():
    p = pool.PoolProvider([("gemini:a", Slow("a", 30)), ("gemini:b", Slow("b", 30))], resting={}, first_reply_s=0.1)
    with pytest.raises(ProviderError) as e:
        run(p)
    assert e.value.status == 429 and "every free model is resting" in str(e.value)


def test_the_engine_log_names_each_attempt_and_never_a_key(monkeypatch, tmp_path):
    monkeypatch.setenv(engine_log.LOG_DIR_ENV, str(tmp_path))
    secret = "sk-or-v1-" + "a1b2c3d4" * 8
    monkeypatch.setenv("OPENROUTER_API_KEY", secret)
    leaky = err(401, f"bad key {secret}")
    p = pool.PoolProvider(
        [("gemini:slow", Slow("slow", 30)), ("openrouter:x", Member("x", leaky)), ("gemini:ok", Member("ok"))],
        resting={},
        first_reply_s=0.1,
    )
    assert run(p) == ['done "ok"']
    (log,) = list(tmp_path.glob("engine-*.log"))
    text = log.read_text(encoding="utf-8")
    assert "[pool] gemini:slow result=no_first_reply" in text and "rests_s=15.0" in text
    assert "[pool] openrouter:x result=key status=401" in text and "rests_s=3600.0" in text
    assert "[pool] gemini:ok result=answering" in text and "[pool] gemini:ok result=ok" in text
    assert secret not in text and "a1b2c3d4a1b2" not in text


def test_the_engine_log_goes_to_the_app_logs_folder_by_default(monkeypatch):
    monkeypatch.delenv(engine_log.LOG_DIR_ENV)
    if os.name == "nt":
        monkeypatch.setenv("LOCALAPPDATA", r"C:\Users\X\AppData\Local")
        assert str(engine_log.log_dir()) == r"C:\Users\X\AppData\Local\Freefall\logs"
    assert engine_log.log_path(0).name.startswith("engine-") and engine_log.log_path(0).suffix == ".log"


def test_one_failure_rests_seconds_and_repeats_rest_longer():
    clock = [1000.0]
    a, b = Member("a", err(503, "overloaded")), Member("b")
    p = pool.PoolProvider([("gemini:a", a), ("x:b", b)], clock=lambda: clock[0], resting={})
    rests = []
    for _ in range(4):
        run(p)
        rests.append(p.resting["gemini:a"] - clock[0])
        clock[0] = p.resting["gemini:a"]
    assert rests == [2, 5, 15, 30], "not 120 s after one 503"
    a.fail = None
    run(p)
    a.fail = err(503)
    run(p)
    assert p.resting["gemini:a"] - clock[0] == 2, "an answer clears the count"


def test_a_network_failure_moves_to_the_next_member():
    import httpx

    p = pool.PoolProvider([("gemini:a", Member("a", httpx.ConnectError("refused"))), ("x:b", Member("b"))], resting={})
    assert run(p) == ['done "b"'] and "gemini:a" in p.resting


def test_when_all_rest_the_error_says_when_and_a_short_wait_beats_acting_blind():
    text = Member("groq", images=False)
    clock = [1000.0]
    p = pool.PoolProvider(
        [("gemini:a", Member("a", err(429, "slow down", retry=40))), ("groq:b", text)],
        clock=lambda: clock[0],
        resting={"other": 0.0},
    )
    with pytest.raises(ProviderError) as e:
        run(p, images=["frame"])
    assert e.value.retry_after == 40 and "about 40 s" in str(e.value)
    assert text.calls == 0, "no turn on a screenshot is planned by a model that cannot see it"


def test_the_key_check_names_a_refused_backup_and_never_the_key(monkeypatch, tmp_path):
    import json

    import httpx

    from freefall.config import Config
    from freefall.providers import _http, keycheck

    monkeypatch.setenv(engine_log.LOG_DIR_ENV, str(tmp_path))
    monkeypatch.setenv("GEMINI_API_KEY", "gemini-secret-value")
    monkeypatch.setenv("OPENROUTER_API_KEY", "openrouter-secret-value")
    monkeypatch.delenv("GROQ_API_KEY", raising=False)
    monkeypatch.delenv("FREEFALL_POOL", raising=False)

    def answer(request):
        if request.url.host == "openrouter.ai":
            assert request.url.path == "/api/v1/key"
            return httpx.Response(401)
        return httpx.Response(404 if request.url.path.endswith("flash") else 200)

    async def go():
        c = httpx.AsyncClient(transport=httpx.MockTransport(answer))
        monkeypatch.setattr(_http, "client", lambda base: c)
        return await keycheck.check("pool:auto", Config())

    found = asyncio.run(go())
    states = [r["state"] for r in found]
    assert states == ["ok", "no_model", "refused"]
    logged = "".join(f.read_text(encoding="utf-8") for f in tmp_path.glob("engine-*.log"))
    assert "secret" not in json.dumps(found) + logged and "state=refused" in logged
