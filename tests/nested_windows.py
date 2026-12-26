#!/usr/bin/env python3
"""End-to-end: mouse placement, floating windows, zoom, popups, clipboard.

    tests/nested_windows.py BIN_DIR [--keep DIR]

Like nested_smoke.py, but also needs PyGObject with GTK 3 and wl-clipboard.
"""

import subprocess
import time

from harness import BTN_LEFT, BTN_RIGHT, FOCUSED, UNFOCUSED, Gtk, center, main, rect_of, step, wait


def drag(t, start, end, button=BTN_LEFT, hover=None):
    """A modifier drag; `hover` runs just before the release."""
    t.user.move(*start)
    t.user.hold("alt")
    t.user.button(button, 1)
    t.user.glide(start, end)
    result = hover() if hover else None
    t.user.button(button, 0)
    t.user.release("alt")
    return result


def tiles(t):
    [a] = t.settled(1)
    t.user.press("alt", "enter")
    a, b = t.settled(2)
    whole = a["rect"]["w"] + b["rect"]["w"] + 6
    a_id, b_id = a["id"], b["id"]
    now = lambda ident: rect_of(t.window(ident))

    # Drop b on a's top edge. a is taller than wide, yet the side is forced.
    x, y, w, h = rect_of(a)
    plain = t.screenshot("before-drag")(x + w // 2, y + h // 4)

    def hover():
        assert now(b_id) == rect_of(b), "hovering must not change the layout"
        pixel = lambda: t.screenshot("drop-preview")(x + w // 2, y + h // 4)
        return wait("drop preview", lambda: pixel() != plain)

    drag(t, center(b), (x + w // 2, y + 60), hover=hover)
    wait("drop above", lambda: now(b_id)[1] < now(a_id)[1] and now(a_id)[2] == whole)
    step("dropping on a tile's edge previews, then splits that edge")

    t.settled(2)
    drag(t, center(t.window(b_id)), (1277, 500))
    wait("workspace edge", lambda: now(b_id)[0] > now(a_id)[0] and now(b_id)[3] == now(a_id)[3])
    step("dropping on the screen edge spans the workspace")

    old = now(b_id)
    drag(t, center(t.window(a_id)), center(t.window(b_id)))
    wait("swap", lambda: now(a_id) == old)
    step("dropping on a centre swaps")

    before = now(a_id), now(b_id)
    start = center(t.window(a_id))
    t.user.move(*start)
    t.user.hold("alt")
    t.user.button(BTN_LEFT, 1)
    t.user.glide(start, (640, 3))
    t.user.press("esc")
    t.user.button(BTN_LEFT, 0)
    t.user.release("alt")
    time.sleep(0.1)
    assert (now(a_id), now(b_id)) == before
    step("Escape cancels a drag")

    left, right = sorted((a_id, b_id), key=lambda i: now(i)[0])
    x, y, w, h = now(right)
    drag(t, (x + 100, y + 100), (x + 160, y + 100), BTN_RIGHT)
    wait("divider", lambda: now(right) == (x + 60, y, w - 60, h))
    x, y, w, h = now(left)
    drag(t, (x + 20, y + 100), (x - 0, y + 100), BTN_RIGHT)
    wait("same divider", lambda: now(left) == (x, y, w - 20, h))
    step("Mod+right drag moves the divider from either side")

    t.ctl("focus-window", right)
    t.user.press("alt", "enter")
    below = t.settled(3)[-1]["id"]
    x, y, w, h = now(below)
    drag(t, (x + 20, y + 20), (x - 30, y - 20), BTN_RIGHT)
    wait("both dividers", lambda: now(below) == (x - 50, y - 40, w + 50, h + 40))
    t.ctl("close", below)
    t.settled(2)
    step("dragging a tile's corner moves two dividers")

    # Carry a tile to an empty workspace.
    start = center(t.window(a_id))
    t.user.move(*start)
    t.user.hold("alt")
    t.user.button(BTN_LEFT, 1)
    t.user.glide(start, (400, 400))
    t.user.press("2")
    t.user.glide((400, 400), (500, 400))
    t.user.button(BTN_LEFT, 0)
    t.user.release("alt")
    wait("carried", lambda: t.window(a_id)["workspace"] == 2 and t.window(a_id)["visible"])
    step("a tile can be carried to another workspace")
    return a_id, b_id


def floating(t, a_id):
    now = lambda: rect_of(t.window(a_id))
    t.user.press("alt", "shift", " ")
    wait("floating", lambda: t.window(a_id)["kind"] == "floating")
    t.settled(2)
    x, y, w, h = now()
    drag(t, center(t.window(a_id)), (x + w // 2 + 70, y + h // 2 - 30))
    wait("moved", lambda: now()[:2] == (x + 70, y - 30))
    x, y, w, h = now()
    drag(t, (x + 30, y + 30), (x - 50, y - 10), BTN_RIGHT)
    # Alacritty accepts any size, so the opposite corner must hold still.
    wait("resized", lambda: now() == (x - 80, y - 40, w + 80, h + 40))
    t.settled(2)
    step("floating windows move and resize with the mouse")
    before = now()
    t.user.press("alt", "shift", " ")
    wait("tiled", lambda: t.window(a_id)["kind"] == "tiled")
    t.user.press("alt", "shift", " ")
    wait("remembered geometry", lambda: now() == before)
    step("floating geometry is remembered across tiling")
    t.user.press("alt", "q")
    t.settled(1)


def gtk(t, b_id):
    app = Gtk(t)
    main_id = wait("GTK window", lambda: next(w["id"] for w in t.windows() if w["title"] == "main"))
    win = lambda: t.window(main_id)
    t.settled(2)

    app.tell("dialog")
    named = lambda: next(w for w in t.windows() if w["title"] == "dialog")
    d = wait("dialog", lambda: named()["kind"] == "floating" and named())
    t.settled(3)
    (px, py), (dx, dy) = center(win()), center(d)
    assert abs(px - dx) <= 2 and abs(py - dy) <= 2, (win(), d)
    step("a dialog floats, centred on its parent, at its own size")

    app.tell("grow")
    wait("client resize", lambda: named()["rect"]["w"] > d["rect"]["w"] + 50)
    t.settled(3)
    x, y, w, h = rect_of(named())
    t.user.move(x + 60, y + 22)
    t.user.button(BTN_LEFT, 1)
    t.user.glide((x + 60, y + 22), (x + 160, y + 62))
    t.user.button(BTN_LEFT, 0)
    # GTK starts the drag only after its own threshold.
    moved = lambda: rect_of(named())[0] - x
    wait("title bar drag", lambda: 60 <= moved() <= 100)
    x, y, w, h = rect_of(named())
    step("a dialog can resize itself and be dragged by its title bar")
    app.tell("close-dialog")
    t.settled(2)

    app.tell("fullscreen")
    app.expect("state fullscreen -")
    assert rect_of(win()) == (0, 0, 1280, 800) and win()["kind"] == "fullscreen"
    t.settled(2)
    assert t.screenshot("fullscreen")(1, 1) != FOCUSED
    app.tell("dialog")
    wait("dialog over fullscreen", lambda: named()["visible"] and win()["visible"])
    app.tell("close-dialog")
    app.tell("unfullscreen")
    wait("left fullscreen", lambda: win()["kind"] == "tiled")
    app.tell("maximize")
    app.expect("state - maximized")
    app.tell("unmaximize")
    wait("unmaximized", lambda: win()["kind"] == "tiled")
    t.settled(2)
    step("client fullscreen and maximize requests work, dialogs included")

    t.user.move(*center(win()))
    t.user.scroll()
    app.expect("scrolled")
    t.user.click(*center(win()), BTN_RIGHT)
    app.expect("menu shown")
    t.user.press("down")
    t.user.press("enter")
    app.expect("item first")
    app.expect("menu hidden")
    t.user.click(*center(win()), BTN_RIGHT)
    app.expect("menu shown")
    t.user.click(*center(t.window(b_id)))
    app.expect("menu hidden")
    step("menus take the keyboard and close on an outside click")

    # wl-copy has to open a window of its own to be allowed to copy.
    copy = [subprocess.run(["wl-copy", "from laikawm"], env=t.env | t.inner_env, timeout=5)]
    assert copy[0].returncode == 0
    t.ctl("focus-window", main_id)
    wait("focus", lambda: t.focused() == main_id)
    app.tell("paste")
    app.expect("clipboard from laikawm")
    step("clipboard passes between clients")

    app.tell("hide")
    t.settled(1)
    app.tell("show")
    t.settled(2)
    step("a window can unmap and map again")

    x, y, w, h = rect_of(t.windows()[-1])
    t.user.move(x + w // 2, y + h // 2)
    t.user.hold("alt")
    t.user.button(BTN_LEFT, 1)
    t.user.glide((x + w // 2, y + h // 2), (640, 400))
    app.proc.kill()
    t.settled(1)
    t.user.button(BTN_LEFT, 0)
    t.user.release("alt")
    t.user.click(*center(t.windows()[0]))
    wait("still responsive", lambda: t.focused() == b_id)
    step("a client may die in the middle of a drag")


def tab_groups(t):
    """Expects one tile and leaves one."""
    [a] = t.settled(1)
    a_id, whole = a["id"], rect_of(a)
    t.user.press("alt", "enter")
    b_id = next(w["id"] for w in t.settled(2) if w["id"] != a_id)
    t.user.press("alt", "t")
    t.user.press("h")
    wait("joined", lambda: t.window(b_id)["tabs"] == [a_id, b_id])
    t.settled(2)
    assert rect_of(t.window(b_id)) == whole and not t.window(a_id)["visible"]
    x, y, w, _ = whole
    left, right = (x + w // 4, y + 5), (x + 3 * w // 4, y + 5)
    pixels = lambda: (lambda p: (p(*left), p(*right)))(t.screenshot("tabs"))
    wait("strip", lambda: pixels() == (UNFOCUSED, FOCUSED))
    step("tiles join into tabs, with a strip that marks the active one")

    t.user.click(*left)
    assert t.focused() == a_id
    t.settled(2)
    wait("strip follows", lambda: pixels() == (FOCUSED, UNFOCUSED))
    t.user.type("echo ok >tabbed")
    wait("typing in the tab", (t.work / "tabbed").exists)
    t.user.press("alt", "n")
    assert t.focused() == b_id
    step("clicking the strip and keys switch tabs")

    t.user.press("alt", "t")
    t.user.press("d")
    wait("detached", lambda: not t.window(b_id)["tabs"] and t.window(a_id)["visible"])
    t.settled(2)
    t.user.press("alt", "t")
    t.user.press("h")
    wait("joined again", lambda: t.window(b_id)["tabs"])
    t.user.press("alt", "q")
    [a] = t.settled(1)
    assert a["id"] == a_id and rect_of(a) == whole and a["visible"] and not a["tabs"]
    step("tabs detach, and closing one shows the other")


def scenario(t):
    tab_groups(t)
    a_id, b_id = tiles(t)
    floating(t, a_id)
    t.user.press("alt", "1")
    gtk(t, b_id)


if __name__ == "__main__":
    main(__doc__, scenario)
