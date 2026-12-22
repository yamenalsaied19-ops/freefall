"""Honest endings: a model's "done" is a claim, never evidence.

The regression: "open the chat with Ahmed, don't stop until I tell you" ended
as "Checked: done (50%)" with the chat never opened, told three times.
"""

import asyncio
import os
import time

import pytest

from freefall import evidence
from freefall.brain.loop import MAX_DONE_REPAIRS
from freefall.commands import coordinate_space
from freefall.decide.fake import FakeDecider
from freefall.decide.local import LocalDecider
from freefall.providers.pool import PoolProvider
from freefall.telemetry import FRAMES_DIR, Telemetry, prune_frames

from test_brain import _screen_moves_after_each_action, clicks, make


def live(scripts, decider=None, **kw):
    kw.setdefault("app_response_timeout_s", 0.01)
    brain, provider, backend, _ = make(scripts, decider=decider or LocalDecider(), dry_run=False, **kw)
    _screen_moves_after_each_action(brain)
    return brain, provider, backend


# ---------------------------------------------------------------- coordinates
class Member:
    def __init__(self, line, space=None, fails=False):
        self.line, self.fails = line, fails
        if space:
            self.coordinate_space = space

    async def stream(self, messages, *, images=(), tools=(), max_tokens=800):
        from freefall.providers.base import ProviderError

        self.prompt = messages[0].content
        if self.fails:
            raise ProviderError("HTTP 503 busy", status=503)
        yield self.line


@pytest.mark.parametrize("first", ["norm1000", "pixels", None])
def test_every_pool_member_aims_on_the_same_grid(first):
    """The prompt is written before the pool picks a member, so all share the
    0-1000 grid: 500 500 is the middle of the frame, whoever answers."""
    a, b = Member("", first, fails=True), Member('click 500 250\ndone "x"\n', "norm1000")
    pool = PoolProvider([("x:a", a), ("gemini:b", b)], resting={})
    assert coordinate_space(pool) == "norm1000"
    brain, _, backend = live("")
    brain.provider, brain.space = pool, coordinate_space(pool)
    asyncio.run(brain.run("t"))
    assert "0-1000 grid" in a.prompt and a.prompt == b.prompt
    frame = brain.ring.newest()
    line = next(c for c in brain.confirmed if c.startswith("click"))
    assert line.startswith("click 500 250") or f"click {frame.width // 2} {frame.height // 4}" in line
    hit, whole = clicks(backend)[0], frame.display
    assert hit.x == pytest.approx(whole.x + whole.width_pt / 2, abs=2)
    assert hit.y == pytest.approx(whole.y + whole.height_pt / 4, abs=2)


# ------------------------------------------------------------------- verdicts
def test_the_offline_checker_never_confirms():
    brain, provider, _ = live('click 10 10\ndone "تم فتح المحادثة بنجاح"\n')
    r = asyncio.run(brain.run("open the chat"))
    assert (r.status, r.outcome, r.verified_p) == ("unverified", evidence.NOT_CONFIRMED, None)
    assert len(provider.calls) == 1, "no check is no reason to do it again"


@pytest.mark.parametrize(
    "p, outcome, calls",
    [(0.95, evidence.DONE_VERIFIED, 1), (0.79, evidence.NOT_CONFIRMED, 1), (0.5, evidence.NOT_CONFIRMED, 1)]
    + [(0.1, evidence.NOT_CONFIRMED, 1 + MAX_DONE_REPAIRS)],
)
def test_only_a_sure_check_confirms(p, outcome, calls):
    decider = FakeDecider({"risk": 0, "step_done": p})
    brain, provider, _ = live(
        ['click 10 10\ndone "x"\n', 'click 20 20\ndone "x"\n'], decider, early_done_threshold=None
    )
    r = asyncio.run(brain.run("t"))
    assert r.outcome == outcome and len(provider.calls) == calls


def test_done_never_loops_whatever_the_reasons():
    open_plan = 'click 10 10\nchecklist "[x] a | [ ] b"\ndone "opened"\n'
    brain, provider, _ = live([open_plan, open_plan.replace("10 10", "30 30"), open_plan], max_turns=9)
    r = asyncio.run(brain.run("t"))
    assert len(provider.calls) == 1 + MAX_DONE_REPAIRS and r.outcome == evidence.NOT_CONFIRMED
    assert "Ticking a step does not do it" in provider.calls[1]["messages"][1].content


# --------------------------------------------------------------------- claims
def test_a_success_claim_is_kept_back_until_the_check():
    turns = [
        'click 10 10\nchecklist "[x] open the chat | [>] rest"\nsay "تم فتح المحادثة"\n',
        'say "Looking at the result"\nwait 10\n',
        'checklist "[x] open the chat | [x] rest"\ndone\n',
    ]
    brain, _, _ = live(turns)
    shown = []

    async def checklist(items):
        shown.append((len(brain.provider.calls), [i["state"] for i in items]))

    brain._checklist = checklist
    r = asyncio.run(brain.run("t"))
    assert brain.said == ["Looking at the result"]
    assert shown[0][0] >= 1 and r.outcome == evidence.NOT_CONFIRMED
    assert r.summary == "تم فتح المحادثة", "told once, with the verdict"


def test_a_question_keeps_only_the_question():
    brain, _, _ = live('click 10 10\nsay "تم فتح المحادثة. ماذا تريد أن أكتب؟"\n', max_turns=1)
    asyncio.run(brain.run("t"))
    assert brain.said == ["ماذا تريد أن أكتب؟"]


def test_a_refused_line_is_not_the_users_interruption():
    brain, provider, _ = live(["click 10 10\n", 'done "x"\n'])
    real, hit = brain.interrupt, []

    async def turn(n, orig=brain._turn):
        out = await orig(n)
        if not hit:
            hit.append(1)
            real("command rejected")
        return out

    brain._turn = turn
    asyncio.run(brain.run("t"))
    text = provider.calls[1]["messages"][1].content
    assert "user interrupted" not in text and "were skipped" in text


# ------------------------------------------------------------- until I say so
@pytest.mark.parametrize(
    "task, waits",
    [
        ("فوت عل واتس اب وافتح حديث مع المهندس احمد ولا توقف لحتى قلك", True),
        ("لا تتوقف حتى أقول لك", True),
        ("خليك فاتح الصفحة لحد ما قلك", True),
        ("Open Notepad and don't stop until I tell you", True),
        ("stay on the page until I say so", True),
        ("wait until the page loads then click", False),
        ("انتظر حتى تفتح الصفحة", False),
        ("open notepad", False),
    ],
)
def test_who_ends_the_task(task, waits):
    assert evidence.stands_by(task) is waits


@pytest.mark.parametrize(
    "text, claim",
    [
        ("تم فتح محادثة المهندس أحمد على واتساب بنجاح", True),
        ("I opened the chat", True),
        ("لم يتم العثور على جهة الاتصال", False),
        ("I couldn't open the chat", False),
        ("Contact not found", False),
    ],
)
def test_success_claims(text, claim):
    assert evidence.is_success(text) is claim


def test_until_i_tell_you_waits_and_only_the_user_ends_it():
    turns = [
        'click 10 10\nchecklist "[x] open it | [>] انتظار تعليماتك"\n',
        'done "opened"\n',
        'click 20 20\ndone "second"\n',
    ]
    brain, provider, backend = live(turns, max_turns=5)
    states, held = [], []
    brain.hold_deadline = held.append

    async def standing(active, result=None):
        states.append((active, result.outcome if result else None))
        if active:
            n = len([s for s in states if s[0]])
            asyncio.get_running_loop().call_later(0.05, brain.steer, "click the other one" if n == 1 else "خلاص")

    brain._standing_by = standing
    r = asyncio.run(brain.run("open it and don't stop until I tell you"))
    assert states == [(True, "not_confirmed"), (False, None), (True, "not_confirmed")]
    assert held == [True, False, True, False], "no time limit while it waits"
    assert len(clicks(backend)) == 2 and r.summary == "second"
    assert "click the other one" in provider.calls[2]["messages"][1].content
    assert not any(evidence.waits_for_user(i["text"]) for i in brain._checklist_items)


# ---------------------------------------------------------- debug screenshots
def test_debug_screenshots_are_off_by_default_and_go_after_a_day(tmp_path):
    class Clock:
        def now(self):
            return 1.0

    off = Telemetry(tmp_path, Clock(), session_id="a", private=True)
    assert off.frame("t01", b"jpeg") is None and not (tmp_path / FRAMES_DIR).exists()
    on = Telemetry(tmp_path, Clock(), session_id="b", private=True, frames=True)
    names = [on.frame("t01", b"jpeg"), on.frame("t02", b"jpeg")]
    old = tmp_path / FRAMES_DIR / names[0]
    other = tmp_path / FRAMES_DIR / "notes.txt"
    other.write_text("not ours")
    os.utime(old, (time.time() - 25 * 3600,) * 2)
    os.utime(other, (time.time() - 25 * 3600,) * 2)
    assert prune_frames(tmp_path) == 1
    assert not old.exists() and other.exists() and (tmp_path / FRAMES_DIR / names[1]).read_bytes() == b"jpeg"


# ------------------------------------------------- the name decides, not the number
CALC = {1: "Square", 2: "Four", 3: "Seven", 4: "Four", 5: "Search for location"}


def table(*skip):
    from freefall.elements import ElementTable

    els = {k: dict(role="button", title=v, x=10 * k, y=10, w=8, h=8) for k, v in CALC.items() if k not in skip}
    return ElementTable(table="t1", frame_seq=1, width=100, height=100, elements=els)


@pytest.mark.parametrize(
    "line, wire",
    [
        ('press #3 "Seven"', "press #3"),
        ('press #1 "Seven"', "press #3"),  # miscounted: the only one with that name
        ('press #5 "Search"', "press #5"),
        ('press #4 "four"', "press #4"),
        ("press #1", "press #1"),
        ('focus #1 "Seven"', "focus #3"),
    ],
)
def test_a_miscounted_number_is_put_right_by_the_name(line, wire):
    from freefall.commands import parse_line

    cmd = parse_line(line, elements=table())
    assert cmd.raw == wire and cmd.args["element"]["title"] == CALC[int(wire.split("#")[1])]


@pytest.mark.parametrize("line, said", [('press #1 "Four"', "#2, #4"), ('press #1 "Nine"', 'no "Nine"')])
def test_a_name_that_fits_no_single_control_stops_the_reply(line, said):
    from freefall.commands import Rejected, parse_line

    r = parse_line(line, elements=table())
    assert isinstance(r, Rejected) and r.stops_turn and said in r.reason and 'button "Square"' in r.reason


def test_the_trace_keeps_no_control_names(tmp_path):
    from freefall.telemetry import _private

    assert _private('press #3 "Secret chat" (ok); click #4 "a \\"b\\" c"') == "press #3 (ok); click #4"


@pytest.mark.parametrize(
    "err, status, problem",
    [
        ({"status": "UNAVAILABLE", "message": "high demand"}, 503, "down"),
        ({"code": 429, "status": "RESOURCE_EXHAUSTED"}, 429, "busy"),
        ({"status": "INVALID_ARGUMENT"}, None, None),
    ],
)
def test_an_outage_inside_the_stream_pauses_the_task(err, status, problem):
    from freefall.providers.base import ProviderError, model_problem
    from freefall.providers.gemini import _stream_status

    assert _stream_status(err) == status
    assert model_problem(ProviderError("Gemini error", status=_stream_status(err))) == problem


def test_the_app_is_told_that_the_task_waits_and_steers_it_on(monkeypatch):
    """Through the real session: the wait, more work, and the user's stop."""
    from freefall.providers.fake import FakeProvider

    from test_server import client, send

    planner = FakeProvider(script=['press a\ndone "opened"\n', 'press b\ndone "second"\n'])
    monkeypatch.setattr("freefall.server.session.get_provider", lambda *_: planner)

    async def go():
        async with client(decider="fake") as (ws, s):
            s.capabilities = [*s.capabilities, "task.standby", "progress"]
            brain = s.brain

            def live(*a, **kw):
                b = brain(*a, **kw)
                b.cfg.dry_run = False
                return b

            s.brain = live
            await send(ws, "input.text.append", text="open it and don't stop until I tell you")
            seen = []
            async with asyncio.timeout(15):
                while True:
                    import json

                    e = json.loads(await ws.recv())
                    if e["type"] == "computer.commands":
                        rs = [dict(cmd_id=c["cmd_id"], at=1, ok=True) for c in e["data"]["cmds"]]
                        await send(ws, "computer.command.results", results=rs)
                    if e["type"] == "error":
                        seen.append(e["data"])
                    if e["type"] == "task.standby":
                        seen.append(e["data"]["active"])
                        if e["data"]["active"]:
                            await send(ws, "input.steer", text="now the other" if len(seen) == 1 else "stop")
                    if e["type"] == "task.updated" and e["data"]["state"] in ("done", "stopped"):
                        return seen

    seen = asyncio.run(go())
    assert seen[:3] == [True, False, True], seen


def test_only_a_success_claim_is_a_done_in_other_words():
    brain, provider, _ = live(["click 10 10\n", 'say "تم فتح الآلة الحاسبة وأنا في انتظار توجيهاتك."\n'])
    r = asyncio.run(brain.run("t"))
    assert r.outcome == evidence.NOT_CONFIRMED and "الآلة" in r.summary and brain.said == []


def test_the_start_menu_is_refused_once_before_open():
    brain, provider, backend = live(['press win\ntype "calc"\npress return\n', "press win\n", 'done "x"\n'])
    brain.cfg.app_client, brain.cfg.platform = True, "windows"
    asyncio.run(brain.run("open the calculator"))
    assert 'write open "Name"' in provider.calls[1]["messages"][1].content
    ran = [c for c in brain.confirmed if c.startswith("press win")]
    assert ["refused" in c for c in ran] == [True, False], "and never twice"
    assert not any(e.kind == "unicode" for e in backend.posted), "the rest of that reply was skipped"
