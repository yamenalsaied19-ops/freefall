"""Arabic Tier 0: common commands in Gulf, Levantine and standard Arabic run
without a model; anything that reads like a task goes to the model."""

import pytest

from freefall import arabic
from freefall.instant import Intent, match, plan
from freefall.live.resolve import match_ax, words


def m(text, app="chrome", platform="windows"):
    return match(text, platform=platform, app=app)


@pytest.mark.parametrize(
    ("text", "kind", "value"),
    [
        ("افتح كروم", "open", "chrome"),
        ("افتحلي كروم لو سمحت", "open", "chrome"),
        ("افتح لي notepad من فضلك", "open", "notepad"),
        ("شغّل الحاسبة", "open", "calc"),
        ("افتح youtube.com", "open", "https://youtube.com"),
        ("اكتب مرحبا", "type", "مرحبا"),
        ("كتوب مرحبا", "type", "مرحبا"),
        ("اكتب لي شكرا جزيلا", "type", "شكرا جزيلا"),
        ('اكتب "مرحبا بكم في الاجتماع اليوم"', "type", "مرحبا بكم في الاجتماع اليوم"),
    ],
)
def test_open_and_type(text, kind, value):
    i = m(text)
    assert i is not None and i.kind == kind and i.text == value, i


def test_app_names_follow_the_platform():
    assert m("افتح كروم", platform="macos").text == "Google Chrome"
    assert m("افتح المفكرة", platform="windows").text == "notepad"


@pytest.mark.parametrize(
    ("text", "keys"),
    [
        ("ارجع", ("alt", "left")),
        ("قدام", ("alt", "right")),
        ("حدّث الصفحة", ("control", "r")),
        ("تبويب جديد", ("control", "t")),
        ("افتح تبويب جديد", ("control", "t")),
        ("التبويب التالي", ("control", "tab")),
        ("التاب اللي قبله", ("control", "shift", "tab")),
        ("كبّر", ("control", "=")),
        ("صغّر الشاشة", ("control", "-")),
        ("تراجع", ("control", "z")),
        ("ابحث في الصفحة", ("control", "f")),
        ("اضغط انتر", ("return",)),
        ("اضغط ctrl+c", ("control", "c")),
    ],
)
def test_keys(text, keys):
    i = m(text)
    assert i == Intent("press", keys=keys), (text, i)


def test_scrolls_and_clicks():
    assert m("انزل").dy > 0 and m("اطلع").dy < 0
    assert abs(m("اطلع شوي").dy) < abs(m("اطلع").dy) < abs(m("انزل كثير").dy)
    assert m("انزل صفحة").pages == 1.0 and m("اطلع صفحتين").pages == -2.0
    assert m("فري فول، انزل").dy > 0, "a name before the command"
    assert m("اضغط") == Intent("click")
    assert m("دبل كليك") == Intent("click", count=2)
    assert m("كليك يمين") == Intent("click", button="right")


@pytest.mark.parametrize(
    "text",
    [
        "افتح كروم وابعت ل gemini",
        "افتح كروم ثم ابحث عن الطقس",
        "اكتب رسالة لأحمد",
        "اكتب مرحبا وابعتها",
        "اكتب ايميل للمدير عن الاجتماع",
        "وين الإعدادات",
        "افتح الملف اللي نزلته امس",
    ],
)
def test_tasks_go_to_the_model(text):
    assert m(text) is None, text


def test_browser_keys_only_in_a_browser():
    assert m("ارجع", app="notepad") is None
    assert m("تراجع", app="notepad") is not None, "undo works anywhere"


def test_plans_are_ordinary_lines():
    assert plan(m("اضغط انتر"), 800, 600) == ["press return"]
    assert plan(m("اكتب مرحبا"), 800, 600) == ['type "مرحبا"']


def test_fold_unifies_spellings():
    assert arabic.fold("إرسالٌ ـ الصفحة") == arabic.fold("ارسال الصفحه")
    assert arabic.fold("١٢٣") == "123"


def test_the_resolver_finds_windows_and_arabic_targets():
    cands = [
        {"role": "button", "title": "إرسال", "x": 10, "y": 10, "w": 40, "h": 20},
        {"role": "field", "title": "Search", "x": 0, "y": 0, "w": 100, "h": 20},
        {"role": "text", "title": "إرسال الرسائل", "x": 0, "y": 50, "w": 100, "h": 20},
    ]
    assert match_ax("the search field", cands)[0]["title"] == "Search"
    assert match_ax("زر الإرسال", cands)[0]["title"] == "إرسال"
    assert match_ax("اضغط على إرسال", cands)[0]["role"] == "button"
    assert words("Send buttons") == ["send", "button"], "English unchanged"
