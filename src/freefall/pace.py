"""Step pacing: Normal or Fast (FREEFALL_PACE, the app's speed toggle).

Fast waits less for the screen to react after each action. It never skips
a check: a step that changed nothing is still reported, only sooner."""

import os

PACE_ENV = "FREEFALL_PACE"
FAST = "fast"
# Fast waits this share of the usual settle time, never under FAST_FLOOR_S:
# an app needs a moment to draw what a click did.
FAST_SHARE = 0.55
FAST_FLOOR_S = 0.6


def pace() -> str:
    return FAST if os.environ.get(PACE_ENV, "").strip().lower() == FAST else "normal"


def settle_s(normal_s: float) -> float:
    """How long to wait for the screen after an action, at this pace."""
    if pace() != FAST:
        return normal_s
    return max(min(normal_s, FAST_FLOOR_S), normal_s * FAST_SHARE)
