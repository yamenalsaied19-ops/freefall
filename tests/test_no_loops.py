"""No premature Done: open checklist steps refuse done; turns extend within budget."""

import asyncio
import json

from brain_host import as_brain_host
from test_background_recovery import planner
from test_server import ack, client, send

OPEN = 'checklist "[x] Open Canva | [ ] Write the headline | [ ] Export"'
DONE = 'checklist "[x] Open Canva | [x] Write the headline | [x] Export"'


async def drive(ws):
    async with asyncio.timeout(30):
        while True:
            e = json.loads(await ws.recv())
            if e["type"] == "computer.commands":
                for c in e["data"]["cmds"]:
                    await ack(ws, c)
            if e["type"] == "task.updated" and e["data"]["state"] not in ("active", "pending", "queued"):
                return e["data"]


def run_task(monkeypatch, turns, max_turns=None, **create):
    as_brain_host(monkeypatch, "windows")
    seen = []
    planner(monkeypatch, turns, seen)

    async def go():
        async with client("background", platform="windows", **create) as (ws, s):
            s.cfg.provider = "openrouter:test/planner"
            if max_turns:
                s.cfg.max_turns = max_turns
            await send(ws, "input.text.append", text="make a poster in Canva")
            return await drive(ws)

    return asyncio.run(go()), seen


def test_done_with_open_plan_steps_is_refused_until_they_are_finished(monkeypatch):
    end, seen = run_task(monkeypatch, [[OPEN, "wait 300", 'done "poster made"'], [DONE, 'done "poster exported"']])
    assert end["state"] == "done", end
    assert "unfinished steps" in seen[1][1] and "Write the headline" in seen[1][1]


def test_a_model_that_keeps_saying_done_never_gets_done(monkeypatch):
    end, seen = run_task(monkeypatch, [[OPEN, "wait 300", 'done "poster made"']])
    assert end["state"] != "done", end
    assert len(seen) == 2, "one more try, then reported as not confirmed"


def test_turns_run_out_with_the_plan_open_more_turns_within_budget(monkeypatch):
    turns = [[OPEN, "wait 300"], ["wait 300"], [DONE, 'done "exported"']]
    end, seen = run_task(monkeypatch, turns, max_turns=2, budget_usd=1.0)
    assert end["state"] == "done", end
    assert any("more turns to finish the plan" in m[1] for m in seen)


def test_no_budget_left_means_no_extra_turns(monkeypatch):
    turns = [[OPEN, "wait 300"], ["wait 300"], [DONE, 'done "exported"']]
    end, seen = run_task(monkeypatch, turns, max_turns=2, budget_usd=0)
    assert end["state"] != "done" and len(seen) == 2, (end, len(seen))
