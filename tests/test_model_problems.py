"""Model problems in plain words (V3 spec › Model problems): the brain names
the failure, the app shows one sentence and one action."""

import asyncio
import json

import pytest

from freefall.brain import loop
from freefall.providers.base import ProviderError, model_problem
from freefall.providers.fake import FakeProvider
from freefall.server.session import service_name
from brain_host import as_brain_host
from test_server import ack, client, send


@pytest.mark.parametrize(
    "status,body,kind",
    [
        (402, "Payment Required", "credits"),
        (403, "This request requires more credits", "credits"),
        (429, "Key limit exceeded: quota", "credits"),
        (429, "Too many requests", "busy"),
        (503, "upstream overloaded", "down"),
        (529, "overloaded", "down"),
        (401, "No auth credentials found", "key"),
        (403, "Forbidden", "key"),
        (400, "bad request", None),
    ],
)
def test_model_problem_kinds(status, body, kind):
    assert model_problem(ProviderError(f"HTTP {status}: {body}", status=status)) == kind


def test_service_names():
    assert service_name("openrouter:anthropic/claude-haiku-5.5") == "OpenRouter"
    assert service_name("gemini:gemini-3.1-flash-lite") == "Google Gemini"
    assert service_name("") == "model service"


def _planner(monkeypatch, provider):
    provider.name = "openrouter:anthropic/claude-haiku-5.5"  # as the real adapter names itself
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: provider)
    monkeypatch.setenv("OPENROUTER_API_KEY", "test-key")


async def _until_end(ws, events):
    async with asyncio.timeout(30):
        while True:
            e = json.loads(await ws.recv())
            events.append(e)
            if e["type"] == "computer.commands":
                for c in e["data"]["cmds"]:
                    await ack(ws, c)
            if e["type"] == "task.updated" and e["data"]["state"] in ("done", "stopped"):
                return e["data"]


def test_out_of_credits_is_one_plain_sentence(monkeypatch):
    as_brain_host(monkeypatch, "windows")

    class Broke(FakeProvider):
        async def stream(self, messages, *a, **kw):
            raise ProviderError("HTTP 402 from openrouter.ai: insufficient credits", status=402)
            yield ""  # pragma: no cover

    _planner(monkeypatch, Broke())
    events = []

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["progress"]) as (ws, s):
            s.cfg.provider = "openrouter:anthropic/claude-haiku-5.5"
            await send(ws, "input.text.append", text="write a note to Sara")
            await _until_end(ws, events)

    asyncio.run(run())
    err = next(e["data"] for e in events if e["type"] == "error")
    assert err == {"code": "model_credits", "message": "Your OpenRouter credits ran out."}


def test_a_slow_first_token_is_reported_and_the_task_goes_on(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    monkeypatch.setattr(loop, "SLOW_MODEL_S", 0.3)

    class Slow(FakeProvider):
        async def stream(self, messages, *a, **kw):
            await asyncio.sleep(0.8)
            yield 'done "ok"\n'

    _planner(monkeypatch, Slow())
    events = []

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["progress"]) as (ws, s):
            s.cfg.provider = "openrouter:anthropic/claude-haiku-5.5"
            await send(ws, "input.text.append", text="write a note to Sara")
            await _until_end(ws, events)

    asyncio.run(run())
    slow = [e["data"] for e in events if e["type"] == "model.slow"]
    assert slow == [{"model": "openrouter:anthropic/claude-haiku-5.5", "waited_s": 0.3}]
