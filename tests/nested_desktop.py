#!/usr/bin/env python3
"""End-to-end: screen lock, screenshots, workspace buttons, clipboard, looks.

    tests/nested_desktop.py BIN_DIR [--keep DIR]

Like nested_shell.py, but also needs gtk-session-lock and wl-clipboard.
"""

import pathlib
import signal
import subprocess
import sys

from clients import Grabber
from harness import BTN_LEFT, FOCUSED, KEY, VirtualInput, center, main, rect_of, step, wait

BACKGROUND = (0x14, 0x17, 0x1C)
LOCK = (0x11, 0x66, 0x33)
CONFIG = """
appearance { corner-radius 12; border { width 4; }; }
binds {
    Mod+Return { exec-sh "exec $TERMINAL"; }
    Mod+U when-locked=#true { exec-sh "touch $HOME/allowed"; }
    Mod+Q { quit confirm=#true; }
    Mod+1 { workspace 1; }
    Mod+2 { workspace 2; }
    Mod+Tab { shortcuts-inhibit-toggle; }
    Mod+O { exec-sh "echo \\"$MARK $XDG_CURRENT_DESKTOP\\" >$HOME/env"; }
}
environment { MARK "it's here"; }
"""


def looks(t):
    [a] = t.settled(1, border=4)
    x, y, w, h = rect_of(a)
    pixel = t.screenshot("rounded")
    assert pixel(x + w // 2, y + 1) == FOCUSED, "border"
    assert pixel(x, y) == pixel(x + w - 1, y + h - 1) == BACKGROUND, "corner"
    # Inside the border's curve, the terminal must not stick out over it.
    assert pixel(x + 4, y + 4) not in [BACKGROUND, pixel(x + w // 2, y + h // 2)]
    step("corners are round, border and content alike")

    t.configure(CONFIG + 'appearance { dim-inactive 0.5; }\n window-rule { match title=""; opacity 0; }')
    wait("transparent", lambda: t.screenshot("clear")(x + w // 2, y + h // 2) == BACKGROUND)
    t.user.press("alt", "enter")
    first = next(v for v in t.settled(2, border=4) if v["id"] == a["id"])
    x, y, w, h = rect_of(first)
    half = tuple(c // 2 for c in BACKGROUND)
    near = lambda p: all(abs(a - b) <= 1 for a, b in zip(p, half))
    wait("dimmed", lambda: near(t.screenshot("dimmed")(x + w // 2, y + h // 2)))
    t.configure(CONFIG)
    wait("plain again", lambda: not near(t.screenshot("plain")(x + w // 2, y + h // 2)))
    step("opacity rules and dimming apply on reload")

    t.user.press("alt", "o")
    env = t.work / "env"
    wait("environment", lambda: env.exists() and env.read_text() == "it's here laikawm\n")
    step("programs get the configured environment")


def capture(t):
    t.settled(2, border=4)
    outside, inside = t.screenshot("outside"), t.screenshot("inside", t.inner_env)
    points = [(x, y) for x in range(5, 1280, 41) for y in range(5, 800, 37)]
    wrong = [p for p in points if outside(*p) != inside(*p)]
    assert not wrong, (len(wrong), len(points), wrong[:5])
    step("a screenshot taken inside shows exactly what is on screen")


def clipboard(t):
    run = lambda *cmd: subprocess.run(
        cmd, env=t.env | t.inner_env, capture_output=True, text=True, timeout=5
    ).stdout
    for flags in [[], ["--primary"]]:
        t.start("wl-copy", ["wl-copy", "--foreground", *flags, f"copied {flags}"], **t.inner_env)
        wait("clipboard", lambda: run("wl-paste", "-n", *flags) == f"copied {flags}")
    step("clipboard managers can read and set both clipboards")


def virtual_keyboard(t):
    keyboard = VirtualInput(str(t.runtime / t.inner_env["WAYLAND_DISPLAY"]))
    keyboard.type("touch virtual")
    wait("typed", (t.work / "virtual").exists)
    t.user.type("touch real")
    wait("typed for real", (t.work / "real").exists)
    step("a virtual keyboard types, and the real one still does")


def workspace_buttons(t):
    bar = t.bar("--workspaces")
    shown = lambda *colors: lambda: tuple(map(t.screenshot("buttons"), (5, 45), (5, 5))) == colors
    on, off = (0, 255, 0), (0, 0, 255)
    wait("one button", lambda: t.screenshot("buttons")(5, 5) == on)
    t.user.press("alt", "2")
    wait("second active", shown(off, on))
    t.user.click(20, 15)
    wait("clicked", lambda: t.state()["workspaces"][0]["active"])
    t.settled(2, border=4)
    bar.terminate()
    bar.wait(5)
    t.settled(2, border=4)
    step("a bar shows workspaces and switches between them")


def prompt(t):
    middle = lambda name: t.screenshot(name)(640, 350)
    PANEL = (11, 11, 11)
    before = middle("unasked")
    t.user.press("alt", "q")
    wait("prompt", lambda: middle("prompt") == PANEL)
    t.user.type("n")
    wait("dismissed", lambda: middle("dismissed") == before)
    assert t.wm.poll() is None
    t.user.press("alt", "q")
    wait("prompt", lambda: middle("prompt") == PANEL)
    t.user.click(640, 400)
    wait("dismissed", lambda: middle("dismissed") == before)
    t.user.type("touch after")
    wait("typing works", (t.work / "after").exists)
    step("quitting can ask first, and anything but Enter cancels")


def lock(t):
    before = t.settled(2, border=4)
    script = pathlib.Path(__file__).with_name("lock_client.py")
    locker = [sys.executable, script, "#%02x%02x%02x" % LOCK]
    first = t.start("locker", locker, **t.inner_env)
    log = t.work / "laikawm.log"
    wait("lock confirmed", lambda: "session locked" in log.read_text())
    wait("lock color", lambda: t.screenshot("locked")(640, 400) == LOCK)
    pixel = t.screenshot("locked")
    assert {pixel(x, y) for x in range(0, 1280, 64) for y in range(0, 800, 40)} == {LOCK}
    refused = t.ctl("get", check=False)
    assert refused.returncode == 1 and "locked" in refused.stderr
    assert t.ctl("workspace", 2, check=False).returncode == 1
    grim = subprocess.run(["grim", "-"], env=t.env | t.inner_env, capture_output=True, timeout=10)
    assert grim.returncode != 0
    t.user.press("alt", "enter")
    t.user.press("alt", "u")
    wait("allowed binding", (t.work / "allowed").exists)
    t.user.type("touch leaked")
    step("a locked session hides everything and refuses commands")

    first.kill()
    first.wait(5)
    wait("blank", lambda: t.screenshot("abandoned")(640, 400) == (0, 0, 0))
    assert t.ctl("get", check=False).returncode == 1
    t.user.type("touch leaked")
    second = t.start("locker", locker, **t.inner_env)
    wait("lock color again", lambda: t.screenshot("relocked")(640, 400) == LOCK)
    step("it stays locked when the lock program dies; another can take over")

    second.send_signal(signal.SIGUSR1)
    assert second.wait(5) == 0
    wait("unlocked", lambda: t.ctl("get", check=False).returncode == 0)
    assert [w["id"] for w in t.settled(2, border=4)] == [w["id"] for w in before]
    t.user.type("touch unlocked")
    wait("typing works", (t.work / "unlocked").exists)
    assert not (t.work / "leaked").exists()
    step("unlocking brings back windows and keyboard")


def shortcuts(t):
    here = lambda: next(o["workspace"] for o in t.state()["outputs"])
    start, count = here(), len(t.windows())
    other = 2 if start == 1 else 1
    vm = Grabber(t.runtime / t.inner_env["WAYLAND_DISPLAY"])
    wait("its window", lambda: len(t.windows()) == count + 1)
    ident = t.focused()

    def switches():
        """Whether a shortcut is ours; if so, comes back."""
        t.user.press("alt", str(other))
        ours = KEY[str(other)] not in vm.pressed()
        assert (here() == other) == ours, (here(), ours)
        t.ctl("workspace", start)
        t.ctl("focus-window", ident)
        return ours

    assert switches()
    vm.grab()
    assert vm.active and not switches()
    step("a window that asks for the shortcuts gets them")

    before = rect_of(t.window(ident))
    x, y = center(t.window(ident))
    t.user.hold("alt")
    t.user.move(x, y)
    t.user.button(BTN_LEFT, 1)
    t.user.glide((x, y), (x - 300, y))
    t.user.button(BTN_LEFT, 0)
    t.user.release("alt")
    assert rect_of(t.window(ident)) == before
    step("and dragging with Mod held")

    t.user.press("alt", "tab")
    vm.sync()
    assert vm.active is False and switches()
    t.user.press("alt", "tab")
    vm.sync()
    assert vm.active and not switches()
    step("one shortcut takes them back, and gives them again")

    t.ctl("focus-window", next(w["id"] for w in t.windows() if w["id"] != ident))
    t.user.press("alt", str(other))
    wait("another window has the focus", lambda: here() == other)
    t.ctl("workspace", start)
    t.ctl("focus-window", ident)
    vm.let_go()
    assert switches()
    vm.sock.close()
    wait("gone", lambda: len(t.windows()) == count)
    step("they are ours for other windows, and once it lets go")


def scenario(t):
    looks(t)
    capture(t)
    clipboard(t)
    virtual_keyboard(t)
    workspace_buttons(t)
    shortcuts(t)
    lock(t)
    prompt(t)


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": CONFIG})
