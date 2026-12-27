#!/usr/bin/env python3
"""End-to-end: recordings, frame after frame in one session.

    tests/nested_capture.py BIN_DIR [--keep DIR]

A new session draws its first frame from nothing. Whatever has happened, the
next frame of a session that has been going on must be the same, bit by bit.
Also covers windows out of sight that go on drawing. Needs gtk-session-lock.
"""

import pathlib
import signal
import sys

from clients import GpuRecorder, Painter, Recorder
from harness import main, rect_of, step, wait

CONFIG = """
appearance {
    corner-radius 12
    dim-inactive 0.2
    border { width 3; }
    shadow { radius 20; }
    blur { enabled #true; }
}
"""


def scenario(t):
    path = t.runtime / t.inner_env["WAYLAND_DISPLAY"]
    t.settled(1, border=3)
    # The shell's cursor blinks in the harness's own terminal.
    t.ctl("workspace", 2)
    recorder = Recorder(path)
    last = recorder.record()

    def compare(what):
        nonlocal last
        now = recorder.record()
        assert now != last, f"{what}: nothing has changed"
        fresh = Recorder(path).record()
        wrong = [i // 4 for i in range(0, len(now), 4) if now[i : i + 4] != fresh[i : i + 4]]
        width = recorder.size[0]
        places = [(i % width, i // width) for i in wrong[:3]]
        assert not wrong, f"{what}: {len(wrong)} pixels differ, first {places}"
        last = now

    def opened(count, **options):
        painter = Painter(path, **options)
        wait("window", lambda: sum(w["visible"] for w in t.windows()) == count)
        return painter

    a = opened(1)
    compare("a window opens")
    b = opened(2, alpha=True, color=0x40400000)
    compare("a translucent one opens")
    a.paint(0xFFFF8000, 30, 40, 50, 60)
    a.commit((50, 60), (30, 40))
    a.sync()
    compare("a small part changes")
    c = opened(3, alpha=True, color=0x60003000)
    t.ctl("float", "on")
    compare("one floats over the others")
    a.paint(0xFF00FF80, 0, 0, 640, 400)
    a.commit()
    a.sync()
    compare("something changes behind it")
    window = next(w for w in t.windows() if w["focused"])
    x, y, w, h = rect_of(window)
    for step_ in range(3):
        move = '{"window_id": %d, "x": %d, "y": %d}'
        params = move % (window["id"], x - 60 * step_ - 7, y + 31 * step_)
        t.ctl("raw", "window.move_floating", params)
        compare("it moves")
    t.ctl("focus-layer")
    compare("focus changes")
    c.sock.close()
    wait("closed", lambda: sum(w["visible"] for w in t.windows()) == 2)
    compare("it closes")
    t.ctl("fullscreen")
    compare("fullscreen")
    t.ctl("fullscreen")
    compare("and back")
    t.configure(CONFIG.replace("radius 12", "radius 5"))
    wait("reloaded", lambda: Recorder(path).record() != last)
    compare("another radius")
    step("each frame of a recording is as complete as a first one")

    gpu = GpuRecorder(path)
    # The fourth byte means nothing in this format.
    colors = lambda pixels: [pixels[i::4] for i in range(3)]
    for i in range(12):
        a.paint(0xFF000000 | 0x143C5A * (i + 1) & 0xFFFFFF, 40 * i, 20 * i, 300, 200)
        a.commit()
        a.sync()
        # It must be complete when we are told, not only soon after.
        assert colors(gpu.record()) == colors(Recorder(path).record()), f"picture {i}"
    gpu.ask()
    a.commit()
    gpu.sock.close()
    last = recorder.record()
    step("one that stays on the GPU shows the same, and may end in the middle")

    recorder.ask()
    recorder.sync()
    asked = recorder.asked
    recorder.sync()
    assert recorder.ready + recorder.failed == asked, "a frame without a change"
    b.paint(0x80008080, 5, 5, 20, 20)
    b.commit((20, 20), (5, 5))
    assert recorder.wait()
    last = bytes(recorder.memory)
    step("without a change there is no frame")

    script = pathlib.Path(__file__).with_name("lock_client.py")
    log = t.work / "laikawm.log"
    recorder.ask()
    recorder.sync()
    locker = t.start("locker", [sys.executable, script, "#116633"], **t.inner_env)
    assert not recorder.wait(), "the lock screen was recorded"
    wait("lock confirmed", lambda: "session locked" in log.read_text())
    recorder.ask()
    a.commit()
    assert not recorder.wait(), "recorded while locked"
    # Something changes meanwhile that must show afterwards.
    a.paint(0xFF123456, 100, 100, 200, 100)
    a.commit()
    a.sync()
    locker.send_signal(signal.SIGUSR1)
    assert locker.wait(5) == 0
    wait("unlocked", lambda: t.ctl("get", check=False).returncode == 0)
    compare("unlocked again")
    step("a lock ends pending frames, and recording goes on after it")

    t.ctl("workspace", 3)
    compare("an empty workspace")
    a.paint(0xFFABCDEF)
    for _ in range(20):
        a.commit()
    a.sync()
    t.ctl("workspace", 2)
    compare("back again")
    x, y, w, h = next(rect_of(v) for v in t.windows() if v["visible"])
    pixel = t.screenshot("back")
    colors = {pixel(x, y) for x in range(20, 1260, 40) for y in range(20, 780, 40)}
    dimmed = tuple(round(v * 0.8) for v in (0xAB, 0xCD, 0xEF))
    near = lambda p, q: all(abs(m - n) <= 1 for m, n in zip(p, q))
    assert any(near(p, q) for p in colors for q in [dimmed, (0xAB, 0xCD, 0xEF)]), colors
    step("what a window drew out of sight is there when it is back")


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": CONFIG})
