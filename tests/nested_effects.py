#!/usr/bin/env python3
"""End-to-end: layout batches, hooks, night light, animations and blur.

    tests/nested_effects.py BIN_DIR [--keep DIR]

Like nested_windows.py. Also needs swaybg, and uses gammastep if it is there.
"""

import json
import shutil
import struct
import time
import zlib

from harness import FOCUSED, center, main, rect_of, step, wait

HOOKS = """
hook event="window-opened" app-id="^Alacritty$" { exec-sh "cat >> opened"; }
hook event="window-opened" app-id="^other$" { exec-sh "cat >> wrong"; }
hook event="window-closed" { exec-sh "cat >> closed; echo $LAIKAWM_EVENT >> closed"; }
hook event="workspace-switched" { exec-sh "cat >> switched"; }
"""
SLOW = """
animations {
    enabled #true
    window-open { duration-ms 1500; curve "linear"; }
    window-close { duration-ms 1500; curve "linear"; }
    window-move { duration-ms 1500; curve "linear"; }
    workspace-switch { duration-ms 1500; curve "linear"; }
}
"""
STRIPE = 8
# Files bring their own bindings; the built-in ones are gone with them.
BINDS = """binds { Mod+Return { exec "sh" "-c" "exec $TERMINAL"; }; }
"""


def configure(t, text):
    t.configure(BINDS + text)
    time.sleep(0.5)


def batches(t):
    a, b = (w["id"] for w in t.settled(2))
    before = t.state()
    widths = lambda: {w["id"]: w["rect"]["w"] for w in t.windows()}
    failed = t.ctl("batch", "resize right 100", "swap left", "focus-window 99", check=False)
    assert failed.returncode == 1 and "command 3" in failed.stderr, failed
    assert t.state()["revision"] == before["revision"] and t.windows() == before["windows"]

    t.ctl("batch", "resize right 100", "swap left", f"focus-window {a}")
    after = t.state()
    assert after["revision"] == before["revision"] + 1 and t.focused() == a
    assert t.window(b)["rect"]["x"] < t.window(a)["rect"]["x"] and len(set(widths().values())) == 2
    stale = {"commands": [], "expected_revision": before["revision"]}
    failed = t.ctl("raw", "layout.batch", json.dumps(stale), check=False)
    assert failed.returncode == 1 and "revision" in failed.stderr, failed
    assert t.ctl("batch", "quit", check=False).returncode == 1, "only layout commands"
    step("batches happen as one change or not at all")


def hooks(t):
    configure(t, HOOKS)
    read = lambda name: [json.loads(line) for line in (t.work / name).read_text().splitlines()]
    t.user.press("alt", "enter")
    new = t.settled(3)[-1]["id"]
    [opened] = wait("the opening hook", lambda: read("opened"))
    assert opened["event"] == "window-opened" and opened["window"]["id"] == new, opened
    t.ctl("workspace", 2)
    [switched] = wait("the workspace hook", lambda: read("switched"))
    assert (switched["workspace"], switched["previous"]) == (2, 1), switched
    t.ctl("workspace", 1)
    t.ctl("close", new)
    lines = wait("the closing hook", lambda: (t.work / "closed").read_text().splitlines()[1:] and
                 (t.work / "closed").read_text().splitlines())
    assert json.loads(lines[0])["window"]["id"] == new and lines[1] == "window-closed", lines
    assert not (t.work / "wrong").exists()
    t.settled(2)
    step("hooks run for their events only, and are told what happened")

    configure(t, 'hook event="workspace-switched" { exec-sh "echo >> loops; '
                '$BIN --socket $SOCK back-and-forth"; }'
                .replace("$BIN", str(t.bins / "laikactl")).replace("$SOCK", str(t.sock)))
    t.ctl("workspace", 2)
    time.sleep(2)
    loops = len((t.work / "loops").read_text().splitlines())
    assert 2 < loops <= 60, loops
    configure(t, "")
    t.ctl("workspace", 1)
    step(f"a hook that triggers itself is held back ({loops} runs)")


def night(t):
    light = lambda: t.state()["night_light"]
    controlled = lambda: t.state()["outputs"][0]["gamma_controlled"]
    assert light() == {"on": False, "mode": "auto", "temperature": 4000}, light()
    t.ctl("night-light", "toggle")
    assert light()["on"] and light()["mode"] == "on"
    t.ctl("night-light", "auto")
    configure(t, 'night-light { temperature 3000; from "00:00"; to "23:59"; }')
    wait("the schedule", lambda: light() == {"on": True, "mode": "auto", "temperature": 3000})
    t.ctl("night-light", "off")
    assert not light()["on"]
    configure(t, "")
    assert not controlled()
    if shutil.which("gammastep"):
        proc = t.start("gammastep", ["gammastep", "-m", "wayland", "-O", "3500"], **t.inner_env)
        wait("gammastep in control", controlled)
        proc.terminate()
        wait("gammastep gone", lambda: not controlled())
        step("the night light follows commands and its schedule; gammastep works")
    else:
        step("the night light follows commands and its schedule (no gammastep here)")


def animations(t):
    configure(t, SLOW)
    a, b = sorted(t.windows(), key=lambda w: w["rect"]["x"])
    t.ctl("focus-window", a["id"])
    x, y, w, h = rect_of(a)
    probe = (x + 1, y + h // 2)
    assert t.screenshot("rest")(*probe) == FOCUSED
    t.ctl("swap", "right")
    target = rect_of(t.window(a["id"]))
    time.sleep(0.4)
    middle = t.screenshot("moving")
    there = (target[0] + 1, y + h // 2)
    row = [i for i in range(1280) if middle(i, y + h // 2) == FOCUSED]
    assert middle(*there) != FOCUSED and row and x + 50 < row[0] < target[0] - 50, (row, target)
    wait("arrival", lambda: t.screenshot("moved")(*there) == FOCUSED, 4)
    step("a swapped window travels, and arrives where the model says")

    where = center(t.window(a["id"]))
    background = t.screenshot("before")(1, 1)
    t.ctl("workspace", 2)
    assert t.screenshot("sliding")(*where) != background, "gone at once"
    wait("an empty workspace", lambda: t.screenshot("empty")(*where) == background, 4)
    t.ctl("workspace", 1)
    wait("back", lambda: t.screenshot("back")(*there) == FOCUSED, 4)
    t.user.press("alt", "enter")
    new = t.settled(3)[-1]
    time.sleep(1.8)
    where = center(new)
    t.ctl("close", new["id"])
    t.settled(2)
    t.user.click(*where)
    assert t.focused() != new["id"] and t.focused(), "closing windows take no clicks"
    time.sleep(1.8)

    stat = lambda: (lambda f: int(f[11]) + int(f[12]))(
        open(f"/proc/{t.wm.pid}/stat").read().rsplit(")", 1)[1].split())
    before = stat()
    time.sleep(2)
    used = (stat() - before) / 200
    assert used < 0.03, f"{used:.1%} CPU after animations"
    step("workspaces slide, closing windows fade, and then nothing is drawn")


def striped(path):
    row = b"\0" + b"".join((b"\xff" if x // STRIPE % 2 else b"\0") * 3 for x in range(1280))
    part = lambda kind, data: (struct.pack(">I", len(data)) + kind + data
                               + struct.pack(">I", zlib.crc32(kind + data)))
    head = struct.pack(">IIBBBBB", 1280, 800, 8, 2, 0, 0, 0)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", head)
                     + part(b"IDAT", zlib.compress(row * 800)) + part(b"IEND", b""))


def blur(t):
    def config(extra=""):
        return ("layout { gap-outer 40; }\nappearance { blur { enabled #true; radius 5; passes 3; }; }\n"
                f'window-rule {{ match app-id="Alacritty"; opacity 0.5; {extra} }}\n')

    striped(t.work / "stripes.png")
    t.start("swaybg", ["swaybg", "-m", "center", "-i", t.work / "stripes.png"], **t.inner_env)

    def contrast(pixel, x, y):
        values = [pixel(x + i, y)[0] for i in range(4 * STRIPE)]
        return max(values) - min(values)

    configure(t, config())
    wait("wallpaper", lambda: contrast(t.screenshot("wallpaper"), 400, 10) == 255)
    x, y, w, h = rect_of(t.settled(2)[0])
    inside = (x + w // 2, y + h - 40)

    def smooth():
        pixel = t.screenshot("blurred")
        return contrast(pixel, *inside) < 12 and 40 < pixel(*inside)[0] < 200 and pixel

    pixel = wait("blur", smooth)
    assert contrast(pixel, 400, 10) == 255, "the wallpaper itself stays sharp"
    configure(t, config("blur #false;"))
    wait("no blur by rule", lambda: contrast(t.screenshot("sharp"), *inside) > 100)
    step("translucent windows blur the wallpaper, unless a rule says no")


def scenario(t):
    t.settled(1)

    def typed():
        t.user.type("echo ok >typed")
        time.sleep(0.2)
        return (t.work / "typed").exists()

    wait("typed text to reach the shell", typed)
    t.user.press("alt", "enter")
    batches(t)
    hooks(t)
    night(t)
    animations(t)
    blur(t)


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": BINDS})
