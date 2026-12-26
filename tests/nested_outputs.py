#!/usr/bin/env python3
"""End-to-end: two outputs, moving between them, unplugging and replugging.

    tests/nested_outputs.py BIN_DIR [--keep DIR]

Needs sway, alacritty, grim, waybar and PyGObject with GTK 3.
"""

import json

from harness import BTN_LEFT, FOCUSED, Gtk, center, main, rect_of, step, wait

# Two outputs of 640x800 in a 1280x800 window; gaps of 8.
LEFT, RIGHT = (8, 8, 624, 784), (648, 8, 624, 784)
WHOLE = (8, 8, 1264, 784)


def outputs(t):
    return {o["name"]: o for o in t.state()["outputs"]}


def visible(t):
    """Workspace shown on each output."""
    return {name[-1]: o["workspace"] for name, o in outputs(t).items()}


def at(t, ident, rect):
    wait(f"window {ident} at {rect}", lambda: rect_of(t.window(ident)) == rect)
    t.settled(len(t.windows()))


def basics(t):
    [a] = t.settled(1)
    a_id = a["id"]
    assert rect_of(a) == LEFT and visible(t) == {"1": 1, "2": 2}
    t.user.press("alt", ".")
    t.user.press("alt", "enter")
    b_id = next(w["id"] for w in t.settled(2) if w["id"] != a_id)
    assert rect_of(t.window(b_id)) == RIGHT
    wait("border", lambda: t.screenshot("two")(700, 8) == FOCUSED)
    t.user.type("echo ok >right")
    wait("typing on the right", (t.work / "right").exists)
    step("each output has its own workspace, and new windows open on the focused one")

    t.user.press("alt", "h")
    assert t.focused() == a_id
    t.user.press("alt", "2")
    assert t.focused() == b_id and visible(t) == {"1": 1, "2": 2}
    t.user.press("alt", "tab")
    assert t.focused() == a_id
    t.user.click(*center(t.window(b_id)))
    assert t.focused() == b_id
    step("focus crosses outputs by direction, workspace, back-and-forth and click")

    t.user.press("alt", "f")
    at(t, b_id, (640, 0, 640, 800))
    assert rect_of(t.window(a_id)) == LEFT and t.window(a_id)["visible"]
    t.user.press("alt", "f")
    at(t, b_id, RIGHT)
    step("fullscreen covers one output only")
    return a_id, b_id


def moving(t, a_id, b_id):
    # Onto the left edge of the tile on the other output.
    x, y, w, h = LEFT
    start, end = center(t.window(b_id)), (x + 60, y + h // 2)
    t.user.move(*start)
    t.user.hold("alt")
    t.user.button(BTN_LEFT, 1)
    t.user.glide(start, end)
    before = t.screenshot("empty")(x + 30, y + 50)
    assert rect_of(t.window(b_id)) == RIGHT
    t.user.button(BTN_LEFT, 0)
    t.user.release("alt")
    wait("dropped", lambda: t.window(b_id)["workspace"] == 1)
    t.settled(2)
    assert t.window(b_id)["rect"]["x"] == x and t.focused() == b_id
    assert t.screenshot("dropped")(x + 30, y + 50) != before, "no preview was shown"
    step("a tile can be dragged to another output")

    t.user.press("alt", "shift", ".")
    at(t, b_id, RIGHT)
    assert t.focused() == a_id
    t.ctl("swap-outputs", "right")
    at(t, a_id, RIGHT)
    at(t, b_id, LEFT)
    assert t.focused() == a_id and visible(t) == {"1": 2, "2": 1}
    t.ctl("swap-outputs", "left")
    at(t, a_id, LEFT)
    step("windows and workspaces move by command")


def straddling(t, a_id):
    app = Gtk(t)
    app_id = next(w["id"] for w in t.settled(3) if w["app_id"] != "Alacritty")
    t.user.press("alt", "shift", " ")
    wait("floating", lambda: t.window(app_id)["kind"] == "floating")
    w = t.window(app_id)["rect"]["w"]
    move = lambda x: t.ctl(
        "raw", "window.move_floating", json.dumps({"window_id": app_id, "x": x, "y": 100})
    )
    # A little more than half on the left output.
    x = 640 - w // 2 - 30
    move(x)
    wait("owned by the left", lambda: t.window(app_id)["workspace"] == 1)
    t.settled(3)
    pixel = lambda: t.screenshot("straddling")(x + w - 1, 200)
    wait("drawn on the right as well", lambda: pixel() == FOCUSED)
    t.ctl("focus-window", a_id)
    t.user.click(x + w - 20, 200)
    assert t.focused() == app_id
    move(x + 60)
    wait("owned by the right", lambda: t.window(app_id)["workspace"] == 2)
    assert t.focused() == app_id
    step("a floating window may lie across outputs and belongs to where its middle is")
    app.proc.kill()
    t.settled(2)


def hotplug(t, a_id, b_id):
    t.ctl("focus-window", b_id)
    t.ctl("nested-outputs", 1)
    at(t, b_id, WHOLE)
    assert t.focused() == b_id and not t.window(a_id)["visible"]
    t.user.type("echo ok >alone")
    wait("still usable", (t.work / "alone").exists)
    t.ctl("nested-outputs", 1, 2)
    at(t, a_id, LEFT)
    at(t, b_id, RIGHT)
    assert t.focused() == b_id and visible(t) == {"1": 1, "2": 2}
    step("unplugging keeps the focused window in view; replugging restores")

    # The left one goes, so everything on the right shifts to the origin.
    t.ctl("nested-outputs", 2)
    at(t, b_id, WHOLE)
    t.ctl("nested-outputs")
    assert outputs(t) == {} and len(t.windows()) == 2
    wait("blank", lambda: len({t.screenshot("none")(x, 300) for x in range(0, 1280, 80)}) == 1)
    t.ctl("nested-outputs", 1)
    wait("back", lambda: t.focused() == b_id and t.window(b_id)["visible"])
    t.ctl("nested-outputs", 1, 2)
    at(t, a_id, LEFT)
    at(t, b_id, RIGHT)
    t.user.type("echo ok >again")
    wait("usable again", (t.work / "again").exists)
    step("all outputs can go and return in another order")

    start = center(t.window(b_id))
    t.user.move(*start)
    t.user.hold("alt")
    t.user.button(BTN_LEFT, 1)
    t.user.glide(start, (100, 400))
    t.ctl("nested-outputs", 1)
    t.user.button(BTN_LEFT, 0)
    t.user.release("alt")
    t.ctl("nested-outputs", 1, 2)
    at(t, a_id, LEFT)
    at(t, b_id, RIGHT)
    step("unplugging in the middle of a drag cancels it")


def bars(t, a_id, b_id):
    config = t.work / "waybar"
    config.mkdir()
    bar = {"layer": "top", "height": 30, "modules-center": ["clock"]}
    (config / "config").write_text(json.dumps(bar))
    (config / "style.css").write_text("* {min-height: 0} window#waybar {background: #ff0000}")
    waybar = t.start("waybar", ["waybar"], **t.inner_env)
    below = lambda r: (r[0], r[1] + 30, r[2], r[3] - 30)
    at(t, a_id, below(LEFT))
    at(t, b_id, below(RIGHT))
    shown = lambda: (lambda p: p(20, 10) == p(660, 10) == (255, 0, 0))(t.screenshot("bars"))
    wait("both bars", shown)

    t.ctl("focus-output", "left")
    t.ctl("fullscreen")
    at(t, a_id, (0, 0, 640, 800))
    wait("one bar", lambda: (lambda p: p(20, 10) != p(660, 10) == (255, 0, 0))(t.screenshot("bar")))
    t.ctl("fullscreen")

    t.ctl("nested-outputs", 1)
    t.ctl("nested-outputs", 1, 2)
    at(t, a_id, below(LEFT))
    at(t, b_id, below(RIGHT))
    wait("both bars again", shown)
    assert waybar.poll() is None
    step("a bar on every output follows unplugging and replugging")


def scenario(t):
    a_id, b_id = basics(t)
    moving(t, a_id, b_id)
    straddling(t, a_id)
    hotplug(t, a_id, b_id)
    bars(t, a_id, b_id)


if __name__ == "__main__":
    main(__doc__, scenario, options=["--outputs", "2"])
