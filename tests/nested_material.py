#!/usr/bin/env python3
"""End-to-end: materials, the shaders behind translucent windows.

    tests/nested_material.py BIN_DIR [--keep DIR]
"""

import sys
import time

from harness import main, rect_of, step, wait
from nested_effects import striped

LOOK = """
animations { enabled #false; }
layout { gap-outer 40; }
appearance { corner-radius 12; border { width 0; }; blur { enabled #true; radius 3; passes 2; }; }
"""
SEE_THROUGH = """
window-rule { match app-id="."; opacity 0.0; }
window-rule { match title="^over$"; floating #true; size 400 300; }
"""
# Tells where it is drawn, and how large it believes the window to be.
PLACES = """
const float BLUE = 0.0;
vec3 material(vec2 p) {
    float rim = edge(p, radius) < 20.0 * scale ? 1.0 : 0.0;
    return vec3(p / window, max(rim, BLUE));
}
"""
MOVING = """
uniform float time;
vec3 material(vec2 p) { return vec3(fract(time * 0.31), 0.0, 1.0); }
"""
FOCUS = """
uniform float focused;
vec3 material(vec2 p) { return vec3(focused, 1.0 - focused, 0.0); }
"""


def near(color, wanted, by=6):
    return all(abs(a - b) <= by for a, b in zip(color, wanted))


def scenario(t):
    t.settled(1, border=0)
    folder = t.work / "laikawm"

    def configure(rules="", name="test"):
        rule = f'window-rule {{ match app-id="."; material "{name}"; }}\n' if name else ""
        own = 'material "test" { file "test.frag"; };\n' if name == "test" else ""
        t.configure(LOOK + SEE_THROUGH + own + rule + rules)
        time.sleep(0.6)
        assert t.state()["config"]["error"] is None, t.state()["config"]

    def shader(text):
        t.configure(text, "test.frag")
        time.sleep(0.6)

    def state():
        return t.state()["materials"]

    striped(t.work / "stripes.png")
    t.wallpaper("img", "--resize", "no", "--transition-type", "none", t.work / "stripes.png")
    assert state() == {}

    shader(PLACES)
    configure()
    assert state() == {"test": None}, state()

    def placed(window):
        x, y, w, h = rect_of(window)
        pixel = t.screenshot("places")
        for across in (0.1, 0.5, 0.9):
            for down in (0.15, 0.5, 0.85):
                at = pixel(x + int(w * across), y + int(h * down))
                rim = min(w * min(across, 1 - across), h * min(down, 1 - down)) < 20
                wanted = (255 * across, 255 * down, 255 * rim)
                assert near(at, wanted), (across, down, at, wanted, window)
        # The corners stay round, whatever the shader says.
        assert not near(pixel(x + 1, y + 1), (0, 0, 255), 40), "a square corner"
        assert near(pixel(x + w // 2, y + 3), (127, 2, 255)), "no rim"

    placed(t.settled(1, border=0)[0])
    title = "import sys; sys.stdout.write(chr(27) + ']0;over' + chr(7)); sys.stdout.flush(); input()"
    t.start("over", ["alacritty", "--config-file", "/dev/null", "-T", "over", "-e", "python3", "-c",
                     title], **t.inner_env)
    over = wait("a floating window", lambda: next(
        (w for w in t.windows() if w["title"] == "over" and w["rect"]["w"] == 400), None))
    time.sleep(0.4)
    placed(over)
    t.ctl("move", "right")
    time.sleep(0.3)
    placed(next(w for w in t.windows() if w["id"] == over["id"]))
    step("a material knows its place in tiled and in floating windows, and corners stay round")

    configure('material "test" { values { blue 0.5; }; }\n')
    x, y, w, h = rect_of(next(w for w in t.windows() if w["id"] == over["id"]))
    middle = (x + w // 2, y + h // 2)
    assert near(t.screenshot("blue")(*middle), (127, 127, 127)), "the value"
    step("values change its constants")

    tile = next(w for w in t.windows() if w["id"] != over["id"])
    tx, ty, tw, th = rect_of(tile)
    aside = (tx + 30, ty + th - 30)
    shader(FOCUS)
    configure()
    colors = lambda: (t.screenshot("focus")(*middle), t.screenshot("focus")(*aside))
    red, green = (255, 0, 0), (0, 255, 0)
    t.ctl("focus-window", over["id"])
    wait("focus on the floating one", lambda: colors() == (red, green))
    t.ctl("focus-window", tile["id"])
    wait("focus on the tile", lambda: colors()[1] == red)
    step("it can show which window has the focus")

    def moves():
        seen = set()
        for _ in range(6):
            seen.add(t.screenshot("moving")(*middle))
            time.sleep(0.15)
        return len(seen) > 2

    shader(MOVING)
    configure("profiler counters\n")
    assert moves(), "it stands still"

    def drawn(seconds=1.5):
        def count():
            return t.ctl("profile", "history").stdout.count('"frame"')
        before = count()
        time.sleep(seconds)
        return (count() - before) / seconds

    rate = drawn()
    assert 15 < rate < 45, f"{rate} frames a second"
    configure("profiler counters\nmaterial \"test\" { fps 0; }\n")
    assert not moves()
    configure("profiler counters\n", name="glass")
    time.sleep(0.5)
    still = drawn()
    assert still < 4, f"{still} frames a second for nothing"
    step(f"one with a clock moves ({rate:.0f} frames a second); without it nothing is drawn")

    configure(name=None)
    plain = t.screenshot("plain")
    grey = plain(*aside)
    for bad in ("vec3 material(vec2 p) { return nonsense; }", "void main() {}", "vec3 other;"):
        shader(bad)
        configure()
        error = state()["test"]
        assert error and "test.frag" in error, state()
        if "nonsense" in bad:
            log = (t.work / "laikawm.log").read_text()
            assert "0:1(" in log and "nonsense" in log, "not its own line numbers"
        assert near(t.screenshot("bad")(*aside), grey), "not the plain blur"
    shader(PLACES)
    wait("the repaired one", lambda: state() == {"test": None})
    step("a broken one leaves the plain blur and says why; repairing the file is enough")

    for name in ("frosted", "glass"):
        configure(name=name)
        assert state() == {name: None}, state()
        pixel = t.screenshot(name)
        assert not near(pixel(*aside), grey, 1) or not near(pixel(tx + tw // 2, ty + 1), grey, 1)
        assert len({pixel(tx + i, ty + th // 2) for i in range(2, 26, 3)}) > 2, "a dead rim"
    configure(name=None)
    after = t.screenshot("after")
    assert all(after(i, ty + th // 2) == plain(i, ty + th // 2) for i in range(0, 1280, 7))
    assert state() == {}
    step("the built-in ones draw something, and without a rule all is as before")

    # Smithay logs what the compiler says as an error, rightly so.
    log = t.work / "laikawm.log"
    lines = log.read_text().splitlines()
    assert all("renderer::gles" in line for line in lines if "ERROR" in line)
    log.write_text("")


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": LOOK})
