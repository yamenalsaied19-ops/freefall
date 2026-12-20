"""wait_answer (answers.py): after the question went to another app, the
brain waits for the reply to finish, reads it (UI Automation, then the app's
Windows OCR, then the model only when allowed) and ends Answered. Keep
waiting and Cancel come from the app; the question is never sent again.

No TCP, model or OS input: real WebSocket frames against a fake planner.
"""

import asyncio
import json

from freefall import answers
from brain_host import as_brain_host
from test_background_recovery import planner
from test_server import ack, client, send

ASK = ['type "What is the capital of France?\\n"', 'wait_answer "Gemini"', 'type "What is the capital of France?\\n"']
REPLY = "Paris is the capital of France."


async def drive(ws, events, on_event=None):
    async with asyncio.timeout(30):
        while True:
            e = json.loads(await ws.recv())
            events.append(e)
            if on_event is not None:
                await on_event(e)
            if e["type"] == "confirm.request":
                await send(ws, "confirm.reply", confirm_id=e["data"]["confirm_id"], approved=True)
            elif e["type"] == "computer.commands":
                for c in e["data"]["cmds"]:
                    await ack(ws, c)
            elif e["type"] == "task.updated" and e["data"]["state"] in ("done", "stopped"):
                return e["data"]


def typed(events):
    return [
        c["line"]
        for e in events
        if e["type"] == "computer.commands"
        for c in e["data"]["cmds"]
        if c["line"].startswith("type")
    ]


def test_the_reply_is_read_by_ocr_and_the_task_ends_answered(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    seen, events, out = [], [], {}
    planner(monkeypatch, [ASK], seen)

    async def ocr(e):
        if e["type"] == "ocr.request":
            assert e["data"]["jpeg_b64"] and e["data"]["lang"] in ("ar", "en", "")
            await send(ws_box[0], "ocr.result", request_id=e["data"]["request_id"], text=REPLY + "\n")

    ws_box = []

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["progress", "ocr"]) as (ws, s):
            ws_box.append(ws)
            s.cfg.provider = "openrouter:test/planner"
            await send(ws, "input.text.append", text="ask Gemini what the capital of France is")
            out["t"] = await drive(ws, events, ocr)

    asyncio.run(run())
    assert len(typed(events)) == 1, "the question is sent once; the line after wait_answer never runs"
    waits = [e["data"] for e in events if e["type"] == "task.waiting"]
    assert waits[0]["active"] and waits[0]["app"] == "Gemini" and waits[0]["keeps_left"] == 2
    assert waits[-1]["active"] is False
    shown = [e["data"] for e in events if e["type"] == "task.answer"]
    assert shown == [{"text": REPLY, "source": "ocr"}]
    assert out["t"]["result"] == "answered"
    assert len(seen) == 1, "no second planner turn"


def test_cancel_ends_the_wait_as_sent_not_confirmed(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    seen, events, out = [], [], {}
    planner(monkeypatch, [ASK], seen)
    monkeypatch.setattr(answers, "QUIET_S", 60.0)  # the reply "keeps streaming"
    ws_box = []

    async def cancel(e):
        if e["type"] == "task.waiting" and e["data"]["active"]:
            await send(ws_box[0], "task.wait", action="cancel")

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["progress"]) as (ws, s):
            ws_box.append(ws)
            s.cfg.provider = "openrouter:test/planner"
            await send(ws, "input.text.append", text="ask Gemini what the capital of France is")
            out["t"] = await drive(ws, events, cancel)

    asyncio.run(run())
    assert out["t"]["result"] == "sent_unconfirmed"
    assert len(typed(events)) == 1
    assert any(e["type"] == "error" and "cancelled while waiting" in e["data"]["message"] for e in events)


def test_with_no_reader_the_wait_ends_sent_not_confirmed_and_names_why(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    seen, events, out = [], [], {}
    planner(monkeypatch, [ASK], seen)

    async def run():
        async with client("drive", platform="windows", drive_consent=True, capabilities=["progress"]) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            await send(ws, "input.text.append", text="ask Gemini what the capital of France is")
            out["t"] = await drive(ws, events)

    asyncio.run(run())
    assert out["t"]["result"] == "sent_unconfirmed"
    msg = next(e["data"]["message"] for e in events if e["type"] == "error")
    assert "could not be read" in msg and "over today's cap" in msg


def test_reader_parts():
    items = [("button", "Stop generating"), ("text", "What is the capital of France?"), ("text", REPLY + " It is big.")]
    assert answers.busy(items)
    assert answers.from_elements(items, "What is the capital of France?") == REPLY + " It is big."
    assert not answers.busy(items[1:])
    assert answers.from_elements([("button", "A very long button label for testing")]) is None
    assert answers.from_vision("NONE") is None and answers.from_vision(" Paris \n") == "Paris"
