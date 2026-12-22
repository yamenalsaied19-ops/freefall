"""Checker C (check.py): a done is confirmed only by text that stands on the screen."""

import asyncio
import json
from types import SimpleNamespace

import pytest

from freefall import check, evidence
from freefall.check import Fact
from freefall.open_links import is_folder_path, link_error
from freefall.intent import target_known
from test_honest_done import live


class Model:
    """Answers the judge with `needs`, and the reader with `lines`."""

    supports_images = True

    def __init__(self, *needs, lines=None, fail=False):
        self.needs, self.lines, self.fail, self.calls = list(needs), lines, fail, []

    async def stream(self, messages, *, images=(), tools=(), max_tokens=800):
        self.calls.append((messages, list(images)))
        if self.fail:
            raise RuntimeError("503")
        if images:
            yield json.dumps({"window": "", "lines": self.lines})
        else:
            needs = self.needs.pop(0) if len(self.needs) > 1 else self.needs[0]
            yield "```json\n" + json.dumps({"needs": needs}) + "\n```"


def need(text, fact, quote):
    return {"need": text, "fact": fact, "quote": quote}


def run(model, facts, task="what is 23*47", claim="1081", **kw):
    return asyncio.run(check.check(model, task=task, claim=claim, facts=facts, **kw))


CALC = [Fact("Calculator", "window", "Calculator", "window"), Fact("Display is 1,081")]


def test_a_result_on_the_screen_is_confirmed_with_its_words():
    v = run(Model([need("the product is shown", 2, "1,081")]), CALC)
    assert v.ok and v.evidence == {"code": "shows", "value": "1,081"}


@pytest.mark.parametrize(
    "facts, needs, claim",
    [
        # The display shows 0 and the assistant says 1081.
        ([CALC[0], Fact("Display is 0")], [need("shown", 2, "0")], "The result is 1081"),
        # A made-up quote, a quote from another fact, a part of a number.
        ([CALC[0], Fact("Display is 0")], [need("shown", 2, "1,081")], "done"),
        (CALC, [need("shown", 1, "1,081")], "done"),
        (CALC, [need("shown", 2, "081")], "done"),
        # A button that could do it is no result.
        ([Fact("Mute", "button")], [need("the sound is off", 1, "Mute")], "Muted"),
        # One of two results is missing.
        (CALC, [need("shown", 2, "1,081"), need("saved", None, None)], "1081"),
        (CALC, [need("shown", True, "1,081")], "1081"),
        (CALC, [], "1081"),
    ],
)
def test_nothing_else_is_a_success(facts, needs, claim):
    assert not run(Model(needs), facts, claim=claim).ok


@pytest.mark.parametrize("claim", ["WPS is not installed", "تعذر فتح التطبيق", "لم أجد الملف", "I couldn’t find it"])
def test_a_failure_report_is_never_confirmed(claim):
    model = Model([need("x", 2, "1,081")])
    assert run(model, CALC, claim=claim).ok is None and model.calls == []


def test_no_answer_from_the_model_is_never_a_yes():
    assert run(Model(fail=True), CALC).ok is None


def test_a_draft_in_its_box_or_an_old_message_was_not_sent():
    needs = [need("the message was sent", 2, "see you at 5")]
    before = [Fact("Sam", "window", "Chat", "window")]
    draft, sent = Fact("see you at 5", "field", "Message"), Fact("see you at 5")
    kw = dict(task="tell Sam see you at 5", claim="Sent")
    assert not run(Model(needs), [*before, draft], sent_before=before, **kw).ok
    assert not run(Model(needs), [*before, sent, draft], sent_before=before, **kw).ok
    assert not run(Model(needs), [*before, sent], sent_before=[*before, sent], **kw).ok
    assert run(Model(needs), [*before, sent], sent_before=before, **kw).ok


def test_the_picture_is_read_without_the_claim_and_only_when_needed():
    model = Model([need("shown", None, None)], [need("shown", 2, "24°C")], lines=[{"text": "Oslo 24°C"}])
    frame = SimpleNamespace()
    look = lambda: check.read_screen(model, frame)  # noqa: E731
    v = run(model, [CALC[0]], task="weather in Oslo", claim="It is 24°C", look=look)
    assert v.ok and v.evidence["code"] == "seen"
    reader = next(m for m, images in model.calls if images)
    assert not any("Oslo" in m.content or "24" in m.content for m in reader)
    model = Model([need("shown", 2, "1,081")], lines=[])
    assert run(model, CALC, look=lambda: check.read_screen(model, frame)).ok and len(model.calls) == 1


def test_an_entry_that_leads_to_a_page_does_not_prove_the_page_is_open():
    system, entry = Fact("Settings", "window", "Settings", "window"), Fact("Sound", "row")
    kw = dict(task="open the sound settings", claim="Opened the Sound page")
    for words in ("the Sound page is open", "فتح صفحة الصوت"):
        assert not run(Model([need(words, 2, "Sound")]), [system, entry], **kw).ok
        assert run(Model([need(words, 2, "Sound")]), [system, entry, Fact("Sound")], **kw).ok
    kw = dict(task="is there a report in Downloads", claim="yes")
    assert run(Model([need("the report file is there", 2, "report.pdf")]), [system, Fact("report.pdf", "row")], **kw).ok


def test_a_web_page_gives_facts():
    page = 'PAGE https://x.example/ "Form"\n[1] textbox "Name" = "Sara"\n[2] button "Submit"\nThanks'
    facts = check.web_facts(page)
    assert [f.role for f in facts] == ["window", "textbox", "button", "text"]
    assert facts[1].text == "Sara" and not facts[2].proves


def test_steps_are_checked_without_a_model():
    win = Fact("Notes", "window", "Notes", "window")
    box = Fact("مرحبا بك", "field", "Message")
    assert check.step("type", "مرحبا بك\n", [win], [win, box]) == (
        True,
        {"code": "field", "value": "مرحبا بك", "name": "Message"},
    )
    assert check.step("type", "hello", [win], [win, box]) == (None, None)
    zero, shown = Fact("Display is 0"), Fact("Display is 1,081")
    assert check.step("type", "23*47=", [win, zero], [win, shown])[1] == {"code": "now", "value": "Display is 1,081"}
    assert check.step("type", "23*47=", [win, zero], [win, zero]) == (None, None)
    other = Fact("Settings", "window", "Settings", "window")
    assert check.step("click", "", [win], [other])[1] == {"code": "window", "value": "Settings"}
    assert check.step("click", "", [win], [win, Fact("Saved")])[1] == {"code": "now", "value": "Saved"}
    assert check.step("click", "", [win], [win, Fact("12:31")]) == (False, {"code": "same"})
    assert check.step("click", "", [win], [win], moved=True) == (None, None)
    assert check.step("open", "notes", [win], [win])[0] is True
    assert check.step("open", "Paint", [win], [win]) != (True, {"code": "window", "value": "Notes"})
    assert check.step("click", "", [win], []) == (None, None)


# ------------------------------------------------------------------ in the loop
def judged(brain, needs, facts):
    async def stream(messages, *, images=(), tools=(), max_tokens=800):
        yield json.dumps({"needs": needs})

    brain.self_check = True
    plan = brain.provider.stream

    def either(messages, **kw):
        judge = messages and messages[0].content.startswith(check.JUDGE[:30])
        return stream(messages, **kw) if judge else plan(messages, **kw)

    brain.provider.stream = either
    brain.cfg.vision_read = False

    async def look_again():
        brain._steps, brain._facts = [], facts

    brain._check_steps = look_again


def test_a_proven_done_is_confirmed_with_evidence():
    brain, _, _ = live('checklist "[>] add | [ ] tell"\nclick 10 10\ndone "1081"\n')
    judged(brain, [need("shown", 2, "1,081")], CALC)
    r = asyncio.run(brain.run("what is 23*47"))
    assert (r.outcome, r.evidence["value"]) == (evidence.DONE_VERIFIED, "1,081"), "an unticked box is no obstacle"


def test_an_unproven_done_gets_one_more_try_then_says_so():
    brain, provider, _ = live(['click 10 10\ndone "1081"\n'] * 3)
    judged(brain, [need("the product", None, None)], [CALC[0], Fact("Display is 0")])
    r = asyncio.run(brain.run("what is 23*47"))
    assert r.outcome == evidence.NOT_CONFIRMED and r.turns == 2
    assert r.evidence == {"code": "missing", "value": "the product"} and "the product" in r.error


def test_after_a_send_nothing_is_tried_again():
    brain, _, _ = live(['press return\ndone "sent"\n'] * 3)
    judged(brain, [need("sent", None, None)], CALC)
    r = asyncio.run(brain.run("send hi to Sam"))
    assert r.outcome in (evidence.SENT_UNCONFIRMED, evidence.NOT_CONFIRMED) and r.turns == 1


def test_return_in_a_search_box_is_no_send_but_the_words_in_the_box_prove_nothing():
    box, result = Fact("weather oslo", "field", "Search"), Fact("weather oslo 24°C")
    kw = dict(task="weather in Oslo", claim="done", entered=True)
    assert not run(Model([need("shown", 1, "weather oslo")]), [box], **kw).ok
    assert run(Model([need("shown", 2, "24°C")]), [box, result], **kw).ok
    assert not evidence.about_sending("weather in Oslo") and evidence.about_sending("أرسل مرحبا لسام")


# ------------------------------------------------------------------ direct opens
@pytest.mark.parametrize("ok", ["ms-settings:display", "C:/Work/Reports", "D:\\", "C:\\Users\\me\\العمل", "Downloads"])
def test_settings_pages_and_folders_open_directly(ok):
    assert link_error(ok) is None


@pytest.mark.parametrize(
    "bad",
    [
        "ms-settings:windowsupdate-action",
        "ms-settings:x?y=1",
        "C:/a/../b",
        "C://srv/x",
        "C:/a|b",
        "file:///C:/x",
        "C:x",
        "C:/Windows/System32/cmd.exe",
    ],
)
def test_nothing_else_does(bad):
    assert link_error(bad) is not None


def test_a_folder_must_be_one_the_user_named():
    assert target_known("C:/Users/me/Reports", ["open my reports folder"])
    assert not target_known("C:/Users/me/Secrets", ["open my reports folder"])
    assert target_known("Downloads", ["افتح التنزيلات"])
    assert target_known("ms-settings:bluetooth", ["turn bluetooth on"])
    assert is_folder_path("C:/") and not is_folder_path("notes")
