#!/usr/bin/env python3
"""What a shader over everything costs, in the session this is run in.

    tests/bench_shader.py [SECONDS]

Takes turns between none and the ones in config/shaders, twice, and prints how
long the GPU took. That says little without its clock, which follows the load:
"work" is time times clock, in millions of cycles, and can be compared. "Awake"
is the share of time that the GPU did not sleep. Both are for Intel only.

Go on using the desktop meanwhile, evenly, or have an animated wallpaper: only
frames that are drawn can be measured. Needs 'profiler on' or 'counters'.
Interrupt it to be back to normal at once.
"""

import json
import pathlib
import subprocess
import sys
import threading
import time

SHADERS = pathlib.Path(__file__).resolve().parents[1] / "config" / "shaders"
TURNS = {
    "none": {},
    "plain": {},
    "crt": {},
    "crt, pointer plane": {"plane": True},
    "crt, still": {"fps": 0},
    "crt, no glow": {"values": {"glow": 0}},
}


def ctl(method, **params):
    cmd = ["laikactl", "raw", method, json.dumps(params)]
    done = subprocess.run(cmd, capture_output=True, text=True)
    if done.returncode:
        sys.exit(done.stderr.strip() or f"{method} failed")
    return json.loads(done.stdout)


def frames(since):
    found = []
    while True:
        page = ctl("profiler.history", since=since)
        found += [e for e in page["entries"] if e["event"] == "frame"]
        since = page["next"]
        if not page["more"]:
            return found, since


class Clock:
    """Looks at the GPU's speed while something is measured."""

    def __init__(self):
        self.gt = next(iter(sorted(pathlib.Path("/sys/class/drm").glob("card*/gt/gt0"))), None)
        self.speeds, self.slept, self.time, self.on = [], 0, 0, False

    def read(self, name):
        return int((self.gt / name).read_text())

    def __enter__(self):
        if self.gt:
            self.on, self.began = True, (time.monotonic(), self.read("rc6_residency_ms"))
            self.thread = threading.Thread(target=self.watch)
            self.thread.start()

    def watch(self):
        while self.on:
            # Asleep it says 0.
            if speed := self.read("rps_act_freq_mhz"):
                self.speeds.append(speed)
            time.sleep(0.005)

    def __exit__(self, *_):
        if self.gt:
            self.on = False
            self.thread.join()
            self.time += (time.monotonic() - self.began[0]) * 1000
            self.slept += self.read("rc6_residency_ms") - self.began[1]


def at(values, part):
    values = sorted(values)
    return values[min(len(values) - 1, int(len(values) * part))] if values else float("nan")


def main():
    seconds = float(sys.argv[1]) if len(sys.argv) > 1 else 5
    found = {name: [] for name in TURNS}
    clocks = {name: Clock() for name in TURNS}
    if ctl("state.get")["screen_shader"]["on"]:
        sys.exit("switch the screen shader off first")
    _, since = frames(0)
    try:
        for _ in range(2):
            for name, options in TURNS.items():
                path = None if name == "none" else str(SHADERS / f"{name.split(',')[0]}.frag")
                # It goes away by itself should this script not live to do it.
                ctl("screen_shader.try", path=path, seconds=int(seconds) + 5, **options)
                print(f"{name} ...", flush=True)
                time.sleep(0.5)
                _, since = frames(since)
                with clocks[name]:
                    time.sleep(seconds)
                new, since = frames(since)
                found[name] += new
    finally:
        ctl("screen_shader.try", path=None)
    print(f"\n{'':20}{'frames':>7}{'late':>6}{'pointer':>9}{'MHz':>6}{'work':>6}{'awake':>7}   GPU ms, half / 95% / 99% within")
    for name, rows in found.items():
        gpu = [r["gpu_ms"] for r in rows if r.get("gpu_ms") is not None]
        late = sum(bool(r.get("late")) for r in rows)
        plane = sum(bool(r.get("hardware_cursor")) for r in rows)
        times = " / ".join(f"{at(gpu, p):5.1f}" for p in (0.5, 0.95, 0.99))
        clock = clocks[name]
        speed = sum(clock.speeds) / len(clock.speeds) if clock.speeds else float("nan")
        work = sum(gpu) / max(1, len(gpu)) * speed / 1000
        awake = 100 * (1 - clock.slept / clock.time) if clock.time else float("nan")
        told = f"{speed:6.0f}{work:6.1f}{awake:6.0f}%"
        print(f"{name:20}{len(rows):7}{late:6}{plane:9}{told}   {times}")


if __name__ == "__main__":
    main()
