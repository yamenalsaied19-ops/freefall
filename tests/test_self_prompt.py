import asyncio
import json

from brain_host import as_brain_host
from freefall import self_prompt
from test_background_recovery import planner
from test_server import ack, client, send


def test_the_planners_own_words_are_caught():
    task = "make a poster in Canva announcing our summer sale"
    assert self_prompt.why("Now I will click the Export button", task)
    assert self_prompt.why('click 120 300\ndone "made"', task)
    assert self_prompt.why("[x] Open Canva [ ] Write headline", task)
    assert self_prompt.why("سأقوم الآن بكتابة العنوان", task)
    assert self_prompt.why("Make a poster in Canva announcing our summer sale!", task)


def test_real_content_is_typed():
    task = "make a poster in Canva announcing our summer sale"
    for ok in ["Summer Sale — 50% off everything", "عروض الصيف: خصم ٥٠٪", "best hotels in Dubai", "hello", "click"]:
        assert self_prompt.why(ok, task) is None, ok
    # A short request may be typed as it is ("type hello world").
    assert self_prompt.why("hello world", "hello world") is None


def test_a_self_prompt_never_reaches_the_app_and_the_model_is_told(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    seen = []
    planner(
        monkeypatch,
        [
            ["wait 300", 'type "Now I will write the headline and export"'],
            ['type "Summer Sale"', 'done "typed the headline"'],
        ],
        seen,
    )
    typed = []

    async def go():
        async with client("background", platform="windows") as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            await send(ws, "input.text.append", text="write the headline in Canva")
            async with asyncio.timeout(30):
                while True:
                    e = json.loads(await ws.recv())
                    if e["type"] == "confirm.request":
                        await send(ws, "confirm.reply", confirm_id=e["data"]["confirm_id"], approved=True)
                    if e["type"] == "computer.commands":
                        for c in e["data"]["cmds"]:
                            typed.append(c.get("line", ""))
                            await ack(ws, c)
                    if e["type"] == "task.updated" and e["data"]["state"] not in ("active", "pending", "queued"):
                        return e["data"]

    end = asyncio.run(go())
    assert not any("Now I will" in t for t in typed), typed
    assert "Never type instructions" in seen[1][1]
    assert end["state"] == "done"
