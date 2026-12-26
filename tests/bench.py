"""Measures what fixed amounts of work cost laikawm, in the isolated harness.

    python3 tests/bench.py BIN_DIR [BIN_DIR ...] [--only NAME,NAME] [--rounds N]

Give release builds. With several, runs alternate, and medians are compared
with the first. Build directories may be the same twice, to see the noise.

Nothing here says anything about displays, latency or battery: it is nested.
"kinstr" are thousands of instructions in user space, which hardly depend on
clock speed or load; "cpu us" is time on a processor, kernel included; "gpu
us" is how long the kernel says the render engine worked for laikawm (Intel
and AMD). "wakes" are voluntary context switches. All are per unit of work.
"""

import argparse
import contextlib
import ctypes
import json
import os
import pathlib
import shutil
import socket
import statistics
import struct
import subprocess
import tempfile
import time

from clients import Painter, Recorder
from harness import BTN_LEFT, BTN_RIGHT, Session, VirtualInput, center, rect_of, wait

METRICS = ["kinstr", "cpu us", "gpu us", "wakes"]


class Meter:
    """Reads the counters of a process and all of its threads."""

    def __init__(self, pid):
        self.pid, self.fds = pid, []
        libc = ctypes.CDLL(None, use_errno=True)
        for tid in os.listdir(f"/proc/{pid}/task"):
            # struct perf_event_attr: hardware, instructions, user space only.
            attr = bytearray(136)
            struct.pack_into("IIQ", attr, 0, 0, len(attr), 1)
            struct.pack_into("Q", attr, 40, 1 << 5 | 1 << 6)
            raw = (ctypes.c_char * len(attr)).from_buffer(attr)
            fd = libc.syscall(298, raw, int(tid), -1, -1, 8)
            if fd >= 0:
                self.fds.append(fd)

    def read(self):
        instructions = sum(struct.unpack("Q", os.read(fd, 8))[0] for fd in self.fds)
        cpu = wakes = 0
        for task in pathlib.Path(f"/proc/{self.pid}/task").iterdir():
            cpu += int((task / "schedstat").read_text().split()[0])
            status = (task / "status").read_text()
            wakes += int(status.split("\nvoluntary_ctxt_switches:")[1].split()[0])
        clients = {}
        for info in pathlib.Path(f"/proc/{self.pid}/fdinfo").iterdir():
            with contextlib.suppress(OSError):
                fields = dict(l.split(":", 1) for l in info.read_text().splitlines() if ":" in l)
                for key in ("drm-engine-render", "drm-engine-gfx"):
                    if key in fields:
                        clients[fields["drm-client-id"]] = int(fields[key].split()[0])
        gpu = sum(clients.values()) if clients else float("nan")
        return [instructions / 1e3, cpu / 1e3, gpu / 1e3, wakes]

    def close(self):
        for fd in self.fds:
            os.close(fd)


def quiet(t):
    """Waits until laikawm has nothing left to do."""
    meter = Meter(t.wm.pid)
    last = meter.read()[0]
    for _ in range(100):
        time.sleep(0.05)
        now = meter.read()[0]
        if now - last < 20:
            break
        last = now
    meter.close()


def measure(t, units, work):
    quiet(t)
    meter = Meter(t.wm.pid)
    before = meter.read()
    work()
    quiet(t)
    after = meter.read()
    meter.close()
    return [(b - a) / units for a, b in zip(before, after)]


def tiles(t, count, **options):
    """Fills the workspace; the terminal the harness starts is the first."""
    path = t.runtime / t.inner_env["WAYLAND_DISPLAY"]
    have = len(t.windows())
    # Kept, or their windows would go with them.
    out = t.painters = []
    for i in range(count - have):
        out.append(Painter(path, **options))
        wait("a tile", lambda: len(t.windows()) == have + i + 1)
    return out


def flood(t, points):
    """Moves the pointer without the pauses that tests make."""
    for i, (x, y) in enumerate(points):
        t.user.send(t.user.POINTER, 1, struct.pack("IIIII", 0, int(x), int(y), *t.user.size))
        t.user.send(t.user.POINTER, 4)
        if i % 8 == 7:
            time.sleep(0.004)


def sweep(count, a, b):
    """Back and forth between two points."""
    at = lambda i: abs((i / 100) % 2 - 1)
    return [(a[0] + (b[0] - a[0]) * at(i), a[1] + (b[1] - a[1]) * at(i)) for i in range(count)]


def idle(t):
    t.user.move(5, 5)
    return measure(t, 2, lambda: time.sleep(2))


def motion(t):
    tiles(t, 10)
    return measure(t, 2000, lambda: flood(t, sweep(2000, (20, 20), (1260, 780))))


def motion_subscribed(t):
    """Focus follows the pointer, and a bar is told."""
    with subscriber(t):
        return motion(t)


@contextlib.contextmanager
def subscriber(t):
    sock = socket.socket(socket.AF_UNIX)
    sock.connect(str(t.sock))
    sock.sendall(b'{"jsonrpc":"2.0","id":1,"method":"events.subscribe"}\n')
    reader = subprocess.Popen(["cat"], stdin=sock, stdout=subprocess.DEVNULL)
    sock.close()
    try:
        yield
    finally:
        reader.kill()
        reader.wait()


def dragging(t, button, a, b, count=1000):
    t.user.move(*a)
    t.user.hold("alt")
    t.user.button(button, 1)
    result = measure(t, count, lambda: flood(t, sweep(count, b, a)))
    t.user.button(button, 0)
    t.user.release("alt")
    return result


def drag_float(t):
    tiles(t, 10)
    t.ctl("float", "on")
    window = next(w for w in t.windows() if w["focused"])
    x, y = center(window)
    return dragging(t, BTN_LEFT, (x, y), (x - 200, y - 100))


def drag_tile(t):
    tiles(t, 10)
    windows = t.windows()
    return dragging(t, BTN_LEFT, center(windows[-1]), center(windows[0]))


def drag_divider(t):
    tiles(t, 10)
    x, y, w, h = rect_of(t.windows()[0])
    return dragging(t, BTN_RIGHT, (x + w - 30, y + h // 2), (x + w - 130, y + h // 2))


def drag_divider_subscribed(t):
    with subscriber(t):
        return drag_divider(t)


def hidden(t):
    """A client on another workspace that draws without being asked to."""
    painter = tiles(t, 4)[-1]
    t.ctl("workspace", 2)

    def work():
        for _ in range(300):
            painter.commit((64, 64))
            time.sleep(0.004)

    return measure(t, 300, work)


def video(t):
    """The same on screen, at the pace it is given."""
    painter = tiles(t, 4)[-1]
    return measure(t, 150, lambda: painter.frames(150, (64, 64)))


def glass(t):
    """Translucent windows that change all over, with the effects on."""
    painter = tiles(t, 3, alpha=True)[-1]
    return measure(t, 150, lambda: painter.frames(150))


def glass_blur(t):
    return glass(t)


def floating_blur(t):
    tiles(t, 3, alpha=True)
    path = t.runtime / t.inner_env["WAYLAND_DISPLAY"]
    painter = Painter(path, alpha=True)
    wait("a tile", lambda: len(t.windows()) == 4)
    t.ctl("float", "on")
    return measure(t, 150, lambda: painter.frames(150, (64, 64)))


def screenshots(t):
    """Whole screens in shared memory, one new session each."""
    env = t.env | t.inner_env
    shot = lambda: subprocess.run(["grim", "-t", "ppm", "/dev/null"], env=env, check=True)
    shot()
    return measure(t, 10, lambda: [shot() for _ in range(10)])


def recording(t):
    """A client that copies the screen while a small part of it changes."""
    painter = tiles(t, 4)[-1]
    recorder = Recorder(t.runtime / t.inner_env["WAYLAND_DISPLAY"])
    recorder.record()

    def work():
        for _ in range(100):
            recorder.ask()
            painter.frames(1, (64, 64))
            recorder.wait()

    return measure(t, 100, work)


STYLE = """appearance { corner-radius 10; shadow { radius 24; }; %s }
animations { enabled #false; }
"""
WORK = {
    "idle": (idle, ""),
    "motion": (motion, ""),
    "motion_subscribed": (motion_subscribed, "focus { follows-mouse #true; }\n"),
    "drag_float": (drag_float, ""),
    "drag_tile": (drag_tile, ""),
    "drag_divider": (drag_divider, ""),
    "drag_divider_subscribed": (drag_divider_subscribed, ""),
    "hidden": (hidden, ""),
    "video": (video, ""),
    "glass": (glass, STYLE % ""),
    "glass_blur": (glass_blur, STYLE % "blur { enabled #true; }"),
    "floating_blur": (floating_blur, STYLE % "blur { enabled #true; }"),
    "screenshots": (screenshots, ""),
    "recording": (recording, ""),
    "recording_glass": (recording, STYLE % "blur { enabled #true; }"),
}


def run(bins, name):
    scenario, config = WORK[name]
    work = pathlib.Path(tempfile.mkdtemp(prefix="laikawm-bench-"))
    session = Session(pathlib.Path(bins).resolve(), work)
    if config:
        session.configure(config)
    try:
        session.launch()
        session.settled(1)
        return scenario(session)
    except BaseException:
        print((work / "laikawm.log").read_text()[-2000:])
        raise
    finally:
        for proc in reversed(session.procs):
            proc.terminate()
            with contextlib.suppress(subprocess.TimeoutExpired):
                proc.wait(5)
        shutil.rmtree(work, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("bins", nargs="+")
    parser.add_argument("--only", default=",".join(WORK))
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--json", help="also save every single run here")
    args = parser.parse_args()
    raw = {}
    for name in args.only.split(","):
        runs = [[] for _ in args.bins]
        for turn in range(args.rounds):
            order = list(range(len(args.bins)))
            for i in order if turn % 2 == 0 else reversed(order):
                runs[i].append(run(args.bins[i], name))
        raw[name] = dict(zip([f"{i}:{b}" for i, b in enumerate(args.bins)], runs))
        first = None
        for i, results in enumerate(runs):
            cells = []
            for k, metric in enumerate(METRICS):
                values = [r[k] for r in results]
                middle = statistics.median(values)
                text = f"{metric} {middle:9.2f} [{min(values):.2f}..{max(values):.2f}]"
                if first and first[k]:
                    text += f" {100 * (middle / first[k] - 1):+.0f}%"
                cells.append(text)
            first = first or [statistics.median(r[k] for r in results) for k in range(len(METRICS))]
            print(f"{name:24} {i} " + "  ".join(cells), flush=True)
    if args.json:
        pathlib.Path(args.json).write_text(json.dumps(raw, indent=1))


if __name__ == "__main__":
    main()
