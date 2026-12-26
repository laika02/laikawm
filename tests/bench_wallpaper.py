#!/usr/bin/env python3
"""Measures 4K wallpaper transitions by awww behind windows, isolated.

    python3 tests/bench_wallpaper.py BIN_DIR [BIN_DIR ...] [--rounds N]
        [--size 3840x2400] [--windows glass|opaque|none] [--no-blur]

Give release builds; they alternate. Needs awww and ImageMagick. Frame times
are from laikawm's own profiler. The GPU lowers its clock when there is less
to do, which hides savings in milliseconds, so "Mcycles" multiplies the
render engine's time by the clock sampled meanwhile (Intel only). There is no
display here: whether a frame is late can only be seen on a real one.
"""

import argparse
import json
import pathlib
import shutil
import subprocess
import tempfile
import threading
import time

from bench import Meter, quiet
from clients import Painter
from harness import Session, wait

CONFIG = """
binds {}
profiler on
animations { enabled #false; }
appearance { corner-radius 10; blur { enabled %s; radius 3; passes 3; }; }
"""
SECONDS = 1.2


class Clock:
    """The GPU's average clock in MHz while it was on."""

    def __init__(self):
        self.seen, self.stop = [], threading.Event()
        paths = sorted(pathlib.Path("/sys/class/drm").glob("card?/gt_act_freq_mhz"))
        if paths:
            threading.Thread(target=self.watch, args=[paths[0]], daemon=True).start()

    def watch(self, path):
        while not self.stop.wait(0.004):
            self.seen.append(int(path.read_text()))

    def average(self):
        self.stop.set()
        on = [v for v in self.seen if v]
        return sum(on) / len(on) if on else float("nan")


def run(bins, options, pictures):
    work = pathlib.Path(tempfile.mkdtemp(prefix="laikawm-wallpaper-"))
    t = Session(pathlib.Path(bins).resolve(), work)
    t.env["XDG_CACHE_HOME"] = str(work / "cache")
    try:
        t.configure(CONFIG % ("#false" if options.no_blur else "#true"))
        t.launch()
        t.host_output("--custom-mode", options.size)
        width = int(options.size.split("x")[0])
        wait("size", lambda: any(o["rect"]["w"] >= width // 2 for o in t.state()["outputs"]))
        t.ctl("workspace", 2)
        path = t.runtime / t.inner_env["WAYLAND_DISPLAY"]
        glass, count = options.windows == "glass", 0 if options.windows == "none" else 2
        painters = [Painter(path, alpha=glass) for _ in range(count)]
        t.wallpaper("img", pictures[0], "-t", "none")
        time.sleep(1)
        quiet(t)
        meter, clock = Meter(t.wm.pid), Clock()
        before = meter.read()
        flags = f"-t fade --transition-fps 60 --transition-duration {SECONDS}"
        t.wallpaper("img", pictures[1], *flags.split(), "--transition-step", 255)
        time.sleep(SECONDS + 0.7)
        used = [b - a for a, b in zip(before, meter.read())]
        frames = json.loads(t.ctl("profile").stdout)["outputs"][0]
        del painters
        mhz = clock.average()
        ms = lambda key: "/".join(f"{frames[key][k]:.1f}" for k in ("average", "p95"))
        print(
            f"{bins:30} fps {frames['fps']:3}  cpu {ms('cpu_ms'):10} gpu {ms('gpu_ms'):10} ms"
            f"  transition: cpu {used[1] / 1e3:4.0f} ms  gpu {used[2] / 1e3:4.0f} ms"
            f"  {mhz:5.0f} MHz  {used[2] / 1e6 * mhz:4.0f} Mcycles",
            flush=True,
        )
    finally:
        for proc in reversed(t.procs):
            proc.terminate()
        for proc in t.procs:
            proc.wait(5)
        shutil.rmtree(work, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser(usage=__doc__)
    parser.add_argument("bins", nargs="+")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--size", default="3840x2400")
    parser.add_argument("--windows", choices=["glass", "opaque", "none"], default="glass")
    parser.add_argument("--no-blur", action="store_true")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        pictures = [pathlib.Path(directory, f"{name}.png") for name in "ab"]
        for path, colors in zip(pictures, ["red-blue", "green-yellow"]):
            command = ["magick", "-size", "960x600", f"plasma:{colors}", "-resize"]
            subprocess.run([*command, f"{options.size}!", f"PNG24:{path}"], check=True)
        for _ in range(options.rounds):
            for bins in options.bins:
                run(bins, options, pictures)


if __name__ == "__main__":
    main()
