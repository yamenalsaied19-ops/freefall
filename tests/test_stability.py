"""The stability watcher's hash (stability.py): a caret or the pointer is
not the screen moving; a dialog or a page load is."""

import asyncio
from io import BytesIO

from PIL import Image, ImageDraw

from freefall.stability import MOVED_BITS, StabilityWatcher, dhash, distance, element_signature, moved
from freefall.types import Frame


def shot(caret=False, url="", dialog=False, page=False, cursor=(600, 400)) -> bytes:
    im = Image.new("RGB", (1280, 800), "white")
    d = ImageDraw.Draw(im)
    d.rectangle((0, 0, 1280, 40), fill=(222, 225, 230))
    d.rectangle((120, 8, 900, 32), fill="white")
    d.text((130, 14), url or "Search or type a URL", fill="black")
    if caret:
        d.line((131 + 6 * len(url), 12, 131 + 6 * len(url), 30), fill="black")
    for i in range(12):
        d.text((80, 80 + i * 40), "Lorem ipsum dolor sit amet, consectetur " * 2, fill=(60, 60, 60))
    if page:
        d.rectangle((0, 40, 1280, 800), fill=(32, 33, 36))
        d.rectangle((300, 600, 980, 660), fill=(60, 64, 67))
    if dialog:
        d.rectangle((440, 250, 840, 520), fill=(240, 240, 240), outline="black")
    x, y = cursor
    d.polygon([(x, y), (x, y + 18), (x + 12, y + 12)], fill="black")
    b = BytesIO()
    im.save(b, "JPEG", quality=70)
    return b.getvalue()


BASE = dhash(shot())


def test_a_caret_or_the_pointer_is_not_the_screen_moving():
    assert not moved(BASE, dhash(shot(caret=True)))
    assert not moved(BASE, dhash(shot(cursor=(700, 420))))
    assert not moved(BASE, None) and not moved(None, None)


def test_a_dialog_or_a_page_load_is():
    assert moved(BASE, dhash(shot(dialog=True)))
    assert distance(BASE, dhash(shot(page=True))) > 3 * MOVED_BITS


def test_the_watcher_waits_until_nothing_moved_for_the_quiet_time():
    now = [0.0]
    frames = [Frame(jpeg=shot(), width=1280, height=800, t=0, seq=1)]
    table = [["#1 button Send"]]
    w = StabilityWatcher(newest=lambda: frames[-1], elements=lambda: table[-1], clock=lambda: now[0])
    assert w.sample()  # the first sample is a change
    now[0] = 0.5
    assert not w.sample()
    frames.append(Frame(jpeg=shot(dialog=True), width=1280, height=800, t=0.6, seq=2))
    now[0] = 0.75
    assert w.sample() and w.stable_for() == 0.0
    table.append(["#1 button Send", "#2 text The answer grows"])  # text streams in, pixels barely move
    now[0] = 1.0
    assert w.sample(), "a new element line is a change"
    now[0] = 2.0
    assert not w.sample() and w.stable_for() == 1.0


def test_wait_stable_returns_on_quiet_timeout_or_stop():
    async def run():
        t = [0.0]

        def clock():
            t[0] += 0.25
            return t[0]

        still = StabilityWatcher(newest=lambda: Frame(jpeg=shot(), width=1280, height=800, t=0, seq=1), clock=clock)
        assert await still.wait_stable(quiet=0.75, timeout=5)
        flip = [False]

        def busy():
            flip[0] = not flip[0]
            return Frame(jpeg=shot(dialog=flip[0]), width=1280, height=800, t=0, seq=int(t[0] * 100))

        moving = StabilityWatcher(newest=busy, clock=clock)
        assert not await moving.wait_stable(quiet=0.75, timeout=2)
        assert not await still.wait_stable(quiet=99, timeout=99, stop=lambda: True)

    asyncio.run(run())


def test_element_signature():
    assert element_signature(None) is None and element_signature([]) is None
    assert element_signature(["a"]) != element_signature(["a", "b"])
