"""The goal and evidence contract (evidence.py), from the Gate B report:
"سوي اعلان كامل متكامل عنك" got "سأكتب الإعلان الآن." and Done at step 1,
with nothing written. A promise is never done; the outcome the user sees
comes from evidence only.

No TCP, model or OS input: real WebSocket frames against a fake planner.
"""

import asyncio

import pytest

from freefall import evidence
from freefall.evidence import (
    ANSWERED,
    COULDNT_FINISH,
    DONE_VERIFIED,
    NEEDS_YOU,
    NOT_CONFIRMED,
    SENT_UNCONFIRMED,
    is_claim,
    is_promise,
    outcome,
)
from brain_host import as_brain_host
from test_background_recovery import planner
from test_server import ack, client, send

ASK = "سوي اعلان كامل متكامل عنك وبتشرح انت شو بتساوي"
AD = "Freefall: مساعدك على الحاسوب. تقول له ما تريد، فيفتح التطبيقات ويكتب وينقر نيابة عنك، ويسألك قبل أي إرسال أو حذف أو دفع."


@pytest.mark.parametrize(
    "text",
    [
        "سأكتب الإعلان الآن.",
        "حاضر، بكتبه الحين",
        "راح اسويه",
        "I will write the ad now.",
        "Sure, let me do that",
        "On it!",
    ],
)
def test_promises(text):
    assert is_promise(text)


@pytest.mark.parametrize(
    "text", ["سارة وصلت", "حاسوبك جاهز", "Notepad is open", "ok", AD, "I wrote the ad above.", "I will " + "x" * 200]
)
def test_not_promises(text):
    assert not is_promise(text)


def test_outcomes_come_from_evidence():
    assert outcome("done", acted=False, verified=False, sent=False, said=[AD]) == ANSWERED
    assert outcome("done", acted=False, verified=False, sent=False, said=["سأكتب الإعلان الآن."]) == COULDNT_FINISH
    assert outcome("done", acted=True, verified=True, sent=False, said=[]) == DONE_VERIFIED
    assert outcome("done", acted=True, verified=False, sent=True, said=[]) == SENT_UNCONFIRMED
    assert outcome("unverified", acted=True, verified=False, sent=True, said=[]) == SENT_UNCONFIRMED
    assert outcome("unverified", acted=True, verified=False, sent=False, said=[]) == NOT_CONFIRMED
    assert outcome("done", acted=True, verified=False, sent=False, said=[]) == NOT_CONFIRMED
    # "I opened it", and nothing ran.
    assert outcome("done", acted=False, verified=False, sent=False, said=["تم فتح المحادثة بنجاح"]) == NOT_CONFIRMED
    assert outcome("asked", acted=False, verified=False, sent=False, said=["Which app?"]) == NEEDS_YOU
    for status in ("stopped", "error", "timeout", "max_turns", "stuck"):
        assert outcome(status, acted=True, verified=True, sent=True, said=[AD]) == COULDNT_FINISH


def test_sends():
    assert evidence.is_send("press", {"keys": "return"}, "press return")
    assert evidence.is_send("click", {}, 'click 10 20 "Send"')
    assert not evidence.is_send("press", {"keys": "ctrl+l"}, "press ctrl+l")
    assert not evidence.is_send("click", {}, 'click 10 20 "Address bar"')


async def _run(ws, s, text):
    await send(ws, "input.text.append", text=text)
    while True:
        e = await until_any(ws)
        if e["type"] == "computer.commands":
            for c in e["data"]["cmds"]:
                await ack(ws, c)
        elif e["type"] == "task.updated" and e["data"]["state"] in ("done", "stopped"):
            return e["data"]


async def until_any(ws):
    import json

    async with asyncio.timeout(5):
        return json.loads(await ws.recv())


def test_a_promise_then_done_is_refused_and_the_ad_is_written(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    seen = []
    planner(
        monkeypatch,
        [['say "سأكتب الإعلان الآن."', 'done "سأكتب الإعلان الآن."'], [f'say "{AD}"', 'done "كتبت الإعلان"']],
        seen,
    )
    result = {}

    async def run():
        async with client("dry-run", platform="windows") as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            result["t"] = await _run(ws, s, ASK)

    asyncio.run(run())
    assert len(seen) == 2, "the promise did not end the task"
    assert "A promise is not done" in seen[1][1]
    assert result["t"]["result"] == ANSWERED


def test_promising_every_turn_ends_as_couldnt_finish(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    seen = []
    planner(monkeypatch, [['say "I will write the ad now."', 'done "I will write it."']], seen)
    result = {}

    async def run():
        async with client("dry-run", platform="windows") as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            result["t"] = await _run(ws, s, "write an ad about you")

    asyncio.run(run())
    assert len(seen) == 2, "one more try, then it stops instead of spending every turn"
    assert result["t"]["result"] == COULDNT_FINISH


def test_claims_of_impossible_powers_are_never_an_answer():
    fluff = (
        "تم! طورت نفسي لأصبح أفضل أداة في العالم بدون قيود، وسأستمر في التحسن الذاتي مع كل مهمة "
        "لأقدم لك أداءً لا مثيل له في كل شيء تطلبه مني من الآن فصاعداً."
    )
    assert is_claim(fluff)
    assert is_claim("I have upgraded myself and now work without limits.")
    assert outcome("done", acted=False, verified=False, sent=False, said=[fluff]) == COULDNT_FINISH
    honest = "I can't change my own code or limits. I can open apps, write text and work with your files."
    assert not is_claim(honest)
    assert outcome("done", acted=False, verified=False, sent=False, said=[honest]) == ANSWERED
