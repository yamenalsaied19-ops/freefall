"""G2.4: heavy web apps. The rules in plain tests, then a QuickBooks-like page
(tests/pages/books.html) in real Edge: FREEFALL_TEST_EDGE=1."""

from __future__ import annotations

import asyncio
import http.server
import json
import os
import re
import threading
import time
from pathlib import Path

import pytest

from freefall.web import browser as web_browser
from freefall.web import edge, page, safety, sensitive

PAGES = Path(__file__).parent / "pages"


# ------------------------------------------------------------- approvals
def button(text="", **kw):
    return safety.Facts(tag="button", text=text, **kw)


@pytest.mark.parametrize(
    "name",
    ["Save", "Save and close", "Save & new", "Create invoice", "Record", "Record payment", "Approve", "Approve all",
     "حفظ", "احفظ وأغلق", "الحفظ", "إنشاء فاتورة", "أنشئ فاتورة", "سجل الدفعة", "تسجيل الدفعة", "اعتماد", "اعتمد الفاتورة",
     "وافق", "موافقة"],
)  # fmt: skip
def test_saving_creating_recording_and_approving_ask(name):
    assert safety.decide_click(button(name), name).action == "ask"
    assert safety.decide_click(safety.Facts(tag="div", role="button", text=name), name).action == "ask"


@pytest.mark.parametrize(
    "name", ["Saved searches", "Recorded webinars", "Invoices", "Next", "المحفظة", "السجلات", "التالي"]
)
def test_words_that_only_look_like_them_run(name):
    assert safety.decide_click(button(name), name).action == "run"


def test_only_the_button_that_saves_asks_not_its_neighbours():
    beside = {"in_form": True, "type": "button", "around": "Add line Save and close"}
    assert safety.decide_click(button("Add line", **beside), "Add line").action == "run"
    assert safety.decide_click(button("", **beside), "").action == "ask", "a button without words might be the one"


def test_the_question_names_the_frames_own_site():
    q = safety.ask_text(
        "web_click", "Record", button("Record"), "https://books.example/", "ar", None, "https://pay.example/x"
    )
    assert "on pay.example (a frame inside books.example)" in q and "pay.example (إطار داخل books.example)" in q


# --------------------------------------------------------------- reading
def ax(i, role, name="", kids=(), **props):
    return {
        "nodeId": str(i), "role": {"value": role}, "name": {"value": name}, "childIds": [str(k) for k in kids],
        "backendDOMNodeId": i, "properties": [{"name": k, "value": {"value": v}} for k, v in props.items()],
    }  # fmt: skip


def test_frames_read_in_place_and_equal_node_ids_stay_apart():
    top = [
        ax(1, "RootWebArea", kids=[2, 3, 4]),
        ax(2, "button", "Before"),
        ax(3, "Iframe", "Pay"),
        ax(4, "button", "After"),
    ]
    inner = [ax(1, "RootWebArea", kids=[2]), ax(2, "textbox", "Number")]
    nodes = page.join(top, [("F", ("", 3), "pay.example", inner), ("G", ("", 99), "hidden.example", inner)])
    snap = page.build(nodes, secrets={("F", 2): "card"})
    assert snap.lines == [
        '[1] button "Before"', '--- frame "Pay" from pay.example ---', '[2] card field "Number" (never typed by Qudra)',
        "--- end of frame ---", '[3] button "After"',
    ]  # fmt: skip
    assert snap.elements[1].ref == ("", 2) and snap.elements[2].ref == ("F", 2)


def test_what_is_inside_focusable_panels_dialogs_and_open_lists_is_read():
    nodes = [
        ax(1, "RootWebArea", kids=[2, 4]),
        ax(2, "dialog", "New invoice", kids=[3], focusable=True), ax(3, "button", "Close"),
        ax(4, "listbox", "Customers", kids=[5], focusable=True), ax(5, "option", "Amal"),
    ]  # fmt: skip
    assert page.build(nodes).lines == [
        '== dialog "New invoice" ==', '[1] button "Close"', '[2] listbox "Customers"', '[3] option "Amal"'
    ]  # fmt: skip


def test_long_text_is_wrapped_never_cut_and_cards_stay_hidden():
    words = [f"word{i}" for i in range(4000)]
    snap = page.build([ax(1, "RootWebArea", kids=[2]), ax(2, "StaticText", " ".join(words))])
    parts = snap.lines[: snap.end]
    while snap.end < len(snap.lines):
        at = snap.end
        snap.show(snap.find(snap, at))
        assert snap.start == at, "one long text over several parts: always onwards"
        parts += snap.lines[snap.start : snap.end]
    assert " ".join(parts).split() == words
    split = [ax(1, "RootWebArea", kids=[2, 3]), ax(2, "StaticText", "Card 4111 1111"), ax(3, "StaticText", "1111 1111")]
    assert page.build(split).lines == ["Card [card number hidden]"]


def test_which_fields_are_secret():
    kind = sensitive.secret_kind
    assert kind("INPUT", {"type": "password"}) == "password" and kind("input", {"id": "cardNumber"}) == "card"
    assert kind("select", {"autocomplete": "cc-exp-month"}) == "card" and kind("input", {"name": "user_pin"}) == "code"
    assert kind("input", {"name": "shipping"}) == "" and kind("input", {"name": "amount"}) == ""


# ------------------------------------------------------------- real Edge
edge_only = pytest.mark.skipif(
    os.environ.get("FREEFALL_TEST_EDGE") != "1" or not edge.find_edge(), reason="real Edge: FREEFALL_TEST_EDGE=1"
)


class Books:
    def __init__(self):
        self.sent = []
        self.release = threading.Event()  # ends the request that never answers
        books = self

        class H(http.server.BaseHTTPRequestHandler):
            def log_message(self, *a):
                pass

            def reply(self, body, kind="application/json"):
                self.send_response(200)
                self.send_header("Content-Type", kind + "; charset=utf-8")
                self.end_headers()
                self.wfile.write(body if isinstance(body, bytes) else json.dumps(body).encode())

            def do_GET(self):
                path, _, query = self.path.partition("?")
                if path == "/":
                    self.reply((PAGES / "books.html").read_bytes(), "text/html")
                elif path == "/pay":
                    self.reply((PAGES / "books_pay.html").read_bytes(), "text/html")
                elif path == "/inner":
                    if query:
                        books.sent.append(("GET", self.path))
                    self.reply(b"<title>Terms</title><button onclick=\"this.textContent='Terms read'\">Read terms</button>",
                               "text/html")  # fmt: skip
                elif path == "/hang":
                    self.reply(b"<title>Hang</title><p>Partly here</p><script>fetch('/api/hang')</script>", "text/html")
                elif path == "/api/hang":
                    books.release.wait(30)
                elif path == "/api/start":
                    time.sleep(1.5)
                    self.reply({"message": "Ready"})
                elif path == "/api/customers":
                    time.sleep(1.2)
                    self.reply(["Amal Trading", "Basma Foods"])
                elif path == "/api/invoices":
                    time.sleep(0.6)
                    first = int(query.split("=")[1])
                    self.reply(list(range(first, min(2000, first + 14))))
                else:
                    self.send_error(404)

            def do_POST(self):
                body = self.rfile.read(int(self.headers.get("Content-Length") or 0)).decode()
                books.sent.append((self.path, body))
                time.sleep(0.8)
                self.reply({})

        self.srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.srv.daemon_threads = True
        threading.Thread(target=self.srv.serve_forever, daemon=True).start()
        self.base = f"http://127.0.0.1:{self.srv.server_address[1]}"


@pytest.fixture
def books():
    b = Books()
    yield b
    b.release.set()
    b.srv.shutdown()


def edge_run(tmp_path, body):
    b = web_browser.WebBrowser(profile=tmp_path / "profile", headless=True, allow_local=True)
    try:
        return asyncio.run(body(b))
    finally:
        b.close_now()


def num(b, name):
    s = b.snapshot
    return next(n for n in s.numbers[s.start : s.end] if n and s.elements[n].name == name)


async def do(b, verb, name=None, approved=False, **kw):
    p = await b.prepare(verb, num(b, name) if name else None, **kw)
    return p, await b.perform(p, approved=approved)


@edge_only
def test_real_edge_a_slow_app_is_read_when_ready_and_saves_only_after_a_yes(tmp_path, books):
    async def body(b):
        r = await b.open(books.base + "/")
        assert "Ready" in r.text and "Loading" not in r.text, "read after the app's own requests"
        assert '"Invoice 0"' in r.text and "still loading" not in r.text
        # The dialog comes 1.5 s after the click and stands at the end of a long page.
        _, r = await do(b, "web_click", "+ New")
        assert '== dialog "New invoice" ==' in r.text and '"Amal Trading"' in r.text
        await do(b, "web_click", "Basma Foods")
        p, r = await do(b, "web_type", "Amount", text="250")
        assert r.ok, r.text
        assert (await do(b, "web_type", "Shipping", text="Dubai"))[1].ok, "shipping is not a PIN"
        assert (await do(b, "web_click", "Add line"))[1].ok
        p, r = await do(b, "web_click", "Save and close")
        assert p.decision.action == "ask" and not r.ok and books.sent == []
        r = await b.perform(p, approved=True)
        assert r.ok and [(path, json.loads(d)) for path, d in books.sent] == [
            ("/api/save", {"who": "Basma Foods", "amount": "250"})
        ]
        b.snapshot.show(0)
        assert "Invoice saved" in b.snapshot.text() and "New invoice" not in "\n".join(b.snapshot.lines)

    edge_run(tmp_path, body)


@edge_only
def test_real_edge_scrolling_reads_on_through_long_pages_and_panels(tmp_path, books):
    async def body(b):
        r = await b.open(books.base + "/")
        assert "in a panel that scrolls" in r.text and "Ledger entry 600 " not in r.text
        # The table keeps only the rows in view: scrolling its panel loads the next.
        first = num(b, "Invoice 0")
        r = await b.perform(await b.prepare("web_scroll", first, direction="down"))
        assert '"Invoice 10"' in r.text and '"Invoice 0"' not in r.text, r.text[:900]
        last = num(b, "Invoice 10")
        r = await b.perform(await b.prepare("web_scroll", last, direction="up"))
        assert '"Invoice 0"' in r.text
        # The page goes on part by part, nothing skipped, until its end.
        seen, parts = list(b.snapshot.lines[: b.snapshot.end]), 1
        while b.snapshot.end < len(b.snapshot.lines):
            start = b.snapshot.end
            _, r = await do(b, "web_scroll", direction="down")
            assert b.snapshot.start == start
            seen += b.snapshot.lines[b.snapshot.start : b.snapshot.end]
            parts += 1
        assert parts >= 3 and re.findall(r"Ledger entry (\d+) posted", " ".join(seen)) == [
            str(i) for i in range(1, 601)
        ]
        # Reading again and acting keep the place; what is not shown cannot be used.
        at = b.snapshot.start
        await b.read()
        assert at and b.snapshot.start == at and num(b, "Export ledger")
        assert (await b.prepare("web_click", 1)).decision.action == "refuse"
        _, r = await do(b, "web_click", "Export ledger")
        assert r.ok and b.snapshot.start == at
        _, r = await do(b, "web_scroll", direction="up")
        assert b.snapshot.end >= at > b.snapshot.start

    edge_run(tmp_path, body)


@edge_only
def test_real_edge_frames_of_other_sites_under_the_same_rules(tmp_path, books):
    async def body(b):
        r = await b.open(books.base + "/")
        assert '--- frame "Payments" from localhost ---' in r.text and '--- frame "Terms" from localhost ---' in r.text
        assert len({f.session for f in b.frames.values()} | {b.session}) == 2, "the frame is in a process of its own"
        assert "4111" not in r.text and "hunter2" not in r.text and 'card field "Number"' in r.text
        for name in ("Number", "Password"):
            p, r = await do(b, "web_type", name, approved=True, text="1234")
            assert p.decision.action == "refuse" and not r.ok
        p, r = await do(b, "web_type", "Memo", text="4111 1111 1111 1111")
        assert p.decision.action == "refuse"
        _, r = await do(b, "web_type", "Memo", text="March")
        assert r.ok and '"Memo" = "March"' in r.text, r.text
        _, r = await do(b, "web_click", "Check")
        assert r.ok and "Checked March" in r.text, r.text
        _, r = await do(b, "web_click", "Read terms")  # a frame inside that frame
        assert r.ok and "Terms read" in r.text, r.text
        p, r = await do(b, "web_click", "Record payment")
        assert p.decision.action == "ask" and "on localhost (a frame inside 127.0.0.1)" in p.question
        assert not r.ok and books.sent == []
        r = await b.perform(p, approved=True)
        assert r.ok and "Payment recorded" in r.text and books.sent == [("/api/pay", "March")]
        # A form the frame's script sends without a yes never leaves.
        _, r = await do(b, "web_click", "Continue")
        assert not r.ok and "form submission was blocked" in r.text and len(books.sent) == 1

    edge_run(tmp_path, body)


@edge_only
def test_real_edge_waits_have_a_limit_and_stop_ends_them(tmp_path, books, monkeypatch):
    async def body(b):
        t = time.monotonic()
        r = await b.open(books.base + "/?clock")
        assert r.ok and "Time " in r.text and time.monotonic() - t < 12, "a clock on the page does not hold it up"
        t = time.monotonic()
        r = await b.open(books.base + "/hang", should_stop=lambda: time.monotonic() - t > 1.5)
        assert not r.ok and "stopped" in r.text and time.monotonic() - t < 3
        monkeypatch.setattr(web_browser, "QUIET_MAX_S", 2.0)
        t = time.monotonic()
        r = await b.open(books.base + "/hang")
        assert r.ok and "Partly here" in r.text and "still loading after 2 s" in r.text and time.monotonic() - t < 5

    edge_run(tmp_path, body)
