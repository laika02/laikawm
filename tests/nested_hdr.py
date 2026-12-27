#!/usr/bin/env python3
"""End-to-end: what the HDR trial would send to a display.

    tests/nested_hdr.py BIN_DIR [--keep DIR]

A nested session has no display to switch to HDR, so this checks the picture
only. The rest takes a real one: see docs/ROADMAP.md.
"""

import json
import pathlib

from clients import Painter
from harness import main, step, wait

SHADER = pathlib.Path(__file__).parents[1] / "config" / "shaders" / "hdr.frag"
CONFIG = """
animations { enabled #false; }
appearance { corner-radius 0; border { width 0; }; }
"""
WHITE = 200
TO_2020 = {
    "709": [(0.627404, 0.329283, 0.043313), (0.069097, 0.919540, 0.011362), (0.016391, 0.088013, 0.895595)],
    "p3": [(0.753833, 0.198597, 0.047570), (0.045744, 0.941777, 0.012479), (-0.001210, 0.017602, 0.983609)],
}


def pq(nits):
    y = (min(max(nits, 0), 10000) / 10000) ** 0.1593017578125
    return 255 * ((0.8359375 + 18.8515625 * y) / (1 + 18.6875 * y)) ** 78.84375


def sent(light, space="709"):
    return [pq(sum(m * v for m, v in zip(row, light))) for row in TO_2020[space]]


def near(got, want, off=1.5):
    return all(abs(a - b) <= off for a, b in zip(got, want))


def scenario(t):
    t.ctl("workspace", 2)
    refused = t.ctl("raw", "hdr.try", "{}", check=False)
    assert refused.returncode != 0 and "real display" in refused.stderr + refused.stdout
    t.ctl("raw", "hdr.try", '{"seconds": 0}')
    assert json.loads(t.ctl("raw", "hdr.get", "{}").stdout)["on"] is False
    assert t.state()["screen_shader"] == {"on": False, "error": None}
    step("refused without a real display, with nothing changed")

    def show(**values):
        params = {"path": str(SHADER), "seconds": 60, "values": values}
        t.ctl("raw", "screen_shader.try", json.dumps(params))

    a = Painter(t.runtime / t.inner_env["WAYLAND_DISPLAY"], color=0xFFFFFFFF)
    wait("a window", lambda: any(w["visible"] for w in t.windows()))
    rect = next(w for w in t.windows() if w["visible"])["rect"]
    # The pointer is in the middle.
    inside = rect["x"] + rect["w"] // 4, rect["y"] + rect["h"] // 2
    show(white=WHITE, picture=0)
    for color in (0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0x808080, 0x3060C0, 0x000000):
        a.paint(0xFF000000 | color)
        a.commit()
        a.sync()
        light = [((color >> s & 255) / 255) ** 2.2 * WHITE for s in (16, 8, 0)]
        wait(f"{color:06x} as {sent(light)}", lambda: near(t.screenshot("hdr")(*inside), sent(light)))
    step("the desktop's colors arrive as PQ and BT.2020")

    show(white=WHITE, picture=1)
    size = (t.work / "hdr.ppm").read_bytes().split(b"\n", 2)[1].split()
    width, height = map(int, size)
    pixel = None

    def at(x, y):
        return pixel(round(width * (0.15 + 0.7 * x)), round(height * (0.25 + 0.5 * y)))

    def shown():
        nonlocal pixel
        pixel = t.screenshot("picture")
        return near(at(0.5 / 8, 0.2), sent([100] * 3))

    wait("the picture", shown)
    for i, nits in enumerate((100, 200, 300, 400, 500, 600, 800, 1000)):
        assert near(at((i + 0.5) / 8, 0.2), [pq(nits)] * 3), (nits, at((i + 0.5) / 8, 0.2))
    for i in range(3):
        light = [WHITE if i == k else 0 for k in range(3)]
        assert near(at((i + 0.25) / 3, 0.6), sent(light)), i
        assert near(at((i + 0.75) / 3, 0.6), sent(light, "p3")), i
    assert near(at(0.99, 0.95), [0.99 * pq(100)] * 3)
    step("and the test picture has the light and colors it claims")


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": CONFIG})
