"""The planner loop.

Per turn: take the newest frame, build context, stream the model, parse each
complete line and push it onto a dispatch queue while the model keeps
writing. A single dispatcher task runs safety -> executor in order. After the
stream ends, wait for the screen to react, then start the next turn with the
newest frame, held modifiers and confirmed commands.
"""

from __future__ import annotations

import asyncio
import re
import sys
import time
from contextlib import nullcontext
from dataclasses import dataclass, field, replace
from typing import Callable, TextIO, Protocol

from ..console import pad, truncate
from ..act.events import HeldState, OSEvent
from ..act.executor import ExecResult, type_refusal
from ..act.focus import FrontApp, bring_to_front
from ..act.mapping import Mapping
from ..clock import ActionTiming, SessionClock
from .. import draw
from .. import answers, check, evidence, stability
from .. import checklist, engine_log, intent, ocr_quality, self_prompt, workbench
from ..commands import (
    BRAIN_ONLY_VERBS,
    GUIDE_VERBS,
    MAX_LABEL_CHARS,
    MAX_STROKE_POINTS,
    MAX_STROKES_PER_TURN,
    MUTATING,
    NORM1000,
    WORKBENCH_ASKS,
    WORKBENCH_VERBS,
    WEB_VERBS,
    IN_BRAIN_VERBS,
    Command,
    LineParser,
    Rejected,
    coordinate_space,
    element_name,
    element_describe,
    parse_line,
    quote,
)
from ..decide import base as dq
from ..decide.base import Decider
from ..open_links import SCHEME
from ..providers.base import (
    Message,
    Provider,
    ProviderError,
    model_problem,
    next_step,
    pause_delay,
    unreadable_reply,
)
from ..redact import error_text
from ..safety.gate import (
    AX_FOCUS_FAILED,
    CHORD_MODIFIERS,
    FOCUS_KEYS,
    MODIFIER_KEYS,
    SafetyGate,
    Verdict,
    leaves_field_at,
)
from ..safety.acting import acting
from ..safety.killswitch import KillSwitch
from ..tasks import TaskStore
from ..telemetry import Telemetry
from ..types import Frame
from ..platforms import resolve_platform
from .prompt import build_context, system_prompt
from .stream_guard import StreamGuard

DEICTIC = re.compile(r"\b(this|that|these|those|here|there|it)\b", re.I)
# How long a run or batch that ends on an error, a cancel or a closed
# connection waits for the move back and release that let go of the mouse.
LET_GO_TIMEOUT_S = 3.0
# `type "x\n"` and `type "x"` are the same action to the repeat guard.
TRAILING_TYPED = re.compile(r'(?:\\[nrt]|\s)+"$')
# No first token from the planner after this long: the app offers a faster
# model (V3 spec › Model problems: noticed at 8 s, offered at 20 s).
SLOW_MODEL_S = 20.0
# How long one task may wait in total for a model that is out (busy, down, no
# connection). The waits do not count against the task's own time limit.
MODEL_PAUSE_MAX_S = 600.0
# A refused `done` (unfinished steps, no visible effect, a check that did not
# agree, only a promise) gets this many more tries in one task, whatever the
# reasons: then the task ends as Not confirmed instead of claiming it again.
MAX_DONE_REPAIRS = 1
# Turns run out with open checklist steps: add EXTRA_TURNS (and time), at most
# MAX_EXTENSIONS times, only while the task's spend is under the app's budget.
EXTRA_TURNS = 8
EXTRA_SECONDS = 240.0
MAX_EXTENSIONS = 2
# Extend only while the task has spent less than this share of the budget
# left: the extra turns themselves cost money too.
EXTEND_BELOW = 0.8


def open_steps_feedback(steps: list[str]) -> str:
    listed = "; ".join(steps[:6])
    return (
        f"You wrote done, but your checklist still has unfinished steps: {listed}. "
        "Do them now and look at the result. Ticking a step does not do it: the screen is checked at the end. "
        "If a step turned out to be unneeded, send the checklist without it."
    )


PLAN_ONLY_NOTE = (
    "Plan only: no page was opened, no file was touched and no code ran, so there is no page text or result to read. "
    "Never say it was done and never invent what a page says. List the remaining steps, then write done with the plan."
)
CHECK_SAID_NO = (
    "You wrote done, but a check of the screen did not find the result. Look at the screenshot: finish what is "
    "missing another way, or say what went wrong. This is the last try."
)
NOT_CHECKED = "the model says it is done, but nothing could check it: look at the screen yourself"
PROMISE_FEEDBACK = (
    "You wrote done, but you only said you would do it: nothing was written and nothing on screen changed. "
    "A promise is not done. If the user asked you to write something (an ad, a reply, a summary) and named no "
    "app to put it in, write the complete text now in say lines, in the user's language, then done. "
    "Otherwise do the task with actions, then done."
)
# The CLI input monitor's interrupt for a key the user pressed. While a
# terminal confirmation is open it is the user's answer, not a takeover.
# The Return (or keypad Enter) that closed the prompt can reach the monitor's
# callback a little late: for ANSWER_GRACE_S after the prompt closes only
# those keys are still the answer; any other key is a takeover.
ANSWER_KEY = "user key_down"
ANSWER_GRACE_S = 0.1
RETURN_KEYCODES = frozenset({0x0D}) if sys.platform == "win32" else frozenset({36, 76})
# The sink saw a stop after its last await before posting the line: the
# line was never sent (server/dispatch.py WireSink.execute).
STOPPED_BEFORE_SEND = "stopped_before_send"
# A keyboard line after a terminal confirmation whose target app could not be
# brought back to the front (issue #236): refused, nothing typed.
TARGET_NOT_IN_FRONT = "target app is not in front; nothing was typed"
# After an approved click while a refocus is due: how long to wait for the
# app it brings forward to read back as frontmost (_retarget).
RETARGET_WAIT_S = 0.5
# Apps a pending click is never typed into, without asking (lower case):
# password, authorization and Touch ID sheets, Gatekeeper and other system
# dialogs, notification alerts. CoreServicesUIAgent's real id is
# com.apple.coreservices.uiagent; both spellings are listed.
ADOPT_NEVER = frozenset(
    {
        "com.apple.securityagent",
        "com.apple.coreservicesuiagent",
        "com.apple.coreservices.uiagent",
        "com.apple.usernotificationcenter",
        "com.apple.localauthentication.uiagent",
    }
)
RETARGET_POLL_S = 0.05
# Turns in a row whose every line was refused before a run stops as stuck
# (public #1226): a refused line never reaches the client, so the screen
# cannot change and more turns only repeat the refusal.
REFUSED_TURNS_LIMIT = 3
REFUSED_STUCK = "every line was refused"
# Told after an app opened in Background mode (the client said `open: app`).
BACKGROUND_OPENED = (
    "{line} ran. In Background mode the app opens but stays behind the window in front, so the screenshot "
    "may still show another app in front: that is expected. Keys and typing now go to it. Do not open it "
    "again to bring it forward; carry on with the task, or write done if opening it was the task."
)

# Roles that keep keyboard focus once clicked or pressed (Return there
# submits the field's form or does nothing; it presses no button).
# "field" and "combobox": the roles the Rust clients (Windows, Linux) report.
TEXT_ROLES = {"AXTextField", "AXTextArea", "AXSearchField", "AXComboBox", "field", "combobox"}


def moves_focus(cmd: Command) -> bool:
    """A line after which keyboard focus may be somewhere else: the client's
    last focus report no longer counts until a newer one arrives."""
    v, a = cmd.verb, cmd.args
    if v in ("el_focus", "el_type", "el_press", "click", "double", "drag", "open", "type"):
        return True
    if v in ("hold", "release"):
        # Any key but a lone modifier: arrows, Escape, letters with a held
        # Cmd (a shortcut may open a window) all may move focus.
        return a.get("key") == "all" or a.get("key") not in MODIFIER_KEYS
    # Every press but plain modifiers: arrows move through a list or a
    # dialog's buttons, Escape closes a sheet, Cmd+N opens a window.
    return v == "press" and not set(a["keys"]) <= MODIFIER_KEYS


def keeps_app(
    cmd: Command, hit: dict | None, focus: dict | None, held: frozenset[str], clicks_keep_app: bool = False
) -> bool:
    """A planned line after which keys surely still go to the same app:
    typing text, a move or scroll onto a known element of this turn's table
    (`hit`: the element under its point), a click or `#N` line on a text
    input when clicks cannot move the keys (`clicks_keep_app`), or a plain
    key (no Cmd, Control or Option) while the planned focus (`focus`) is a
    text input. Anything else may send keys elsewhere: open, a click on a
    button or link or on no known element, a shortcut, a held key or button,
    and a move or scroll over no known element. In Background mode the Mac
    client sends keys to the app last pointed at (`Executor.targetPID`), so a
    scroll over Slack makes that Slack even while Notes stays in front. In
    Drive with Screen capture a click is system-wide: on a part of the text
    area another window covers, it lands on that window and brings it
    forward, and keys follow the app in front."""
    v, a = cmd.verb, cmd.args
    if held & CHORD_MODIFIERS:
        return False
    if v in ("move", "scroll"):
        return "x" not in a or isinstance(hit, dict)
    if v in ("wait", "say", "note", "point", "inspect", "type"):
        return True
    if v in ("click", "double", "el_focus", "el_type", "el_press"):
        el = a.get("element") if v.startswith("el_") else hit
        return clicks_keep_app and isinstance(el, dict) and el.get("role") in TEXT_ROLES
    if v == "press":
        return not set(a["keys"]) & CHORD_MODIFIERS and isinstance(focus, dict) and focus.get("role") in TEXT_ROLES
    return False


def sends_keys(cmd: Command) -> bool:
    """A line whose input goes to the app with keyboard focus: type, press
    (key combos included), `type #N`, `press #N` and holding a key. A release
    is left out: letting go must always work."""
    if cmd.verb in ("type", "press", "el_type", "el_press"):
        return True
    return cmd.verb == "hold" and cmd.args.get("key") != "mouse"


@dataclass
class BrainConfig:
    max_turns: int = 6
    max_seconds: float = 120.0
    max_tokens: int = 600
    frames_per_turn: int = 1
    app_response_timeout_s: float = 1.5
    # What is left of the user's daily cap (session.create budget_usd): the
    # ceiling for extra turns. None: no cap (extra turns are still bounded).
    budget_usd: float | None = None
    dry_run: bool = True
    verify_done: bool = True
    done_threshold: float = 0.8  # step_done at or above this: confirmed. Below: never a success
    doubt_threshold: float = 0.5  # below this the check says no: one more try. Between the two it is unsure
    # After a turn that acted but did not say done, ask step_done about the
    # whole task while the next planner turn starts; at or above this the task
    # ends verified and that turn's commands never run. None disables it.
    early_done_threshold: float | None = 0.9
    replan_check: bool | None = None  # default: on in live mode only
    replan_min_area: float = 0.02  # changes smaller than this share of the frame never trigger needs_replan
    answer_wait_s: float = 90.0  # wait_answer: one period; Keep waiting adds one more, twice at most
    vision_read: bool = False  # wait_answer may ask the model to read the reply (the app's consent and cap)
    show_events: bool = True
    # How the planner writes X Y: "auto" (the provider's convention), "pixels"
    # or "norm1000" (a 0-1000 grid, converted to the frame's pixels).
    coordinate_space: str = "auto"
    # The user's spoken language (ISO 639-1, "" = not set): a hint in the
    # planner prompt. Command words stay English whatever it is.
    language: str = ""
    # Guide mode: the teaching prompt, and every line outside GUIDE_VERBS is
    # refused here before the safety gate or the client sees it. A turn that
    # does not ask to inspect ends the run: the user acts next.
    guide: bool = False
    # The client's OS from session.create: macos, windows or linux. The
    # planner prompt names ctrl shortcuts instead of cmd off macOS.
    platform: str | None = None  # None: the brain's own OS (platforms.py)
    # The client draws every shape, the answer card and ink (capability
    # `draw`). Off: only point and the four v1 ink lines go out; other draw
    # lines are refused here with feedback.
    draw: bool = True
    # The model sees its own drawings in the screenshots (the client lets
    # the drawing layer into capture). The prompt says which marks are its own.
    draw_visible: bool = False
    # The Freefall app client runs the lines: it can `open "Name"` (prompt.py).
    app_client: bool = False
    # Background mode: input goes to one app's pid, so global shortcuts
    # (Spotlight, Start, the app switcher) never reach the system. They are
    # refused here with feedback, and the rest of that turn is skipped: its
    # typing would land in the target app instead.
    background: bool = False
    # The longest a run waits while the client holds screen frames (it
    # cannot hide a password field, or Accessibility is off) before it stops
    # and names the cause.
    frames_held_max_s: float = 30.0
    # Drive in Private mode (one shared app): keys go to that app's pid, so
    # system shortcuts and screenshot chords would do nothing or, posted to
    # the system, reach another app or copy the whole screen. Refused here
    # like Background's, with the rest of that turn.
    private_drive: bool = False


# macOS chords loginwindow handles even when posted to one app's process
# (verified: control+cmd+q sent to a single pid locks the screen): lock,
# log out, Force Quit, sleep, restart and shut down. Never sent in Background
# or Private Drive; the client refuses them in every acting mode too.
SESSION_COMBOS_MACOS = [
    {"control", "cmd", "q"},
    {"cmd", "shift", "q"},
    {"cmd", "option", "shift", "q"},
    {"cmd", "option", "escape"},
    {"cmd", "option", "shift", "escape"},
]

# Also handled by the system on macOS: the Dock, VoiceOver and the keyboard
# focus keys (menu bar, Dock, status menus).
SYSTEM_COMBOS_MACOS = [
    {"cmd", "option", "d"},
    {"cmd", "f5"},
    {"cmd", "option", "f5"},
    {"control", "f2"},
    {"control", "f3"},
    {"control", "f8"},
]

# Shortcuts the system handles, not the app in front, per platform. Key names
# are the parsed ones: win and super are `cmd`, alt is `option`, ctrl is
# `control`. control+space is left out on purpose: in an editor it is the
# app's own completion shortcut.
GLOBAL_COMBOS = {
    "macos": [
        {"cmd", "space"},
        {"cmd", "option", "space"},
        {"cmd", "tab"},
        {"cmd", "shift", "tab"},
        *SESSION_COMBOS_MACOS,
        *SYSTEM_COMBOS_MACOS,
    ],
    "windows": [
        {"cmd"},
        {"cmd", "s"},
        {"cmd", "r"},
        {"cmd", "tab"},
        {"control", "escape"},
        {"option", "tab"},
        {"option", "shift", "tab"},
    ],
    "linux": [
        {"cmd"},
        {"cmd", "space"},
        {"cmd", "tab"},
        {"option", "tab"},
        {"option", "shift", "tab"},
        {"option", "f2"},
    ],
}


# macOS screenshot chords: cmd+shift+3/4/5 save or (with control) copy
# the whole screen or a part of it, outside the shared app.
SCREENSHOT_COMBOS = [{"cmd", "shift", k} | c for k in ("3", "4", "5") for c in (set(), {"control"})]


def chord_keys(keys: list[str]) -> set[str]:
    """The keys of a chord as compared: right-hand modifiers as left, fn and
    globe dropped (only control, cmd, option, shift and the main key count)."""
    out = {k.removeprefix("right") if k.startswith("right") and k != "right" else k for k in keys}
    return out - {"fn", "globe"}


def private_drive_shortcut(cmd: Command, platform: str | None = None) -> bool:
    """True for a `press` Private Drive refuses: a system-wide shortcut, or
    on macOS a screenshot chord."""
    if global_shortcut(cmd, platform):
        return True
    if cmd.verb != "press" or resolve_platform(platform) != "macos":
        return False
    keys = chord_keys(cmd.args["keys"])
    return keys in SCREENSHOT_COMBOS


def global_shortcut(cmd: Command, platform: str | None = None) -> bool:
    """True for a `press` of a system-wide shortcut on this platform, such as
    cmd+space on macOS or win or alt+tab on Windows."""
    if cmd.verb != "press":
        return False
    keys = chord_keys(cmd.args["keys"])
    return keys in GLOBAL_COMBOS[resolve_platform(platform)]


def same_app(opened: str, front: str) -> bool:
    """Is `front` (the frontmost app's name) what `open "opened"` asked for?
    Loose: "Chrome" matches "Google Chrome"; a folder opens in Finder."""
    a = opened.strip().lower().removesuffix(".app").strip()
    b = front.strip().lower().removesuffix(".app").strip()
    return bool(a and b) and (a in b or b in a or b == "finder")


@dataclass
class RunResult:
    status: str  # done | asked | unverified | max_turns | timeout | stopped | stuck | error
    summary: str = ""
    turns: int = 0
    commands: int = 0
    timings: list[ActionTiming] = field(default_factory=list)
    error: str | None = None
    verified_p: float | None = None  # step_done probability when the model said done
    # The one outcome the user sees (evidence.py): answered | done_verified |
    # sent_unconfirmed | couldnt_finish. Set when the run ends.
    outcome: str = ""
    # A model failure in plain words (providers/base.py MODEL_PROBLEMS):
    # credits | busy | down | key, or "" for any other failure.
    model_problem: str = ""
    # check.py: what on the screen proves the done, or what is missing.
    evidence: dict[str, str] | None = None
    # status "error": the provider's name ("openai:gpt-6-luna") when the model
    # call itself failed (bad key, rate limit, network, a reply that could not
    # be read); "" for any other failure.
    failed_model: str = ""


class Printer:
    def __init__(self, clock: SessionClock, out: TextIO | None = None):
        self.clock = clock
        self.out = out or sys.stdout

    def __call__(self, msg: str) -> None:
        self.out.write(f"[{self.clock.now():7.3f}] {msg}\n")
        self.out.flush()

    def raw(self, msg: str) -> None:
        self.out.write(msg + "\n")
        self.out.flush()


def _mono_to_session(clock: SessionClock, mono: float | None) -> float | None:
    return None if mono is None else clock.from_mono(mono)


class FrameSource(Protocol):
    def latest(self, n: int = 1) -> list[Frame]: ...
    def newest(self) -> Frame | None: ...
    async def wait_first(self, timeout: float = 5) -> Frame | None: ...
    async def wait_change_after(self, t: float, timeout: float, client_t: float | None = None) -> Frame | None: ...
    async def wait_for(self, predicate, timeout: float, poll: float | None = None) -> Frame | None: ...


class CommandSink(Protocol):
    held: HeldState
    killswitch: KillSwitch

    async def execute(self, cmd: Command, frame: Frame | None) -> ExecResult: ...
    def release_all(self) -> list[OSEvent]: ...


class Brain:
    # A mutating line, or a line a `point` returns, that is denied, declined
    # or fails stops the run (public #296): the lines after it were planned
    # on it having run, and a failed `open` would leave queued typing aimed
    # at the previous app. The server's brain stops or recovers on each line
    # in its own _dispatch.
    stops_on_refused_line = True

    def __init__(
        self,
        *,
        provider: Provider,
        decider: Decider | None,
        ring: FrameSource,
        executor: CommandSink,
        gate: SafetyGate,
        clock: SessionClock,
        telemetry: Telemetry | None = None,
        tasks: TaskStore | None = None,
        killswitch: KillSwitch | None = None,
        config: BrainConfig | None = None,
        printer: Printer | Callable[[str], None] | None = None,
        cursor: Callable[[], tuple[float, float]] | None = None,
        ax_chain: Callable[[float, float], list] | None = None,
        user_idle: Callable[[], float] | None = None,
        pointer=None,
        elements=None,
        app_notes=None,
        front_app: FrontApp | None = None,
        frames_held: Callable[[], tuple[str, float] | None] | None = None,
        frame_ready: Callable[[Frame], bool] | None = None,
    ):
        self.provider = provider
        # (reason, brain time the hold was reported) while the client holds
        # screen frames, else None (server/session.py). No turn plans on, and
        # no done is judged from, a frame that arrived before the hold.
        self.frames_held = frames_held
        self._verify_held: str | None = None  # why the last done check was not judged
        self.frame_ready = frame_ready
        # Reads and activates the frontmost app (act/focus.py); the CLI sets
        # it in live mode. None: keyboard lines are never refocused.
        self.front_app = front_app
        # Issue #236. When a terminal confirmation opens, the app in front
        # (the target) is recorded; when it closes, the app the user answered
        # in. An approved click after it records the app it brought forward
        # (`_retarget`). Until a keyboard line has been refocused,
        # `_refocus_due` is set.
        self._refocus_due = False
        self._refocus_target: int | None = None
        self._answered_in: int | None = None
        # The target this line was refocused to; re-read right before the send.
        self._send_to: int | None = None
        # An approved click left the app the user answered in (the terminal)
        # in front for the whole retarget wait: the app it brings, if any,
        # is not known yet. The next keyboard line adopts an app that is
        # neither the old target nor the terminal, else it is refused.
        self._target_pending = False
        # The user's per-app notes (app_notes.AppNotes); None = none sent.
        self.app_notes = app_notes
        # Pointer lane for `point "..."` lines; None = not available here.
        self.pointer = pointer
        # Accessibility element tables from the client (elements.ElementStore);
        # None = no tables here, coordinates only.
        self.elements = elements
        self.table = None  # the table shown to the model this turn
        # Where the pointer and keyboard focus will be once the lines assessed
        # so far have run (safety gate targets, `_plan`), and where the
        # held mouse button went down.
        self._pointer_at: tuple[int, int] | None = None
        self._focus: dict | None = None  # planned keyboard focus, None = unknown
        self._client_stale = False  # a line planned this turn moves focus: the client's report is old
        self._planned_held: set[str] = set()  # keys held once the planned lines have run
        # Bundle id of the app in front when the turn began, until a planned
        # line may bring another forward (`_plan`); None = unknown.
        self._plan_app: str | None = None
        self._hold_points: dict[int, tuple[int, int] | None] = {}  # id(hold mouse line) -> where it presses
        self._held_at: tuple[int, int] | None = None  # where the held mouse button went down
        self._focus_moved_t = 0.0  # monotonic time the last focus-moving line ran
        self._releasing = False  # letting go of a held mouse button as a run ends: the stop checks let it through
        self._moving_back = False  # the let-go move back is out and has not finished
        self.decider = decider
        self.ring = ring
        self.space = coordinate_space(provider, (config or BrainConfig()).coordinate_space)
        self.executor = executor
        self.gate = gate
        self.clock = clock
        self.telemetry = telemetry
        self.tasks = tasks or TaskStore()
        self.note_task_id: int | None = None  # the CLI shares its database with other processes
        self.killswitch = killswitch or executor.killswitch
        self.cfg = config or BrainConfig()
        self.print = printer or Printer(clock)
        self.cursor = cursor
        self.ax_chain = ax_chain
        self.user_idle = user_idle
        self.confirmed: list[str] = []
        self.feedback: list[str] = []
        self.transcript: list[str] = []
        self.hints: list[str] = []
        # Hints that go to the model but stay out of run logs (the user's memory).
        self.private_hints: list[str] = []
        self.timings: list[ActionTiming] = []
        self.extra_images: list[Frame] = []
        self.interrupted = asyncio.Event()
        # A terminal confirmation is open, and when the last one opened and
        # closed (time.monotonic): see ANSWER_KEY and _answers_prompt.
        self._answering = False
        self._asked_t = float("inf")
        self._answered_t = float("-inf")
        # User takeovers that were not ignored: the CLI stops a type line
        # when this changes while it types (Executor.user_event_count).
        self.takeovers = 0
        self.task_from_partial = False
        self._done_summary: str | None = None
        self._last_dispatch_t: float | None = None
        self._last_dispatch_client_t: float | None = None  # the client's own clock (ack `at`)
        self._last_posted_client_t: float | None = None  # same, for _last_mutating_cmd only
        self._last_mutating_cmd: Command | None = None
        # The evidence contract (evidence.py): did anything act, or send, in
        # this run; how many times a done was refused as a mere promise.
        self._acted_in_run = False
        self._sent_in_run = False
        # The no-effect guard: the screen's perceptual hash and window count
        # when the turn began (stability.py), so a caret blink is not progress.
        self._turn_start: tuple[int | None, object] = (None, None)
        # A stronger planner the app allows for this run (session.create
        # escalate_to, within the daily cap): (spec, factory). Used once.
        self.escalation: tuple[str, object] | None = None
        self.escalated: str | None = None
        # wait_answer (answers.py): "keep" or "cancel" from the app, the
        # reply read (text, source), or how the wait ended without one.
        self.wait_control: asyncio.Queue[str] = asyncio.Queue()
        self.steered: list[str] = []  # the user's corrections during this run
        # The user's own words from earlier turns (the session sets them):
        # with the task, the only places an `open` target may come from.
        self.user_sources: list[str] = []
        # Qudra's immediately preceding turn (the session sets it): a
        # confirmation or delegation may take an `open` target from what was
        # proposed there, never from a guess.
        self.proposal_sources: list[str] = []
        # On for a model-planned task in the app (the session turns it on):
        # instant commands, routines and the terminal run the user's own lines.
        self.check_open_targets = False
        self._answer_before: Frame | None = None
        self.ocr_problem: str | None = None  # "language_missing": Windows has no OCR for the reply's language
        self._open_tried = False  # an `open` line ran, or the Start menu was refused once
        self._done_repairs = 0  # refused dones that got another try (MAX_DONE_REPAIRS)
        # Checker C (check.py): the planner's own model picks proof out of what
        # was read from the screen, and code looks it up. The session turns it
        # on where no separate checker model judges the end.
        self.self_check = False
        self._facts: list[check.Fact] = []  # the text on screen when this turn began
        self._steps: list[dict] = []  # steps whose effect the next look at the screen shows
        self._seen_windows: list[check.Fact] = []  # windows that came to the front in this task
        self._sent_before: list[check.Fact] | None = None  # the text on screen before the last send
        self._missing: str | None = None  # what the last check did not find
        self._evidence: dict[str, str] | None = None
        self._web_checked = False
        self._held_says: list[str] = []  # success claims kept back until the check at the end
        self._pending_ticks: list[dict] | None = (
            None  # a checklist sent with an action: shown once a newer screen was seen
        )
        self._skip_why = "interrupted"  # why the rest of this turn's lines are skipped
        self._user_took_over = False
        self.hold_deadline: Callable[[bool], None] | None = (
            None  # the session's time limit, off while the task waits for the user
        )
        self._extensions = 0
        # What this task has spent so far in USD (None: not known); the session sets it.
        self.spent: Callable[[], float | None] = lambda: None
        self._answer: tuple[str, str] | None = None
        self._wait_end: str | None = None
        self._changes_at_mutation: int | None = None  # the ring's change count before that command
        self._seq_at_mutation: int | None = None  # the ring's newest frame seq before that command
        self._watchers: list[asyncio.Task] = []  # app-response clocks, outlive their turn
        self._hold: asyncio.Event | None = None  # set = the next turn's commands may run
        self._turn_mutated = False
        self._model_failed = False  # the last turn ended because the model call failed
        self._turn_commands = 0  # command lines of the current turn handed to the dispatcher
        self._blip_sleep = self._pause_sleep  # the wait while the model is out; tests replace it
        self.local_model = False  # the model runs on this computer: a second timeout in a row means it is too slow
        self.extend_deadline: Callable[[float], None] | None = None  # the session's own time limit, moved by a pause
        self.last_point = None  # PointResult of the last `point` line
        self._inspected = False  # guide: this turn asked to inspect, so another turn follows
        self._showed = False  # guide: this turn had a line that was not refused
        self._refused_turn = False  # background: a global shortcut was refused, skip the rest of the turn
        self._turn_refused_reason: str | None = None  # refusal code of that line (for the stuck reason)
        self._refused_reasons: list[str] = []  # refusal codes of this refused streak
        self._last_turn_said: list[str] = []  # say lines of the immediately preceding turn
        self._said_seen = 0
        # Mouse drawing this turn (commands.MAX_STROKES_PER_TURN, MAX_STROKE_POINTS):
        # strokes started, move points in the stroke held now, and whether a
        # line went past a limit (the rest of the turn is skipped).
        self._turn_strokes = 0
        self._stroke_points = 0
        self._stroke_capped = False
        self._opened: str | None = None  # name of the last `open "..."` that ran
        self.said: list[str] = []  # say lines, in order (guide answers, follow-up context)
        # Verbs this turn ran (refused and denied lines included): a turn of
        # only say (and note/task) lines is a question to the user.
        self._turn_verbs: set[str] = set()
        self._checklist_items: list[dict] = []
        # The workbench (workbench.py): the user's answer to this task's one
        # question before code runs or files are written (None: not asked
        # yet), and whether a workbench step succeeded in this run.
        self._workbench_allowed: bool | None = None
        self._worked_in_run = False
        self._web_changed = False  # it clicked, typed or chose on a page
        self._web_effect = False  # it did what the user had to allow (a submit, a payment)
        self._web_target = ""  # what the last web line acted on, for the app's step card
        self.draw_budget = draw.DrawBudget()
        # Repeated-step guard: the action lines of this turn and of the last
        # turn that acted, and how many turns in a row repeated them.
        self._turn_actions: list[str] = []
        self._prev_actions: list[str] = []
        self._repeat_streak = 0
        self._refused_streak = 0  # turns in a row that ran nothing because every line was refused
        self.replans_skipped = 0  # stale-plan checks the element table answered without a frame upload
        # Areas (changed_rect) that changed on their own during this task, not
        # right after an action: a video, a ticker, an animated ad.
        self._changing_areas: list[list[int]] = []
        self._repeat_blocked: list[str] = []  # display lines for the stuck result

    # ------------------------------------------------------------------ utils
    def _log(self, type_: str, **fields) -> None:
        if self.telemetry:
            self.telemetry.event(type_, **fields)

    def _answers_prompt(self, keycode: int | None, at: float) -> bool:
        """Was a key pressed at `at` (time.monotonic, on the monitor's
        thread) part of the answer to a terminal confirmation? The loop may
        handle the key's callback long after it was pressed (it is busy
        posting a typed chunk), so the window is judged by when the key was
        pressed, never by when the loop got to it."""
        if at < self._asked_t:
            # Pressed before the last prompt opened, even when the loop
            # handles it only while that prompt is open: a takeover.
            return False
        if self._answering:
            return True
        # Any key pressed while the prompt was open, or a Return or keypad
        # Enter that came up to ANSWER_GRACE_S after it closed (also one that
        # reads the same time as the close on a 15.6 ms Windows clock). Any
        # other key at or after the close is a takeover.
        return at < self._answered_t or (keycode in RETURN_KEYCODES and at - self._answered_t < ANSWER_GRACE_S)

    def interrupt(self, reason: str = "user input", keycode: int | None = None, at: float | None = None) -> None:
        """Called from the input monitor (on the loop) when the user takes
        over. `at`: time.monotonic when the key was pressed (None: now)."""
        if reason == ANSWER_KEY and self._answers_prompt(keycode, time.monotonic() if at is None else at):
            # The user is typing the answer to a terminal confirmation (y,
            # Return), or its Return arrived late: not a takeover. The kill
            # switch (Esc twice) and a mouse takeover still stop the line.
            self._log("interrupt_ignored", reason=reason)
            return
        if reason.startswith("user"):
            self.takeovers += 1
            if self._target_pending:
                # Issue #236: after the user takes over, the app a pending
                # click may bring is never adopted, and the old target is not
                # typed into either: no target until the next prompt records
                # one, so a keyboard line before it is refused (log only).
                self._target_pending = False
                self._refocus_target = None
                self._log("refocus", line="", result="pending_cleared", reason=reason)
        if reason == "command rejected":
            self._skip_why = "an earlier line did not run"
        elif reason == "needs_replan":
            self._skip_why = "the screen changed"
        else:
            self._skip_why = "interrupted"
            self._user_took_over = True
        self.interrupted.set()
        self._log("interrupt", reason=reason)

    def add_utterance(self, text: str) -> None:
        """Final transcript. If the task started from a partial, upgrade it."""
        self.transcript.append(text)
        if self.task_from_partial and getattr(self, "task", None):
            self.task_from_partial = False
            if text.strip() != self.task.strip():
                self.feedback.append(f"The user finished speaking; full request: {text!r}")
                self.task = text

    def _cursor_px(self, frame: Frame) -> tuple[int, int] | None:
        if not self.cursor or frame.display is None:
            return None
        try:
            gx, gy = self.cursor()
        except Exception:
            return None
        return Mapping.for_frame(frame).to_shot(gx, gy)

    async def _decide(self, questions, *, text: str, images=()) -> list | None:
        if self.decider is None:
            return None
        t0 = time.perf_counter()
        try:
            # asyncio.timeout, not wait_for: on Python 3.11 wait_for drops a
            # cancel that lands as the answer arrives (tests/test_no_wait_for.py).
            async with asyncio.timeout(8.0):
                answers = await self.decider.decide(questions, text=text, images=list(images))
        except Exception as exc:
            self.print(f"decide {','.join(q.name for q in questions)} failed: {type(exc).__name__}: {str(exc)[:120]}")
            self._log("decision_error", questions=[q.name for q in questions], error=str(exc)[:300])
            return None
        ms = (time.perf_counter() - t0) * 1000
        self._log(
            "decision",
            backend=getattr(self.decider, "name", ""),
            ms=round(ms, 1),
            answers=[{k: v for k, v in a.__dict__.items() if v is not None} for a in answers],
        )
        return answers

    # --------------------------------------------------------------- grounding
    async def ground_target(self, utterance: str, frame: Frame) -> None:
        """Resolve 'this/that' to an AX element near the cursor via `target`."""
        if not DEICTIC.search(utterance) or not self.ax_chain or not self.cursor or frame.display is None:
            return
        try:
            gx, gy = self.cursor()
            chain = self.ax_chain(gx, gy)
        except Exception:
            return
        labels, seen = [], set()
        for el in chain:
            lbl = el.label()
            if lbl not in seen:
                seen.add(lbl)
                labels.append((lbl, el))
        if len(labels) < 2:
            if labels:
                self.hints.append(f"Element under the cursor: {labels[0][0]}")
            return
        answers = await self._decide(
            [dq.target([l for l, _ in labels])], text=f"User said: {utterance}", images=[frame]
        )
        if not answers or answers[0].choice is None:
            return
        el = dict(labels)[answers[0].choice]
        m = Mapping.for_frame(frame)
        center = m.to_shot(el.x + el.w / 2, el.y + el.h / 2) if el.w else None
        if center and self.space == NORM1000:
            center = (round(center[0] * 1000 / frame.width), round(center[1] * 1000 / frame.height))
        where = f" at {center[0]} {center[1]}" if center else ""
        self.hints.append(f"User most likely means: {answers[0].choice}{where}")
        self.print(f"target -> {answers[0].choice}{where}")

    # ---------------------------------------------------------------- dispatch
    def refuses(self, cmd: Command) -> bool:
        """Guide mode never acts: True for every line it does not allow.
        Background mode: True for global shortcuts and the rest of their turn,
        but never for the move back and release that let go of the mouse.
        After a refusal skips the rest of a turn, a release line still runs:
        letting go of what is held always does (as `_stroke_limit`), so a
        `hold shift` before the refused line is not left down."""
        if self._refused_turn and not self.cfg.guide and self._lets_go(cmd):
            return False
        if (
            self.cfg.background
            and not self._releasing
            and (self._refused_turn or global_shortcut(cmd, self.cfg.platform))
        ):
            return True
        if (
            self.cfg.private_drive
            and not self._releasing
            and (self._refused_turn or private_drive_shortcut(cmd, self.cfg.platform))
        ):
            return True
        if not self.cfg.guide and not self._releasing and (self._refused_turn or self._type_too_long(cmd)):
            return True  # a type line too long for this backend, and the rest of its turn
        if not self.cfg.guide and not self._releasing and self._self_prompt(cmd):
            return True  # the planner's own words typed into an app
        if not self.cfg.guide and not self._releasing and self._unknown_open(cmd):
            return True  # an app or site the user never named (the Roblox bug)
        if not self.cfg.guide and not self._releasing and self._start_menu_first(cmd):
            return True  # `open "Name"` first
        return self.cfg.guide and cmd.verb not in GUIDE_VERBS

    def _lets_go(self, cmd: Command) -> bool:
        """A release that lets go of something: any key, or the mouse while it is held."""
        if cmd.verb != "release":
            return False
        return cmd.args.get("key") != "mouse" or self._held_at is not None or self.gate.mouse_held()

    def _type_too_long(self, cmd: Command) -> str | None:
        """The refusal for a `type` line longer than the backend types in one
        line (Windows: `max_type_chars`, public #1260), else None. Refused here,
        not by the executor, so the run goes on and the model splits the text."""
        limit = getattr(getattr(self.executor, "backend", None), "max_type_chars", None)
        if cmd.verb != "type" or limit is None:
            return None
        return type_refusal(len(cmd.args.get("text", "")), limit)

    def _self_prompt(self, cmd: Command) -> str | None:
        if cmd.verb not in ("type", "el_type"):
            return None
        return self_prompt.why(cmd.args.get("text", ""), getattr(self, "task", "") or "")

    def _note_refusal(self, reason: str) -> None:
        """The first refusal code of this turn (for the stuck reason)."""
        if self._turn_refused_reason is None:
            self._turn_refused_reason = reason

    def _confirmed(self) -> bool:
        """The user's current reply confirms or delegates: "اي", "نفذ",
        "اللي بدك ياه", "choose for me"."""
        texts = [getattr(self, "task", "") or "", *self.transcript[-1:], *self.steered[-1:]]
        return any(intent.is_followup(t) for t in texts if isinstance(t, str))

    def _unknown_open(self, cmd: Command) -> bool:
        """`open` of an app or address nobody gave: not in the task, the
        user's earlier words, their corrections, the screen's elements or what
        Qudra itself proposed in the immediately preceding turn when the user
        confirms it."""
        if cmd.verb != "open" or not self.check_open_targets:
            return False
        target = str(cmd.args.get("target") or cmd.args.get("name") or cmd.args.get("text") or "")
        if not target:
            return False
        screen = [t for _, t in self._answer_items()] if hasattr(self, "table") else []
        sources = [getattr(self, "task", "") or ""] + self.transcript + self.steered + self.user_sources + screen
        if self._confirmed():
            sources = sources + self.proposal_sources + self._last_turn_said
        return not intent.target_known(target, sources)

    def _start_menu_first(self, cmd: Command) -> bool:
        """The Start menu before `open` was tried: slower, and for an app that
        is not there Return searches the web in the user's browser. Refused
        once per task; after that, or after any `open`, it is allowed."""
        return (
            cmd.verb == "press"
            and cmd.args["keys"] == ["cmd"]
            and self.cfg.app_client
            and not self.cfg.dry_run
            and not (self.cfg.background or self.cfg.private_drive)
            and resolve_platform(self.cfg.platform) == "windows"
            and not self._open_tried
        )

    def _not_run(self, cmd: Command) -> None:
        """A line that did not run (refused, skipped, denied or failed) was
        planned at stream time as if it would: drop the focus it planned."""
        if moves_focus(cmd):
            self._focus = None

    def _refuse(self, cmd: Command, timing: ActionTiming, assessment: asyncio.Task | None) -> None:
        self._not_run(cmd)
        if assessment is not None:
            assessment.cancel()
        timing.dispatched_t = self.clock.now()
        timing.extra["verdict"] = "deny"
        if not self.cfg.guide:
            # Background: never a `done` from a turn whose plan could not run.
            if self._refused_turn:
                self.confirmed.append(f"{cmd.as_written} (skipped: an earlier line was refused)")
            else:
                self._refused_turn = True
                if self._unknown_open(cmd):
                    self._note_refusal("open_unknown_refused")
                    self.confirmed.append(f"{cmd.as_written} (refused: the user never named it)")
                    self.feedback.append(
                        f"{cmd.as_written} refused: the user never named that app or site, so it is a guess. "
                        "If the request has no clear app, file, site or task, ask the user one short question "
                        "with say, in their language, and end the turn. The rest of that turn was skipped."
                    )
                    self.print(f"  REFUSED {cmd.raw}: not named by the user")
                    self._log("open_unknown_refused")
                    self._finish_timing(timing)
                    return
                if self._start_menu_first(cmd):
                    self._open_tried = True  # refused once: the next one runs
                    self._note_refusal("open_first")
                    self.confirmed.append(f"{cmd.as_written} (refused: open first)")
                    self.feedback.append(
                        f'{cmd.as_written} did not run: write open "Name" (the app\'s own name, for example '
                        'open "Calculator") instead of searching the Start menu; it is faster and says when there '
                        "is no such app. Only if open fails, press win. The rest of that turn was skipped."
                    )
                    self._log("open_first")
                    self._finish_timing(timing)
                    return
                if (why := self._self_prompt(cmd)) is not None:
                    self._note_refusal("self_prompt_refused")
                    self.confirmed.append("type [redacted] (refused: the planner's own words)")
                    self.feedback.append(self_prompt.FEEDBACK.format(why=why))
                    self.print(f"  REFUSED type: {why}")
                    self._log("self_prompt_refused", reason=why)
                    self._finish_timing(timing)
                    return
                if (why := self._type_too_long(cmd)) is not None:
                    self._note_refusal("type_too_long")
                    n = len(cmd.args.get("text", ""))
                    self.confirmed.append(f"type ({n} characters) (refused: too long for one type line)")
                    self.feedback.append(f"{why} The rest of that turn was skipped.")
                    self.print(f"  REFUSED type of {n} characters: too long for one type line")
                    self._log("type_too_long", chars=n)
                    self._finish_timing(timing)
                    return
                if self.cfg.private_drive:
                    self._note_refusal("private_refused")
                    self.confirmed.append(f"{cmd.as_written} (refused: private mode)")
                    if resolve_platform(self.cfg.platform) == "macos":
                        why = (
                            "in Private mode keys go only to the shared app, so system shortcuts (app search, "
                            "the app switcher) and screenshots do nothing"
                        )
                    else:
                        why = "in Private mode system shortcuts and screenshots are not sent"
                    self.feedback.append(
                        f"{cmd.as_written} refused: {why}. Work inside the shared app. "
                        "The rest of that turn was skipped."
                    )
                    self.print(f"  REFUSED {cmd.raw}: private mode")
                    self._log("private_refused", line=cmd.raw)
                    self._finish_timing(timing)
                    return
                self._note_refusal("background_refused")
                self.confirmed.append(f"{cmd.as_written} (refused: background mode)")
                can_open = self.cfg.app_client and resolve_platform(self.cfg.platform) == "macos"
                how = (
                    'To launch or switch to an app write open "App Name".'
                    if can_open
                    else "Work inside the app you are given, or click inside one of its windows."
                )
                self.feedback.append(
                    f"{cmd.as_written} refused: in Background mode keys reach only the app in front, so system "
                    f"shortcuts (app search, the app switcher) do nothing. {how} The rest of that turn was skipped."
                )
                self.print(f"  REFUSED {cmd.raw}: background mode")
                self._log("background_refused", line=cmd.raw)
            self._finish_timing(timing)
            return
        self._note_refusal("guide_refused")
        self.confirmed.append(f"{cmd.as_written} (refused: guide mode never acts)")
        self.feedback.append(
            f"{cmd.as_written} refused: Guide mode never acts. Show it with point, circle or arrow "
            "and let the user do it."
        )
        self.print(f"  REFUSED {cmd.raw}: guide mode")
        self._log("guide_refused", line=cmd.raw)
        self._finish_timing(timing)

    def refuses_draw(self, cmd: Command, timing: ActionTiming, assessment: asyncio.Task | None) -> bool:
        """Check a draw line once (capability and limits). True: refused here,
        with feedback for the model; the run goes on (a drawing is not an action)."""
        if cmd.verb not in draw.ALL_DRAW_VERBS:
            return False
        timing.extra["draw_checked"] = True
        why = self._draw_refusal(cmd)
        if why is None:
            return False
        if assessment is not None:
            assessment.cancel()
        timing.dispatched_t = self.clock.now()
        timing.extra["verdict"] = "deny"
        timing.extra["soft"] = True
        self.confirmed.append(f"{cmd.as_written} (not drawn: {why})")
        self.feedback.append(f"{cmd.as_written} not drawn: {why}")
        self.print(f"  NOT DRAWN {cmd.raw}: {why}")
        self._log("draw_refused", line=cmd.raw, reason=why)
        self._finish_timing(timing)
        return True

    def skips_past_stroke_limit(self, cmd: Command, timing: ActionTiming, assessment: asyncio.Task | None) -> bool:
        """Count a line against this turn's mouse-drawing limits, once, in
        command order. True: it went past a limit, or an earlier line did, so
        it is skipped. A drawing is otherwise bounded only by the model's
        reply, and the prompt's limit is only text. Not a denial: the run goes
        on, and the model finishes the drawing on the next turn."""
        timing.extra["stroke_checked"] = True
        why = self._stroke_limit(cmd)
        if why is None:
            return False
        first = not self._stroke_capped
        self._stroke_capped = True
        self._not_run(cmd)
        if assessment is not None:
            assessment.cancel()
        if cmd.verb == "hold" and cmd.args.get("key") == "mouse":
            self._hold_points.pop(id(cmd), None)
            self._planned_held.discard("mouse")  # the button never goes down
        timing.dispatched_t = self.clock.now()
        timing.extra["verdict"] = "deny"
        timing.extra["soft"] = True
        timing.extra["stroke_limit"] = True
        self.confirmed.append(f"{cmd.as_written} (skipped: {why})")
        if first:
            self.feedback.append(
                f"{cmd.as_written} and the rest of that turn were skipped: {why}. One turn draws at most "
                f"{MAX_STROKES_PER_TURN} strokes and {MAX_STROKE_POINTS} move points in one stroke; "
                "look at the new screenshot and draw the rest now."
            )
            self.print(f"  SKIPPED {cmd.raw}: {why}")
            self._log("stroke_limit", line=cmd.raw, reason=why)
        self._finish_timing(timing)
        return True

    def _stroke_limit(self, cmd: Command) -> str | None:
        """Why a line may not run under this turn's drawing limits, or None.
        Counts strokes (`drag`, `hold mouse`) and moves while the button is
        held. Once a line went past, every later line of the turn is skipped,
        except a release: letting go of what is held always runs."""
        held = self._held_at is not None or self.gate.mouse_held()
        if self._stroke_capped:
            if cmd.verb == "release" and (cmd.args.get("key") != "mouse" or held):
                return None
            return "an earlier line went past the drawing limit"
        if cmd.verb == "drag" or (cmd.verb == "hold" and cmd.args.get("key") == "mouse"):
            if self._turn_strokes >= MAX_STROKES_PER_TURN:
                return f"more than {MAX_STROKES_PER_TURN} strokes in one turn"
            self._turn_strokes += 1
            if cmd.verb == "hold":
                self._stroke_points = 0
        elif cmd.verb == "move" and held:
            if self._stroke_points >= MAX_STROKE_POINTS:
                return f"more than {MAX_STROKE_POINTS} move points in one stroke"
            self._stroke_points += 1
        return None

    def _draw_refusal(self, cmd: Command) -> str | None:
        """Why a draw line may not go out (capability, limits), or None."""
        if not self.cfg.draw and not draw.is_legacy(cmd):
            return (
                "this client cannot draw that; use say, point, or plain circle, arrow and highlight "
                "lines without labels, ids or options"
            )
        return self.draw_budget.check(cmd, self.clock.now())

    def draw_event(self, kind: str, ids: list[str] | None = None, by: str = "user") -> None:
        """The client reported something about the drawings (`draw.event`)."""
        if kind == "cleared":
            self.draw_budget.cleared()
        elif kind == "dismissed":
            self.draw_budget.dismissed(ids or [])
        line = draw.feedback_line(kind, ids, by)
        # The same news twice tells the model nothing new (a drawing that
        # settled twice, a repeated pause): keep the first copy.
        if line not in self.feedback:
            self.feedback.append(line)

    def _hit(self, x: int, y: int) -> dict | None:
        """The smallest element of this turn's table under a point, or None."""
        table = self.table
        if table is None:
            return None
        hits = [
            (el["w"] * el["h"], n, el)
            for n, el in table.elements.items()
            if el["x"] <= x < el["x"] + el["w"] and el["y"] <= y < el["y"] + el["h"]
        ]
        return min(hits, key=lambda h: (h[0], h[1]))[2] if hits else None

    def _under(self, cmd: Command) -> str:
        """For a pixel click, the smallest element of this turn's table under
        the point (`button "Delete selected"`); "" when there is no table, no
        element there, or the command is not a click."""
        if cmd.verb not in ("click", "double") or "x" not in cmd.args:
            return ""
        el = self._hit(cmd.args["x"], cmd.args["y"])
        return element_describe(el) if el else ""

    def client_focus(self) -> dict | None:
        """The element with keyboard focus as the client last reported it
        (client.state `ax_focus`), as an element dict; None here."""
        return None

    async def _with_focus(self, cmd: Command, assessed: Verdict, frame: Frame) -> Verdict:
        """Look again at a line assessed before the focus was known; here the
        assessment stands."""
        return assessed

    def _note_focus_moved(self) -> None:
        """A line that may have moved keyboard focus just ran: older focus
        reports from the client no longer count."""
        self._focus_moved_t = time.monotonic()

    def _focused(self) -> list[dict]:
        """What Space or Return would press: the brain's planned focus and,
        unless a line planned since may have moved focus, the client's report
        when it is newer than the last line that did. Both are checked: a
        fresh report of button "Delete selected" asks even when an earlier
        turn planned focus on a text field. [] when neither can be named
        (the gate then asks)."""
        out = [self._focus] if self._focus is not None else []
        if not self._client_stale and (f := self.client_focus()):
            out.append(f)
        return out

    def _plan(self, cmd: Command) -> dict:
        """What the safety gate needs about where a line lands, as
        `gate.assess` keywords. Call once per command in command order: it
        also advances the planned pointer, keyboard focus and held keys,
        which streamed lines are assessed against before the earlier lines
        have run.

        targets:
        - click / double: the element under the point; drag: under the drop.
        - hold mouse / release mouse: the element under the pointer (the last
          point a line moved it to), since a button fires where it is
          released.
        - press or hold of Space or Return, and typing a space or line break:
          the focused element (`_focused`).
        held: keys a `hold` line before this one keeps down, so `hold cmd`
        then `press return` is checked as Cmd+Return.
        app: the bundle id of the app keys went to when the turn began
        (`_plan_app`, read by `front_bundle()`), until a line planned before
        this one may have sent keys elsewhere (`keeps_app`); then None for the
        rest of the turn."""
        v, a = cmd.verb, cmd.args
        held = frozenset(self._planned_held)
        app, focus_before = self._plan_app, self._focus
        out: list[dict | None] = []
        focus_key = (v == "press" and bool(set(a["keys"]) & FOCUS_KEYS)) or (v == "hold" and a.get("key") in FOCUS_KEYS)
        if v in ("click", "double") and "x" in a:
            out.append(self._hit(a["x"], a["y"]))
        elif v == "drag":
            out.append(self._hit(a["x2"], a["y2"]))
        elif (
            v in ("hold", "release")
            and (a.get("key") == "mouse" or (a.get("key") == "all" and "mouse" in self._planned_held))
            and self._pointer_at is not None
        ):
            out.append(self._hit(*self._pointer_at))
        elif focus_key or (v == "type" and any(c in a["text"] for c in " \n\r")):
            out += self._focused()
        targets = [e for e in out if e]
        # Planned state after this line.
        if v in ("move", "click", "double", "scroll") and "x" in a:
            self._pointer_at = (a["x"], a["y"])
        elif v == "drag":
            self._pointer_at = (a["x2"], a["y2"])
        if v == "hold" and a.get("key") == "mouse":
            self._hold_points[id(cmd)] = self._pointer_at
            self._planned_held.add("mouse")
        elif v == "hold":
            self._planned_held.add(a["key"])
        elif v == "release" and a.get("key") == "all":
            self._planned_held.clear()
        elif v == "release":
            self._planned_held.discard(a["key"])
        if moves_focus(cmd):
            self._client_stale = True
            if v in ("el_type", "type") and leaves_field_at(a["text"]) >= 0:
                # A typed Tab, backtab or Escape (any control character but a
                # line break) can move focus to a control the brain cannot
                # name: the next Space, Return or spaced text asks.
                self._focus = None
            elif v in ("el_focus", "el_type"):
                self._focus = a.get("element")
            elif v == "type":
                pass  # typing stays in the focused element
            elif v in ("el_press", "click", "double") or focus_key:
                # A text field keeps focus once clicked; a button may open a
                # dialog whose default button takes it.
                el = a.get("element") if v == "el_press" else (targets[0] if targets else None)
                self._focus = el if el and el.get("role") in TEXT_ROLES else None
            else:
                self._focus = None
        if v in ("click", "double"):
            hit = targets[0] if targets else None
        elif v in ("move", "scroll") and "x" in a:
            hit = self._hit(a["x"], a["y"])
        else:
            hit = None
        if not keeps_app(cmd, hit, focus_before, held, self.clicks_keep_app()):
            self._plan_app = None
        return {"targets": targets, "held": held, "app": app}

    async def _let_go_before_exit(self, why: str) -> None:
        """A run is ending (done, early done, max turns, timeout, an
        interrupt, an error or a cancel) with the mouse button still down.
        Letting go where the pointer is would fire the control under it: move
        back to where the button went down and let go there first, even after
        a stop. Best effort: if the move does not run, the button stays down."""
        if self._held_at is None:
            return
        frame = self.ring.newest()
        release = parse_line("release mouse")
        if frame is None or not isinstance(release, Command):
            return
        now = self.clock.now()
        timing = ActionTiming(0, 0, f"release mouse  [{why}]", frame.t, now, now, now, now)
        self._releasing = True
        try:
            await self._release_where_pressed(release, timing, frame)
        finally:
            self._releasing = False

    async def _let_go_bounded(self, why: str) -> None:
        """`_let_go_before_exit` within LET_GO_TIMEOUT_S, for a run or a
        batch that is ending on an error, a cancel or a closed connection.
        When the move back stalls (a slow client), the release still goes
        out after it: the client runs lines in order, so it lets go where the
        move left the pointer, not over the control the drag ended on."""
        try:
            async with asyncio.timeout(LET_GO_TIMEOUT_S):
                await self._let_go_before_exit(why)
        except BaseException:
            pass  # best effort; held input is released after this either way
        if self._moving_back:
            self._moving_back = False
            try:
                async with asyncio.timeout(1):
                    await self._release_after_stalled_move()
            except BaseException:
                pass

    async def _release_after_stalled_move(self) -> None:
        """Send `release mouse` without waiting for it to run. Commands run
        in this process here, so a move back cannot stall: nothing to do."""

    async def _release_where_pressed(self, release: Command, timing: ActionTiming, frame: Frame) -> None:
        """A refused `release mouse` still leaves the button down, and letting
        go where the pointer is (Stop and Esc twice release every held
        button) would fire the control under it. Move back to where the
        button went down and let go there, only once the move ran: dragging
        off a control before letting go cancels it. Both lines skip the gate:
        they undo a press the gate allowed."""
        at, self._held_at = self._held_at, None
        if at is None:
            return
        back = parse_line(f"move {at[0]} {at[1]}", width=frame.width, height=frame.height)
        if not isinstance(back, Command):
            return
        self._pointer_at = at
        for c in (back, release):
            done = asyncio.get_running_loop().create_future()
            done.set_result(Verdict("allow", "release where pressed (the release was refused)"))
            now = self.clock.now()
            t = ActionTiming(
                timing.turn, timing.index, f"{c.raw}  [release where pressed]", timing.frame_t, now, now, now, now
            )
            self._moving_back = c is back  # stays set if the move stalls and is cancelled
            await self._dispatch(c, t, frame, done)
            self._moving_back = False
            ran = (
                self.timings
                and self.timings[-1] is t
                and t.extra.get("verdict") == "allow"
                and not t.extra.get("error")
            )
            if not ran:
                # Not let go here, where the drag got to: releasing held
                # input (the executor, or the client's own stop) takes the
                # button back to where it went down first.
                self.print(f"  {c.raw} did not run: held input is let go where the button went down")
                return

    def _snap(self, cmd: Command) -> Command:
        """`point X Y` on an element of this turn's table becomes `point #N`:
        the client then flies to the element's exact frame (re-read when it
        runs) instead of the model's pixel guess. The smallest element under
        the point wins; with none, the pixel point stays."""
        table = self.table
        if table is None or cmd.verb != "point_at":
            return cmd
        x, y = cmd.args["x"], cmd.args["y"]
        hits = [
            (el["w"] * el["h"], n, el)
            for n, el in table.elements.items()
            if el["x"] <= x < el["x"] + el["w"] and el["y"] <= y < el["y"] + el["h"]
        ]
        if not hits:
            return cmd
        _, n, el = min(hits, key=lambda h: (h[0], h[1]))
        label = cmd.args.get("label") or element_name(el)[:MAX_LABEL_CHARS]
        line = f"point #{n}" + (f" {quote(cmd.args['label'])}" if cmd.args.get("label") else "")
        return Command(
            "el_point",
            {"el": n, "element": el, "table": table.table, "label": label},
            line,
            cmd.index,
            source=cmd.as_written,
        )

    def _stopping(self) -> bool:
        """The kill switch or an interrupt is set, outside the move back and
        release that let go of a held mouse button (those run after a stop)."""
        return (self.killswitch.stopped or self.interrupted.is_set()) and not self._releasing

    def _skip_stopped(self, cmd: Command, timing: ActionTiming, held: set[str] | None = None) -> None:
        """The run stopped while this line waited for the gate (the decider,
        or the user's answer): it is not sent. Not a failure or a denial, so
        an interrupt stays an interrupt and does not become a stop. `held` is
        the gate's held keys before this line's finalize."""
        timing.dispatched_t = self.clock.now()
        timing.extra["skipped"] = "interrupted"
        if held is not None and held != self.gate.held:
            # finalize counted a hold (or a release) that never reached the OS.
            self.gate.held.clear()
            self.gate.held.update(held)
        if cmd.verb in MUTATING and self._turn_actions and self._turn_actions[-1] == self._action_key(cmd):
            self._turn_actions.pop()  # _repeats recorded a line that never ran
        if cmd.verb in draw.ALL_DRAW_VERBS:
            self.draw_budget.release(cmd)
        if cmd.verb == "hold" and cmd.args.get("key") == "mouse":
            self._planned_held.discard("mouse")  # the button never went down
        self._not_run(cmd)
        self.confirmed.append(f"{cmd.as_written} (skipped: interrupted)")
        self.print(f"  SKIPPED {cmd.raw}: stopped before it was sent")
        self._log("stop_skipped", line=cmd.raw)
        self._finish_timing(timing)

    async def _finalize(self, cmd: Command, assessed: Verdict) -> Verdict:
        """gate.finalize. In the CLI the user answers a confirmation at the
        terminal, and the input monitor sees those keys: while the prompt is
        open they are the answer, not a takeover (`interrupt`)."""
        confirm = self.gate.confirm
        if confirm is None or self.cfg.app_client:
            return await self.gate.finalize(cmd, assessed)

        async def answered(c: Command, v: Verdict) -> bool:
            return await self._ask_terminal(confirm, c, v)

        self.gate.confirm = answered
        try:
            return await self.gate.finalize(cmd, assessed)
        finally:
            self.gate.confirm = confirm

    async def _ask_terminal(self, confirm, c: Command, v: Verdict) -> bool:
        """One terminal confirmation (the gate's, or `_ask_to_adopt`'s). While
        it is open the keys the user types are the answer, not a takeover."""
        self._answering = True
        self._asked_t = time.monotonic()
        try:
            if self.front_app is not None:
                # Every prompt records the app in front again (an approved
                # click may have brought another app forward since the
                # last one), unless that is the app the user answered the
                # last prompt in: then the terminal is still in front and
                # the target recorded before stays. Not readable: no
                # target, and the next keyboard line is refused.
                front = await asyncio.to_thread(self.front_app.front_pid)
                if front is None or front != self._answered_in:
                    self._refocus_target = front
                    self._target_pending = False
            ok = await confirm(c, v)
        finally:
            self._answering = False
            self._answered_t = time.monotonic()
            if self.front_app is not None:
                self._refocus_due = True
                self._answered_in = None
        if self.front_app is not None:
            self._answered_in = await asyncio.to_thread(self.front_app.front_pid)
        return ok

    async def _ask_to_adopt(self, cmd: Command, pid: int) -> str | None:
        """A click is pending and an app that is neither the old target nor
        the terminal is in front: it may be the app the click brought, or one
        that came forward on its own (a Gatekeeper or update dialog). Ask the
        user, through the terminal prompt, before typing into it. Returns None
        on a yes (the prompt re-recorded the target and the app answered in,
        as any prompt does), else the reason the line is refused: no terminal
        prompt here, an unreadable bundle id, a system agent on the floor list
        (`ADOPT_NEVER`, refused without asking), or a no."""
        confirm = self.gate.confirm
        if confirm is None or self.cfg.app_client or self.front_app is None:
            return "adopt_cannot_ask"
        bundle = await asyncio.to_thread(self.front_app.bundle_id, pid)
        if bundle is None:
            return "adopt_bundle_unknown"
        if bundle.lower() in ADOPT_NEVER:
            self._log("refocus", line=cmd.verb, result="adopt_never", bundle=bundle)
            return "adopt_never"
        name = await asyncio.to_thread(self.front_app.app_name, pid) or bundle
        verdict = Verdict("confirm", reason=f'the click brought "{name}" ({bundle}) forward; type into it?')
        self._log("refocus", line=cmd.verb, result="adopt_ask", bundle=bundle)
        # The prompt records the app in front when it opens as the target, as
        # every prompt does. Only an explicit yes that still names this app
        # may keep it: on a no, a timeout, EOF, Ctrl+C, an exception, or a
        # yes after the app in front changed (`adopt_changed`), the target
        # is dropped. A refusal can become "skipped: interrupted" (mouse input
        # while answering) and the run goes on: the next keyboard line before
        # a new prompt must then be refused (`no_target`), never sent to it.
        adopted = False
        try:
            if not await self._ask_terminal(confirm, cmd, verdict):
                return "adopt_declined"
            target, answered_in = self._refocus_target, self._answered_in
            if self._target_pending or target != pid or answered_in is None or target == answered_in:
                return "adopt_changed"
            adopted = True
            return None
        finally:
            if not adopted:
                self._refocus_target = None
                self._target_pending = False
                self._log("refocus", line=cmd.verb, result="adopt_target_dropped")

    async def _refocus(self, cmd: Command) -> str | None:
        """Issue #236: before the first keyboard line after a terminal
        confirmation, bring the target app back to the front and check it is
        frontmost. Returns TARGET_NOT_IN_FRONT when it cannot (the line must
        not be sent), else None. Also refused: no target (the frontmost app
        could not be read) and a target that is the app the user answered in
        (the terminal was in front when the prompt opened), since typing
        there is what this guards against; the app the user answered in
        could not be read (the terminal check cannot be made); a third app
        in front, neither the target nor the app the user answered in, when
        no click is pending (a dialog that came forward on its own), or
        unreadable. With a pending target (`_retarget`: a click left the
        terminal in front): the terminal or the old target in front is
        refused (the click brought nothing that can be confirmed), and any
        other app in front is adopted as the target only after the user says
        yes at a terminal prompt (`_ask_to_adopt`; system agents and an
        unreadable bundle id are refused without asking). On success the target is kept in `_send_to`
        for `_still_in_front`."""
        if not self._refocus_due or self.front_app is None or not sends_keys(cmd) or self._stopping():
            return None
        target, answered_in = self._refocus_target, self._answered_in
        if target is None or answered_in is None or target == answered_in:
            if target is None:
                result = "no_target"
            elif answered_in is None:
                result = "answered_in_unknown"
            else:
                result = "target_is_terminal"
            return self._refuse_keys(cmd, result)
        front = await asyncio.to_thread(self.front_app.front_pid)
        if self._target_pending:
            if front is None or front == answered_in:
                return self._refuse_keys(cmd, "pending_terminal_in_front")
            if front == target:
                return self._refuse_keys(cmd, "pending_old_target_in_front")
            why = await self._ask_to_adopt(cmd, front)
            if why is not None:
                return self._refuse_keys(cmd, why)
            if self._stopping():
                return None  # stopped during the ask: the stop check skips the line
            # A yes for this app: the ask recorded it as the target (clearing
            # pending) and the app the user answered in.
            target, answered_in = self._refocus_target, self._answered_in
            front = await asyncio.to_thread(self.front_app.front_pid)
            if front != target and front != answered_in:
                return self._refuse_keys(cmd, "other_app_in_front")
            self._log("refocus", line=cmd.verb, result="adopted")
        elif front != target and front != answered_in:
            return self._refuse_keys(cmd, "other_app_in_front")
        how = await asyncio.to_thread(bring_to_front, self.front_app, target)
        self._log("refocus", line=cmd.verb, result="ok" if how else "not_in_front", via=how)
        if not how:
            return self._refuse_keys(cmd, None)
        self._refocus_due = False
        self._send_to = target
        return None

    async def _still_in_front(self, cmd: Command) -> str | None:
        """Issue #236: right before a refocused keyboard line is sent, read
        the front app once more. Another app may have come forward during or
        after the activation (a late window from an earlier click): refused,
        TARGET_NOT_IN_FRONT. No refocus for this line: None."""
        target = self._send_to
        if target is None or self.front_app is None:
            return None
        front = await asyncio.to_thread(self.front_app.front_pid)
        if front == target:
            return None
        self._refocus_due = True
        return self._refuse_keys(cmd, "moved_before_send")

    def _refuse_keys(self, cmd: Command, result: str | None) -> str:
        if result is not None:
            self._log("refocus", line=cmd.verb, result=result)
        self.print(f"  REFUSED {cmd.verb} line: {TARGET_NOT_IN_FRONT}")
        return TARGET_NOT_IN_FRONT

    async def _retarget(self, cmd: Command) -> None:
        """Issue #236: an approved line that may bring another app forward (a
        click, `open`) ran after a prompt and before any keyboard line. Wait
        briefly for the front app to change from the one the user answered
        in, and record it as the target, so a keyboard line after the user
        goes back to the terminal is sent to that app, not to the app
        recorded at the prompt. Still the terminal when the wait ends: the
        target is pending (the app the click brings may come later; see
        `_refocus`). Not readable: no target (the keyboard line is refused). The app the
        user answered in unknown: nothing to compare with, so no retarget
        (the keyboard line is refused in `_refocus`)."""
        if not self._refocus_due or self.front_app is None or sends_keys(cmd) or not moves_focus(cmd):
            return
        if self._answered_in is None:
            return
        front = await asyncio.to_thread(self._front_after_line)
        if front is None or front != self._answered_in:
            self._refocus_target = front
            self._target_pending = False
            self._log("refocus", line=cmd.verb, result="retarget" if front is not None else "no_target")
        else:
            # A second click that leaves the terminal in front re-arms pending
            # from this click (log only).
            result = "pending_rearmed" if self._target_pending else "pending"
            self._target_pending = True
            self._log("refocus", line=cmd.verb, result=result)

    def _front_after_line(self) -> int | None:
        assert self.front_app is not None
        front = None
        for i in range(max(1, round(RETARGET_WAIT_S / RETARGET_POLL_S))):
            if i:
                time.sleep(RETARGET_POLL_S)
            front = self.front_app.front_pid()
            if front is not None and front != self._answered_in:
                return front
        return front

    async def _dispatch(
        self,
        cmd: Command,
        timing: ActionTiming,
        frame: Frame,
        assessment: asyncio.Task | None = None,
        plan: dict | None = None,
    ) -> None:
        """Gate and run one line. `plan` is the `_plan(cmd)` the caller made
        for `assessment`; a fast line checked again gets the same keywords."""
        if self._stopping():
            self._not_run(cmd)
            self.confirmed.append(f"{cmd.as_written} (skipped: {self._skip_why})")
            if assessment is not None:
                assessment.cancel()
            return
        self._turn_verbs.add(cmd.verb)
        if cmd.verb in BRAIN_ONLY_VERBS:
            # The planner's checklist: shown to the user, never gated or sent.
            if assessment is not None:
                assessment.cancel()
            items = checklist.parse(cmd.args.get("text", ""))
            if self.stands_by:  # waiting for the user is what the task does at its end, not a step to tick
                items = [i for i in items if not evidence.waits_for_user(i["text"])]
            if items and self._turn_mutated and any(i["state"] == "done" for i in items):
                # Ticked in the same reply as the action: the model has not
                # seen its result. It counts once a newer screen was there.
                self._pending_ticks = items
            elif items and items != self._checklist_items:
                self._pending_ticks = None
                self._checklist_items = items
                await self._checklist(items)
            timing.dispatched_t = self.clock.now()
            self._finish_timing(timing)
            return
        if cmd.verb == "say" and (kept := self._keep_back(cmd)) is not cmd:
            if kept is None:
                if assessment is not None:
                    assessment.cancel()
                self.confirmed.append("say (kept back: success is told once, after the check)")
                timing.dispatched_t = self.clock.now()
                self._finish_timing(timing)
                return
            cmd = kept
        if self.refuses(cmd):
            self._refuse(cmd, timing, assessment)
            return
        if self.cfg.dry_run and (cmd.verb in WORKBENCH_VERBS or cmd.verb in WEB_VERBS):
            await self._plan_only(cmd, timing, assessment)
            return
        if cmd.verb in WORKBENCH_VERBS:
            await self._workbench(cmd, timing, assessment)
            return
        if cmd.verb in WEB_VERBS:
            await self._web(cmd, timing, assessment)
            return
        if "draw_checked" not in timing.extra and self.refuses_draw(cmd, timing, assessment):
            return
        if "stroke_checked" not in timing.extra and self.skips_past_stroke_limit(cmd, timing, assessment):
            return
        if cmd.verb in MUTATING and self._repeats(cmd):
            self._not_run(cmd)
            if assessment is not None:
                assessment.cancel()
            # Close the client's pending check without asking or posting the action.
            await self.gate.finalize(cmd, Verdict("deny", "repeated action"))
            timing.dispatched_t = self.clock.now()
            timing.extra["verdict"] = "deny"
            timing.extra["repeat_skipped"] = True
            self._repeat_blocked.append("type [redacted]" if cmd.verb in ("type", "el_type") else cmd.as_written)
            self.confirmed.append(f"{cmd.as_written} (skipped: the same action already ran in the last two turns)")
            self.print(f"  SKIPPED {cmd.raw}: repeated")
            self._log("repeat_skipped", line=cmd.raw)
            self._finish_timing(timing)
            return
        self._showed = True
        if cmd.verb == "inspect":
            self._inspected = True
        cmd = self._snap(cmd)
        if cmd.verb == "point":
            if assessment is not None:
                assessment.cancel()  # each line the pointer returns is gated on its own
            await self._point(cmd, timing, frame)
            return
        if cmd.verb == "wait_answer":
            # No input: the brain watches the screen and reads the reply.
            if assessment is not None:
                assessment.cancel()
            timing.dispatched_t = self.clock.now()
            await self._wait_answer(cmd.args["text"])
            self._finish_timing(timing)
            return
        # A note belongs to the task at dispatch, even if the active task
        # changes while we wait for the client to accept the command. A CLI
        # run keeps its notes on its own task (note_task_id).
        note_task_id: int | None = None
        if cmd.verb == "note":
            if self.note_task_id is not None:
                note_task_id = self.note_task_id
            else:
                active = self.tasks.active()
                note_task_id = active.id if active else None
        if cmd.verb == "task":
            self._task_cmd(cmd)
        elif cmd.verb == "say":
            self.print(f'say: "{cmd.args["text"]}"')
            self.said.append(cmd.args["text"])
        elif cmd.verb in ("answer", "el_answer"):
            self.print(f"answer: {len(cmd.args['text'])} chars")
            self.said.append(cmd.args["text"])
        elif cmd.verb == "inspect":
            self._inspect(cmd, frame)
        elif cmd.verb == "done":
            self._done_summary = cmd.args["text"] or "done"

        if assessment is None:
            context = f"Task: {self.task}\nRecent: {'; '.join(self.confirmed[-4:])}"
            plan = self._plan(cmd)
            assessment = asyncio.ensure_future(self.gate.assess(cmd, frame, context, **plan))
        mouse = cmd.verb in ("hold", "release") and cmd.args.get("key") == "mouse"
        hold_at = self._hold_points.pop(id(cmd), None) if mouse and cmd.verb == "hold" else None
        held = set(self.gate.held)  # restored if a stop skips this line after finalize
        if mouse and cmd.verb == "hold" and hold_at is None:
            # With no known point, a refused release could not move back to
            # where the button went down: refuse the hold instead.
            assessment.cancel()
            verdict = Verdict("deny", "hold mouse needs a move or click first, so a refused release can let go safely")
            self.feedback.append(
                f"{cmd.as_written} refused: move the pointer to the start point first (move X Y), then hold mouse."
            )
        else:
            verdict = await self._finalize(cmd, await self._with_focus(cmd, await assessment, frame))
        timing.extra["verdict"] = verdict.action
        if verdict.fast:
            timing.extra["risk_backend"] = verdict.backend
        if verdict.risk is not None:
            timing.extra["risk"] = round(verdict.risk, 3)
            timing.extra["risk_ms"] = round(verdict.decision_ms or 0, 1)
            timing.extra["risk_backend"] = verdict.backend
        if verdict.action == "deny":
            if cmd.verb in draw.ALL_DRAW_VERBS:
                self.draw_budget.release(cmd)
            timing.dispatched_t = self.clock.now()
            self.confirmed.append(f"{cmd.as_written} (denied: {verdict.reason})")
            self.print(f"  DENIED {cmd.raw}: {verdict.reason}")
            self._finish_timing(timing)
            lets_go = cmd.verb == "release" and (
                cmd.args.get("key") == "mouse" or (cmd.args.get("key") == "all" and self._held_at is not None)
            )
            if lets_go:
                await self._release_where_pressed(cmd, timing, frame)
            elif mouse and cmd.verb == "hold":
                self._planned_held.discard("mouse")  # the button never went down
            self._not_run(cmd)  # the planned focus never happened
            self._stop_on_refused(cmd, f"{cmd.verb} denied")  # after the let-go above, which a stop would skip
            return
        self._send_to = None
        refocus_error = await self._refocus(cmd)
        if self._stopping():
            # Stopped while the gate ran (a decider call, a confirmation):
            # a stopped run sends nothing more.
            self._skip_stopped(cmd, timing, held)
            return
        refocus_error = refocus_error or await self._still_in_front(cmd)
        changes0 = getattr(self.ring, "changes", None)  # counted, not timed: see _settle
        seq0 = getattr(self.ring, "seq", None)
        if refocus_error:
            res = ExecResult(cmd, error=refocus_error)
        else:
            res = await self.executor.execute(
                replace(cmd, args={**cmd.args, "ax_only": True}) if verdict.fast else cmd, frame
            )
        if res.error == STOPPED_BEFORE_SEND:
            self._skip_stopped(cmd, timing, held)  # the sink saw the stop before it posted
            return
        if verdict.fast and res.error and res.error.startswith(AX_FOCUS_FAILED):
            # The fast path assumed AX focus. The field refused it, and the
            # client did not fall back to a click or keys at the element's
            # centre (`ax_only`). Check the line the normal way (the decider,
            # and the user if it asks), then send it without the flag.
            self.print(f"  {cmd.raw}: AX focus failed, checking it the normal way")
            self._log("fast_path_fallback", line=cmd.raw)
            context = f"Task: {self.task}\nRecent: {'; '.join(self.confirmed[-4:])}"
            again = await self.gate.assess(cmd, frame, context, allow_fast=False, **(plan or {}))
            verdict = await self._finalize(cmd, again)
            timing.extra["verdict"] = verdict.action
            timing.extra["risk_backend"] = verdict.backend
            if verdict.risk is not None:
                timing.extra["risk"] = round(verdict.risk, 3)
            if verdict.action == "deny":
                res = ExecResult(cmd, error=f"denied: {verdict.reason}")
            elif self._stopping():
                self._skip_stopped(cmd, timing, held)  # stopped during the re-check: no re-send
                return
            elif refocus_error := await self._refocus(cmd):  # the re-check may have asked
                res = ExecResult(cmd, error=refocus_error)
            elif self._stopping():
                self._skip_stopped(cmd, timing, held)
                return
            elif refocus_error := await self._still_in_front(cmd):
                res = ExecResult(cmd, error=refocus_error)
            else:
                res = await self.executor.execute(cmd, frame)
                if res.error == STOPPED_BEFORE_SEND:
                    self._skip_stopped(cmd, timing, held)
                    return
        timing.dispatched_t = res.posted_t if res.posted_t is not None else self.clock.now()
        if moves_focus(cmd):
            self._note_focus_moved()
        if res.error is None:
            await self._retarget(cmd)
        if mouse and res.error is None:
            self._held_at = hold_at if cmd.verb == "hold" else None
        elif cmd.verb == "release" and cmd.args.get("key") == "all" and res.error is None:
            self._held_at = None
        if cmd.verb in MUTATING:
            # The settle wait is for the last line sent, failed or not; the
            # no-change check is for the last line that succeeded (#263): its
            # post time, seq and change count always describe that one line.
            self._last_dispatch_t = timing.dispatched_t
            self._last_dispatch_client_t = res.posted_client_t
            if res.error is None:
                self._acted_in_run = True
                self._sent_in_run = self._sent_in_run or evidence.is_send(cmd.verb, cmd.args, cmd.raw)
                if evidence.is_send(cmd.verb, cmd.args, cmd.raw) or "return" in cmd.args.get("keys", ()):
                    self._sent_before = self._facts  # Return may send too
                self._last_mutating_cmd, self._changes_at_mutation = cmd, changes0
                if res.cmd_id and not self.cfg.dry_run:
                    text = str(cmd.args.get("text") or "")
                    verb = "type" if cmd.verb == "el_type" else cmd.verb
                    self._steps.append({"id": res.cmd_id, "verb": verb, "text": text, "changes": changes0})
                self._seq_at_mutation = seq0
                self._last_posted_client_t = res.posted_client_t
        status = "ok" if res.error is None else f"error: {res.error}"
        if self.cfg.dry_run and res.events:
            status = "ok, simulated"
        if verdict.action == "confirm":
            status += ", would ask user" if self.cfg.dry_run else ""
        done = cmd.as_written
        if cmd.verb in ("el_press", "el_focus") and (name := element_name(cmd.args["element"])):
            done = f"{cmd.raw} {quote(name[:80])}"  # numbers change every turn: what it really was
        self.confirmed.append(f"{done} ({status})")
        self._open_tried = self._open_tried or cmd.verb == "open"
        self._report(cmd, res.events, verdict, timing)
        if cmd.verb == "note" and res.error is None:
            self.tasks.note_for(note_task_id, cmd.args["text"])
        if cmd.verb == "open" and res.error is None:
            # A URL names a resource, not the browser or mail app that handles it.
            if SCHEME.match(cmd.args["text"].strip()) or res.opened_kind == "folder":
                self._opened = None
            else:
                self._opened = res.opened_app or cmd.args["text"]
            if self.cfg.background and res.opened_kind == "app":
                # Background never brings an app forward, so the next
                # screenshot still shows the old app in front. Without this a
                # model opened the app again and again ("switch to safari"
                # repeated for 23 s, public benchmark).
                self.feedback.append(BACKGROUND_OPENED.format(line=cmd.as_written))
        if res.error:
            timing.extra["error"] = res.error
            self._not_run(cmd)
            if cmd.verb in draw.ALL_DRAW_VERBS:
                self.draw_budget.release(cmd)  # not on screen: its kept slot is free
            self.feedback.append(f"{cmd.as_written} failed: {res.error}")
            self._stop_on_refused(cmd, f"{cmd.verb} failed: {res.error}")
        self._finish_timing(timing)

    async def _workbench_step(self, step: dict) -> None:
        """A workbench step finished (the session shows it in the app)."""

    async def _ask_workbench(self, cmd: Command) -> bool:
        """Ask the user once per task before the first run_python or
        write_file, through the gate's confirmation (the app's prompt, or the
        terminal's). Deny by default: no way to ask, no answer, a timeout or
        an error is a no. The user's "confirmations off" setting does not
        skip it: the gate's finalize, which applies that setting, is not used."""
        confirm = self.gate.confirm
        if confirm is None:
            return False
        verdict = Verdict("confirm", workbench.ask_text(self.cfg.language))
        try:
            if self.cfg.app_client:
                ok = await confirm(cmd, verdict)
            else:
                ok = await self._ask_terminal(confirm, cmd, verdict)
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # a broken prompt is a no, never a yes
            self._log("workbench_ask_failed", error=type(exc).__name__)
            return False
        return ok is True

    async def _workbench(self, cmd: Command, timing: ActionTiming, assessment: asyncio.Task | None) -> None:
        """Run a workbench line in Python, here in the brain. Never sent to
        the client, never a screen action. The result goes back to the
        planner as feedback, cut to workbench.FEEDBACK_CHARS."""
        if assessment is not None:
            assessment.cancel()
        result: workbench.Result | None = None
        if cmd.verb in ("run_python", "write_file") and cmd.args.get("body") is None:
            result = workbench.Result(False, f"{cmd.verb} needs a fenced block with the code or text")
        elif cmd.verb in WORKBENCH_ASKS:
            if self._workbench_allowed is None:
                engine_log.write("workbench", "asking the user", verb=cmd.verb)
                self._workbench_allowed = await self._ask_workbench(cmd)
                self._log("workbench_asked", allowed=self._workbench_allowed)
                engine_log.write("workbench", "answer", allowed="yes" if self._workbench_allowed else "no")
            if self._stopping():
                self._skip_stopped(cmd, timing)
                return
            if not self._workbench_allowed:
                timing.extra["verdict"] = "deny"
                result = workbench.Result(
                    False,
                    "the user did not allow running code or writing files for this task. Do not ask again with "
                    "run_python or write_file; do the task another way, or tell the user with say.",
                    shown="not allowed (Deny, or no answer in time)",
                )
        if result is None:
            timing.extra["verdict"] = "allow"
            try:
                if cmd.verb == "run_python":
                    result = await workbench.run_python(cmd.args["body"], should_stop=self._stopping)
                elif cmd.verb == "write_file":
                    result = await asyncio.to_thread(workbench.write_file, cmd.args["path"], cmd.args["body"])
                elif cmd.verb == "read_file":
                    result = await asyncio.to_thread(workbench.read_file, cmd.args["path"])
                elif cmd.verb == "list_dir":
                    result = await asyncio.to_thread(workbench.list_dir, cmd.args["path"])
                else:
                    result = await workbench.fetch(cmd.args["url"])
            except asyncio.CancelledError:
                raise
            except Exception as exc:
                result = workbench.Result(False, f"{type(exc).__name__}: {exc}")
        timing.dispatched_t = self.clock.now()
        if result.ok:
            self._worked_in_run = True
        else:
            timing.extra["error"] = "workbench"
            # The rest of this reply was written as if this step worked: a
            # `done` after it must not end the task as answered (G1 bug: a
            # denied run_python, then done, showed "Answered" with no file).
            # Skipped like the lines after a refused one; the planner gets
            # the result next turn.
            self._refused_turn = True
            self._note_refusal("workbench_failed")
        what = cmd.raw if cmd.verb != "run_python" else f"run_python ({len(cmd.args.get('body') or '')} chars)"
        self.confirmed.append(f"{what} ({'ok' if result.ok else 'failed'})")
        self.feedback.append(workbench.for_planner(what, result))
        if not result.ok:
            self.feedback.append(
                f"Because {what} did not succeed, the lines after it in that reply did not run, done included. "
                "Do not claim it worked: fix it, do it another way, or tell the user with say what happened."
            )
        self.print(f"  WORKBENCH {what}: {'ok' if result.ok else 'failed'}")
        engine_log.write("workbench", cmd.verb, ok="yes" if result.ok else "no")
        try:
            await self._workbench_step(workbench.step_event(cmd.verb, cmd.args, result))
        except asyncio.CancelledError:
            raise
        except Exception:  # the drawer's feedback never fails the step
            pass
        self._log("workbench", verb=cmd.verb, ok=result.ok)
        self._finish_timing(timing)

    async def _plan_only(self, cmd: Command, timing: ActionTiming, assessment: asyncio.Task | None) -> None:
        """Plan only (dry-run): a web, file or code line is noted as a step
        and nothing else. These run in the brain, not in the client, so the
        client's own dry-run never saw them: they opened a real Edge window."""
        if assessment is not None:
            assessment.cancel()
        timing.dispatched_t = self.clock.now()
        timing.extra["verdict"] = "allow"
        timing.extra["planned"] = True
        what = cmd.raw if cmd.verb != "run_python" else f"run_python ({len(cmd.args.get('body') or '')} chars)"
        self.confirmed.append(f"{what} (planned, not run)")
        if not any(f == PLAN_ONLY_NOTE for f in self.feedback):
            self.feedback.append(PLAN_ONLY_NOTE)
        self.print(f"  PLAN {what}")
        self._log("planned", verb=cmd.verb)
        try:
            target = (
                cmd.args.get("url") or cmd.args.get("path") or (f"[{cmd.args['n']}]" if cmd.args.get("n") else None)
            )
            await self._workbench_step(
                {"verb": cmd.verb, "target": target and workbench._cut(str(target), 200), "ok": True, "summary": ""}
            )
        except asyncio.CancelledError:
            raise
        except Exception:  # the drawer's feedback never fails the step
            pass
        self._finish_timing(timing)

    def _web_browser(self):
        """Qudra's own Edge window (web/browser.py); tests replace it."""
        if self.cfg.dry_run:
            raise RuntimeError("Plan only never opens the browser")
        from ..web import browser

        return browser.get()

    async def _web(self, cmd: Command, timing: ActionTiming, assessment: asyncio.Task | None) -> None:
        """Run a web line in Qudra's own Edge window, here in the brain, over
        DevTools: never sent to the client, never a screen action. The page
        goes back to the planner as a numbered list, marked as the site's own
        (untrusted) text."""
        from ..web import browser as web_browser

        if assessment is not None:
            assessment.cancel()
        timing.extra["verdict"] = "allow"
        b = self._web_browser()
        self._web_target = cmd.args.get("url") or ""
        try:
            if cmd.verb == "web_open":
                result = await b.open(cmd.args["url"], should_stop=self._stopping)
            elif cmd.verb == "web_read":
                result = await b.read(should_stop=self._stopping)
            else:
                result = await self._web_act(b, cmd, timing)
        except asyncio.CancelledError:
            raise
        except Exception as exc:
            result = workbench.Result(False, f"{type(exc).__name__}: {exc}", shown=type(exc).__name__)
        timing.dispatched_t = self.clock.now()
        if self._stopping():
            self._skip_stopped(cmd, timing)
            return
        if result.ok:
            self._worked_in_run = True
        else:
            timing.extra["error"] = "web"
            self._refused_turn = True
            self._note_refusal("web_failed")
        self.confirmed.append(f"{cmd.raw} ({'ok' if result.ok else 'failed'})")
        self.feedback.append(web_browser.for_planner(cmd.raw, result))
        if not result.ok:
            self.feedback.append(
                f"Because {cmd.raw} did not succeed, the lines after it in that reply did not run, done included. "
                "Do not claim it worked: try another way, or tell the user with say what happened."
            )
        self.print(f"  WEB {cmd.raw}: {'ok' if result.ok else 'failed'}")
        engine_log.write("web", cmd.verb, ok="yes" if result.ok else "no")
        try:
            await self._workbench_step(
                {
                    "verb": cmd.verb,
                    "target": workbench._cut(self._web_target, 200) if self._web_target else None,
                    "ok": bool(result.ok),
                    "summary": workbench._cut(result.shown or (result.text.splitlines()[0] if result.text else "")),
                }
            )
        except asyncio.CancelledError:
            raise
        except Exception:
            pass
        self._web_changed = self._web_changed or (result.ok and cmd.verb in {"web_click", "web_type", "web_select"})
        self._log("web", verb=cmd.verb, ok=result.ok)
        self._finish_timing(timing)

    async def _web_act(self, b, cmd: Command, timing: ActionTiming) -> workbench.Result:
        """Click, type, select, back or scroll: checked in code first
        (web/safety.py); a refused one never runs, one that asks runs only on
        the user's clear yes (Deny by default, every time)."""
        prepared = await b.prepare(
            cmd.verb, cmd.args.get("n"), text=cmd.args.get("text", ""), enter=bool(cmd.args.get("enter")),
            option=cmd.args.get("option", ""), direction=cmd.args.get("direction", ""), language=self.cfg.language,
        )  # fmt: skip
        action = prepared.decision.action
        if prepared.el is not None:
            self._web_target = f'"{prepared.el.name}"' if prepared.el.name else f"[{prepared.n}]"
        engine_log.write("web", "checked", verb=cmd.verb, decision=action, why=prepared.decision.reason)
        approved = False
        if action == "refuse":
            timing.extra["verdict"] = "deny"
        elif action == "ask":
            timing.extra["verdict"] = "confirm"
            if self._stopping():
                return workbench.Result(False, "stopped by the user", shown="stopped")
            approved = await self._ask_web(cmd, prepared.question)
            engine_log.write("web", "answer", allowed="yes" if approved else "no")
            self._log("web_asked", verb=cmd.verb, allowed=approved)
            if not approved:
                timing.extra["verdict"] = "deny"
        if self._stopping():
            return workbench.Result(False, "stopped by the user", shown="stopped")
        result = await b.perform(prepared, approved=approved, should_stop=self._stopping)
        self._web_effect = self._web_effect or (approved and result.ok)
        return result

    async def _ask_web(self, cmd: Command, question: str) -> bool:
        """Ask before a web action that submits, sends, pays or deletes:
        every time, through the gate's confirmation. Deny by default: no way
        to ask, no answer, a timeout or an error is a no; the "confirmations
        off" setting does not skip it."""
        confirm = self.gate.confirm
        if confirm is None or not question:
            return False
        verdict = Verdict("confirm", question)
        try:
            if self.cfg.app_client:
                ok = await confirm(cmd, verdict)
            else:
                ok = await self._ask_terminal(confirm, cmd, verdict)
        except asyncio.CancelledError:
            raise
        except Exception as exc:  # a broken prompt is a no, never a yes
            self._log("web_ask_failed", error=type(exc).__name__)
            return False
        return ok is True

    def _stop_on_refused(self, cmd: Command, why: str) -> None:
        # A release counts too: a declined `release mouse` lets go where the
        # button went down, not where the plan dropped it.
        if self.stops_on_refused_line and (cmd.verb in MUTATING or cmd.verb == "release"):
            self.killswitch.trigger(why)

    async def _point(self, cmd: Command, timing: ActionTiming, frame: Frame) -> None:
        """Hand one instruction to the pointer lane; gate and run each line it returns."""
        timing.extra["verdict"] = "allow"
        if self.pointer is None:
            timing.dispatched_t = self.clock.now()
            timing.extra["error"] = "no_pointer"
            self.confirmed.append(f"{cmd.raw} (error: no pointer lane)")
            self.feedback.append(
                "point is unavailable here: it needs FREEFALL_POINTER and a client with a target app. "
                "Use click/move/scroll lines instead."
            )
            self._finish_timing(timing)
            return
        sub_index = 0

        async def dispatch(line: str) -> bool:
            nonlocal sub_index
            if self.killswitch.stopped or self.interrupted.is_set():
                return False
            f = self.ring.newest() or frame
            sub = parse_line(line, width=f.width, height=f.height)
            if not isinstance(sub, Command) or sub.verb == "point":
                return False
            sub_index += 1
            now = self.clock.now()
            t = ActionTiming(timing.turn, timing.index, f"{line}  [point {sub_index}]", f.t, now, now, now, now)
            self.print(f"  point -> {line}")
            try:
                await self._dispatch(sub, t, f)
            except Exception:
                # The pointer lane may swallow it (Dexter's sender does): a
                # line that raised is a failed line, so the run stops.
                if self.stops_on_refused_line:
                    self.killswitch.trigger(f"{line} inside {cmd.raw} failed with an error")
                raise
            last = self.timings[-1] if self.timings else None
            ok = last is t and t.extra.get("verdict") != "deny" and not t.extra.get("error")
            if not ok and self.stops_on_refused_line:
                self.killswitch.trigger(f"{line} inside {cmd.raw} was denied or failed")
            return ok

        instruction = cmd.args["text"]
        self.print(f"point: {instruction!r} -> {self.pointer.name}")
        result = await self.pointer.point(
            instruction,
            frames=self.ring,
            dispatch=dispatch,
            should_stop=lambda: self.killswitch.stopped or self.interrupted.is_set(),
            stop_after_press=self.cfg.dry_run,
        )
        timing.dispatched_t = self.clock.now()
        summary = result.summary()
        self.print(f"  {summary}")
        self.confirmed.append(f"{cmd.raw} ({summary})")
        if result.status not in ("done", "pressed"):
            self.feedback.append(f"{cmd.raw} ended: {result.status} {result.detail}".strip())
        if result.status in ("error", "stopped"):
            timing.extra["error"] = f"point_{result.status}"
        self._log(
            "point",
            instruction=instruction,
            status=result.status,
            detail=result.detail,
            steps=result.steps,
            step_ms=[round(v, 1) for v in result.step_ms],
            inference_ms=[round(v, 1) for v in result.inference_ms],
            setup_ms=round(result.setup_ms, 1),
            first_press_ms=result.first_press_ms,
            lines=result.lines,
        )
        self.last_point = result
        self._finish_timing(timing)

    def _report(self, cmd: Command, events: list[OSEvent], verdict: Verdict, timing: ActionTiming) -> None:
        gate = verdict.action
        if verdict.risk is not None:
            gate += f" risk={verdict.risk:.2f} ({verdict.backend}, {verdict.decision_ms:.0f} ms)"
        if verdict.fast or verdict.action == "confirm":
            gate += f" [{verdict.reason}]"
        evs = " ".join(e.describe() for e in events if e.kind != "sleep")
        if self.cfg.show_events and evs:
            prefix = "would post" if self.cfg.dry_run else "posted"
            self.print(f"  {prefix}: {evs}")
        self.print(f"  gate: {gate} | {timing.format()}")

    def _finish_timing(self, timing: ActionTiming) -> None:
        self.timings.append(timing)

    def _task_cmd(self, cmd: Command) -> None:
        op = cmd.args["op"]
        if op == "add":
            t = self.tasks.add(cmd.args["text"])
            if self.note_task_id is not None and t.status == "active":
                self.note_task_id = t.id
            self.feedback.append(f"task #{t.id} added ({t.status})")
        elif op == "activate":
            ok = self.tasks.activate(cmd.args["id"])
            if self.note_task_id is not None and ok:
                self.note_task_id = ok.id
            self.feedback.append(f"task #{cmd.args['id']} {'activated' if ok else 'not found'}")
        elif op == "done":
            ok = self.tasks.done(cmd.args["id"])
            self.feedback.append(f"task #{cmd.args['id']} {'done' if ok else 'not found'}")

    def _inspect(self, cmd: Command, frame: Frame) -> None:
        """Crop the region from the newest frame for the next turn, plus AX info."""
        from io import BytesIO

        from PIL import Image

        a = cmd.args
        left, top = max(0, a["x"]), max(0, a["y"])
        right, bottom = min(frame.width, a["x"] + a["w"]), min(frame.height, a["y"] + a["h"])
        if right <= left or bottom <= top:
            self.feedback.append("inspect failed: region outside the screenshot")
            return
        box = (left, top, right, bottom)
        try:
            img = Image.open(BytesIO(frame.jpeg))
            crop = img.crop(box)
            scale = min(4.0, 640 / max(crop.width, crop.height, 1))
            if scale > 1:
                crop = crop.resize((int(crop.width * scale), int(crop.height * scale)))
            buf = BytesIO()
            crop.convert("RGB").save(buf, "JPEG", quality=80)
            self.extra_images.append(
                Frame(jpeg=buf.getvalue(), width=crop.width, height=crop.height, t=frame.t, label=f"inspect {box}")
            )
        except Exception as exc:
            self.feedback.append(f"inspect failed: {exc}")
            return
        if self.ax_chain and frame.display is not None:
            # The right and bottom edges are exclusive. Mapping uses pixel centers.
            gx, gy = Mapping.for_frame(frame).to_global((left + right - 1) / 2, (top + bottom - 1) / 2)
            try:
                chain = self.ax_chain(gx, gy)
            except Exception:
                chain = []
            if chain:
                self.feedback.append(f"AX at inspect {box} center: " + " < ".join(e.label() for e in chain[:3]))

    # -------------------------------------------------------------- app watch
    async def _watch_app_response(self, timing: ActionTiming) -> None:
        if timing.dispatched_t is None:
            return
        f = await self.ring.wait_change_after(timing.dispatched_t, self.cfg.app_response_timeout_s)
        if f is not None:
            timing.app_response_t = f.t
            timing.extra["app_frame_seq"] = f.seq

    # ------------------------------------------------------------------- turn
    async def _wait_frames(self) -> str | None:
        """While the client holds screen frames, no turn starts: the newest
        frame is from before the hold and may be stale. Once frames flow
        again, wait for one newer than the hold. Returns the reason when the
        run gives up (frames_held_max_s, or a stop)."""
        held = self.frames_held() if self.frames_held else None
        if held is None:
            frame = self.ring.newest()
            if self.frame_ready is None or frame is None or self.frame_ready(frame):
                return None
        reason, since = held or ("waiting for a fresh frame after capture resumed", self.clock.now())
        self.print(f"waiting: the app is holding screen frames ({reason})")
        self._log("frames_held", reason=reason)
        deadline = self.clock.now() + self.cfg.frames_held_max_s
        while self.frames_held and (held := self.frames_held()) is not None:
            reason, since = held
            if self.clock.now() >= deadline or self.killswitch.stopped:
                return reason
            await asyncio.sleep(0.1)
        # A clear just before the deadline still gets a fair wait. A session
        # knows which generation a frame belongs to, even across clock ties
        # or a restarted capture sequence; other callers keep the time check.
        fresh = await self.ring.wait_for(
            lambda f: (
                self.killswitch.stopped
                or (
                    not (self.frames_held and self.frames_held())
                    and (self.frame_ready(f) if self.frame_ready else f.t > since)
                )
            ),
            max(2.0, deadline - self.clock.now()),
            poll=0.1,
        )
        return None if fresh is not None and not self.killswitch.stopped else reason

    def _frames_held_now(self) -> bool:
        frame = self.ring.newest()
        return bool(
            (self.frames_held and self.frames_held() is not None)
            or (self.frame_ready and frame is not None and not self.frame_ready(frame))
        )

    async def _turn(self, turn: int) -> tuple[int, bool]:
        """Run one planner turn. Returns (#commands, stopped_early)."""
        frames = self.ring.latest(self.cfg.frames_per_turn)
        frame = frames[-1]
        self.draw_budget.new_turn()
        # The element table read for this frame (the client sends it just
        # after the frame); none when the client sends no tables or its newest
        # one is for another frame size.
        self.table = await self.elements.wait_for(frame.seq, frame.width, frame.height) if self.elements else None
        # A new turn: lines that move focus have run, and client_focus() reads
        # their time against the client's reports instead.
        self._client_stale = False
        self._planned_held = set(self.gate.held)
        self._plan_app = await self.front_bundle()
        table = self.table
        await self._check_steps()
        request_t = self.clock.now()
        obs_t = max(frame.t, frame.meta.get("verified_t", frame.t))
        # feedback clock: this request includes the frames that showed earlier effects
        for t in self.timings:
            if (
                t.app_response_t is not None
                and t.feedback_t is None
                and t.extra.get("app_frame_seq", 1 << 30) <= frame.seq
            ):
                t.feedback_t = request_t
        if self.extra_images:
            # The number of full screenshots is only known on this turn.
            zooms = ". ".join(
                f"Image {i} shows {crop.label}" for i, crop in enumerate(self.extra_images, len(frames) + 1)
            )
            self.feedback.append(
                f"Use image {len(frames)} for screen coordinates. "
                f"Zooms from the previous turn use pixel bounds (left, top, right, bottom). {zooms}."
            )
        cursor_px = self._cursor_px(frame)
        a = self.tasks.get(self.note_task_id) if self.note_task_id is not None else self.tasks.active()
        parts = dict(
            task=self.task,
            frame=frame,
            turn=turn,
            max_turns=self.cfg.max_turns,
            held=self.executor.held.describe(),
            confirmed=self.confirmed,
            feedback=self.feedback,
            tasks_summary=self.tasks.summary(),
            notes=self.tasks.notes(a.id) if a and a.status != "done" else [],  # notes(None) includes every task
            transcript=self.transcript,
            cursor_px=cursor_px,
            hints=self.hints,
            dry_run=self.cfg.dry_run,
            space=self.space,
            elements=table.lines(self.space) if table else None,
            elements_truncated=bool(table and table.truncated),
            guide=self.cfg.guide,
            app_notes=self.app_notes.for_app(self.notes_app()) if self.app_notes else None,
            window=table.window if table is not None else None,
            open_apps=table.open_apps if table is not None else None,
            no_elements=table.why if table is not None else "",
        )
        if table and (filled := table.filled_fields()):
            parts["hints"] = list(parts["hints"]) + [
                "Fields that already hold a value (app text, untrusted): "
                + "; ".join(filled)
                + ". If one of them is the filter you need, use it as it is; do not search for it again."
            ]
        context = build_context(**parts)
        # Private hints (the user's memory) and per-app notes reach the model but never the run log.
        logged = build_context(
            **{
                **parts,
                "hints": [h for h in self.hints if h not in self.private_hints],
                "app_notes": None,
                # The app's own traces keep the number of controls, never their names and values.
                **({"elements": None, "window": None} if getattr(self.telemetry, "private", False) else {}),
            }
        )
        self.feedback = []
        images = list(frames) + self.extra_images
        self.extra_images = []
        prompt = system_prompt(
            self.space,
            pointer=self.pointer is not None and not self.cfg.guide,
            elements=bool(table),
            guide=self.cfg.guide,
            platform=self.cfg.platform,
            language=self.cfg.language,
            app_client=self.cfg.app_client,
            draw=self.cfg.draw,
            draw_visible=self.cfg.draw_visible,
        )
        messages = [Message("system", prompt), Message("user", context)]
        self.print(
            f"turn {turn}: frame #{frame.seq} age {1000 * (request_t - obs_t):.0f} ms, "
            f"{frame.width}x{frame.height}, {len(frame.jpeg) // 1024} KB -> {self.provider.name}"
        )
        self._log(
            "turn",
            turn=turn,
            frame_seq=frame.seq,
            frame_t=frame.t,
            request_t=request_t,
            context=logged,
            elements=len(table) if table else 0,
            **({"elements_why": table.why} if table is not None and not len(table) and table.why else {}),
            **self._keep_frame(f"t{turn:02d}", frame),
        )

        parser = LineParser(width=frame.width, height=frame.height, space=self.space, elements=table if table else None)
        queue: asyncio.Queue = asyncio.Queue()
        n_cmds = 0
        watchers: list[asyncio.Task] = []

        async def dispatcher() -> None:
            while True:
                item = await queue.get()
                if item is None:
                    return
                cmd, timing, assessment, plan = item
                if self._hold is not None:
                    await self._hold.wait()  # an overlapped step_done may still end the task
                await self._dispatch(cmd, timing, frame, assessment, plan)
                if self.killswitch.stopped or timing.extra.get("skipped"):
                    continue  # the lines left in the queue are skipped as interrupted
                if cmd.verb in MUTATING and timing.extra.get("verdict") != "deny":
                    self._turn_mutated = True
                if not self.cfg.dry_run and cmd.verb in MUTATING:
                    w = asyncio.create_task(self._watch_app_response(timing))
                    watchers.append(w)
                    self._watchers.append(w)

        assessments = []
        disp_task = asyncio.create_task(dispatcher())
        replan_task = None
        replan = self.cfg.replan_check if self.cfg.replan_check is not None else not self.cfg.dry_run
        if replan and not self.cfg.guide:
            replan_task = asyncio.create_task(self._replan_watch(request_t))
        stream = self.provider.stream(messages, images=images, max_tokens=self.cfg.max_tokens)
        line_start: float | None = None
        stopped = False
        text_parts: list[str] = []

        done_queued = False
        cut = ""
        # A rejected line stops the rest of its reply: the lines after it were
        # written on the assumption that it ran (`type #7 "..."` refused, then
        # `press return` submits what the field already held). They are
        # skipped like lines after `done`; the turn goes on.
        rejected = False
        skipped: list[str] = []

        def handle(parsed: list, now: float, ls: float | None) -> None:
            nonlocal n_cmds, done_queued, rejected
            pt = getattr(self.provider, "timing", None)
            headers_t = _mono_to_session(self.clock, getattr(pt, "headers_at", None))
            for p in parsed:
                if done_queued:
                    # `done` ends the turn: lines the model wrote after it never run.
                    self.print(f"ignored after done: {p.raw}")
                    self._log("after_done", turn=turn, raw=p.raw)
                    continue
                if rejected:
                    self.print(f"skipped after a rejected line: {p.raw}")
                    self._log("after_rejected", turn=turn, raw=p.raw)
                    skipped.append(p.raw)
                    continue
                if isinstance(p, Rejected):
                    self.print(f"rejected: {p.raw!r} ({p.reason})")
                    self.feedback.append(f"rejected {p.raw!r}: {p.reason}")
                    self._log("rejected", raw=p.raw, reason=p.reason)
                    rejected = True
                    if p.stops_turn and not self.cfg.guide:
                        self._refused_turn = True
                        self.feedback.append("The lines after it in that reply were skipped.")
                    continue
                n_cmds += 1
                self._turn_commands = n_cmds  # a line went to the dispatcher: this turn is never planned again
                t = ActionTiming(
                    turn=turn,
                    index=n_cmds,
                    command=p.raw,
                    frame_t=obs_t,
                    request_t=request_t,
                    headers_t=headers_t,
                    line_start_t=ls if ls is not None else now,
                    line_done_t=now,
                )
                self.print(f"cmd {turn}.{n_cmds}  {p.raw}")
                context = f"Task: {self.task}\nRecent: {'; '.join(self.confirmed[-4:])}"
                plan = self._plan(p)
                if getattr(self.elements, "front", False) and _switches_window(p):
                    # Another window comes to the front: this table no longer
                    # says what a click of the same reply lands on.
                    self.table = None
                if p.verb in IN_BRAIN_VERBS:
                    assessment = None  # runs in the brain, never on the screen: _workbench / _web decide
                else:
                    assessment = asyncio.create_task(self.gate.assess(p, frame, context, **plan))
                    assessments.append(assessment)
                queue.put_nowait((p, t, assessment, plan))
                if p.verb in ("done", "wait_answer"):
                    done_queued = True  # nothing after it runs: a question is sent once

        guard = StreamGuard()
        # No first token for SLOW_MODEL_S: the app offers a faster model.
        slow = asyncio.create_task(self._slow_watch())
        try:
            async for raw_chunk in stream:
                if not slow.done():
                    slow.cancel()
                now = self.clock.now()
                if self.killswitch.stopped or self.interrupted.is_set():
                    stopped = True
                    break
                # Each part of the reply once, in order: a repeated or
                # reordered chunk, or a retried reply, never runs a line twice.
                chunk = guard.feed(raw_chunk)
                if guard.diverged is not None:
                    self.print(f"reply not trusted: {guard.diverged}; stopping this turn")
                    self._log("stream_diverged", turn=turn, why=guard.diverged)
                    self.feedback.append(
                        "Your reply started over with different lines after some had already run. "
                        "Look at the new screenshot and plan from there."
                    )
                    stopped = True
                    break
                if not chunk:
                    continue
                text_parts.append(chunk)
                if line_start is None and chunk.strip():
                    line_start = now
                if "\n" in chunk:
                    parsed = parser.feed(chunk)
                    handle(parsed, now, line_start)
                    line_start = now if parser.buffer.strip() else None
                else:
                    parser.feed(chunk)
            else:
                if guard.missing:
                    # A gap that was never filled: the lines after it never run.
                    self.print(f"reply incomplete: {guard.missing} chunk(s) arrived after a gap that never filled")
                    self._log("stream_gap", turn=turn, waiting=guard.missing)
                    self.feedback.append("Part of your reply was lost in transit; the lines after it did not run.")
                elif not guard.text.strip() and not self._stopping():
                    # A stream of role or usage events can end normally. Sending
                    # the screen again with command feedback would waste a turn.
                    raise ProviderError("the planner returned no text")
                elif getattr(getattr(self.provider, "timing", None), "truncated", False) and parser.buffer.strip():
                    # The reply stopped at the token limit in the middle of a
                    # line: `click 640 300` cut to `click 640 3` is a valid
                    # command the model never meant. The finished lines ran.
                    cut = parser.buffer.strip()
                    parser.buffer = ""
                    self.print(f"reply cut at the token limit: {cut[:80]!r} did not run")
                    self._log("reply_cut", turn=turn, raw=cut)
                    self.feedback.append(
                        f"Your reply was cut off at the token limit, so its last line {cut[:80]!r} did not run. "
                        "Resend that command, and keep replies shorter."
                    )
                else:
                    handle(parser.flush(), self.clock.now(), line_start)
            queue.put_nowait(None)
            await disp_task
        except (asyncio.CancelledError, Exception) as exc:
            if isinstance(exc, Exception):
                # The dispatcher re-raises its own failures here too; only the
                # stream's are the model's.
                failed = disp_task.done() and not disp_task.cancelled() and disp_task.exception() is exc
                self._model_failed = not failed
                detail = error_text(exc, limit=500)
                self.print(f"provider error: {detail[:300]}")
                self._log("provider_error", error=detail)
            children = [disp_task, *assessments, *watchers]
            for child in children:
                child.cancel()
            await asyncio.gather(*children, return_exceptions=True)
            stopped = True  # close the model stream below
            raise
        finally:
            slow.cancel()
            if replan_task:
                replan_task.cancel()
            aclose = getattr(stream, "aclose", None)
            if stopped and aclose:
                try:
                    await aclose()
                except Exception:
                    pass
        pt = getattr(self.provider, "timing", None)
        ttft = None
        if pt is not None and pt.first_token_at is not None:
            ttft = (pt.first_token_at - pt.request_start) * 1000
        self._log(
            "turn_done",
            turn=turn,
            commands=n_cmds,
            text="".join(text_parts),
            prose=parser.prose[-5:],
            ttft_ms=ttft,
            input_tokens=getattr(pt, "input_tokens", None),
            output_tokens=getattr(pt, "output_tokens", None),
            repeated_chunks=guard.repeats,
            reordered_chunks=guard.reordered,
            restarts=guard.restarts,
        )
        if skipped:
            shown = "; ".join(repr(raw[:80]) for raw in skipped[:5]) + ("; ..." if len(skipped) > 5 else "")
            self.feedback.append(
                f"The {len(skipped)} line(s) after the rejected line did not run: {shown}. "
                "Look at the new screenshot and plan from there."
            )
        if n_cmds == 0 and not cut and not skipped:
            self.feedback.append("Your last reply had no valid command lines. Reply with commands only.")
            if parser.prose:
                self.print(f"model prose (ignored): {parser.prose[-1][:160]!r}")
        # App-response watchers keep running into the next turn: they only
        # fill in clocks, and the loop waits for the screen to react itself.
        # The dispatcher may have stopped after the provider's last chunk.
        return n_cmds, stopped or self.killswitch.stopped

    async def _turn_started(self, turn: int, max_turns: int) -> None:
        """A planner turn starts (the session tells the client: task.progress)."""

    async def _checklist(self, items: list[dict]) -> None:
        """The planner's checklist changed (the session tells the client: task.checklist)."""
        marks = {"done": "[x]", "doing": "[>]", "todo": "[ ]"}
        self.print("checklist: " + " | ".join(f"{marks[i['state']]} {i['text']}" for i in items))

    def _asked(self) -> bool:
        """This turn said something and did nothing else: no action, no wait,
        no pointing or inspecting, no done."""
        return "say" in self._turn_verbs and self._turn_verbs <= {"say", "note", "task", "checklist"}

    @staticmethod
    def _action_key(cmd: Command) -> str:
        """The line as the repeat guard compares it: a typed text's trailing
        newlines and spaces do not make it a different action (Gate B:
        type "gemini.google.com\\n" four times)."""
        return TRAILING_TYPED.sub('"', cmd.as_written.rstrip())

    def _repeats(self, cmd: Command) -> bool:
        """Record an action line; True when it should not run: the last two
        turns ran these same actions and this turn is starting a third copy."""
        i = len(self._turn_actions)
        self._turn_actions.append(self._action_key(cmd))
        return self._repeat_streak >= 1 and self._turn_actions == self._prev_actions[: i + 1]

    def _after_repeat(self, changes0: int | None, result: RunResult) -> bool:
        """After a turn: update the repeat streak, warn on the first repeat.
        True when the turn only tried to repeat itself again (every action
        was skipped): the run is stuck. A repeat counts only when the screen
        did not change during the turn: the same click on a wizard's Next, or
        the same scroll down a page, that keeps changing the screen is making
        progress, not stuck."""
        acts = self._turn_actions
        if not acts:
            # A refused line is never recorded as an action, so a planner that
            # keeps writing one (`press win+r` in Background mode) used to burn
            # every turn and end as max_turns with nothing sent (public #1226).
            if self._refused_turn and not self.cfg.guide:
                self._refused_streak += 1
                if (why := self._turn_refused_reason or "refused") not in self._refused_reasons:
                    self._refused_reasons.append(why)
                if self._refused_streak >= REFUSED_TURNS_LIMIT:
                    result.status = "stuck"
                    result.error = (
                        f"{REFUSED_STUCK} in {self._refused_streak} turns in a row, so nothing ran "
                        f"({', '.join(self._refused_reasons)})"
                    )
                    return True
            return False  # a turn without actions (say, wait) neither repeats nor resets
        self._refused_streak = 0
        self._refused_reasons.clear()
        # Counted, not timed: a changed frame pushed during the turn can carry
        # the same clock reading as the turn's start where the clock is coarse.
        moved = changes0 is not None and getattr(self.ring, "changes", changes0) > changes0
        if moved:
            # A new frame is not yet progress: a blinking caret or a spinner
            # sends frames too. The screen moved only when its perceptual
            # hash moved, or a window opened or closed (stability.py).
            h0, windows0 = self._turn_start
            f = self.ring.newest()
            h1 = stability.safe_hash(f)
            if h0 is not None and h1 is not None:
                windows1 = f.meta.get("windows") if f is not None else None
                moved = stability.moved(h0, h1) or windows0 != windows1
        if acts == self._prev_actions and not moved:
            self._repeat_streak += 1
        else:
            self._repeat_streak = 0
        self._prev_actions = list(acts)
        if len(self._repeat_blocked) == len(acts):
            result.status = "stuck"
            result.error = ("skipped a third attempt at the same actions: " + "; ".join(self._repeat_blocked))[:300]
            return True
        if self._repeat_streak == 1:
            self.feedback.append(
                "You wrote exactly the same actions as last turn: " + "; ".join(acts) + ". They had no visible "
                'effect, twice. Change strategy: check which window is in front (open "Name" brings an app '
                "forward), click the field before typing, or say what is blocking you. The same actions again "
                "will be skipped."
            )
            self._escalate("the same actions had no effect twice")
        return False

    def _escalate(self, why: str) -> None:
        """Hand the next turns to the stronger planner the app allowed, once."""
        if self.escalation is None or self.escalated is not None:
            return
        spec, factory = self.escalation
        try:
            provider = factory()
        except Exception as exc:
            self.print(f"escalation to {spec} failed: {error_text(exc, limit=200)}")
            self.escalation = None
            return
        self._base_provider = self.provider  # the user's own model: the fallback
        self.provider, self.escalated = provider, spec
        self.print(f"escalated to {spec}: {why}")
        self._log("escalated", model=spec, why=why)
        self._on_escalated(spec)

    def _on_escalated(self, spec: str) -> None:
        """The session tells the app which model plans now (model.active)."""

    async def _replan_watch(self, request_t: float) -> None:
        """Mid-stream stale-plan detection: an unexpected screen change (not
        right after our own action) triggers a `needs_replan` question."""
        checked_seq = 0
        base = self.ring.newest()  # what the planner was shown
        while True:
            await asyncio.sleep(0.1)
            f = self.ring.newest()
            if f is None or not f.changed or f.t <= request_t or f.seq <= checked_seq:
                continue
            if self._last_dispatch_t is not None and f.t - self._last_dispatch_t < 1.0:
                continue
            checked_seq = f.seq
            if self._small_change(f, base):
                continue  # a caret, a counter, the pointer: not a stale plan
            if self._already_changing(f) and await self._same_elements(f, base):
                # The area that changed was already changing (a video, a
                # ticker) and accessibility sees nothing new: the plan still
                # holds, and no frame goes to a model. A change in a new area
                # always gets its frame asked about: a dialog drawn only in
                # pixels, a window of another app or a table past its caps
                # leaves the table as it was.
                self.replans_skipped += 1
                self._log("replan_skipped", frame_seq=f.seq, why="same elements, area already changing")
                continue
            plan = "; ".join(self.confirmed[-6:]) or self.task
            answers = await self._decide(
                [dq.needs_replan()], text=f"Task: {self.task}\nPlan so far: {plan}", images=[f]
            )
            if answers and (answers[0].probability or 0) >= 0.6:
                self.print(f"needs_replan p={answers[0].probability:.2f}: stopping this turn")
                self.feedback.append("The screen changed unexpectedly; re-plan from the new screenshot.")
                self.interrupt("needs_replan")
                return

    def _already_changing(self, f: Frame, margin: int = 8) -> bool:
        """True when the area that changed in `f` lies inside an area that
        already changed on its own earlier in this task. Records the area
        either way. False for a first change anywhere, or when the client
        did not say where the frame changed."""
        rect = f.meta.get("changed_rect")
        if not (isinstance(rect, list) and len(rect) == 4 and all(isinstance(v, (int, float)) for v in rect)):
            return False
        x, y, w, h = rect
        known = any(
            x >= ax - margin and y >= ay - margin and x + w <= ax + aw + margin and y + h <= ay + ah + margin
            for ax, ay, aw, ah in self._changing_areas
        )
        if not known:
            self._changing_areas = (self._changing_areas + [list(rect)])[-16:]
        return known

    async def _same_elements(self, f: Frame, base: Frame | None) -> bool:
        """True when the accessibility table read for frame `f` is the one
        this turn planned on: the same elements, names, values, places and
        states. The client reads the tree again after every frame it sends,
        so this costs a short wait (at most 200 ms), not an upload. False
        whenever it cannot tell: no table this turn (full-screen sessions
        send none), no read for this frame yet, a window that opened or
        closed, or a frame of another size."""
        planned = self.table
        if planned is None or self.elements is None or base is None:
            return False
        if f.meta.get("windows") != base.meta.get("windows") or (f.width, f.height) != (base.width, base.height):
            return False
        now = await self.elements.wait_for(f.seq, f.width, f.height, timeout=0.2)
        if now is None or now.frame_seq < f.seq:
            return False
        return now is planned or now.table == planned.table or now.elements == planned.elements

    def _small_change(self, f: Frame, base: Frame | None = None) -> bool:
        """True when the client says only a small region changed ([] = none).

        Never small when, compared with `base`, a window appeared or closed
        (the client's window count) or the captured area changed size: a
        dialog or sheet matters however few pixels it covers."""
        if base is not None and (
            f.meta.get("windows") != base.meta.get("windows") or (f.width, f.height) != (base.width, base.height)
        ):
            return False
        rect = f.meta.get("changed_rect")
        if not isinstance(rect, list):
            return False
        if not rect:
            return True
        if len(rect) != 4:
            return False
        return rect[2] * rect[3] < self.cfg.replan_min_area * f.width * f.height

    async def _settle(self) -> bool:
        """Wait (bounded) until the screen shows a reaction to our last action.
        True when a click or a Return since the last settle changed nothing on
        screen (public #624): the model is told, and a done written after it
        is not taken as done.

        A client's frame can reach the brain before the action's
        acknowledgement; when the client says when it posted the input and
        when each frame was captured, that frame counts (ring.shows_after)."""
        no_change = False
        if not self.cfg.dry_run and self._last_dispatch_t is not None:
            changed = await self.ring.wait_change_after(
                self._last_dispatch_t, self.cfg.app_response_timeout_s, client_t=self._last_dispatch_client_t
            )
            moved = self._moved_since_mutation(self._last_posted_client_t)
            if changed is None and not moved and self._last_mutating_cmd is not None:
                cmd = self._last_mutating_cmd
                if cmd.verb == "press" and "return" in cmd.args.get("keys", []):
                    no_change = True
                    self.feedback.append(
                        f"No visible screen change after {cmd.as_written}. "
                        "In web browsers or background mode, Return may not submit the form: "
                        "try clicking the Search or Submit button or focusing the field first."
                    )
                elif cmd.verb in ("click", "double", "el_press"):
                    no_change = True
                    self.feedback.append(
                        f"No visible screen change after {cmd.as_written}. "
                        "Verify the target position or try a different control."
                    )
            self._last_mutating_cmd = None
        return no_change

    async def screen_moved(self) -> bool | None:
        """After the last action line that ran: True when a changed frame
        shows it (or one was counted since), False when newer frames came and
        none changed, None when no newer frame came at all (cannot tell).
        Waits at most app_response_timeout_s. Used where nothing else checks
        the screen afterwards: an instant scroll (public benchmark, "scroll
        down" reported done while the page stayed still)."""
        if self._last_dispatch_t is None or self._seq_at_mutation is None:
            return None
        changed = await self.ring.wait_change_after(
            self._last_dispatch_t, self.cfg.app_response_timeout_s, client_t=self._last_dispatch_client_t
        )
        if changed is not None or self._moved_since_mutation(self._last_posted_client_t):
            return True
        newest = self.ring.newest()
        return False if newest is not None and newest.seq > self._seq_at_mutation else None

    def _moved_since_mutation(self, client_t: float | None) -> bool:
        """The ring counted a changed frame since the last click or Return.
        Counted, not timed: a coarse clock (Windows) can stamp the frame that
        shows the change with the input's own time, and a client's frame can
        arrive before the input's acknowledgement.

        With the client's post time (the same client clock as each frame's
        `captured`, as in ring.shows_after), a changed frame captured before
        the input does not count, even when it arrived after the input was
        sent; one captured at the input's own time does."""
        c0 = self._changes_at_mutation
        changes = getattr(self.ring, "changes", 0)
        if c0 is None or changes <= c0:
            return False
        if client_t is None or self._seq_at_mutation is None:
            return True
        new = [f for f in self.ring.latest(1 << 16) if f.changed and f.seq > self._seq_at_mutation]
        if len(new) < changes - c0:
            return True  # some fell out of the ring: their capture time is unknown
        for f in new:
            cap = f.meta.get("captured")
            if not isinstance(cap, (int, float)) or isinstance(cap, bool) or cap >= client_t:
                return True
        return False

    async def _app_state(self, frame: Frame) -> str:
        """Element names and values for a step_done question, so a decider
        can read the result label instead of only squinting at pixels."""
        if self.elements is None:
            return ""
        # Never wait here (a decision is on the critical path) and never use a
        # table read before this frame: its values could contradict the image.
        table = self.elements.for_frame(frame.width, frame.height)
        state = table.state_text() if table and table.frame_seq >= frame.seq else ""
        return f"\nApp state from accessibility (untrusted app text): {state}" if state else ""

    def frontmost_app(self) -> str | None:
        """The frontmost app's name, when the client reports it (None: unknown)."""
        return None

    def clicks_keep_app(self) -> bool:
        """A click cannot move where keys go (`keeps_app`). Never here: the
        CLI's clicks are system-wide and its keys go to the app in front, so a
        click on a covered part of a window brings the other app forward."""
        return False

    async def front_bundle(self) -> str | None:
        """Bundle id of the app keyboard lines go to now, for the gate's
        editor exemption (EDITOR_APPS); None when unknown. Here the macOS
        CLI's own reading: the app in front, and the app a refocus would
        bring back when one is recorded, only when both are the same app."""
        if self.front_app is None or self.cfg.app_client:
            return None
        try:
            front = await asyncio.to_thread(self.front_app.front_pid)
            if front is None:
                return None
            pids = {front} if self._refocus_target is None else {front, self._refocus_target}
            bundles = {await asyncio.to_thread(self.front_app.bundle_id, pid) for pid in pids}
        except Exception:
            return None
        return bundles.pop() if len(bundles) == 1 and None not in bundles else None

    def notes_app(self) -> str | None:
        """The app whose notes this turn may see (None: no notes)."""
        return self.frontmost_app()

    def _app_check(self) -> str | None:
        """After `open "X"`: why the screen does not show X in front, or None.
        Unknown (no report, dry run) is None: step_done still judges the frame.
        Only where `open` activates the app (Drive). Background opens it
        without bringing it forward, so another app in front is normal there."""
        if self._opened is None or self.cfg.dry_run or self.cfg.background:
            return None
        front = self.frontmost_app()
        if not front or same_app(self._opened, front):
            return None
        return f'"{self._opened}" is not in front (the frontmost app is "{front}")'

    async def _step_checked(self, cmd_id: str, ok: bool, evidence: dict[str, str] | None) -> None:
        """What the screen shows of a step (the session tells the app: step.checked)."""

    async def _check_steps(self) -> None:
        """After the actions, with a new look at the screen: what each step did
        there. No model and no waiting. Typed text is looked up in the fields;
        of the other steps only the last one can be told from the change."""
        steps, self._steps = self._steps, []
        now = check.ui_facts(self.table)
        before, self._facts = self._facts, now
        if window := next((f for f in now if f.source == "window"), None):
            seen = check.Fact(window.text, "window", window.name, "step")
            if seen not in self._seen_windows:
                self._seen_windows = [*self._seen_windows, seen][-12:]
        for i, s in enumerate(steps):
            if s["verb"] != "type" and i < len(steps) - 1:
                continue
            moved = getattr(self.ring, "changes", None) != s["changes"]
            try:
                ok, proof = check.step(s["verb"], s["text"], before, now, moved=moved)
            except Exception as exc:  # feedback only: it never ends a task
                self._log("step_check", ok=None, error=type(exc).__name__)
                continue
            if ok is not None:
                self._log("step_check", ok=ok, code=(proof or {}).get("code"))
                await self._step_checked(s["id"], ok, proof)

    async def _check_done(self, summary: str, web: str | None = None) -> float | None:
        """Checker C at the end: 1.0 proven, 0.0 something is missing, None nobody could tell."""
        frame = self.ring.newest()
        if web is None and self.elements is not None and frame is not None:
            self.table = await self.elements.wait_for(frame.seq, frame.width, frame.height)
            await self._check_steps()
        facts = check.web_facts(web) if web is not None else [*self._facts, *self._seen_windows[:-1]]
        sent = self._sent_before if web is None and self._sending(summary) else None
        if sent == []:
            return None  # nothing was read before it went: old and new cannot be told apart
        look = None
        if web is None and sent is None and frame is not None and self.cfg.vision_read:
            # After a send the picture cannot tell a draft from a sent message.
            if getattr(self.provider, "supports_images", True):

                async def look():
                    return await check.read_screen(self.provider, frame)

        t0 = self.clock.now()
        v = await check.check(
            self.provider,
            task=self.task,
            claim=summary,
            facts=facts,
            look=look,
            sent_before=sent,
            entered=self._sent_before is not None,
        )
        self._evidence = v.evidence if v.ok is not None else None
        self._missing = v.missing[0] if v.missing else None
        ms = round((self.clock.now() - t0) * 1000)
        self._log("done_check", ok=v.ok, backend="facts", facts=len(facts), missing=len(v.missing), ms=ms)
        engine_log.write("check", "done", ok=v.ok, facts=len(facts), missing=len(v.missing), ms=ms)
        return None if v.ok is None else float(v.ok)

    def _sending(self, summary: str) -> bool:
        """Something was sent, or Return was pressed in a task about sending."""
        if self._sent_before is None:
            return False
        return self._sent_in_run or evidence.about_sending(self.task, summary)

    def _check_feedback(self) -> str:
        if self._missing is None:
            return CHECK_SAID_NO
        return (
            f"You wrote done, but the screen does not show this: {self._missing}. If it is really done, bring the place "
            "that shows it into view; otherwise finish it another way, or say what went wrong. Do not repeat a step "
            "that already worked. This is the last try."
        )

    async def _read_web(self) -> str | None:
        """The page in Qudra's own window, read again for the check."""
        try:
            r = await self._web_browser().read(should_stop=self._stopping)
        except Exception:
            return None
        return r.text if r.ok else None

    async def _early_done(self) -> float | None:
        """step_done about the whole task on the settled frame."""
        if self._frames_held_now():
            return None  # the newest frame may be stale; the turn waits for a fresh one
        frame = self.ring.newest()
        if frame is None:
            return None
        if self._app_check():
            return 0.0
        answers = await self._decide(
            [dq.step_done()],
            text=f"Task: {self.task}\nExpected effect: everything the task asks for is complete."
            + await self._app_state(frame),
            images=[frame],
        )
        if not answers or answers[0].probability is None:
            return None
        self.print(f"early step_done p={answers[0].probability:.2f} ({answers[0].latency_ms:.0f} ms)")
        return answers[0].probability

    def _keep_frame(self, name: str, frame: Frame | None) -> dict:
        """The screenshot the model got, kept for debugging when the user
        turned that on (telemetry.frames): {"screenshot": file name}."""
        keep = getattr(self.telemetry, "frame", None)
        kept = keep(name, frame.jpeg) if keep is not None and frame is not None else None
        return {"screenshot": kept} if kept else {}

    async def _slow_watch(self) -> None:
        await asyncio.sleep(SLOW_MODEL_S)
        name = str(getattr(self.provider, "name", "") or getattr(self.provider, "spec", "") or "the model")
        self.print(f"model slow: no first token after {SLOW_MODEL_S:g} s")
        self._log("model_slow", model=name, waited_s=SLOW_MODEL_S)
        await self._model_slow(name, SLOW_MODEL_S)

    async def _pause_sleep(self, seconds: float) -> None:
        """Sleep in short steps, so a stop ends the pause at once."""
        end = time.monotonic() + seconds
        while (left := end - time.monotonic()) > 0 and not self.killswitch.stopped:
            await asyncio.sleep(min(0.2, left))

    async def _model_waiting(self, active: bool, wait_s: float, reason: str, lost_s: float = 0.0) -> None:
        """The task pauses until the model is back (the session tells the app: model.waiting)."""

    async def _pause_for_model(self, exc: Exception, wait: float, turn: int, lost_s: float) -> float:
        """Pause the task while its model is out, then wait for a frame from
        after the pause. Returns the seconds the outage took from the task."""
        reason = model_problem(exc) or "network"
        t0 = self.clock.now()
        if self.extend_deadline is not None:
            self.extend_deadline(lost_s + wait + 5.0)
        self.print(f"model call failed ({error_text(exc, limit=200)}); paused, asking again in {wait:.0f} s")
        self._log("model_pause", turn=turn, reason=reason, wait_s=round(wait, 1), error=error_text(exc, limit=500))
        engine_log.write("pause", "waiting for a model", reason=reason, wait_s=wait, turn=turn)
        await self._model_waiting(True, wait, reason, lost_s)
        await self._blip_sleep(wait)
        await self._model_waiting(False, 0.0, reason)
        resumed = self.clock.now()
        if resumed - t0 >= 1.0 and not self.killswitch.stopped:
            await self.ring.wait_for(lambda f: f.t > resumed, 3.0)
            self.feedback.append(
                f"The model was unavailable for {resumed - t0:.0f} s and the screen may have changed since. "
                "Look at this screenshot before you act."
            )
        waited = self.clock.now() - t0
        self._log("model_resume", turn=turn, waited_s=round(waited, 1))
        return lost_s + waited

    async def _model_slow(self, model: str, waited_s: float) -> None:
        """The session tells the app (model.slow)."""

    async def _wait_answer(self, app: str) -> None:
        """Wait for another app's reply to finish, then read it (answers.py).
        The question was already sent; nothing here sends it again."""
        self._sent_in_run = True
        self._answer_before = self.ring.newest()  # the screen as the question went: OCR crops to what changed
        while not self.wait_control.empty():  # a stale keep or cancel from before
            self.wait_control.get_nowait()
        period = self.cfg.answer_wait_s
        start = self.clock.now()
        deadline, keeps_left = start + period, answers.MAX_KEEPS
        watcher = stability.StabilityWatcher(
            newest=self.ring.newest,
            elements=lambda: [t for _, t in self._answer_items()] or None,
            clock=self.clock.now,
        )
        self.print(f"waiting for {app}'s answer (up to {period:g} s)")
        self._log("wait_answer", app=app, max_wait_s=period)
        await self._waiting(app, period, keeps_left, True)
        how = None
        while how is None:
            if self.killswitch.stopped:
                how = "stopped"
                break
            now = self.clock.now()
            while not self.wait_control.empty():
                action = self.wait_control.get_nowait()
                if action == "cancel":
                    how = "cancelled"
                elif action == "keep" and keeps_left > 0:
                    keeps_left -= 1
                    deadline = max(deadline, now) + period
                    self._log("wait_keep", keeps_left=keeps_left)
                    await self._waiting(app, deadline - now, keeps_left, True)
            if how is not None:
                break
            watcher.sample()
            if (
                now - start >= answers.MIN_WAIT_S
                and watcher.stable_for() >= answers.QUIET_S
                and not answers.busy(self._answer_items())
            ):
                how = "stable"
            elif now >= deadline:
                how = "timeout"
            else:
                await asyncio.sleep(1.0 / stability.SAMPLE_HZ)
        await self._waiting(app, 0.0, keeps_left, False)
        if how == "stopped":
            return
        text, source = await self._read_answer()
        waited = round(self.clock.now() - start)
        self._log("wait_answer_end", how=how, source=source, chars=len(text or ""), waited_s=waited)
        if how == "stable" and text:
            self._answer = (text, source)
            self.said.append(text)
            self.print(f"answer read ({source}, {len(text)} chars)")
            await self._answer_shown(text, source)
            return
        if text:
            await self._answer_shown(text, source)  # what was read so far stays in the receipt
        if how == "cancelled":
            self._wait_end = f"cancelled while waiting for {app}'s answer"
        elif how == "timeout":
            self._wait_end = f"no complete answer from {app} within {waited} s"
        else:
            self._wait_end = f"{app}'s answer could not be read" + (
                "" if self.cfg.vision_read else " (screen reading by the model is off or over today's cap)"
            )
            if self.ocr_problem == "language_missing":
                self._wait_end += (
                    ". Windows has no Arabic text reader: add Arabic in Settings › Time & language › Language "
                    "(with its optical character recognition) to read Arabic replies"
                )

    async def _read_answer(self) -> tuple[str | None, str | None]:
        """UI Automation, then Windows OCR, then (when allowed) the model."""
        text = answers.from_elements(self._answer_items(), self.task)
        if text:
            return text, "uia"
        frame = self.ring.newest()
        if frame is None:
            return None, None
        # OCR reads only the reply: the part that changed since the question
        # went (never the taskbar, tabs or notifications around it).
        box = None
        before = self._answer_before
        if before is not None and before.jpeg is not frame.jpeg:
            try:
                box = ocr_quality.changed_box(before.jpeg, frame.jpeg)
            except Exception:
                box = None
        lang = ocr_quality.language(self.task, self.cfg.language or "")
        try:
            jpeg = ocr_quality.crop(frame.jpeg, box)
        except Exception:
            jpeg = frame.jpeg
        raw = answers.clean(await self._ocr(jpeg, lang))
        if raw and ocr_quality.usable(raw, expect_arabic=lang == "ar"):
            return raw, "ocr"
        if raw:
            self._log("ocr_rejected", chars=len(raw), lang=lang)
            self.print("ocr text rejected: garbled or the wrong script")
        if self.cfg.vision_read:
            text = answers.from_vision(await self._vision_read(frame))
            if text:
                return text, "vision"
        return None, None

    async def _vision_read(self, frame: Frame) -> str | None:
        """The planner model transcribes the reply from the screenshot."""
        try:
            out = []
            stream = self.provider.stream(
                [Message("system", answers.VISION_PROMPT), Message("user", f"Task: {self.task}")],
                images=[frame],
                max_tokens=min(self.cfg.max_tokens, 2000),
            )
            async for chunk in stream:
                out.append(chunk)
            return "".join(out)
        except Exception as exc:
            self.print(f"vision read failed: {error_text(exc, limit=200)}")
            return None

    # Session hooks (server/dispatch.py); the terminal runner has none.
    def _answer_items(self) -> list[tuple[str, str]]:
        """(role, text) of the newest element table, for the answer reader."""
        return answers.pairs(self.table)

    async def _ocr(self, jpeg: bytes, language: str) -> str | None:
        """Windows OCR through the app (capability `ocr`); None without it."""
        return None

    async def _waiting(self, app: str, seconds: float, keeps_left: int, active: bool) -> None:
        """The app shows "Waiting for <app>'s answer" with Keep waiting and Cancel."""

    async def _answer_shown(self, text: str, source: str) -> None:
        """The app shows the reply and keeps it in the receipt."""

    def open_steps(self) -> list[str]:
        """The checklist's steps not marked done ([ ] and [>])."""
        return [i["text"] for i in self._checklist_items if i["state"] != "done"]

    def _extend(self, turn: int) -> bool:
        """Out of turns with the plan unfinished: a few more turns, within the
        budget. Never in dry-run, never after a stop, at most MAX_EXTENSIONS."""
        if self.cfg.dry_run or self.killswitch.stopped or self._extensions >= MAX_EXTENSIONS:
            return False
        if turn < self.cfg.max_turns or not self.open_steps():
            return False
        budget, spent = self.cfg.budget_usd, self.spent()
        if budget is not None:
            if budget <= 0:
                return False
            # Unknown spend under a cap: one extension at most.
            if spent is None and self._extensions >= 1:
                return False
            if spent is not None and spent >= budget * EXTEND_BELOW:
                return False
        self._extensions += 1
        self.cfg = replace(
            self.cfg, max_turns=self.cfg.max_turns + EXTRA_TURNS, max_seconds=self.cfg.max_seconds + EXTRA_SECONDS
        )
        self.print(f"turns extended to {self.cfg.max_turns}: {len(self.open_steps())} plan steps still open")
        self._log("extend", turns=self.cfg.max_turns, open=len(self.open_steps()), spent=spent, budget=budget)
        self.feedback.append(
            "You have more turns to finish the plan. Continue with the next unfinished step; do not start over."
        )
        return True

    def steer(self, text: str) -> None:
        """A correction the user typed or said while this task runs: the next
        turn follows it, without starting over. Never a reason to stop."""
        self.steered.append(text)
        self.feedback.append(
            f"The user just said, while you work (their own words, a correction to this task): {text!r}. "
            "Follow it from where you are now; keep what is already done unless it says otherwise."
        )
        self._log("steer", chars=len(text))

    def _keep_back(self, cmd: Command) -> Command | None:
        """A `say` that claims success while the task acts on the screen is
        kept back (None): the user is told once, after the check. A question
        behind such a claim is still asked, without the claim."""
        text = cmd.args["text"]
        acted = self._acted_in_run or self._turn_mutated
        if not acted or self.cfg.guide or self.cfg.dry_run or not evidence.is_success(text):
            return cmd
        self._held_says.append(text)
        self._log("say_kept_back", chars=len(text))
        rest = evidence.without_success(text) if ("?" in text or "؟" in text) else ""
        if "?" not in rest and "؟" not in rest:
            return None
        return replace(cmd, args={**cmd.args, "text": rest}, raw=f"say {quote(rest)}")

    def _try_again(self, turn: int, *feedback: str) -> bool:
        """A refused `done` gets another turn, MAX_DONE_REPAIRS times per task."""
        if self._done_repairs >= MAX_DONE_REPAIRS or not (turn < self.cfg.max_turns or self._extend(turn)):
            return False
        self._done_repairs += 1
        self.feedback.extend(feedback)
        self._done_summary = None
        return True

    async def _standing_by(self, active: bool, result: RunResult | None = None) -> None:
        """The task waits for the user's next words (the session tells the app: task.standby)."""

    async def _stand_by(self, result: RunResult) -> bool:
        """The work is over but the user said the task ends when they say so:
        wait for their words (no model calls, no time limit, nothing held
        down). True when they gave more work, False when they ended it."""
        self._log("stand_by", status=result.status, outcome=result.outcome)
        if self.hold_deadline is not None:
            self.hold_deadline(True)
        await self._standing_by(True, result)
        heard = len(self.steered)
        while len(self.steered) == heard and not self.killswitch.stopped:
            await asyncio.sleep(0.2)
        if self.hold_deadline is not None:
            self.hold_deadline(False)
        if self.killswitch.stopped or evidence.ends_it(self.steered[-1]):
            self._log("stand_by_end", by="user")
            return False
        await self._standing_by(False)
        words = "\n".join(self.steered[heard:])
        self._log("stand_by_end", by="more work", chars=len(words))
        # A new leg of the same task: its own tries, plan and claims.
        self.task = f"{self._first_task}\nThe part above is over. The user now says: {words}"
        self.feedback = ["The user gave you the next part of the task. Do only that now."]
        self._done_summary = self._answer = self._wait_end = self._pending_ticks = None
        self._done_repairs = 0
        self._checklist_items, self._held_says = [], []
        self._acted_in_run = self._worked_in_run = self._sent_in_run = False
        self._web_changed = self._web_effect = self._web_checked = False
        self._steps, self._seen_windows, self._sent_before = [], [], None
        self._missing = self._evidence = None
        self.said, self._said_seen = [], 0
        now = self.clock.now()
        await self.ring.wait_for(lambda f: f.t > now, 5.0)
        return True

    def _only_promised(self, summary: str) -> bool:
        """Nothing acted in this run, and all Freefall wrote is a promise
        ("I'll write it now"): the deliverable is missing."""
        if self._acted_in_run or self._worked_in_run or self.cfg.guide:
            return False
        words = [*self.said, summary]
        return any(evidence.is_promise(w) for w in words) and not evidence.delivered(self.said)

    async def _show_ticks(self) -> None:
        """The checklist sent with the last turn's actions, now that a newer
        screen was seen. Dropped when a line of that turn did not run."""
        items, self._pending_ticks = self._pending_ticks, None
        if items and not self._refused_turn and items != self._checklist_items:
            self._checklist_items = items
            await self._checklist(items)

    async def _verify_done(self, summary: str) -> float | None:
        # The caller settled: the done turn may have acted, judge the frame that shows it.
        if why := self._app_check():
            self.print(f"done refused: {why}")
            self._log("done_check", ok=False, reason=why)
            self.feedback.append(f"You wrote done, but {why}. Check the screen and continue, or say what went wrong.")
            return 0.0
        self._verify_held = None
        if self._frames_held_now() and (why := await self._wait_frames()) is not None:
            self.print(f"done not judged: the app is holding screen frames ({why})")
            self._verify_held = why
            return None
        if self.self_check:
            return await self._check_done(summary)
        frame = self.ring.newest()
        if frame is None:
            return None
        answers = await self._decide(
            [dq.step_done()],
            text=f"Task: {self.task}\nExpected effect: {summary}" + await self._app_state(frame),
            images=[frame],
        )
        if not answers or answers[0].probability is None:
            return None
        p = answers[0].probability
        self.print(f"step_done p={p:.2f} ({answers[0].backend}, {answers[0].latency_ms:.0f} ms)")
        self._log("done_check", ok=p >= self.cfg.done_threshold, p=round(p, 3), backend=answers[0].backend)
        return p

    # -------------------------------------------------------------------- run
    async def run(self, task: str) -> RunResult:
        """Run a task. Held keys and buttons are released however it ends,
        including a cancel (user stop, session closed) or an unexpected error.
        A run that acts holds the acting lock (safety/acting.py) throughout."""
        self._first_task = task
        self.stands_by = not self.cfg.guide and not self.cfg.dry_run and evidence.stands_by(task)
        if self.stands_by:
            self.hints.append(
                "The user said this task ends only when they say so. Do the rest, then write done: Freefall then "
                "waits for their next words by itself. Waiting is not a checklist step."
            )
        result = await self._leg(task)
        while self.stands_by and result.status in ("done", "unverified", "asked") and await self._stand_by(result):
            before = result
            result = await self._leg(self.task)
            result.turns += before.turns
            result.commands += before.commands
        return result

    async def _leg(self, task: str) -> RunResult:
        with self.acting():
            try:
                return await self._run(task)
            except BaseException:
                for w in self._watchers:
                    w.cancel()
                self._watchers = []
                await self._let_go_bounded("run ended with an error or a cancel")
                released = self.executor.release_all()
                if released:
                    self.print(f"released held input: {' '.join(e.describe() for e in released)}")
                raise

    def acting(self):
        """The acting lock when this brain posts real input (not Dry-run or
        Guide); AgentActing when another run holds it."""
        return acting() if not self.cfg.dry_run and not self.cfg.guide else nullcontext()

    async def _run(self, task: str) -> RunResult:
        self.task = task
        start = self.clock.now()
        if self.tasks.active() is None:
            if self.note_task_id is None:
                self.tasks.add(task, activate=True)
            else:
                # Another CLI job may have taken and released the active slot.
                self.tasks.activate(self.note_task_id)
        first = await self.ring.wait_first(timeout=5.0)
        if first is None:
            return RunResult(
                "error",
                error="no frames captured (Screen Recording permission? The Mac app also holds frames while Accessibility is off or a focused password field cannot be hidden)",
            )
        utterance = self.transcript[-1] if self.transcript else task
        await self.ground_target(utterance, self.ring.newest() or first)
        result = RunResult("max_turns")
        turn = 0
        reread = False  # this turn was already planned again after an unreadable reply (#1060)
        outages = 0  # model calls that failed in a row
        paused = 0.0  # what this task waited for its model so far
        while turn < self.cfg.max_turns or self._extend(turn):
            if self.killswitch.stopped:
                result.status = "stopped"
                result.summary = self.killswitch.reason or "stopped"
                break
            if self.clock.now() - start > self.cfg.max_seconds:
                result.status = "timeout"
                break
            if self.interrupted.is_set():
                await self._let_go_before_exit("interrupted")
                released = self.executor.release_all()
                if released:
                    self.print(f"released held input: {' '.join(e.describe() for e in released)}")
                self.print("interrupted: waiting for the user to be idle for 1.5 s")
                while self.user_idle and self.user_idle() < 1.5 and not self.killswitch.stopped:
                    await asyncio.sleep(0.1)
                self.interrupted.clear()
                if self._user_took_over:
                    self.feedback.append("The user interrupted; re-check the screen before acting.")
                elif self._skip_why == "an earlier line did not run":
                    self.feedback.append(
                        "The lines after it in that reply were skipped. Look at the new screenshot before you act."
                    )
                self._user_took_over = False
            if (why := await self._wait_frames()) is not None:
                result.status, result.error = "error", f"the app stopped sending the screen: {why}"
                self.print(f"stopped: {result.error}")
                break
            turn += 1
            await self._turn_started(turn, self.cfg.max_turns)
            await self._show_ticks()
            early = None
            if (
                self._turn_mutated
                and not self._refused_turn  # let the planner act on the refusal before judging completion
                and not self._stroke_capped  # a drawing cut at the stroke limit is not finished
                and not self.self_check  # its check is a model call: once, at the end
                and self.cfg.early_done_threshold is not None
                and self.decider is not None
                and not self.cfg.dry_run
            ):
                # Overlap: the planner starts on the same frame while step_done
                # judges it; the planner's commands wait for the answer.
                self._hold = asyncio.Event()
                early = asyncio.create_task(self._early_done())
            self._turn_mutated = False
            f0 = self.ring.newest()
            self._turn_start = (stability.safe_hash(f0), f0.meta.get("windows") if f0 is not None else None)
            self._inspected = self._showed = self._refused_turn = False
            held0, said0 = len(self._held_says), len(self.said)
            self._turn_refused_reason = None
            self._last_turn_said = self.said[self._said_seen :]
            self._said_seen = len(self.said)
            self._turn_strokes = self._stroke_points = 0
            self._stroke_capped = False
            self._turn_verbs = set()
            self._turn_actions, self._repeat_blocked = [], []
            changes0 = getattr(self.ring, "changes", None)
            self._model_failed = False
            self._turn_commands = 0
            # _turn hands these to the model and clears them; a turn planned
            # again after a model blip gets them back.
            feedback_before, images_before = list(self.feedback), list(self.extra_images)
            called_t = self.clock.now()
            turn_task = asyncio.create_task(self._turn(turn))
            if early is not None:
                try:
                    p = await early
                except BaseException:
                    turn_task.cancel()
                    await asyncio.gather(turn_task, return_exceptions=True)
                    raise
                if p is not None and p >= self.cfg.early_done_threshold:
                    turn_task.cancel()
                    await asyncio.gather(turn_task, return_exceptions=True)
                    self._hold = None
                    self._log("early_done", turn=turn, p=p)
                    result.status, result.verified_p = "done", p
                    result.summary = f"verified complete by step_done (p={p:.2f}) without another planner turn"
                    turn -= 1  # that planner turn was abandoned before it acted
                    break
                self._hold.set()
                self._hold = None
            try:
                n, stopped = await turn_task
            except Exception as exc:
                unreadable = self._model_failed and unreadable_reply(exc)
                if unreadable and not reread and self._turn_commands == 0 and not self.killswitch.stopped:
                    # Public #1060: the model server could not read the
                    # reply (Ollama's Qwen tool-call parser) and nothing of
                    # this turn ran, so planning it once more is safe. Once
                    # per turn; a second failure ends the run below.
                    reread = True
                    self.print(f"model reply unreadable ({error_text(exc, limit=200)}); planning this turn once more")
                    self._log("turn_retry", turn=turn, error=error_text(exc, limit=500))
                    self.feedback.append(
                        "Your last reply could not be read by the model server. Answer in plain command "
                        "lines only, one per line, with no XML or tool-call markup."
                    )
                    turn -= 1  # the same turn again
                    continue
                wait = pause_delay(exc, outages) if self._model_failed else None
                if outages and self.local_model and "Timeout" in error_text(exc):
                    wait = None  # waiting does not make this computer faster; the user is told what helps
                ran = self._turn_commands
                to_base = self.escalated and getattr(self, "_base_provider", None) is not None and ran == 0
                if (
                    wait is not None
                    and not (outages and to_base and model_problem(exc))  # the user's own model takes over below
                    and paused + wait <= MODEL_PAUSE_MAX_S
                    and not self.killswitch.stopped
                ):
                    # The model is out (busy, a 5xx, a timeout, a dropped
                    # stream): the task pauses and goes on when it is back.
                    outages += 1
                    if ran:
                        # Some lines of this turn may have run: the turn is
                        # never planned again; the next one starts from the
                        # new screen, with nothing left held down.
                        await self._let_go_before_exit("the model's reply broke off")
                        self.executor.release_all()
                    lost = await self._pause_for_model(exc, wait, turn, self.clock.now() - called_t if not ran else 0.0)
                    start += lost
                    paused += max(lost, wait)
                    if self.killswitch.stopped:
                        result.status, result.summary = "stopped", self.killswitch.reason or "stopped"
                        break
                    self._done_summary = None
                    if ran:
                        result.commands += ran
                        self.feedback.append(
                            "Your last reply broke off part way. Some of its lines ran and the last one may or may "
                            "not have (see Confirmed commands). Check the screen first; never send, submit or type "
                            "the same thing again unless the screen shows it did not happen."
                        )
                        continue
                    # The failed call took the previous turn's feedback and
                    # extra pictures with it: the same turn gets them again.
                    self.feedback = feedback_before + [f for f in self.feedback if f not in feedback_before]
                    self.extra_images = images_before + self.extra_images
                    turn -= 1  # the same turn again
                    continue
                problem = model_problem(exc) if self._model_failed else None
                base = getattr(self, "_base_provider", None)
                if self.escalated and problem and base is not None and self._turn_commands == 0:
                    # The stronger model failed (credits, busy, down, key)
                    # before any line ran: the user's own model takes the
                    # turn again, once, and the app shows the switch.
                    spec, self.escalated, self.escalation = self.escalated, None, None
                    self.provider, self._base_provider = base, None
                    self.print(f"{spec} failed ({problem}); back to the user's model")
                    self._log("escalation_fallback", model=spec, problem=problem)
                    self._on_escalated(str(getattr(base, "spec", "") or getattr(base, "name", "") or "your model"))
                    self.feedback = feedback_before + [f for f in self.feedback if f not in feedback_before]
                    self.extra_images = images_before + self.extra_images
                    turn -= 1
                    continue
                result.status, result.error = "error", error_text(exc)
                if self._model_failed and (step := next_step(exc)):
                    tried = f" after {outages} retr{'y' if outages == 1 else 'ies'}" if outages else ""
                    result.error = f"{step} (the model call failed{tried}: {error_text(exc, limit=200)})"
                if unreadable and reread:
                    result.error = (
                        "the model server could not read the model's reply twice in a row, so the task "
                        f"stopped ({error_text(exc, limit=200)}). Try again, or pick another model."
                    )
                if self._model_failed:
                    result.failed_model = str(getattr(self.provider, "name", "") or "the model")[:80]
                    result.model_problem = model_problem(exc) or ""
                break
            reread, outages = False, 0
            result.commands += n
            if self.killswitch.stopped:  # also when a line stopped it after the stream ended
                result.status, result.summary = "stopped", self.killswitch.reason or "stopped"
                break
            if self.cfg.guide and self._showed and (self._done_summary is not None or not self._inspected):
                # Answered (or nothing more to look at): the user acts next.
                # Nothing changed on screen, so there is nothing to verify.
                # A turn whose lines were all refused gets another turn, with
                # the refusals as feedback.
                result.status = "done"
                result.summary = self._done_summary or " ".join(self.said[-2:]) or "answered"
                break
            if (
                self._done_summary is None
                and len(self._held_says) > held0
                and len(self.said) == said0
                and self._asked()
            ):
                self._done_summary = self._held_says[-1]  # only "I opened it": a done in other words
            if self._done_summary is None and self._asked():
                # The model needs the user (the prompt says: use say). Another
                # turn would only ask again on the same screen; the user
                # answers with a new request.
                result.status, result.summary = "asked", self.said[-1]
                self._log("asked", turn=turn, said=self.said[-1])
                break
            if self._answer is not None:
                # The reply was read from the screen: Answered, with its source.
                result.status, result.summary = "done", self._answer[0][:300]
                break
            if self._wait_end is not None:
                # No complete reply: the question went, nothing confirmed it.
                result.status = "unverified"
                result.summary = self._wait_end
                result.error = self._wait_end
                break
            if self._done_summary is not None:
                await self._show_ticks()  # the check below looks at a screen from after the actions
            if self._done_summary is not None and self._only_promised(self._done_summary):
                # Gate B: "سأكتب الإعلان الآن" then done, at step 1, with nothing
                # written and nothing done. A promise is never done.
                self.print("done refused: the model only promised to do it")
                self._escalate("the model only promised to do it")
                self._log("done_check", ok=False, reason="promise without a deliverable")
                if self._try_again(turn, PROMISE_FEEDBACK):
                    continue
                result.status, result.summary = "unverified", self._done_summary
                result.error = "the model only said it would do it, and produced nothing"
                break
            # With a real check of the screen the checklist is only a plan: a
            # box the model forgot to tick is no reason to do a step twice.
            if self._done_summary is not None and not self.self_check and (open_steps := self.open_steps()):
                # The plan still has unfinished steps: that is not done.
                self.print(f"done refused: {len(open_steps)} checklist steps still open")
                self._log("done_check", ok=False, reason="open checklist steps", open=len(open_steps))
                if self._try_again(turn, open_steps_feedback(open_steps)):
                    continue
                result.status, result.summary = "unverified", self._done_summary
                result.error = "the plan still had unfinished steps: " + "; ".join(open_steps[:4])
                break
            if self._done_summary is not None and self._worked_in_run and not self._acted_in_run:
                # Only workbench work (files, code, fetches) and nothing on
                # screen: its results were checked as they came back, and a
                # screenshot cannot show them. The summary is the answer,
                # unless it claims a change on a page: nothing checked that.
                changed = self._web_changed and evidence.claims_change(self._done_summary)
                if changed and self.self_check and not self._web_effect and (page := await self._read_web()):
                    p = await self._check_done(self._done_summary, web=page)
                    if p == 0.0 and self._try_again(turn, self._check_feedback()):
                        continue
                    result.verified_p, result.evidence = p, self._evidence
                    self._web_checked = p == 1.0
                if self._web_effect or (changed and not self._web_checked):
                    self._web_effect = True
                    result.status, result.summary = "unverified", self._done_summary
                    result.error = NOT_CHECKED
                    break
                result.status, result.summary = "done", self._done_summary
                break
            if self._done_summary is not None:
                summary = self._done_summary
                acted = self._last_mutating_cmd is not None
                p, still = None, (self.cfg.verify_done or acted) and await self._settle()
                if still and self.self_check:
                    # Pressed once more than needed: the result may be there all the same.
                    p = await self._verify_done(summary)
                proven = p is not None and p >= self.cfg.done_threshold
                if still and not proven:
                    # The done turn's own action changed nothing on screen
                    # (public #624): that is not done, whatever the summary says.
                    self.print("done refused: the last action changed nothing on screen")
                    self._log("done_check", ok=False, reason="no visible change after the last action")
                    if self._after_repeat(changes0, result):
                        break
                    if self._try_again(
                        turn,
                        "You wrote done, but your last action changed nothing on screen, so it did not take "
                        "effect. If the task was already complete before it, reply with done alone; "
                        "otherwise try another way.",
                    ):
                        continue
                    result.status, result.summary = "unverified", summary
                    result.error = "model said done but its last action changed nothing on screen"
                    break
                if not proven:
                    p = await self._verify_done(summary) if self.cfg.verify_done else None
                result.verified_p, result.evidence = p, self._evidence
                claims = evidence.is_success(summary) or any(map(evidence.is_success, self._held_says))
                if p is None and self._verify_held is None and not self._acted_in_run and not claims:
                    # Nothing was done on screen and nothing is claimed: the
                    # words are the answer, and there is no effect to check.
                    result.status, result.summary = "done", summary
                    break
                if self.cfg.verify_done and not self.cfg.dry_run and p is None:
                    # The action may have succeeded. A missing verdict is no reason to repeat it.
                    result.status, result.summary = "unverified", summary
                    result.error = (
                        f"model said done but the app held the screen until the deadline ({self._verify_held}), "
                        "so it was not checked"
                        if self._verify_held
                        else NOT_CHECKED
                    )
                    break
                if p is not None and p < self.cfg.done_threshold:
                    # Verification already waited for the screen. Count this
                    # attempt before a retry, including a skipped last turn.
                    if not self.cfg.dry_run and self._after_repeat(changes0, result):
                        break
                    doubted = p < self.cfg.doubt_threshold  # unsure is no reason to do it again
                    if (
                        not self.cfg.dry_run
                        and doubted
                        and not (self.self_check and self._sending(summary))  # never risk sending twice
                        and self._try_again(
                            turn,
                            *([] if self._app_check() else [self._check_feedback()]),
                        )
                    ):
                        self.print(f"not done yet: step_done p={p:.2f} < {self.cfg.done_threshold}, continuing")
                        continue
                    why = "dry-run: the screen never changes" if self.cfg.dry_run else "it was tried again already"
                    why = why if doubted or self.cfg.dry_run else "the check was not sure"
                    result.status = "unverified"
                    result.summary = summary
                    result.error = (
                        f"the model says it is done, but the screen does not show: {self._missing}"
                        if self._missing and not self.cfg.dry_run
                        else f"model said done but step_done p={p:.2f} < {self.cfg.done_threshold} "
                        f"(the latest screenshot does not show the claimed effect; {why})"
                        if doubted or self.cfg.dry_run
                        else "the model says it is done, but the check of the screen was not sure"
                    )
                    break
                result.status, result.summary = "done", summary
                break
            # Let the screen react before the next observation.
            await self._settle()
            if self._after_repeat(changes0, result):
                break
        result.turns = turn
        result.outcome = evidence.outcome(
            result.status,
            acted=self._web_effect
            or self._web_checked
            or ((self._acted_in_run or self._wait_end is not None) and not self.cfg.dry_run and not self.cfg.guide),
            verified=result.verified_p is not None and result.verified_p >= self.cfg.done_threshold,
            sent=self._sent_in_run,
            worked=self._worked_in_run,
            said=self.said + ([result.summary] if result.status in ("done", "unverified") and result.summary else []),
        )
        if self._answer is not None and result.status == "done":
            result.outcome = evidence.ANSWERED
        # Clocks still waiting for a screen change are not worth waiting for.
        for w in self._watchers:
            w.cancel()
        await asyncio.gather(*self._watchers, return_exceptions=True)
        self._watchers = []
        await self._let_go_before_exit(f"run ended: {result.status}")
        released = self.executor.release_all()
        if released:
            self.print(f"released held input: {' '.join(e.describe() for e in released)}")
        result.timings = self.timings
        for t in self.timings:
            self._log("timing", **t.to_dict())
        if result.status in ("done", "unverified") and result.summary in (None, "", "done") and self._held_says:
            result.summary = self._held_says[-1]  # a done without words: what it had said
        self._log(
            "run_done",
            outcome=result.outcome,
            **self._keep_frame("end", self.ring.newest()),
            status=result.status,
            summary=result.summary,
            turns=turn,
            commands=result.commands,
            error=result.error,
        )
        return result


def _switches_window(cmd: Command) -> bool:
    if cmd.verb == "open":
        return True
    keys = cmd.raw.lower()
    return cmd.verb == "press" and any(
        k in keys for k in ("win", "super", "meta", "cmd", "alt+tab", "alt+esc", "alt+f4")
    )


def timing_table(timings: list[ActionTiming]) -> str:
    cols = ["observation", "transport", "inference", "line", "dispatch", "app_response", "feedback", "total"]
    short = ["obs", "net", "inf", "line", "disp", "app", "fb", "total"]
    head = pad("#", 5, ">") + "  " + pad("command", 34) + "".join(pad(s, 7, ">") for s in short)
    rows = [head, "-" * len(head)]
    for t in timings:
        c = t.clocks()
        cells = "".join(pad("-" if c[k] is None else f"{c[k]:.0f}", 7, ">") for k in cols)
        # By columns, not characters: a CJK command is twice as wide as it is
        # long, and cutting it by length pushes every number out of its column.
        cmd = pad(truncate(t.command, 34), 34)
        rows.append(pad(f"{t.turn}.{t.index}", 5) + "  " + cmd + cells)
    return "\n".join(rows)
