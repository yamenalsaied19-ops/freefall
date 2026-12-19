"""The v1 progress additions: the planner's checklist line, how a task's end
was checked, and why a confirmation asks (confirm.request `category`)."""

from types import SimpleNamespace

import pytest

from freefall import checklist
from freefall.commands import BRAIN_ONLY_VERBS, GUIDE_VERBS, MUTATING, parse_line
from freefall.server.dispatch import UNKNOWN_FOCUS, confirm_category
from freefall.server.session import model_names, verified


def test_a_checklist_line_parses_and_never_acts():
    cmd = parse_line('checklist "[x] Open Chrome | [>] Go to gemini.google.com | [ ] Send the message"')
    assert cmd.verb == "checklist"
    assert "checklist" in BRAIN_ONLY_VERBS and "checklist" in GUIDE_VERBS and "checklist" not in MUTATING
    assert checklist.parse(cmd.args["text"]) == [
        {"text": "Open Chrome", "state": "done"},
        {"text": "Go to gemini.google.com", "state": "doing"},
        {"text": "Send the message", "state": "todo"},
    ]


def test_checklist_items_are_short_printable_and_capped():
    items = checklist.parse(" | ".join(f"[ ] step {i}\x07" for i in range(30)) + " | " + "x" * 400)
    assert len(items) == checklist.MAX_ITEMS
    assert all(i["text"].isprintable() and len(i["text"]) <= checklist.MAX_TEXT for i in items)
    assert checklist.parse("Open Chrome|[X]  done  thing| [ ]  ") == [
        {"text": "Open Chrome", "state": "todo"},
        {"text": "done thing", "state": "done"},
    ]
    assert checklist.parse("") == []


@pytest.mark.parametrize(
    ("reason", "held", "category"),
    [
        (UNKNOWN_FOCUS, False, "unknown_focus"),
        (UNKNOWN_FOCUS, True, "risk"),
        ('the focused element is text field "Message", where Return may send', False, "send"),
        ("sends: control+return", False, "send"),
        ("risk 0.82 >= 0.5", False, "risk"),
        ("deletes: shift+delete", False, "risk"),
        ('target is button "Delete"', False, "risk"),
        ("no usable risk score: local", False, "risk"),
        ("multiline text presses Return", False, "risk"),
    ],
)
def test_only_unknown_focus_and_send_are_ever_pre_approvable(reason, held, category):
    assert confirm_category(reason, held) == category


def test_the_end_of_a_task_says_how_it_was_checked():
    r = lambda status, p=None, summary="": SimpleNamespace(status=status, verified_p=p, summary=summary)  # noqa: E731
    assert verified(r("done", 0.91234, "Sent")) == {"status": "verified", "p": 0.912, "summary": "Sent"}
    assert verified(r("done")) == {"status": "unchecked", "p": None}
    assert verified(r("unverified", 0.2)) == {"status": "unverified", "p": 0.2}
    assert verified(r("stopped")) is None and verified(r("asked")) is None


def test_model_names_are_specs_only():
    assert model_names(planner="openrouter:anthropic/claude-haiku-5.5", checker="local", pointer=None) == {
        "planner": "openrouter:anthropic/claude-haiku-5.5",
        "checker": "local",
    }
    assert model_names(planner="  ") == {}
