"""Mid-task steering and voice + text in one Live session (input.steer)."""

import asyncio
import json

from brain_host import as_brain_host
from test_background_recovery import planner
from test_live import local_session
from test_server import ack, client, send


def test_a_correction_reaches_the_running_task_without_cancelling_it(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    seen = []
    planner(monkeypatch, [["wait 400"], ['done "used the blue template"']], seen)
    events = []

    async def run():
        async with client("background", platform="windows") as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            await send(ws, "input.text.append", text="make a poster in Canva")
            steered = False
            async with asyncio.timeout(20):
                while True:
                    e = json.loads(await ws.recv())
                    events.append(e)
                    if e["type"] == "computer.commands":
                        if not steered:
                            await send(ws, "input.steer", text="use the blue template instead")
                            steered = True
                        for c in e["data"]["cmds"]:
                            await ack(ws, c)
                    if e["type"] == "task.updated" and e["data"]["state"] in ("done", "stopped"):
                        return e["data"]

    end = asyncio.run(run())
    assert end["state"] == "done", "the task kept going"
    assert len([e for e in events if e["type"] == "task.updated" and e["data"].get("state") == "active"]) >= 1
    assert "use the blue template instead" in seen[1][1] and "correction" in seen[1][1]


def test_typed_text_joins_the_live_session():
    class WS:
        def __init__(self):
            self.sent = []

        async def send(self, m):
            self.sent.append(m)

    async def run():
        s, _ = local_session()
        s.ws, s.local = WS(), False
        await s.receive(json.dumps({"type": "live.start", "data": {}}))
        sent = []

        async def send_text(t):
            sent.append(t)

        s.live.backend.send_text = send_text
        await s.receive(json.dumps({"type": "input.steer", "data": {"text": "now open Chrome"}}))
        events = [json.loads(m) for m in s.ws.sent if isinstance(m, str)]
        await s.live_stop()
        return sent, events, s.current

    sent, events, current = asyncio.run(run())
    assert sent == ["now open Chrome"], "the live model hears the typed words"
    heard = [e["data"] for e in events if e["type"] == "live.transcript"]
    assert heard[-1] == {"role": "user", "text": "now open Chrome", "final": True}
    assert current is None, "no task was started"
