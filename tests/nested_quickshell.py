#!/usr/bin/env python3
"""End-to-end: a Quickshell run menu that follows three fingers.

    tests/nested_quickshell.py BIN_DIR [--keep DIR]

Like nested_smoke.py, but also needs qs and the owner's Quickshell
configuration, which is not in this repository. It is copied from
$LAIKAWM_QUICKSHELL or ~/.config/quickshell; without one, nothing is tested.
"""

import json
import os
import pathlib
import shutil
import socket
import time

from harness import main, step, wait

SOURCE = pathlib.Path(os.environ.get("LAIKAWM_QUICKSHELL", "~/.config/quickshell")).expanduser()
MIDDLE = 640
CONFIG = """
animations { enabled #false; }
binds { Mod+D { exec "qs" "ipc" "call" "launcher" "toggle"; }; Mod+Return { exec "./terminal"; }; }
gestures {
    swipe-down fingers=3 FOLLOW { exec "qs" "ipc" "call" "launcher" "swipe"; }
    swipe-up fingers=3 FOLLOW { exec "qs" "ipc" "call" "launcher" "swipeUp"; }
}
"""
FOLLOWING = CONFIG.replace("FOLLOW", "follow=#true")


class Menu:
    def __init__(self, t):
        self.t, self.shots = t, 0
        self.ipc = socket.socket(socket.AF_UNIX)
        self.ipc.connect(str(t.sock))
        self.still = t.screenshot("still")

    def swipe(self, **params):
        """Without waiting for a reply, so that it is quick."""
        params = {"fingers": 3} | params
        self.ipc.sendall(json.dumps({"jsonrpc": "2.0", "method": "nested.swipe", "params": params}).encode() + b"\n")
        time.sleep(0.01)

    def size(self):
        """How far down the card reaches, and how wide it is."""
        pixel = self.t.screenshot("menu")
        differs = lambda x, y: pixel(x, y) != self.still(x, y)
        rows = [y for y in range(60, 800) if differs(MIDDLE, y)]
        if not rows:
            return 0, 0
        across = [x for x in range(0, 1280) if differs(x, rows[-1])]
        return rows[-1], across[-1] - across[0]

    def settled(self):
        """The size, once it stays the same."""
        last = [None]

        def same():
            before, last[0] = last[0], self.size()
            time.sleep(0.05)
            return before == last[0]

        wait("the menu to come to rest", same)
        return last[0]

    def state(self, want):
        wait(f"the menu to be {want}", lambda: self.size() == want)
        time.sleep(0.3)
        assert self.size() == want, self.size()


def scenario(t):
    if not (SOURCE / "Launcher.qml").exists():
        return step(f"skipped: no {SOURCE}/Launcher.qml")
    shutil.copytree(SOURCE, t.work / "quickshell")
    for script in (t.work / "quickshell/scripts").glob("*"):
        script.write_text("#!/bin/sh\n")  # They ask the network.
    apps = t.work / "share/applications"
    apps.mkdir(parents=True)
    # Apart: Quickshell reads the entries again when something near them changes.
    out = t.work / "out"
    out.mkdir()
    for n in range(6):
        entry = f"[Desktop Entry]\nType=Application\nName=App {n}\nExec=touch {out}/app{n}\n"
        (apps / f"app{n}.desktop").write_text(entry)
    launched = lambda: sorted(p.name for p in out.iterdir())
    [a] = t.settled(1)
    share = str(t.work / "share")
    t.start("qs", ["qs"], **t.inner_env, LAIKAWM_SOCKET=str(t.sock), XDG_DATA_HOME=share, XDG_DATA_DIRS=share)
    wait("the bar", lambda: t.windows()[0]["rect"] != a["rect"])
    t.settled(1)
    t.user.move(MIDDLE, 700)
    time.sleep(1.5)
    menu = Menu(t)
    CLOSED = (0, 0)

    # Not following: the menu only knows of the swipe when it is over.
    menu.swipe(dy=200)
    time.sleep(0.2)
    assert menu.size() == CLOSED
    menu.swipe(end=True)
    wait("the menu", lambda: menu.size()[1] > 300)
    OPEN = menu.settled()
    menu.swipe(dy=200, end=True)
    menu.state(CLOSED)
    t.user.press("alt", "d")
    menu.state(OPEN)
    t.user.press("esc")
    menu.state(CLOSED)
    step("without follow=#true, the menu opens and closes as before")

    t.configure(FOLLOWING)
    time.sleep(0.5)
    menu.swipe(dy=10 + 88)
    half = menu.settled()
    assert 0 < half[0] < OPEN[0] and half[1] < OPEN[1] / 2, half
    t.user.type("touch typed")
    wait("the keyboard to stay with the terminal", (t.work / "typed").exists)
    menu.swipe(dy=175)
    wide = menu.settled()
    assert wide[0] == OPEN[0] and half[1] < wide[1] < OPEN[1], wide
    menu.swipe(dy=-175)
    assert menu.settled() == half
    menu.swipe(dy=-200)
    menu.state(CLOSED)
    menu.swipe(dy=290)
    time.sleep(0.2)
    menu.swipe(end=True)
    sizes = [menu.size() for _ in range(4)]
    assert all(s[0] == OPEN[0] and s[1] > half[1] for s in sizes), f"it jumped: {sizes}"
    menu.state(OPEN)
    step("the closed menu follows the fingers down and back, and opens from there")

    # Up with the menu open: back if it was not meant, or else away.
    menu.swipe(dy=-45)
    part = menu.settled()
    assert part[0] == OPEN[0] and part[1] < OPEN[1] - 60, f"not narrower first: {part}"
    menu.swipe(dy=-70)
    lower = menu.settled()
    assert 0 < lower[0] < OPEN[0] and lower[1] < part[1], f"not up next: {lower}"
    time.sleep(0.1)
    menu.swipe(end=True)
    menu.state(OPEN)
    menu.swipe(dy=-150)
    low = menu.settled()
    assert 0 < low[0] < lower[0], low
    menu.swipe(dy=-40)
    menu.state(CLOSED)
    menu.swipe(dy=190)
    assert menu.settled() == OPEN
    menu.swipe(cancel=True)
    menu.state(OPEN)
    menu.swipe(dy=-280)
    time.sleep(0.2)
    menu.swipe(end=True)
    menu.state(CLOSED)
    assert len(t.windows()) == 1, "it closed a window as well"
    step("an open menu follows the fingers up, and no window closes")

    menu.swipe(dy=100)
    menu.swipe(cancel=True)
    menu.state(CLOSED)
    menu.swipe(dy=360, end=True)
    menu.state(OPEN)
    menu.swipe(dy=-280)
    time.sleep(0.1)
    t.user.press("esc")
    menu.state(CLOSED)
    menu.swipe(end=True)
    menu.state(CLOSED)
    time.sleep(0.3)
    assert len(t.windows()) == 1, "it closed a window, though it began on the menu"
    step("Escape in the middle of a swipe wins, and no window closes")

    # Two fingers pick. The end of their scroll comes with a third one, too.
    def pick():
        menu.swipe(dy=360, end=True)
        menu.state(OPEN)
        for _ in range(8):
            t.user.two_fingers(10)
        time.sleep(0.1)

    pick()
    t.user.two_fingers(None)
    wait("the selected app", launched)
    menu.state(CLOSED)
    assert launched() == ["app2"], launched()
    (out / launched()[0]).unlink()

    pick()
    t.user.two_fingers(None)
    menu.swipe(dy=0)
    time.sleep(0.4)
    assert not launched() and menu.size() == OPEN, launched()
    menu.swipe(dy=-360, end=True)
    menu.state(CLOSED)
    pick()
    menu.swipe(dy=0)
    t.user.two_fingers(None)
    time.sleep(0.4)
    assert not launched() and menu.size() == OPEN, launched()
    menu.swipe(cancel=True)
    for _ in range(8):
        t.user.two_fingers(10)
    t.user.two_fingers(None)
    wait("the selected app again", launched)
    menu.state(CLOSED)
    assert len(launched()) == 1, launched()
    assert len(t.windows()) == 1
    step("a third finger does not start what two have selected; letting go does")

    # Up with nothing open.
    t.user.press("alt", "enter")
    t.settled(2)
    # The new terminal may still be drawing.
    time.sleep(0.5)
    menu.still = t.screenshot("two")
    menu.swipe(dy=-300)
    time.sleep(0.2)
    assert menu.size() == CLOSED, "nothing follows"
    menu.swipe(dy=250)
    time.sleep(0.2)
    menu.swipe(end=True)
    time.sleep(0.5)
    assert len(t.windows()) == 2, "too short"
    menu.swipe(dy=-300)
    menu.swipe(cancel=True)
    time.sleep(0.5)
    assert len(t.windows()) == 2, "cancelled"
    for there, back, why in [(-60, 0, "too short"), (-200, 80, "on the way back")]:
        menu.swipe(dy=there)
        time.sleep(0.1)
        menu.swipe(dy=back)
        time.sleep(0.2)
        menu.swipe(end=True)
        time.sleep(0.5)
        assert len(t.windows()) == 2, why
    menu.swipe(dy=-95)
    time.sleep(0.2)
    menu.swipe(end=True)
    wait("a slow, short swipe to close a window", lambda: len(t.windows()) == 1)
    time.sleep(0.5)
    assert len(t.windows()) == 1, "it closed two"
    t.user.press("alt", "enter")
    t.settled(2)
    focused = t.focused()
    menu.swipe(dy=-300)
    time.sleep(0.1)
    assert len(t.windows()) == 2, "it acts at the end only"
    menu.swipe(end=True)
    wait("the window to close", lambda: [w["id"] for w in t.windows()] != [] and len(t.windows()) == 1)
    assert t.windows()[0]["id"] != focused
    time.sleep(0.5)
    assert len(t.windows()) == 1
    log = (t.work / "qs.log").read_text()
    bad = [line for line in log.splitlines() if "Error" in line and ".qml" in line]
    assert not bad, bad[:5]
    step("with nothing open, swiping up closes the focused window once")


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": CONFIG.replace(" FOLLOW", "")})
