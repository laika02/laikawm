#!/usr/bin/env python3
"""End-to-end: outputs with a scale other than 1.

    tests/nested_scale.py BIN_DIR [--keep DIR]

Like nested_windows.py.
"""

from harness import Gtk, main, rect_of, step, wait

BACKGROUND = (0x14, 0x17, 0x1C)
FOCUSED = (0x89, 0xAA, 0xBB)
RADIUS, BORDER = 12, 4
CONFIG = f"""
appearance {{
    corner-radius {RADIUS}
    border {{ width {BORDER}; }}
    dim-inactive 0.3
}}
"""


def corner_reach(pixel, x, y):
    """How far the corner's curve cuts into the top edge, in pixels."""
    return next(i for i in range(200) if pixel(x + i, y + 1) == FOCUSED)


def at_scale(t, app, scale):
    t.host_command("output", "*", "scale", str(scale))
    size = (round(1280 / scale), round(800 / scale))
    wait("scale", lambda: t.state()["outputs"][0]["scale"] == scale)
    wait("size", lambda: rect_of(t.state()["outputs"][0])[2:] == size)
    t.settled(2, border=BORDER)

    def same():
        outside, inside = t.screenshot("outside"), t.screenshot("inside", t.inner_env)
        points = [(x, y) for x in range(5, 1280, 41) for y in range(5, 800, 37)]
        # Blending rounds differently in the two buffers' formats.
        close = lambda a, b: all(abs(p - q) <= 1 for p, q in zip(a, b))
        return all(close(outside(*p), inside(*p)) for p in points)

    wait("a screenshot like the screen", same)

    x, y, w, h = (round(v * scale) for v in rect_of(next(v for v in t.windows() if v["focused"])))
    pixel = t.screenshot("scaled")
    assert pixel(x, y) == BACKGROUND and pixel(x + w // 2, y + 1) == FOCUSED
    # One pixel below the top, the curve is a little inside its full radius.
    reach, full = corner_reach(pixel, x, y), (RADIUS + BORDER) * scale
    assert 0.5 * full < reach <= full, (reach, full)

    before = pixel(x + w // 2 + 20, y + h // 2 + 10)
    t.user.click(x + w // 2, y + h // 2, 0x111)
    app.expect("menu shown")
    t.user.press("esc")
    app.expect("menu hidden")
    assert before != BACKGROUND
    step(f"scale {scale}: sizes, corners, screenshots and pointer positions agree")


def scenario(t):
    app = Gtk(t)
    t.settled(2, border=BORDER)
    for scale in (2, 1.5, 1):
        at_scale(t, app, scale)


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": CONFIG})
