#!/usr/bin/env python3
"""End-to-end: X11 programs through xwayland-satellite.

    tests/nested_x11.py BIN_DIR [--keep DIR]

Like nested_smoke.py, but also needs xwayland-satellite, Python's tkinter and
wl-clipboard.
"""

import shutil
import subprocess
import sys

from harness import center, main, rect_of, step, wait

CONFIG = """
binds {
    Mod+O { exec-sh "echo $DISPLAY >$HOME/display"; }
}
"""
CLIENT = """
import tkinter
root = tkinter.Tk(className="Xtest")
root.title("x11 main")
root.geometry("400x300")
entry = tkinter.Entry(root)
entry.pack()
entry.bind("<Return>", lambda _: print("typed", entry.get(), flush=True))
menu = tkinter.Menu(root, tearoff=0, bg="#ff0000", activebackground="#ff0000")
menu.add_command(label="item one", command=lambda: print("item", flush=True))
root.bind("<Button-3>", lambda e: menu.tk_popup(e.x_root, e.y_root))
def copy():
    root.clipboard_clear()
    root.clipboard_append("from x11")
root.bind("<Button-2>", lambda _: copy())
def dialog():
    d = tkinter.Toplevel(root)
    d.title("x11 dialog")
    d.geometry("200x100")
    d.transient(root)
root.after(200, lambda: print("ready", flush=True))
entry.bind("<F2>", lambda _: dialog())
root.mainloop()
"""


def scenario(t):
    [a] = t.settled(1)
    log = t.work / "laikawm.log"
    script = t.work / "client.py"
    script.write_text(CLIENT)
    assert "started xwayland-satellite" not in log.read_text()
    t.user.press("alt", "o")
    path = t.work / "display"
    wait("DISPLAY", lambda: path.exists() and path.read_text().startswith(":"))
    display = path.read_text().strip()
    step("X11 is offered without anything running for it")

    app = t.start("x11", [sys.executable, script], pipes=True, DISPLAY=display)
    assert app.stdout.readline() == "ready\n"
    x = wait("X11 window", lambda: next((w for w in t.windows() if w["title"] == "x11 main"), None))
    assert x["app_id"] == "Xtest" and x["kind"] == "tiled", x
    wait("size", lambda: t.window(x["id"])["client_size"]["w"] == rect_of(x)[2] - 4)
    step("the first X11 program starts the helper and gets a tile")

    cx, cy = center(t.window(x["id"]))
    t.user.click(cx, rect_of(x)[1] + 12)
    t.user.type("hello")
    assert app.stdout.readline() == "typed hello\n"
    step("keyboard and pointer reach it")

    t.user.click(cx, cy, 0x111)
    wait("menu", lambda: t.screenshot("menu")(cx + 40, cy + 12) == (255, 0, 0))
    t.user.click(cx + 40, cy + 12)
    assert app.stdout.readline() == "item\n"
    step("its menus open at the pointer and work")

    t.user.click(cx, cy, 0x112)
    paste = lambda: subprocess.run(
        ["wl-paste", "-n"], env=t.env | t.inner_env, capture_output=True, text=True, timeout=5
    ).stdout
    wait("clipboard", lambda: paste() == "from x11")
    step("its clipboard reaches Wayland programs")

    t.ctl("close", x["id"])
    app.wait(5)
    t.settled(1)
    step("it closes when asked")


if __name__ == "__main__":
    if not shutil.which("xwayland-satellite"):
        sys.exit("SKIP: xwayland-satellite is not installed")
    main(__doc__, scenario, {"config.kdl": CONFIG})
