from io import BytesIO

from PIL import Image, ImageDraw

from freefall import ocr_quality as q


def jpeg(draw=None):
    im = Image.new("RGB", (960, 600), "white")
    d = ImageDraw.Draw(im)
    d.rectangle((0, 560, 960, 600), fill=(30, 30, 30))  # the taskbar
    d.rectangle((0, 0, 960, 30), fill=(200, 200, 210))  # the tabs
    if draw:
        draw(d)
    out = BytesIO()
    im.save(out, "JPEG", quality=92)
    return out.getvalue()


def test_ocr_reads_only_what_changed_not_the_taskbar_or_tabs():
    before = jpeg()

    def reply(d):
        d.rectangle((200, 200, 700, 380), fill=(20, 20, 20))  # the reply's text block
        d.rectangle((880, 565, 950, 595), fill=(255, 255, 0))  # a clock tick in the taskbar
        d.rectangle((10, 5, 120, 25), fill=(0, 0, 255))  # a tab title changed

    box = q.changed_box(before, jpeg(reply))
    assert box is not None
    l, t, r, b = box
    assert 0.15 < l < 0.22 and 0.28 < t < 0.34 and 0.72 < r < 0.78 and 0.62 < b < 0.68, box
    assert b < 0.9 and t > 0.06, "never the taskbar or the tabs"
    w, h = Image.open(BytesIO(q.crop(jpeg(reply), box))).size
    assert w < 600 and h < 300


def test_nothing_changed_keeps_the_whole_frame():
    assert q.changed_box(jpeg(), jpeg()) is None
    assert q.crop(b"x", None) == b"x"


def test_an_arabic_task_reads_arabic():
    assert q.language("اكتب إعلانا عن قُدرة", "") == "ar"
    assert q.language("write an ad", "en") == "en"
    assert q.language("write an ad", "fr") == ""


def test_garbled_ocr_is_never_an_answer():
    assert q.usable("Paris is the capital of France.", expect_arabic=False)
    assert q.usable("باريس هي عاصمة فرنسا.", expect_arabic=True)
    assert not q.usable("|~_¦ = ¬ ° ‡ ^ ~ |", expect_arabic=False)
    assert not q.usable("l i k e t h i s o n e", expect_arabic=False)
    assert not q.usable("JlLl yI lu ylall Ug", expect_arabic=True), "Arabic read as Latin shapes"
    assert not q.usable("   ", expect_arabic=False)
