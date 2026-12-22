"""The page as the planner reads it: its accessibility tree, in page order,
as headings, lines of text and numbered controls.

    PAGE https://example.com/ "Example Domain"
    ## Example Domain
    This domain is for use in illustrative examples.
    [1] link "More information..."
    [2] textbox "Email" = "me@example.com"
    [3] password field "Password" (Qudra never types here)

A long page is read in parts (`Snapshot.show`): the whole page is numbered, one
part is shown, and only what is shown can be acted on. The content of frames
(`join`) stands where the frame is, between two marker lines.

Numbers count from 1 in each reading and stand for the element's DOM node
(its frame and backendNodeId) until the next reading. Password, code and card fields never
show a value; card numbers in the page's text are hidden. Everything here is
the page's own text: untrusted, never instructions.

Written for Qudra; the idea of walking Chrome's accessibility tree in page
order into a numbered list is from browser-use (MIT).
"""

from __future__ import annotations

import re
import textwrap
from dataclasses import dataclass, field

from . import sensitive

MAX_ELEMENTS = 150
MAX_CHARS = 6000
NAME_CHARS = 80
VALUE_CHARS = 60
TEXT_LINE_CHARS = 300

CONTROLS = {
    "button", "link", "textbox", "searchbox", "combobox", "listbox", "option", "checkbox", "radio", "switch",
    "slider", "spinbutton", "tab", "menuitem", "menuitemcheckbox", "menuitemradio", "treeitem",
}  # fmt: skip
TEXT_ROLES = {"textbox", "searchbox", "combobox", "spinbutton"}
# Text inside these is one line; text across them is not joined.
BLOCKS = {
    "paragraph", "listitem", "row", "cell", "gridcell", "columnheader", "rowheader", "LabelText", "blockquote",
    "caption", "figcaption", "term", "definition", "article", "section", "navigation", "main", "banner",
    "contentinfo", "complementary", "form", "dialog", "alertdialog", "alert", "list", "table", "group", "region",
}  # fmt: skip
# Never one control, even when focusable and named (a dialog, a scrolling
# panel, a grid): what is inside is read.
CONTAINERS = {
    "article", "section", "navigation", "main", "banner", "contentinfo", "complementary", "form", "dialog",
    "alertdialog", "list", "table", "group", "region", "grid", "treegrid", "rowgroup", "tabpanel", "document",
    "application", "Iframe", "IframePresentational",
}  # fmt: skip
DIALOGS = {"dialog", "alertdialog"}

Ref = tuple[str, int]  # a DOM node: its frame's id ("" for the page itself) and backendNodeId


@dataclass
class Element:
    n: int
    backend: int
    role: str
    name: str
    value: str = ""
    states: tuple[str, ...] = ()
    secret: str = ""  # "password", "code" or "card": never typed into, value never shown
    frame: str = ""  # the id of the frame it is in ("": the page itself)

    @property
    def ref(self) -> Ref:
        return (self.frame, self.backend)

    def line(self) -> str:
        shown = f"{self.secret} field" if self.secret else self.role
        out = f"[{self.n}] {shown}"
        if self.name:
            out += f' "{_clip(self.name, NAME_CHARS)}"'
        if self.value and not self.secret:
            out += f' = "{_clip(self.value, VALUE_CHARS)}"'
        if self.states:
            out += " (" + ", ".join(self.states) + ")"
        if self.secret:
            out += " (you type here yourself, never Qudra)" if self.secret != "card" else " (never typed by Qudra)"
        return out


@dataclass
class Snapshot:
    url: str
    title: str
    lines: list[str] = field(default_factory=list)
    elements: dict[int, Element] = field(default_factory=dict)
    refs: list[Ref | None] = field(default_factory=list)  # the node each line came from
    numbers: list[int] = field(default_factory=list)  # each line's element number, 0 for text
    spans: dict[Ref, tuple[int, int]] = field(default_factory=dict)  # the lines [from, to) inside a node
    dialogs: list[Ref] = field(default_factory=list)
    loader: str = ""  # the document that was read (the main frame's loaderId)
    start: int = 0  # the part shown: lines [start, end)
    end: int = 0

    def add(self, line: str, ref: Ref | None = None, number: int = 0) -> None:
        self.lines.append(line)
        self.refs.append(ref)
        self.numbers.append(number)

    def part_end(self, start: int) -> int:
        """Where a part that begins at line `start` ends."""
        chars = controls = 0
        for i in range(start, len(self.lines)):
            chars += len(self.lines[i]) + 1
            controls += bool(self.numbers[i])
            if i > start and (chars > MAX_CHARS or controls > MAX_ELEMENTS):
                return i
        return len(self.lines)

    def part_before(self, end: int) -> int:
        """Where the part that ends just before line `end` begins."""
        chars = controls = 0
        for i in range(end - 1, -1, -1):
            chars += len(self.lines[i]) + 1
            controls += bool(self.numbers[i])
            if i < end - 1 and (chars > MAX_CHARS or controls > MAX_ELEMENTS):
                return i + 1
        return 0

    def show(self, start: int) -> None:
        self.start = max(0, min(start, len(self.lines) - 1)) if self.lines else 0
        self.end = self.part_end(self.start)

    def shown(self, n: int) -> Element | None:
        """Element [n] if it is in the part shown."""
        return self.elements.get(n) if n and n in self.numbers[self.start : self.end] else None

    def find(self, old: Snapshot, i: int) -> int | None:
        """The line that was line `i` of an older reading, if its node is
        still there (a long text has several lines from one node)."""
        ref = old.refs[i]
        if ref is None or ref not in self.refs:
            return None
        line = self.refs.index(ref) + i - old.refs.index(ref)
        return line if line < len(self.refs) and self.refs[line] == ref else self.refs.index(ref)

    def text(self) -> str:
        head = f'PAGE {self.url} "{_clip(self.title, NAME_CHARS)}"'
        if not self.lines:
            return f"{head}\n(the page shows nothing readable yet)"
        body = "\n".join(self.lines[self.start : self.end])
        if self.start:
            body = f"[{self.start} lines above this part: web_scroll up]\n{body}"
        left = len(self.lines) - self.end
        if left:
            more = sum(1 for n in self.numbers[self.end :] if n)
            body += f"\n[page cut here: {left} more lines below, {more} controls: web_scroll down]"
        return f"{head}\n{body}"


def join(nodes: list[dict], frames: list[tuple[str, Ref, str, list[dict]]]) -> list[dict]:
    """The page's nodes with each frame's nodes under its <iframe>. `frames`:
    (frame id, its <iframe> node, its site, its nodes), parents first. A frame
    whose <iframe> is not in the tree (hidden) is left out, with those in it."""
    out = [dict(n) for n in nodes]
    owners = {("", n.get("backendDOMNodeId")): n for n in out}
    for frame, owner, site, inner in frames:
        host = owners.get(owner)
        if host is None:
            continue
        kids = {c for n in inner for c in n.get("childIds") or []}
        roots = [n.get("nodeId") for n in inner if n.get("nodeId") not in kids]
        host["childIds"] = [f"{frame}:{i}" for i in roots]
        host["site"] = site
        for n in inner:
            m = dict(n, nodeId=f"{frame}:{n.get('nodeId')}", frame=frame)
            m["childIds"] = [f"{frame}:{c}" for c in n.get("childIds") or []]
            out.append(m)
            owners[(frame, n.get("backendDOMNodeId"))] = m
    return out


def ref_of(n: dict) -> Ref | None:
    b = n.get("backendDOMNodeId")
    return (n.get("frame", ""), int(b)) if b else None


def may_be_secret(n: dict) -> bool:
    """A node whose field's attributes must be looked at before it is shown."""
    role = str(_val(n.get("role")) or "")
    return not n.get("ignored") and (
        role in TEXT_ROLES or bool(_prop(n, "editable")) or _val(n.get("value")) is not None
    )


def _clip(s: str, n: int) -> str:
    return s if len(s) <= n else s[: n - 1] + "…"


def _norm(s) -> str:
    if isinstance(s, bool):
        s = "true" if s else "false"
    return re.sub(r"\s+", " ", "" if s is None else str(s)).strip()


def _val(o) -> object:
    return o.get("value") if isinstance(o, dict) else None


def _prop(n: dict, name: str):
    for p in n.get("properties") or []:
        if p.get("name") == name:
            return _val(p.get("value"))
    return None


def build(
    nodes: list[dict], *, url: str = "", title: str = "", secrets: dict[Ref, str] | None = None, loader: str = ""
) -> Snapshot:
    """The snapshot from `Accessibility.getFullAXTree` nodes (`join`ed with its
    frames'), showing its first part. `secrets`: 'password', 'code' or 'card'
    for a field that is one (sensitive.secret_kind)."""
    secrets = secrets or {}
    snap = Snapshot(url=url, title=title, loader=loader)
    by_id = {n.get("nodeId"): n for n in nodes}
    child_ids = {c for n in nodes for c in n.get("childIds") or []}
    roots = [n for n in nodes if n.get("nodeId") not in child_ids] or nodes[:1]
    text: list[str] = []
    text_ref: list[Ref | None] = []
    count = 0

    def flush() -> None:
        if text:
            whole = _norm(" ".join(text))
            safe = sensitive.hide_cards(whole)
            # Long text goes on in more lines, never cut. (A card number may
            # be split over nodes: then the text with it hidden is what counts.)
            pieces = list(zip(text, text_ref)) if safe == whole else [(safe, text_ref[0])]
            line, at = "", None
            for piece, ref in pieces:
                for word in textwrap.wrap(piece, TEXT_LINE_CHARS) or [""]:
                    if line and len(line) + 1 + len(word) > TEXT_LINE_CHARS:
                        snap.add(line, at)
                        line = ""
                    line, at = (f"{line} {word}", at) if line else (word, ref)
            if line:
                snap.add(line, at)
            text.clear()
            text_ref.clear()

    # Iterative walk in page order: (node, "in"), then what is due after its
    # children: "flush" its text, "frame" end marker, "out" (its span ends).
    stack: list[tuple[dict, str]] = [(r, "in") for r in reversed(roots)]
    while stack:
        n, step = stack.pop()
        if step == "flush":
            flush()
            continue
        if step == "frame":
            flush()
            snap.add("--- end of frame ---")
            continue
        ref = ref_of(n)
        if step == "out":
            if ref:
                snap.spans[ref] = (snap.spans[ref][0], len(snap.lines) + bool(text))
            continue
        if ref:
            snap.spans[ref] = (len(snap.lines), len(snap.lines))
            stack.append((n, "out"))
        kids = [(by_id[c], "in") for c in reversed(n.get("childIds") or []) if c in by_id]
        role = str(_val(n.get("role")) or "")
        name = _norm(_val(n.get("name")))
        if "site" in n:
            flush()
            named = f' "{_clip(sensitive.hide_cards(name), NAME_CHARS)}"' if name else ""
            snap.add(f"--- frame{named} from {n['site']} ---", ref)
            stack.append((n, "frame"))
            stack.extend(kids)
            continue
        if n.get("ignored"):
            stack.extend(kids)
            continue
        if role in ("StaticText", "InlineTextBox"):
            if role == "StaticText" and name:
                text.append(name)
                text_ref.append(ref)
            continue
        if role == "heading" and name:
            flush()
            snap.add("## " + sensitive.hide_cards(_clip(name, TEXT_LINE_CHARS)), ref)
            continue
        if role in DIALOGS and ref:
            flush()
            snap.dialogs.append(ref)
            snap.add("== dialog" + (f' "{_clip(sensitive.hide_cards(name), NAME_CHARS)}"' if name else "") + " ==", ref)
        editable = bool(_prop(n, "editable"))
        focusable = (
            _prop(n, "focusable")
            and role not in ("RootWebArea", "WebArea")
            and (name or _val(n.get("value")) or editable)
            and (editable or role not in CONTAINERS and not _holds_control(n, by_id))
        )
        if not ref or not (role in CONTROLS or focusable):
            if role in BLOCKS:
                flush()
                stack.append((n, "flush"))
            stack.extend(kids)
            continue
        # A control: one numbered line; its own text is its name.
        flush()
        if snap.lines and not snap.numbers[-1] and snap.lines[-1].lower() == name.lower():
            snap.lines.pop()  # its label, already its name
            snap.refs.pop()
            snap.numbers.pop()
        secret = secrets.get(ref, "")
        if not secret and role in TEXT_ROLES and sensitive.sensitive_name(name):
            secret = "password" if re.search(r"pass|مرور|سر", name, re.I) else "card"
        value = "" if secret else sensitive.hide_cards(_norm(_val(n.get("value"))))
        states = []
        checked = _prop(n, "checked")
        if checked is not None:
            states.append("checked" if checked in (True, "true", "mixed") else "unchecked")
        expanded = _prop(n, "expanded")
        if expanded is not None:
            states.append("expanded" if expanded else "collapsed")
        if _prop(n, "selected"):
            states.append("selected")
        if _prop(n, "disabled"):
            states.append("disabled")
        if _prop(n, "focused"):
            states.append("focused")
        if _prop(n, "required"):
            states.append("required")
        if role == "combobox" and not value and not secret:
            options = _options(n, by_id)
            if options:
                states.append(
                    "options: " + ", ".join(_clip(o, 30) for o in options[:8]) + (", …" if len(options) > 8 else "")
                )
        count += 1
        el = Element(count, ref[1], role, sensitive.hide_cards(name), value, tuple(states), secret, ref[0])
        snap.elements[count] = el
        snap.add(el.line(), ref, count)
        if role == "listbox":
            stack.extend(kids)  # an open list: its options can be clicked
    flush()
    snap.show(0)
    return snap


def _holds_control(n: dict, by_id: dict) -> bool:
    stack = list(n.get("childIds") or [])
    while stack:
        c = by_id.get(stack.pop())
        if not c:
            continue
        if not c.get("ignored") and _val(c.get("role")) in CONTROLS:
            return True
        stack.extend(c.get("childIds") or [])
    return False


def _options(n: dict, by_id: dict) -> list[str]:
    out: list[str] = []
    stack = list(reversed(n.get("childIds") or []))
    while stack and len(out) < 50:
        c = by_id.get(stack.pop())
        if not c:
            continue
        if _val(c.get("role")) == "option":
            name = _norm(_val(c.get("name")))
            if name:
                out.append(name)
        else:
            stack.extend(reversed(c.get("childIds") or []))
    return out
