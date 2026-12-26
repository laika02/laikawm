#!/usr/bin/env python3
"""End-to-end: mouse placement, floating windows, zoom, popups, clipboard.

    tests/nested_windows.py BIN_DIR [--keep DIR]

Like nested_smoke.py, but also needs PyGObject with GTK 3 and wl-clipboard.
"""

import json
import pathlib
import subprocess
import time

from clients import Aspect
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


def aspect(t):
    """Resizing a window that insists on its proportions."""
    known = {w["id"] for w in t.windows()}
    client = Aspect(t.runtime / t.inner_env["WAYLAND_DISPLAY"])
    own = wait("its window", lambda: next(w["id"] for w in t.windows() if w["id"] not in known))
    t.ctl("focus-window", own)
    now = lambda: rect_of(t.window(own))

    def quiet():
        while client.answer():
            pass
        return now()

    def move(x, y):
        params = {"window_id": own, "x": x, "y": y}
        t.ctl("raw", "window.move_floating", json.dumps(params))

    def widen():
        """Large, and with all of its corners on the screen."""
        t.ctl("resize", "right", 800 - now()[2])
        quiet()
        move(200, 100)
        return quiet()

    t.ctl("float")
    quiet()
    x, y, w, h = widen()
    border = w - client.size[0]
    fits = lambda r: r[2:] == tuple(side + border for side in client.size)
    assert fits((x, y, w, h)) and w > 700, (x, y, w, h)

    def pull(corner, way, end):
        """Drags a corner by 300 pixels in 60 steps, and samples the window.
        Every other step the client answers only after another one."""
        px, py = corner
        t.user.move(px, py)
        t.user.hold("alt")
        t.user.button(BTN_RIGHT, 1)
        seen = [now()]
        for i in range(1, 61):
            # Not along the diagonal: now too wide for the client, now too high.
            t.user.move(px + way * 5 * i, py + way * (5 * i if i < 30 else 150 + i - 30))
            seen.append(now())
            if i % 2:
                client.answer()
                seen.append(now())
        end()
        t.user.button(BTN_RIGHT, 0)
        t.user.release("alt")
        return seen

    def steady(seen):
        for side in (2, 3):
            sizes = [r[side] for r in seen]
            back = [b - a for a, b in zip(sizes, sizes[1:]) if b > a]
            assert not back, f"{len(back)} reversals, up to {max(back)}: {sizes}"
        assert seen[-1][2] < seen[0][2] - 250, "it does get smaller"

    seen = pull((x + w - 20, y + h - 20), -1, lambda: None)
    steady(seen)
    assert {r[:2] for r in seen} == {(x, y)}, "the top left corner stays"
    # The answer to the last request comes after the button was released.
    last = now()
    assert client.answer(), "the last request was still open"
    assert fits(now()) and now()[2] < last[2] and quiet()[:2] == (x, y), (last, now())
    assert client.size[0] + border == w - 300, (client.size, w)
    settled = now()
    move(x + 5, y)
    assert quiet() == (x + 5, *settled[1:]), "the size is final"
    step("a window that keeps its proportions is resized steadily")

    x, y, w, h = widen()
    seen = pull((x + 20, y + 20), 1, lambda: None)
    steady(seen)
    corner = lambda r: (r[0] + r[2], r[1] + r[3])
    assert {corner(r) for r in seen} == {(x + w, y + h)}, "the bottom right corner stays"
    assert corner(quiet()) == (x + w, y + h) and fits(now())
    step("from the top left too, with the opposite corner in place")

    before = widen()
    x, y, w, h = before
    seen = pull((x + 20, y + 20), 1, lambda: t.user.press("esc"))
    steady(seen)
    assert quiet() == before, (before, now())
    step("Escape gives it back its size and place")
    client.sock.close()
    wait("closed", lambda: {w["id"] for w in t.windows()} == known)


def centered(t):
    """Windows that change their own size, with and without keep-centered."""
    known = {w["id"] for w in t.windows()}
    middle = lambda r: (r[0] + r[2] / 2, r[1] + r[3] / 2)
    # The outputs' usable area: there is no bar.
    inside = lambda r: r[0] >= 0 and r[1] >= 0 and r[0] + r[2] <= 1280 and r[1] + r[3] <= 800

    def opened(app_id):
        client = Aspect(t.runtime / t.inner_env["WAYLAND_DISPLAY"], app_id)
        own = wait(app_id, lambda: next(w["id"] for w in t.windows() if w["app_id"] == app_id))
        t.ctl("focus-window", own)
        if t.window(own)["kind"] != "floating":
            t.ctl("float")
        while client.answer():
            pass
        now = lambda: rect_of(t.window(own))
        place = lambda x, y: t.ctl(
            "raw", "window.move_floating", json.dumps({"window_id": own, "x": x, "y": y}))

        def show(w, h):
            client.show(w, h)
            client.sync()
            r = now()
            assert (r[2] - r[3], r[2] >= w) == (w - h, True), (r, w, h)
            return r

        return client, now, place, show

    client, now, place, show = opened("centered")
    show(501, 401)
    place(300, 200)
    start = now()
    for _ in range(10):
        for size in (203, 154), (501, 401):
            r = show(*size)
            assert all(abs(a - b) <= 1 for a, b in zip(middle(r), middle(start))), (start, r)
    assert now() == start, "no drift"
    step("with keep-centered, a window changes its own size around its centre")

    show(200, 150)
    place(1280 - 230, 800 - 170)
    r = show(500, 400)
    assert inside(r) and (r[0] + r[2], r[1] + r[3]) == (1280, 800), r
    show(200, 150)
    place(1200, 300)
    before = now()
    r = show(300, 250)
    assert abs(middle(r)[0] - middle(before)[0]) <= 1 and not inside(r), (before, r)
    step("it stays on the screen, unless it was moved out before")

    for answered in (True, False):
        show(500, 400)
        place(300, 200)
        x, y, w, h = now()
        drag(t, (x + 20, y + 20), (x + 120, y + 60), BTN_RIGHT)
        if answered:
            assert client.answer()
            r = now()
            assert (r[0] + r[2], r[1] + r[3]) == (x + w, y + h), "the corner across from the pointer"
            while client.answer():
                pass
        else:
            # Some see no need to, if the request changes nothing for them.
            client.sync()
            time.sleep(1.1)
        before = now()
        for size in (200, 150), (500, 400), (200, 150):
            r = show(*size)
            assert all(abs(a - b) <= 1 for a, b in zip(middle(r), middle(before))), (answered, before, r)
    step("also after it was resized from its top left corner")
    client.sock.close()
    wait("closed", lambda: {w["id"] for w in t.windows()} == known)

    client, now, place, show = opened("usual")
    show(500, 400)
    place(300, 200)
    for size in (200, 150), (500, 400):
        assert show(*size)[:2] == (300, 200)
    client.sock.close()
    wait("closed", lambda: {w["id"] for w in t.windows()} == known)
    step("without it, the top left corner stays")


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
    aspect(t)
    centered(t)
    gtk(t, b_id)


if __name__ == "__main__":
    rule = 'window-rule { match app-id="^centered$"; floating #true; keep-centered #true; }\n'
    default = pathlib.Path(__file__).parents[1] / "config/default.kdl"
    main(__doc__, scenario, {"config.kdl": default.read_text() + rule})
