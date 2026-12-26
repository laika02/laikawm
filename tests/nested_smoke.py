#!/usr/bin/env python3
"""End-to-end test: laikawm nested in a private headless Sway, with a real client.

    tests/nested_smoke.py BIN_DIR [--keep DIR]

BIN_DIR holds the laikawm and laikactl binaries. Everything runs in its own
XDG_RUNTIME_DIR without a session bus, so the desktop you are sitting at is
not involved. Needs sway, alacritty, grim and libxkbcommon. With --keep,
logs and screenshots are left in DIR.
"""

import array
import ctypes
import json
import os
import pathlib
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time

BORDER = 2
FOCUSED = (0x89, 0xAA, 0xBB)
# Linux evdev codes.
KEY = dict(esc=1, enter=28, ctrl=29, shift=42, alt=56, right=106, left=105)
KEY |= {c: 2 + i for i, c in enumerate("1234567890")}
KEY |= {c: 16 + i for i, c in enumerate("qwertyuiop")}
KEY |= {c: 30 + i for i, c in enumerate("asdfghjkl")}
KEY |= {c: 44 + i for i, c in enumerate("zxcvbnm")}
KEY |= {" ": 57, ".": 52, "/": 53, "-": 12}
BTN_LEFT = 0x110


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
    SEAT, KB_MANAGER, PTR_MANAGER, KEYBOARD, POINTER = 4, 5, 6, 7, 8

    def __init__(self, path, size):
        self.size = size
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.settimeout(5)
        self.sock.connect(path)
        self.send(1, 1, struct.pack("I", 2))  # wl_display.get_registry
        names = self.roundtrip(3)
        for interface, ident in [
            ("wl_seat", self.SEAT),
            ("zwp_virtual_keyboard_manager_v1", self.KB_MANAGER),
            ("zwlr_virtual_pointer_manager_v1", self.PTR_MANAGER),
        ]:
            raw = interface.encode() + b"\0"
            body = struct.pack("II", names[interface], len(raw)) + raw.ljust(-(-len(raw) // 4) * 4, b"\0")
            self.send(2, 0, body + struct.pack("II", 1, ident))
        self.send(self.KB_MANAGER, 0, struct.pack("II", self.SEAT, self.KEYBOARD))
        self.send(self.PTR_MANAGER, 0, struct.pack("II", self.SEAT, self.POINTER))
        keymap = us_keymap()
        fd = os.memfd_create("keymap")
        os.write(fd, keymap)
        self.send(self.KEYBOARD, 0, struct.pack("II", 1, len(keymap)), fd)
        self.roundtrip(9)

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

    def click(self, x, y):
        w, h = self.size
        self.send(self.POINTER, 1, struct.pack("IIIII", 0, x, y, w, h))
        self.send(self.POINTER, 4)
        for state in (1, 0):
            self.send(self.POINTER, 2, struct.pack("III", 0, BTN_LEFT, state))
            self.send(self.POINTER, 4)
            time.sleep(0.02)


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


def main():
    if len(sys.argv) not in (2, 4):
        sys.exit(__doc__)
    bins = pathlib.Path(sys.argv[1]).resolve()
    keep = pathlib.Path(sys.argv[3]).resolve() if len(sys.argv) == 4 else None
    work = pathlib.Path(tempfile.mkdtemp(prefix="laikawm-test-"))
    runtime = work / "run"
    runtime.mkdir(mode=0o700)
    procs = []
    try:
        run(bins, work, runtime, procs)
        print("PASS")
    finally:
        for proc in reversed(procs):
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(5)
                except subprocess.TimeoutExpired:
                    proc.kill()
        if keep:
            keep.mkdir(parents=True, exist_ok=True)
            for f in [*work.glob("*.log"), *work.glob("*.p[np][gm]")]:
                shutil.copy(f, keep)
        elif sys.exc_info()[0]:
            sys.stderr.write((work / "laikawm.log").read_text()[-4000:])
        shutil.rmtree(work, ignore_errors=True)


def run(bins, work, runtime, procs):
    dropped = "WAYLAND_DISPLAY WAYLAND_SOCKET DISPLAY SWAYSOCK I3SOCK DBUS_SESSION_BUS_ADDRESS LAIKAWM_SOCKET"
    env = {k: v for k, v in os.environ.items() if k not in dropped.split()}
    env |= {"XDG_RUNTIME_DIR": str(runtime), "HOME": str(work), "ENV": "", "PS1": "$ "}
    env["XDG_CONFIG_HOME"] = str(work)

    def start(name, args, **extra):
        with open(work / f"{name}.log", "w") as log:
            proc = subprocess.Popen(args, cwd=work, env=env | extra, stdout=log, stderr=log)
        procs.append(proc)
        return proc

    config = work / "sway.conf"
    config.write_text(
        "xwayland disable\noutput * resolution 1280x800\ndefault_border none\nfocus_follows_mouse no\n"
    )
    start("sway", ["sway", "-c", str(config)], WLR_BACKENDS="headless", WLR_LIBINPUT_NO_DEVICES="1")
    host = wait("host sway", lambda: next(p for p in runtime.glob("wayland-*") if p.suffix != ".lock"))
    host_env = {"WAYLAND_DISPLAY": host.name}
    user = wait("virtual input", lambda: VirtualInput(str(host), (1280, 800)))

    terminal = work / "terminal"
    terminal.write_text("#!/bin/sh\nexec alacritty --config-file /dev/null -e sh\n")
    terminal.chmod(0o755)
    wm = start(
        "laikawm", [bins / "laikawm", "--nested", "--", terminal], **host_env, TERMINAL=str(terminal)
    )

    def ipc_socket():
        assert wm.poll() is None, "laikawm exited early"
        return next(runtime.glob("laikawm/*/ipc.sock"))

    sock = wait("ipc socket", ipc_socket)

    def ctl(*args, check=True):
        cmd = [bins / "laikactl", "--socket", sock, *map(str, args)]
        return subprocess.run(cmd, capture_output=True, text=True, check=check, timeout=10)

    def state():
        return json.loads(ctl("get").stdout)

    def windows():
        return state()["windows"]

    def settled(count):
        """The windows, once `count` exist and visible ones fill their tiles."""

        def probe():
            ws = windows()
            fits = all(
                w["client_size"]["w"] == w["tile"]["w"] - 2 * BORDER
                and w["client_size"]["h"] == w["tile"]["h"] - 2 * BORDER
                for w in ws
                if w["visible"]
            )
            return ws if len(ws) == count and fits else None

        return wait(f"{count} settled windows", probe)

    def focused():
        return next((w["id"] for w in windows() if w["focused"]), None)

    def screenshot(name):
        path = work / f"{name}.ppm"
        subprocess.run(["grim", "-t", "ppm", path], env=env | host_env, check=True, timeout=10)
        magic, size, depth, pixels = path.read_bytes().split(b"\n", 3)
        assert (magic, depth) == (b"P6", b"255")
        width, _ = map(int, size.split())
        return lambda x, y: tuple(pixels[3 * (y * width + x) :][:3])

    [a] = settled(1)
    assert a["app_id"] == "Alacritty", a
    assert a["tile"]["w"] > 1200 and a["tile"]["h"] > 700, a
    step("client maps and draws at its tile size")

    wait("keyboard focus", lambda: focused() == a["id"])
    typed = work / "typed"

    def type_and_look():
        user.type("echo ok >typed")
        time.sleep(0.2)
        return typed.exists() and typed.read_text() == "ok\n"

    wait("typed text to reach the shell", type_and_look)
    step("keyboard input reaches the client")

    user.press("alt", "enter")
    a, b = settled(2)
    assert a["tile"]["y"] == b["tile"]["y"] and a["tile"]["x"] < b["tile"]["x"], (a, b)
    assert focused() == b["id"]
    step("Mod+Return opens a second tile beside the first")

    def border_is(window, color):
        t = window["tile"]
        pixel = screenshot("two-tiles")
        return pixel(t["x"] + t["w"] // 2, t["y"]) == color

    wait("focused border on screen", lambda: border_is(b, FOCUSED))
    assert not border_is(a, FOCUSED)
    step("borders show focus in the host's screenshot")

    user.click(a["tile"]["x"] + 50, a["tile"]["y"] + 50)
    wait("click to focus", lambda: focused() == a["id"])
    wait("border to follow", lambda: border_is(a, FOCUSED))
    step("click focuses and the border follows")

    width = a["tile"]["w"]
    user.press("alt", "r")
    user.press("right")
    user.press("right")
    user.press("esc")
    assert settled(2)[0]["tile"]["w"] == width + 40
    user.press("alt", "l")
    wait("directional focus", lambda: focused() == b["id"])
    user.press("alt", "r")
    user.press("right")
    user.press("esc")
    assert settled(2)[0]["tile"]["w"] == width + 60
    step("resize-right moves the divider right from both sides")

    user.press("alt", "ctrl", "h")
    wait("swap", lambda: windows()[1]["tile"]["x"] < windows()[0]["tile"]["x"])
    step("swap exchanges tiles")

    user.press("alt", "2")
    wait("workspace 2", lambda: not any(w["visible"] for w in windows()))
    user.press("alt", "1")
    wait("workspace 1", lambda: all(w["visible"] for w in windows()))
    assert len(state()["workspaces"]) == 1
    step("workspaces switch; the empty one disappears")

    def raw(data):
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(5)
            s.connect(str(sock))
            s.sendall(data)
            return json.loads(s.makefile().readline())

    assert raw(b"nonsense\n")["error"]["code"] == -32700
    assert raw(b'{"jsonrpc":"2.0","id":7,"method":"no.such"}\n')["error"]["code"] == -32601
    assert raw(b"x" * 70000)["error"]["code"] == -32600
    bad = ctl("focus", "sideways", check=False)
    assert bad.returncode == 1 and "sideways" in bad.stderr, bad
    assert ctl("frobnicate", check=False).returncode == 2
    assert len(windows()) == 2
    step("malformed IPC is refused and harmless")

    def cpu():
        fields = pathlib.Path(f"/proc/{wm.pid}/stat").read_text().rsplit(")", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")

    time.sleep(0.5)
    before = cpu()
    time.sleep(3)
    used = (cpu() - before) / 3
    assert used < 0.03, f"idle CPU {used:.1%}"
    step(f"idle CPU {used:.1%} of one core over 3 s")

    user.press("alt", "q")
    settled(1)
    step("Mod+Q closes a window and its sibling takes the space")

    pid = int(subprocess.check_output(["pgrep", "-n", "-P", str(wm.pid)]))
    os.kill(pid, signal.SIGKILL)
    wait("killed client to vanish", lambda: not windows())
    assert wm.poll() is None
    step("a killed client is cleaned up")

    ctl("quit")
    assert wm.wait(5) == 0
    left = [p for p in runtime.rglob("*") if "laikawm/" in str(p)]
    assert not left, left
    step("quit exits cleanly and removes its sockets")

    errors = [l for l in (work / "laikawm.log").read_text().splitlines() if "ERROR" in l]
    assert not errors, errors[:3]
    step("nothing was logged as an error")


if __name__ == "__main__":
    main()
