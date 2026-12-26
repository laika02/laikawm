#!/usr/bin/env python3
"""End-to-end: bar, wallpaper, launcher, scratchpad, sticky windows.

    tests/nested_shell.py BIN_DIR [--keep DIR]

Like nested_windows.py, but also needs waybar, swaybg and gtk-layer-shell.
"""

import json

from harness import Gtk, center, main, rect_of, step, wait

BAR = 30
WALLPAPER = (0x20, 0x60, 0x40)


def desktop(t):
    [a] = t.settled(1)
    full = rect_of(a)

    t.start("swaybg", ["swaybg", "-c", "#%02x%02x%02x" % WALLPAPER], **t.inner_env)
    wait("wallpaper", lambda: t.screenshot("wallpaper")(3, 400) == WALLPAPER)
    assert rect_of(t.window(a["id"])) == full
    step("swaybg fills the background without taking space")

    config = t.work / "waybar"
    config.mkdir()
    bar = {"layer": "top", "height": BAR, "modules-center": ["clock"]}
    (config / "config").write_text(json.dumps(bar))
    (config / "style.css").write_text("* {min-height: 0} window#waybar {background: #ff0000}")
    waybar = t.start("waybar", ["waybar"], **t.inner_env)
    x, y, w, h = full
    wait("space for the bar", lambda: rect_of(t.window(a["id"])) == (x, y + BAR, w, h - BAR))
    t.settled(1)
    wait("bar", lambda: t.screenshot("bar")(100, 10) == (255, 0, 0))
    step("waybar shows, and tiles make room")

    t.user.click(100, 10)
    assert t.focused() == a["id"]
    t.user.press("alt", "f")
    wait("fullscreen", lambda: rect_of(t.window(a["id"])) == (0, 0, 1280, 800))
    t.settled(1)
    wait("bar covered", lambda: t.screenshot("covered")(100, 10) != (255, 0, 0))
    t.user.press("alt", "f")
    t.settled(1)
    step("fullscreen covers the bar")

    waybar.terminate()
    wait("space back", lambda: rect_of(t.window(a["id"])) == full)
    step("tiles take the space back when the bar exits")
    return a["id"]


def launcher(t, a_id):
    app = Gtk(t)
    t.settled(2)
    app.tell("launcher")
    app.expect("launcher ready")
    t.user.type("hello")
    app.expect("launch hello")
    t.ctl("focus-window", a_id)
    typed = t.work / "typed"
    t.user.type("echo ok >typed")
    wait("keyboard back in the terminal", typed.exists)
    step("a launcher takes the keyboard and gives it back")
    app.proc.kill()
    t.settled(1)


def hidden(t, a_id):
    t.user.press("alt", "enter")
    b_id = next(w["id"] for w in t.settled(2) if w["id"] != a_id)
    t.user.press("alt", "shift", "-")
    wait("hidden", lambda: t.window(b_id)["scratchpad"] and not t.window(b_id)["visible"])
    t.user.press("alt", "-")
    wait("shown", lambda: t.window(b_id)["kind"] == "floating" and t.focused() == b_id)
    t.settled(2)
    assert abs(center(t.window(b_id))[1] - 400) < 5
    t.user.press("alt", "-")
    wait("hidden again", lambda: not t.window(b_id)["visible"] and t.focused() == a_id)
    step("the scratchpad hides and shows a window")

    t.user.press("alt", "-")
    t.user.press("alt", "s")
    wait("sticky", lambda: t.window(b_id)["sticky"])
    t.user.press("alt", "4")
    wait("followed", lambda: t.window(b_id)["visible"] and not t.window(a_id)["visible"])
    t.settled(2)
    t.user.press("alt", "1")
    wait("back", lambda: t.window(b_id)["visible"] and t.window(a_id)["visible"])
    step("a sticky window follows across workspaces")


def scenario(t):
    a_id = desktop(t)
    launcher(t, a_id)
    hidden(t, a_id)


if __name__ == "__main__":
    main(__doc__, scenario)
