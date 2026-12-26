#!/usr/bin/env python3
"""End-to-end: programs take the place of the terminal they were started from.

    tests/nested_swallow.py BIN_DIR [--keep DIR]

Like nested_windows.py.
"""

import pathlib
import sys

from harness import main, rect_of, step, wait

CLIENT = pathlib.Path(__file__).resolve().parent / "gtk_client.py"
CONFIG = """
binds {
    Mod+Return { exec "sh" "-c" "exec $TERMINAL"; }
    Mod+F { fullscreen-toggle; }
}
window-rule { match app-id="^Alacritty$"; swallow #true; }
"""


def scenario(t):
    # Short names, as the virtual keyboard has few keys. What GTK is told by
    # `inner_env` elsewhere must be said here.
    run = f"GDK_BACKEND=wayland exec {sys.executable} {CLIENT}"
    (t.work / "g").write_text(run + "\n")
    # Through a wrapper that stays around, and in the background. The client
    # quits when its input ends, so it needs one.
    (t.work / "b").write_text("sh g </dev/tty &\nwait\n")
    # Detached: its parent has gone, so nothing ties it to the terminal.
    (t.work / "d").write_text("(sleep 20 | setsid sh g >/dev/null 2>&1 &)\n")

    t.settled(1)
    t.user.press("alt", "enter")
    a, b = sorted(t.settled(2), key=lambda w: w["rect"]["x"])
    t.ctl("focus-window", a["id"])
    terminal, place = a["id"], rect_of(a)
    known = {a["id"], b["id"]}

    def opened(count=3):
        return next(w for w in t.settled(count) if w["id"] not in known)

    for script in "gb":
        t.user.type(f"sh {script}")
        new = opened()
        assert rect_of(new) == place and new["focused"], new
        hidden = t.window(terminal)
        assert hidden["swallowed"] and not hidden["visible"], hidden
        assert hidden["workspace"] is None and rect_of(t.window(b["id"])) == rect_of(b)
        if script == "b":
            t.user.press("alt", "f")
            wait("fullscreen", lambda: t.window(new["id"])["kind"] == "fullscreen")
        t.ctl("close", new["id"])
        back = next(w for w in t.settled(2) if w["id"] == terminal)
        assert back["visible"] and back["focused"] and not back["swallowed"], back
        assert rect_of(back) == place and back["kind"] == "tiled", back
        t.user.type(f"echo ok >after{script}")
        wait("typing in the terminal again", (t.work / f"after{script}").exists)
    step("a program takes its terminal's place, and gives it back")

    t.user.press("alt", "enter")
    known.add(opened()["id"])
    assert not any(w["swallowed"] for w in t.windows())
    step("terminals do not swallow each other")

    t.ctl("focus-window", terminal)
    t.user.type("sh g")
    new = opened(4)
    assert t.window(terminal)["swallowed"]
    # The terminal goes first, and its place stays taken.
    t.ctl("close", terminal)
    wait("the terminal gone", lambda: all(w["id"] != terminal for w in t.windows()))
    for w in t.windows():
        assert not w["swallowed"], w
    if any(w["id"] == new["id"] for w in t.windows()):
        t.ctl("close", new["id"])
    known.discard(terminal)
    t.settled(2)
    step("closing the hidden terminal leaves nothing behind")

    t.ctl("focus-window", b["id"])
    t.user.type("sh d")
    new = opened()
    assert not any(w["swallowed"] for w in t.windows())
    t.ctl("close", new["id"])
    t.settled(2)
    step("detached programs get their own tile")


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": CONFIG})
