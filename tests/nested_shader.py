#!/usr/bin/env python3
"""End-to-end: a shader over everything, and the key for the profiler's panel.

    tests/nested_shader.py BIN_DIR [--keep DIR]

One that changes nothing must show the same as none at all, bit by bit, and so
must turning any off again. Needs gtk-session-lock.
"""

import json
import pathlib
import signal
import sys
import time

from clients import Painter
from harness import main, step, wait

SHADERS = pathlib.Path(__file__).parents[1] / "config" / "shaders"
CONFIG = """
profiler counters
animations { enabled #false; }
appearance { corner-radius 12; border { width 3; }; shadow { radius 20; }; }
"""


def scenario(t):
    path = t.runtime / t.inner_env["WAYLAND_DISPLAY"]
    t.settled(1, border=3)
    # The shell's cursor blinks in the harness's own terminal.
    t.ctl("workspace", 2)

    def shader(name, check=True, **options):
        file = str(SHADERS / f"{name}.frag") if name and "/" not in name else name
        params = json.dumps({"path": file, "seconds": 60, "fps": 0, **options})
        return t.ctl("raw", "screen_shader.try", params, check=check)

    def picture(name, env=None):
        """All of it, once it has stopped changing."""
        last = None
        for _ in range(20):
            time.sleep(0.15)
            t.screenshot(name, env)
            now = (t.work / f"{name}.ppm").read_bytes()
            if now == last:
                return now
            last = now
        raise AssertionError(f"{name} goes on changing")

    def frames():
        found, since = 0, 0
        while True:
            params = json.dumps({"since": since})
            page = json.loads(t.ctl("raw", "profiler.history", params).stdout)
            found += sum(e["event"] == "frame" for e in page["entries"])
            since = page["next"]
            if not page["more"]:
                return found

    a = Painter(path, color=0xFF3060C0)
    b = Painter(path, alpha=True, color=0x40400000)
    wait("windows", lambda: sum(w["visible"] for w in t.windows()) == 2)
    a.paint(0xFFFF8000, 30, 40, 50, 60)
    a.commit()
    a.sync()
    none, captured = picture("none"), picture("captured", t.inner_env)
    shader("plain")
    # The window on the host has 10 bits a color, the scene has 8 like captures
    # and like real displays. That rounds some shadows by one.
    plain = picture("plain")
    pixels = lambda image: image.split(b"\n", 3)[3]
    assert pixels(plain) == pixels(captured)
    assert max(abs(p - q) for p, q in zip(pixels(plain), pixels(none))) <= 1
    step("a shader that changes nothing shows the same, bit by bit")

    shown = {}
    for name, values in [("crt", {}), ("bare", {"glow": 0, "Curve": 0.0, "lines": 0.4})]:
        shader("crt", values=values)
        shown[name] = picture(name)
        assert shown[name] not in (none, *[v for k, v in shown.items() if k != name])
        assert picture("captured", t.inner_env) == captured
    shader("crt")
    assert picture("crt") == shown["crt"]
    step("others do, with other values too, and captures are without them")

    a.paint(0xFF00FF80, 200, 300, 40, 40)
    a.commit((40, 40), (200, 300))
    a.sync()
    part = picture("part")
    assert part != shown["crt"]
    shader("crt")  # starts afresh
    assert picture("whole") == part
    step("a small change shows as if all had been drawn again")

    before = frames()
    time.sleep(1)
    assert frames() == before, "frames without a change"
    step("nothing is drawn while nothing changes")

    shader("crt", fps=30)
    time.sleep(0.3)
    looks = []
    for _ in range(3):
        t.screenshot("roll")
        looks.append((t.work / "roll.ppm").read_bytes())
        time.sleep(0.3)
    began, some = time.monotonic(), frames()
    time.sleep(1)
    rate = (frames() - some) / (time.monotonic() - began)
    assert len(set(looks)) == 3, "it does not move"
    assert 20 < rate < 36, rate
    assert picture("captured", t.inner_env) == picture("again", t.inner_env)
    shader("crt")
    assert picture("still") == part
    before = frames()
    time.sleep(0.5)
    assert frames() == before, "goes on after the end"
    step("one that moves by itself does so at its rate, and only while it is on")

    script = pathlib.Path(__file__).with_name("lock_client.py")
    log = t.work / "laikawm.log"
    locker = t.start("locker", [sys.executable, script, "#116633"], **t.inner_env)
    wait("lock confirmed", lambda: "session locked" in log.read_text())
    wait("the lock's own color", lambda: t.screenshot("lock")(640, 20) == (0x11, 0x66, 0x33))
    pixel = t.screenshot("lock")
    assert pixel(1, 1) == pixel(700, 21) == (0x11, 0x66, 0x33)
    locker.send_signal(signal.SIGUSR1)
    assert locker.wait(5) == 0
    wait("unlocked", lambda: t.ctl("get", check=False).returncode == 0)
    assert picture("unlocked") == part
    step("the lock screen is shown as it is")

    t.configure(CONFIG.replace("width 3", "width 6"))
    wait("reloaded", lambda: picture("reloaded") != part)
    reloaded = picture("reloaded")
    shader("crt")
    assert picture("fresh") == reloaded
    t.configure(CONFIG)
    wait("restored", lambda: picture("restored") == part)
    step("a new configuration shows through it")

    broken = t.work / "broken.frag"
    broken.write_text("#version 100\n//_DEFINES_\nvoid main() { nonsense; }\n")
    for bad in (str(broken), str(t.work), "/dev/zero", "/nowhere/x.frag"):
        assert shader(bad, check=False).returncode != 0, bad
    assert picture("still") == part
    step("a broken one is refused, and the last one stays")

    a.paint(0xFF3060C0, 200, 300, 40, 40)
    a.commit()
    a.sync()
    shader(None)
    assert picture("off") == none
    shader("crt", seconds=1)
    assert picture("back") == none or picture("back") == shown["crt"]
    wait("the end of its time", lambda: picture("back") == none, 5)
    step("off, by hand or after its time, all is as before")

    # As configured, by hand, and what becomes of a change.
    state = lambda: t.state()["screen_shader"]
    mark = t.work / "state" / "laikawm" / "shader-on-trial"
    still = lambda more="": CONFIG + "screen-shader { enabled #true; fps 0; %s }\n" % more
    assert state() == {"on": False, "error": None} and not mark.exists()
    t.configure(still())
    wait("on", lambda: state()["on"])
    assert picture("configured") == shown["crt"] and mark.exists()
    t.configure(still("values { glow 0; curve 0; lines 0.4; }"))
    wait("other values", lambda: picture("values") == shown["bare"])
    t.configure(still("values { glow 0; nonsense 1; }"))
    assert "nonsense" in wait("an error", lambda: state()["error"])
    assert state()["on"] and picture("kept") == shown["bare"]
    t.ctl("screen-shader", "toggle")
    assert state() == {"on": False, "error": None} and picture("off") == none
    assert not mark.exists()
    own = t.work / "laikawm" / "own.frag"
    own.write_text((SHADERS / "plain.frag").read_text())
    t.configure(still('file "own.frag"'))
    time.sleep(0.3)
    assert not state()["on"], "a change brought back what was switched off"
    t.ctl("screen-shader", "on")
    assert pixels(picture("own")) == pixels(captured)
    text = own.read_text().replace(".rgb, 1.0", ".bgr, 1.0")
    (own.parent / "new.frag").write_text(text)
    (own.parent / "new.frag").rename(own)
    wait("the file's change", lambda: t.screenshot("own")(100, 600) == (0xC0, 0x60, 0x30))
    step("it can be configured and switched, and its file is watched")

    t.configure(
        CONFIG
        + "screen-shader { enabled #true; fps 60; }\n"
        + 'binds { Mod+T { screen-shader "toggle"; }; Mod+Shift+P { profiler "toggle"; }; }\n'
    )
    wait("trusted", lambda: state()["on"] and not mark.exists(), 5)
    t.user.press("alt", "t")
    wait("off by key", lambda: not state()["on"])
    assert picture("no panel") == none
    t.user.press("alt", "shift", "p")
    panel = lambda: t.screenshot("panel") and (t.work / "panel.ppm").read_bytes() != none
    wait("the panel", panel)
    t.user.press("alt", "shift", "p")
    wait("no panel", lambda: picture("no panel") == none)
    assert t.ctl("profile", check=False).returncode == 0, "it no longer measures"
    step("keys switch the shader, and show and hide the profiler's panel")

    # Smithay logs what the compiler says as an error, rightly so.
    log_errors = [line for line in log.read_text().splitlines() if "ERROR" in line]
    assert log_errors and all("renderer::gles" in line for line in log_errors), log_errors

    # A session that dies at once with it, and the next one.
    t.configure(still())
    t.ctl("screen-shader", "on")
    wait("on", mark.exists)
    t.wm.kill()
    t.wm.wait(5)
    for left in t.runtime.glob("laikawm/*/ipc.sock"):
        left.unlink()
    command = [t.bins / "laikawm", "--nested", "--", "true"]
    t.wm = t.start("again", command, **t.host_env)
    t.sock = wait("the next session", lambda: next(t.runtime.glob("laikawm/*/ipc.sock")))
    wait("an answer", lambda: t.ctl("get", check=False).returncode == 0)
    assert not state()["on"] and "ended soon" in state()["error"]
    t.ctl("screen-shader", "on")
    assert state() == {"on": True, "error": None} and mark.exists()
    t.ctl("quit")
    assert t.wm.wait(5) == 0 and not mark.exists()
    step("what a session did not survive stays off in the next one")
    t.quit = lambda: None


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": CONFIG})
