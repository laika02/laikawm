"""Runs laikawm nested in a private headless labwc and drives it like a user.

Everything lives in its own XDG_RUNTIME_DIR without a session bus, so the
desktop you are sitting at is not involved. Needs labwc, wlr-randr, alacritty,
grim and libxkbcommon.
"""

import array
import ctypes
import json
import os
import pathlib
import queue
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time

BORDER = 2
TAB_BAR = 10
FOCUSED = (0x89, 0xAA, 0xBB)
UNFOCUSED = (0x35, 0x3C, 0x46)
# Linux evdev codes.
KEY = dict(esc=1, enter=28, ctrl=29, shift=42, alt=56, right=106, left=105)
KEY |= {c: 2 + i for i, c in enumerate("1234567890")}
KEY |= {c: 16 + i for i, c in enumerate("qwertyuiop")}
KEY |= {c: 30 + i for i, c in enumerate("asdfghjkl")}
KEY |= {c: 44 + i for i, c in enumerate("zxcvbnm")}
KEY |= {" ": 57, ".": 52, ",": 51, "tab": 15, "down": 108, "up": 103, "-": 12}
BTN_LEFT, BTN_RIGHT = 0x110, 0x111

# One window that fills the output, and no keys or buttons of its own: naming
# any replaces the built-in ones.
HOST = """<labwc_config>
  <windowRules>
    <windowRule identifier="*" serverDecoration="no"><action name="Maximize"/></windowRule>
  </windowRules>
  <keyboard><keybind key="F24"><action name="None"/></keybind></keyboard>
  <mouse><context name="Root"><mousebind button="Side" action="Press"/></context></mouse>
</labwc_config>
"""


def us_keymap():
    xkb = ctypes.CDLL("libxkbcommon.so.0")
    xkb.xkb_context_new.restype = ctypes.c_void_p
    xkb.xkb_keymap_new_from_names.restype = ctypes.c_void_p
    xkb.xkb_keymap_new_from_names.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_int]
    xkb.xkb_keymap_get_as_string.restype = ctypes.c_char_p
    xkb.xkb_keymap_get_as_string.argtypes = [ctypes.c_void_p, ctypes.c_int]
    names = (ctypes.c_char_p * 5)(b"evdev", b"pc105", b"us", b"", b"")
    keymap = xkb.xkb_keymap_new_from_names(xkb.xkb_context_new(0), names, 0)
    return xkb.xkb_keymap_get_as_string(keymap, 1) + b"\0"


class VirtualInput:
    """Minimal Wayland client: a virtual keyboard and pointer on the host.

    wtype is no use here: it invents keycodes, and a nested compositor
    forwards keycodes, not symbols.
    """

    # libwayland insists that clients allocate ids without gaps.
    SEAT, KB_MANAGER, KEYBOARD, PTR_MANAGER, POINTER = 4, 5, 6, 7, 8

    def __init__(self, path, size=None):
        """Without a size, only a keyboard."""
        self.size = size
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(5)
        self.sock.connect(path)
        self.send(1, 1, struct.pack("I", 2))  # wl_display.get_registry
        names = self.roundtrip(3)
        for interface, ident in [
            ("wl_seat", self.SEAT),
            ("zwp_virtual_keyboard_manager_v1", self.KB_MANAGER),
        ]:
            self.bind(names, interface, ident)
        self.send(self.KB_MANAGER, 0, struct.pack("II", self.SEAT, self.KEYBOARD))
        if size:
            self.bind(names, "zwlr_virtual_pointer_manager_v1", self.PTR_MANAGER)
            self.send(self.PTR_MANAGER, 0, struct.pack("II", self.SEAT, self.POINTER))
        keymap = us_keymap()
        fd = os.memfd_create("keymap")
        os.write(fd, keymap)
        self.send(self.KEYBOARD, 0, struct.pack("II", 1, len(keymap)), fd)
        self.roundtrip(9 if size else 7)

    def bind(self, names, interface, ident):
        raw = interface.encode() + b"\0"
        body = struct.pack("II", names[interface], len(raw)) + raw.ljust(-(-len(raw) // 4) * 4, b"\0")
        self.send(2, 0, body + struct.pack("II", 1, ident))

    def send(self, obj, opcode, body=b"", fd=None):
        message = struct.pack("II", obj, (len(body) + 8) << 16 | opcode) + body
        extra = [(socket.SOL_SOCKET, socket.SCM_RIGHTS, array.array("i", [fd]))] if fd else []
        self.sock.sendmsg([message], extra)

    def roundtrip(self, callback):
        """Waits for wl_display.sync; returns any registry globals seen."""
        self.send(1, 0, struct.pack("I", callback))
        names, data = {}, b""
        while True:
            data += self.sock.recv(65536)
            while len(data) >= 8:
                obj, word = struct.unpack_from("II", data)
                if len(data) < word >> 16:
                    break
                body, data = data[8 : word >> 16], data[word >> 16 :]
                if obj == 1 and word & 0xFFFF == 0:
                    raise RuntimeError(f"host protocol error: {body!r}")
                if obj == 2 and word & 0xFFFF == 0:
                    name, length = struct.unpack_from("II", body)
                    names[body[8 : 8 + length - 1].decode()] = name
                if obj == callback:
                    return names

    def key(self, name, pressed):
        now = time.monotonic_ns() // 1_000_000 & 0xFFFFFFFF
        self.send(self.KEYBOARD, 1, struct.pack("III", now, KEY[name], pressed))
        time.sleep(0.01)

    def press(self, *names):
        for name in names:
            self.key(name, 1)
        for name in reversed(names):
            self.key(name, 0)

    def type(self, text):
        for char in text:
            self.press(*(("shift", ".") if char == ">" else (char,)))
        self.press("enter")

    def hold(self, *names):
        for name in names:
            self.key(name, 1)

    def release(self, *names):
        for name in names:
            self.key(name, 0)

    def move(self, x, y):
        self.send(self.POINTER, 1, struct.pack("IIIII", 0, int(x), int(y), *self.size))
        self.send(self.POINTER, 4)
        time.sleep(0.01)

    def button(self, code, pressed):
        self.send(self.POINTER, 2, struct.pack("III", 0, code, pressed))
        self.send(self.POINTER, 4)
        time.sleep(0.01)

    def click(self, x, y, code=BTN_LEFT):
        self.move(x, y)
        self.button(code, 1)
        self.button(code, 0)

    def glide(self, start, end, steps=8):
        for i in range(1, steps + 1):
            self.move(*(a + (b - a) * i / steps for a, b in zip(start, end)))

    def two_fingers(self, dy):
        """Scrolls as a touchpad does; None lifts the fingers."""
        self.send(self.POINTER, 5, struct.pack("I", 1))
        # Never straight: nested, an axis without movement counts as lifted.
        for axis, value in [(0, dy), (1, 0.1)]:
            if dy is None:
                self.send(self.POINTER, 6, struct.pack("II", 0, axis))
            else:
                self.send(self.POINTER, 3, struct.pack("IIi", 0, axis, int(value * 256)))
        self.send(self.POINTER, 4)
        time.sleep(0.01)

    def scroll(self):
        self.send(self.POINTER, 3, struct.pack("IIi", 0, 0, 15 * 256))
        self.send(self.POINTER, 4)


def wait(what, probe, timeout=10):
    end = time.monotonic() + timeout
    last = None
    while time.monotonic() < end:
        try:
            if result := probe():
                return result
        except (OSError, subprocess.CalledProcessError, StopIteration) as e:
            last = e
        time.sleep(0.03)
    raise AssertionError(f"timed out: {what} (last error: {last!r})")


def step(text):
    print(f"ok  {text}", flush=True)


def rect_of(window):
    r = window["rect"]
    return r["x"], r["y"], r["w"], r["h"]


def center(window):
    x, y, w, h = rect_of(window)
    return x + w // 2, y + h // 2


class Session:
    def __init__(self, bins, work):
        self.bins, self.work = bins, work
        self.runtime = work / "run"
        self.runtime.mkdir(mode=0o700)
        self.procs = []
        dropped = "WAYLAND_DISPLAY WAYLAND_SOCKET DISPLAY SWAYSOCK I3SOCK"
        dropped += " DBUS_SESSION_BUS_ADDRESS LAIKAWM_SOCKET"
        self.env = {k: v for k, v in os.environ.items() if k not in dropped.split()}
        self.env |= {
            "XDG_RUNTIME_DIR": str(self.runtime),
            "XDG_CONFIG_HOME": str(work),
            "XDG_STATE_HOME": str(work / "state"),
            "HOME": str(work),
            "ENV": "",
        }

    def start(self, name, args, pipes=False, **extra):
        with open(self.work / f"{name}.log", "w") as log:
            io = {"stdin": subprocess.PIPE, "stdout": subprocess.PIPE} if pipes else {"stdout": log}
            proc = subprocess.Popen(
                args, cwd=self.work, env=self.env | extra, stderr=log, text=True, **io
            )
        self.procs.append(proc)
        return proc

    def configure(self, text, name="config.kdl"):
        """Replaces a configuration file the way careful editors do."""
        directory = self.work / "laikawm"
        directory.mkdir(exist_ok=True)
        (directory / "new").write_text(text)
        (directory / "new").rename(directory / name)

    def launch(self, options=()):
        host = self.work / "labwc"
        host.mkdir()
        (host / "rc.xml").write_text(HOST)
        self.start(
            "labwc",
            ["labwc", "-C", host],
            WLR_BACKENDS="headless",
            WLR_LIBINPUT_NO_DEVICES="1",
        )
        sockets = lambda: next(p for p in self.runtime.glob("wayland-*") if p.suffix != ".lock")
        host = wait("host", sockets)
        self.host_env = {"WAYLAND_DISPLAY": host.name}
        wait("host output", lambda: self.host_output("--custom-mode", "1280x800") or True)
        self.user = wait("virtual input", lambda: VirtualInput(str(host), (1280, 800)))

        terminal = self.work / "terminal"
        terminal.write_text("#!/bin/sh\nexec alacritty --config-file /dev/null -e sh\n")
        terminal.chmod(0o755)
        self.wm = self.start(
            "laikawm",
            [self.bins / "laikawm", "--nested", *options, "--", terminal],
            **self.host_env,
            TERMINAL=str(terminal),
        )

        def ipc_socket():
            assert self.wm.poll() is None, "laikawm exited early"
            return next(self.runtime.glob("laikawm/*/ipc.sock"))

        self.sock = wait("ipc socket", ipc_socket)
        self.inner_env = {"WAYLAND_DISPLAY": self.sock.parent.name, "GDK_BACKEND": "wayland"}

    def ctl(self, *args, check=True):
        cmd = [self.bins / "laikactl", "--socket", self.sock, *map(str, args)]
        return subprocess.run(cmd, capture_output=True, text=True, check=check, timeout=10)

    def state(self):
        return json.loads(self.ctl("get").stdout)

    def windows(self):
        return self.state()["windows"]

    def window(self, ident):
        return next(w for w in self.windows() if w["id"] == ident)

    def focused(self):
        return next((w["id"] for w in self.windows() if w["focused"]), None)

    def settled(self, count, border=BORDER):
        """The windows, once `count` exist and visible ones have the right size."""

        def probe():
            ws = self.windows()
            fits = all(
                w["client_size"][side] == w["rect"][side] - 2 * edge - bar
                for w in ws
                if w["visible"]
                for edge in [0 if w["kind"] == "fullscreen" else border]
                for side in "wh"
                for bar in [TAB_BAR if side == "h" and w["tabs"] and w["kind"] == "tiled" else 0]
            )
            return ws if len(ws) == count and fits else None

        return wait(f"{count} settled windows", probe)

    def host_output(self, *options):
        """Changes the output of the private compositor around laikawm."""
        command = ["wlr-randr", "--output", "HEADLESS-1", *options]
        env = self.env | self.host_env
        subprocess.run(command, env=env, check=True, capture_output=True, timeout=5)

    def wallpaper(self, *command):
        """Has awww show something, without a transition."""
        env = self.env | self.inner_env
        if not any(p.args[0] == "awww-daemon" for p in self.procs):
            self.start("awww", ["awww-daemon"], **self.inner_env)
            query = lambda: subprocess.run(["awww", "query"], env=env, capture_output=True)
            wait("awww", lambda: query().returncode == 0)
        subprocess.run(["awww", *map(str, command)], env=env, check=True, timeout=10)

    def bar(self, *options):
        """Starts tests/bar.py."""
        script = pathlib.Path(__file__).with_name("bar.py")
        return self.start("bar", [sys.executable, script, *options], **self.inner_env)

    def screenshot(self, name, env=None):
        """What the host shows, or with `inner_env` what laikawm captures."""
        path = self.work / f"{name}.ppm"
        cmd = ["grim", "-t", "ppm", path]
        subprocess.run(cmd, env=self.env | (env or self.host_env), check=True, timeout=10)
        magic, size, depth, pixels = path.read_bytes().split(b"\n", 3)
        assert (magic, depth) == (b"P6", b"255")
        width, _ = map(int, size.split())
        return lambda x, y: tuple(pixels[3 * (y * width + x) :][:3])

    def quit(self):
        self.ctl("quit")
        assert self.wm.wait(5) == 0
        left = [p for p in self.runtime.rglob("*") if "laikawm/" in str(p)]
        assert not left, left
        log = (self.work / "laikawm.log").read_text().splitlines()
        errors = [line for line in log if "ERROR" in line]
        assert not errors, errors[:3]
        step("quit is clean, and nothing was logged as an error")


class Gtk:
    """Drives tests/gtk_client.py."""

    def __init__(self, t):
        script = pathlib.Path(__file__).with_name("gtk_client.py")
        self.proc = t.start("gtk", [sys.executable, script], pipes=True, **t.inner_env)
        self.lines, self.unread = queue.Queue(), []
        reader = threading.Thread(
            target=lambda: [self.lines.put(line.strip()) for line in self.proc.stdout], daemon=True
        )
        reader.start()

    def tell(self, command):
        self.proc.stdin.write(command + "\n")
        self.proc.stdin.flush()

    def expect(self, wanted):
        """Waits for a line, in whatever order it comes; uses it up."""
        end = time.monotonic() + 5
        while wanted not in self.unread:
            if time.monotonic() > end:
                raise AssertionError(f"GTK never said {wanted!r}, only {self.unread}")
            try:
                self.unread.append(self.lines.get(timeout=0.1))
            except queue.Empty:
                pass
        self.unread.remove(wanted)


def main(doc, scenario, config=None, options=()):
    if len(sys.argv) not in (2, 4):
        sys.exit(doc)
    bins = pathlib.Path(sys.argv[1]).resolve()
    keep = pathlib.Path(sys.argv[3]).resolve() if len(sys.argv) == 4 else None
    work = pathlib.Path(tempfile.mkdtemp(prefix="laikawm-test-"))
    session = Session(bins, work)
    for name, text in (config or {}).items():
        session.configure(text, name)
    try:
        session.launch(options)
        scenario(session)
        session.quit()
        print("PASS")
    except BaseException:
        log = work / "laikawm.log"
        if log.exists():
            sys.stderr.write(log.read_text()[-3000:])
        raise
    finally:
        for proc in reversed(session.procs):
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(5)
                except subprocess.TimeoutExpired:
                    proc.kill()
        if keep:
            keep.mkdir(parents=True, exist_ok=True)
            for f in [*work.glob("*.log"), *work.glob("*.ppm")]:
                shutil.copy(f, keep)
        shutil.rmtree(work, ignore_errors=True)
