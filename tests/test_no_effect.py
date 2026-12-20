"""Gate B: Ctrl+L, type "gemini.google.com\\n", wait 3 s, four times in a row,
with nothing changing on screen. The repeat guard now compares lines
without stray trailing newlines, counts a new frame as progress only when the
screen's perceptual hash moved (a caret blink is not progress), stops after
two tries and hands the next turn to the stronger planner the app allowed.

No TCP, model or OS input: real WebSocket frames against a fake planner.
"""

import asyncio
import json

from freefall.commands import parse_line
from freefall.brain.loop import Brain
from brain_host import as_brain_host
from test_background_recovery import planner
from test_server import ack, client, send

TURN = ["press ctrl+l", 'type "gemini.google.com\\n"', "wait 3000"]
TURN_2 = ["press ctrl+l", 'type "gemini.google.com\\n\\n "', "wait 3000"]


def test_a_stray_trailing_newline_is_the_same_action():
    a, b = (parse_line(TURN[1]), parse_line(TURN_2[1]))
    assert a.args["text"] == b.args["text"] == "gemini.google.com\n"
    assert Brain._action_key(a) == Brain._action_key(b)


async def _events(ws, s, text, out):
    await send(ws, "input.text.append", text=text)
    async with asyncio.timeout(20):
        while True:
            e = json.loads(await ws.recv())
            out.append(e)
            if e["type"] == "confirm.request":  # the user allows each step (focus unknown in this test)
                await send(ws, "confirm.reply", confirm_id=e["data"]["confirm_id"], approved=True)
            elif e["type"] == "computer.commands":
                for c in e["data"]["cmds"]:
                    await ack(ws, c)
            elif e["type"] == "task.updated" and e["data"]["state"] in ("done", "stopped"):
                return e["data"]


def test_no_effect_twice_stops_the_third_copy_and_escalates(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    seen = []
    planner(monkeypatch, [TURN, TURN_2, TURN, TURN, TURN], seen)
    events = []

    async def run():
        async with client(
            "drive",
            platform="windows",
            drive_consent=True,
            capabilities=["progress"],
            escalate_to="openrouter:anthropic/claude-sonnet-5.5",
        ) as (ws, s):
            s.cfg.provider = "openrouter:anthropic/claude-haiku-5.5"
            await _events(ws, s, "open gemini in chrome", events)

    asyncio.run(run())
    sent = [c["line"] for e in events if e["type"] == "computer.commands" for c in e["data"]["cmds"]]
    typed = [line for line in sent if line.startswith("type")]
    assert len(typed) == 2, f"two tries, then the copies are skipped: {sent}"
    assert any("had no visible effect, twice" in ctx for _, ctx in seen[2:3]), "the planner is told to change strategy"
    models = [e["data"]["model"] for e in events if e["type"] == "model.active" and e["data"]["role"] == "planner"]
    assert models[-1] == "openrouter:anthropic/claude-sonnet-5.5", models


def test_no_escalation_without_the_apps_allowance_or_to_another_service(monkeypatch):
    as_brain_host(monkeypatch, "windows")
    for allowed in (None, "gemini:gemini-3-pro"):
        seen, events = [], []
        planner(monkeypatch, [TURN, TURN, TURN], seen)
        extra = {"escalate_to": allowed} if allowed else {}

        async def run(extra=extra, events=events):
            async with client("drive", platform="windows", drive_consent=True, capabilities=["progress"], **extra) as (
                ws,
                s,
            ):
                s.cfg.provider = "openrouter:anthropic/claude-haiku-5.5"
                await _events(ws, s, "open gemini in chrome", events)

        asyncio.run(run())
        assert not [e for e in events if e["type"] == "model.active" and "sonnet" in e["data"].get("model", "")]
        assert not [e for e in events if e["type"] == "model.active" and "gemini-3-pro" in e["data"].get("model", "")]
