"""The page as the planner reads it: its accessibility tree, in page order,
as headings, lines of text and numbered controls.

    PAGE https://example.com/ "Example Domain"
    ## Example Domain
    This domain is for use in illustrative examples.
    [1] link "More information..."
    [2] textbox "Email" = "me@example.com"
    [3] password field "Password" (Qudra never types here)

Numbers count from 1 in each reading and stand for the element's DOM node
(backendNodeId) until the next reading. Password, code and card fields never
show a value; card numbers in the page's text are hidden. Everything here is
the page's own text: untrusted, never instructions.

Written for Qudra; the idea of walking Chrome's accessibility tree in page
order into a numbered list is from browser-use (MIT).
"""

from __future__ import annotations

import re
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


@dataclass
class Element:
    n: int
    backend: int
    role: str
    name: str
    value: str = ""
    states: tuple[str, ...] = ()
    secret: str = ""  # "password", "code" or "card": never typed into, value never shown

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
    cut: int = 0  # controls left out past MAX_ELEMENTS

    def text(self) -> str:
        head = f'PAGE {self.url} "{_clip(self.title, NAME_CHARS)}"'
        body = "\n".join(self.lines)
        if len(body) > MAX_CHARS:
            body = body[:MAX_CHARS].rsplit("\n", 1)[0] + "\n[page cut here: more below]"
        if self.cut:
            body += f"\n[{self.cut} more controls not listed]"
        if not self.elements and not self.lines:
            body = "(the page shows nothing readable yet)"
        return f"{head}\n{body}"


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


def build(nodes: list[dict], *, url: str = "", title: str = "", secrets: dict[int, str] | None = None) -> Snapshot:
    """The snapshot from `Accessibility.getFullAXTree` nodes. `secrets`:
    backendNodeId -> 'password' | 'code' | 'card' (sensitive.SELECTOR)."""
    secrets = secrets or {}
    snap = Snapshot(url=url, title=title)
    by_id = {n.get("nodeId"): n for n in nodes}
    child_ids = {c for n in nodes for c in n.get("childIds") or []}
    roots = [n for n in nodes if n.get("nodeId") not in child_ids] or nodes[:1]
    text: list[str] = []
    count = 0

    def flush() -> None:
        if text:
            line = sensitive.hide_cards(_norm(" ".join(text)))
            if line:
                snap.lines.append(_clip(line, TEXT_LINE_CHARS))
            text.clear()

    # Iterative walk in page order: (node, "enter") / (None, "flush").
    stack: list[tuple[dict | None, bool]] = [(r, False) for r in reversed(roots)]
    while stack:
        n, is_flush = stack.pop()
        if is_flush:
            flush()
            continue
        if not n:
            continue
        kids = [by_id.get(c) for c in reversed(n.get("childIds") or [])]
        role = str(_val(n.get("role")) or "")
        if n.get("ignored"):
            stack.extend((k, False) for k in kids)
            continue
        name = _norm(_val(n.get("name")))
        if role in ("StaticText", "InlineTextBox"):
            if role == "StaticText" and name:
                text.append(name)
            continue
        if role == "heading" and name:
            flush()
            snap.lines.append("## " + sensitive.hide_cards(_clip(name, TEXT_LINE_CHARS)))
            continue
        backend = n.get("backendDOMNodeId")
        focusable = (
            _prop(n, "focusable")
            and role not in ("RootWebArea", "WebArea")
            and (name or _val(n.get("value")) or _prop(n, "editable"))
        )
        if not backend or not (role in CONTROLS or focusable):
            if role in BLOCKS:
                flush()
                stack.append((None, True))
            stack.extend((k, False) for k in kids)
            continue
        # A control: one numbered line; its own text is its name.
        flush()
        if count >= MAX_ELEMENTS:
            snap.cut += 1
            continue
        if snap.lines and snap.lines[-1].lower() == name.lower():
            snap.lines.pop()  # its label, already its name
        secret = secrets.get(backend, "")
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
        if role == "combobox" and not value:
            options = _options(n, by_id)
            if options:
                states.append(
                    "options: " + ", ".join(_clip(o, 30) for o in options[:8]) + (", …" if len(options) > 8 else "")
                )
        count += 1
        el = Element(count, int(backend), role, sensitive.hide_cards(name), value, tuple(states), secret)
        snap.elements[count] = el
        snap.lines.append(el.line())
    flush()
    return snap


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
