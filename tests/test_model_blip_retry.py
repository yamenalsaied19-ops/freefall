"""A model that is out pauses the task; it never ends it on a short outage.

A 429, 5xx, timeout or dropped stream used to end the task after one retry.
The brain now waits (2, 5, 15, 30, 60 s, or the server's Retry-After), and
goes on when the model answers. A turn of which a line already went out is
never planned again: the next turn starts from the new screen.
Offline: a fake provider, a recording input backend, no model or real input.
"""

import asyncio

import httpx
import pytest

from freefall.brain import loop

from freefall.decide.fake import FakeDecider
from freefall.providers import _http
from freefall.providers.base import ProviderError, model_problem, next_step, parse_retry_after, pause_delay
from test_brain import _clicks, _live
from test_unreadable_reply_retry import Planner, turn_of


@pytest.fixture(autouse=True)
def no_jitter(monkeypatch):
    monkeypatch.setattr("freefall.providers.base.random.random", lambda: 0.0)


REQ = httpx.Request("POST", "https://api.example.com/v1/chat")


def run(*replies, max_turns=4, stop_during_wait=False):
    brain, _, backend, _ = _live(
        "", decider=FakeDecider({"risk": 0, "step_done": 0.99}), max_turns=max_turns, early_done_threshold=None
    )
    brain.provider = Planner(*replies)
    waits: list[float] = []

    async def no_wait(s):
        waits.append(s)
        if stop_during_wait:
            brain.killswitch.trigger("user")

    brain._blip_sleep = no_wait
    result = asyncio.run(brain.run("open the report"))
    return result, brain.provider, backend, waits


@pytest.mark.parametrize(
    "exc",
    [
        ProviderError("HTTP 503 from api.example.com: overloaded", status=503),
        ProviderError("HTTP 429 from api.example.com: rate limited", status=429),
        ProviderError("HTTP 502 from api.example.com: bad gateway"),  # an adapter that sets no status
        httpx.ReadTimeout("timed out", request=REQ),
        httpx.ConnectError("refused", request=REQ),
        httpx.RemoteProtocolError("peer closed connection without sending complete message body", request=REQ),
    ],
)
def test_a_blip_before_any_line_is_planned_once_more(exc):
    result, provider, backend, waits = run(exc, "click 100 200\n", max_turns=1)
    assert len(provider.calls) == 2
    assert _clicks(backend) == 1
    assert result.status != "error", result.error
    assert turn_of(provider.calls[0]) == turn_of(provider.calls[1]) == "Turn 1 of 1"
    assert waits == [2.0]


def test_the_wait_grows_and_never_beats_retry_after():
    busy = ProviderError("HTTP 429 from x", status=429)
    assert [pause_delay(busy, n) for n in range(7)] == [2, 5, 15, 30, 60, 60, 60]
    assert pause_delay(busy, 1, jitter=1.0) == 6, "up to 20% later, never earlier"
    assert pause_delay(ProviderError("HTTP 429 from x", status=429, retry_after=120)) == 120
    _, _, _, waits = run(ProviderError("HTTP 503 from x", status=503, retry_after=7), "click 1 1\n", max_turns=1)
    assert waits == [7]
    assert parse_retry_after("7") == 7 and parse_retry_after(" 1.5 ") == 1.5
    assert parse_retry_after("Wed, 21 Oct 2026 07:28:00 GMT") is None and parse_retry_after("-1") is None
    assert parse_retry_after(None) is None


def test_waiting_is_only_for_outages_that_end_soon():
    assert pause_delay(ProviderError("HTTP 429 from x", status=429, retry_after=3600)) is None
    assert pause_delay(ProviderError("HTTP 429 from x: limit reached (per day)", status=429)) is None
    assert pause_delay(ProviderError("HTTP 402 from x: no credits", status=402)) is None
    quota = "HTTP 429 from x: You exceeded your current quota"
    assert model_problem(ProviderError(quota, status=429)) == "credits"
    minute = ProviderError(quota, status=429, retry_after=34)
    assert model_problem(minute) == "busy" and pause_delay(minute) == 34, "a per-minute limit is not spent credits"


def test_a_ninety_second_outage_does_not_end_the_task():
    down = ProviderError("HTTP 503 from x: overloaded", status=503)
    result, provider, backend, waits = run(*[down] * 5, "click 100 200\n", max_turns=1)
    assert waits == [2, 5, 15, 30, 60] and sum(waits) > 90
    assert result.status != "error" and _clicks(backend) == 1 and len(provider.calls) == 6


def test_an_outage_past_the_limit_ends_with_a_next_step(monkeypatch):
    monkeypatch.setattr(loop, "MODEL_PAUSE_MAX_S", 10)
    busy = ProviderError("HTTP 429 from api.example.com: rate limited", status=429)
    result, provider, backend, waits = run(busy, busy, busy, 'click 1 1\ndone "never"\n')
    assert waits == [2, 5] and len(provider.calls) == 3 and _clicks(backend) == 0
    assert result.status == "error" and result.error.startswith("Wait a minute or pick another model.")
    assert "after 2 retries" in result.error and "HTTP 429" in result.error


@pytest.mark.parametrize(
    "exc",
    [
        ProviderError("HTTP 401 from api.example.com: invalid key", status=401),
        ProviderError("HTTP 400 from api.example.com: bad request", status=400),
        ProviderError("HTTP 404 from api.example.com: model not found", status=404),
        ProviderError("the planner returned no text"),
    ],
)
def test_other_failures_are_not_retried(exc):
    result, provider, _, waits = run(exc, 'done "never"\n')
    assert len(provider.calls) == 1 and waits == []
    assert result.status == "error"


def test_a_refused_key_says_where_to_fix_it():
    result, *_ = run(ProviderError("HTTP 401 from api.example.com: invalid key", status=401))
    assert result.error.startswith("Re-enter the key in Settings > Models")
    assert "after 1 retry" not in result.error


def test_a_reply_that_breaks_off_is_never_planned_again_but_the_task_goes_on():
    result, provider, backend, waits = run(
        ["click 100 200\n", ProviderError("HTTP 503 from x", status=503)], "click 300 400\n", max_turns=2
    )
    assert [turn_of(c) for c in provider.calls] == ["Turn 1 of 2", "Turn 2 of 2"], "the next turn, not the same one"
    assert "Your last reply broke off part way" in provider.calls[1]["messages"][1].content
    assert waits == [2.0] and result.status != "error"


def test_a_stop_during_the_wait_ends_the_task_without_planning_again():
    result, provider, backend, waits = run(
        ProviderError("HTTP 503 from x", status=503), "click 1 1\n", stop_during_wait=True
    )
    assert waits == [2.0]
    assert len(provider.calls) == 1
    assert _clicks(backend) == 0
    assert result.status == "stopped"


def test_once_per_turn_a_later_turn_may_retry_too():
    blip = ProviderError("HTTP 503 from x", status=503)
    result, provider, backend, waits = run(blip, "click 100 200\n", blip, "click 300 400\n", max_turns=2)
    assert [turn_of(c) for c in provider.calls] == ["Turn 1 of 2", "Turn 1 of 2", "Turn 2 of 2", "Turn 2 of 2"]
    assert _clicks(backend) == 2 and waits == [2.0, 2.0]
    assert result.status != "error", result.error


def test_next_steps_by_cause():
    assert next_step(ProviderError("x", status=403)).startswith("Re-enter the key")
    assert next_step(ProviderError("x", status=429)) == "Wait a minute or pick another model."
    assert next_step(ProviderError("HTTP 500 from x: boom")) == "Try again in a minute or pick another model."
    assert next_step(httpx.ConnectTimeout("slow", request=REQ)) == "Check your connection or proxy, then try again."
    wrapped = ProviderError("stream failed")
    wrapped.__cause__ = httpx.ReadError("reset", request=REQ)
    assert next_step(wrapped).startswith("Check your connection") and pause_delay(wrapped) == 2.0
    assert next_step(ProviderError("HTTP 400 from x", status=400)) is None
    assert next_step(ValueError("x")) is None


def test_http_errors_carry_the_status_and_retry_after():
    def handler(request):
        return httpx.Response(503, headers={"retry-after": "2"}, json={"error": {"message": "overloaded"}})

    async def go():
        _http._clients.clear()
        loop = asyncio.get_running_loop()
        c = httpx.AsyncClient(transport=httpx.MockTransport(handler))
        _http._clients["https://api.example.com"] = (loop, c)
        try:
            with pytest.raises(ProviderError) as streamed:
                async for _ in _http.sse_json("https://api.example.com/v1/chat", headers={}, payload={}):
                    pass
            with pytest.raises(ProviderError) as posted:
                await _http.post_json("https://api.example.com/v1/chat", headers={}, payload={})
        finally:
            await c.aclose()
            _http._clients.clear()
        return streamed.value, posted.value

    streamed, posted = asyncio.run(go())
    for e in (streamed, posted):
        assert e.status == 503 and e.retry_after == 2
        assert "HTTP 503" in str(e) and "overloaded" in str(e)


def test_the_turn_planned_again_still_gets_the_feedback_of_the_turn_before():
    """The failed call took the previous turn's feedback with it; the retry gets it back."""
    result, provider, _, waits = run(
        "frobnicate 1 2\n", ProviderError("HTTP 503 from x", status=503), 'done "ok"\n', max_turns=3
    )
    assert len(provider.calls) == 3 and waits == [2.0]
    failed, retried = (c["messages"][1].content for c in provider.calls[1:])
    said = "Your last reply had no valid command lines"
    assert said in failed, "turn 2 is told what went wrong in turn 1"
    assert said in retried, "and so is the same turn planned again"
    assert turn_of(provider.calls[1]) == turn_of(provider.calls[2])


def test_geminis_wait_is_read_from_the_body():
    def reply(body):
        return httpx.Response(429, content=body.encode(), request=REQ)

    short = '{"error":{"message":"quota exceeded","details":[{"retryDelay": "34s"}]}}'
    e = _http._http_error(reply(short), "h", short.encode())
    assert e.retry_after == 34 and pause_delay(e) == 34
    day = '{"error":{"message":"quota","details":[{"quotaId":"RequestsPerDayPerModel"},{"retryDelay":"3s"}]}}'
    e = _http._http_error(reply(day), "h", day.encode())
    assert e.retry_after is None and pause_delay(e) is None, "the day's quota is gone, whatever retryDelay says"


def test_a_stop_ends_the_real_pause_at_once():
    async def go():
        brain, *_ = _live("")
        loop_ = asyncio.get_running_loop()
        loop_.call_later(0.1, brain.killswitch.trigger, "user")
        t = loop_.time()
        await brain._pause_sleep(30)
        return loop_.time() - t

    assert asyncio.run(go()) < 2


def test_a_pause_moves_the_deadline_and_asks_for_a_new_look():
    async def go():
        brain, *_ = _live("")
        moved, told = [], []
        brain.extend_deadline = moved.append

        async def waiting(active, wait_s, reason, lost_s=0.0):
            told.append((active, reason))

        brain._model_waiting = waiting
        lost = await brain._pause_for_model(ProviderError("HTTP 503 from x", status=503), 1.1, 1, 4.0)
        return brain, moved, told, lost

    brain, moved, told, lost = asyncio.run(go())
    assert moved == [4.0 + 1.1 + 5.0] and lost >= 5.0
    assert told == [(True, "down"), (False, "down")]
    assert "the screen may have changed" in brain.feedback[-1]
