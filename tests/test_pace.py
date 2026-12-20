from freefall import pace


def test_normal_pace_keeps_the_settle_time(monkeypatch):
    monkeypatch.delenv(pace.PACE_ENV, raising=False)
    assert pace.settle_s(1.5) == 1.5
    monkeypatch.setenv(pace.PACE_ENV, "normal")
    assert pace.settle_s(1.5) == 1.5


def test_fast_pace_waits_less_but_never_too_little(monkeypatch):
    monkeypatch.setenv(pace.PACE_ENV, "Fast")
    assert pace.settle_s(1.5) == 1.5 * pace.FAST_SHARE
    assert pace.settle_s(0.8) == 0.6, "an app gets a moment to draw"
    assert pace.settle_s(0.3) == 0.3, "never longer than normal"
