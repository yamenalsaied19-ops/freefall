"""The app's local run traces: real events, no empty files, no typed text or keys."""

import json

from freefall.clock import SessionClock
from freefall.config import Config
from freefall.server.session import Session
from freefall.telemetry import KEEP_TRACES, Telemetry, mask_typed, read_run


def test_typed_text_is_kept_as_its_length():
    assert mask_typed('type #3 "my secret"') == 'type #3 "<9 chars>"'
    assert mask_typed('click 1 2; type "a \\"b\\" c" (ok)') == 'click 1 2; type "<9 chars>" (ok)'
    assert mask_typed("rejected 'type \"half a line") == "rejected 'type \"<11 chars>"
    assert mask_typed('press return\nopen "WhatsApp"') == 'press return\nopen "WhatsApp"'


def test_a_trace_scrubs_keys_and_starts_with_its_first_event(tmp_path, monkeypatch):
    monkeypatch.setenv("GEMINI_API_KEY", "AIza-not-a-real-key-0123456789")
    t = Telemetry(tmp_path / "runs", SessionClock(), session_id="20260101-000000-s_1", private=True)
    assert not (tmp_path / "runs").exists(), "a session that did nothing leaves no file"
    t.event("turn_done", text='type "hello"\n', nested=["AIza-not-a-real-key-0123456789"])
    t.close()
    t.event("late")
    (rec,) = read_run(t.path)
    assert rec["text"] == 'type "<5 chars>"\n' and "AIza" not in json.dumps(rec)


def test_only_the_newest_traces_are_kept(tmp_path):
    for i in range(KEEP_TRACES + 5):
        (tmp_path / f"20260101-{i:06d}-s_x.jsonl").write_text("{}\n")
    (tmp_path / "20260101-000000-abc123.jsonl").write_text("{}\n")  # a command-line run: not ours to delete
    t = Telemetry(tmp_path, SessionClock(), session_id="20270101-000000-s_new", private=True)
    t.event("x")
    t.close()
    assert len(list(tmp_path.glob("*-s_*.jsonl"))) == KEEP_TRACES
    assert (tmp_path / "20260101-000000-abc123.jsonl").exists()


def test_a_session_writes_why_its_task_ended(tmp_path):
    s = Session(Config(log_sessions=True, runs_dir=str(tmp_path)))

    class T:
        id = 1

    s.trace_end(T, "stopped", "the user moved the mouse or typed")
    s.telemetry.close()
    (rec,) = read_run(s.telemetry.path)
    assert rec["type"] == "task_end" and rec["why"] == "the user moved the mouse or typed"
