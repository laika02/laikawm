#!/usr/bin/env python3
"""End-to-end basics: clients, input, tiling, workspaces, IPC, idling.

    tests/nested_smoke.py BIN_DIR [--keep DIR]

BIN_DIR holds laikawm and laikactl. --keep saves logs and screenshots.
"""

import json
import os
import pathlib
import signal
import socket
import subprocess
import time

from harness import FOCUSED, main, step, wait


def scenario(t):
    [a] = t.settled(1)
    assert a["app_id"] == "Alacritty", a
    assert a["rect"]["w"] > 1200 and a["rect"]["h"] > 700, a
    step("client maps and draws at its tile size")

    wait("keyboard focus", lambda: t.focused() == a["id"])
    typed = t.work / "typed"

    def type_and_look():
        t.user.type("echo ok >typed")
        time.sleep(0.2)
        return typed.exists() and typed.read_text() == "ok\n"

    wait("typed text to reach the shell", type_and_look)
    step("keyboard input reaches the client")

    t.user.press("alt", "enter")
    a, b = t.settled(2)
    assert a["rect"]["y"] == b["rect"]["y"] and a["rect"]["x"] < b["rect"]["x"], (a, b)
    assert t.focused() == b["id"]
    step("Mod+Return opens a second tile beside the first")

    def border_is(window, color):
        r = window["rect"]
        pixel = t.screenshot("two-tiles")
        return pixel(r["x"] + r["w"] // 2, r["y"]) == color

    wait("focused border on screen", lambda: border_is(b, FOCUSED))
    assert not border_is(a, FOCUSED)
    step("borders show focus in the host's screenshot")

    t.user.click(a["rect"]["x"] + 50, a["rect"]["y"] + 50)
    wait("click to focus", lambda: t.focused() == a["id"])
    wait("border to follow", lambda: border_is(a, FOCUSED))
    step("click focuses and the border follows")

    width = a["rect"]["w"]
    t.user.press("alt", "r")
    t.user.press("right")
    t.user.press("right")
    t.user.press("esc")
    assert t.settled(2)[0]["rect"]["w"] == width + 40
    t.user.press("alt", "l")
    wait("directional focus", lambda: t.focused() == b["id"])
    t.user.press("alt", "r")
    t.user.press("right")
    t.user.press("esc")
    assert t.settled(2)[0]["rect"]["w"] == width + 60
    step("resize-right moves the divider right from both sides")

    t.user.press("alt", "ctrl", "h")
    wait("swap", lambda: t.windows()[1]["rect"]["x"] < t.windows()[0]["rect"]["x"])
    step("swap exchanges tiles")

    t.user.press("alt", "2")
    wait("workspace 2", lambda: not any(w["visible"] for w in t.windows()))
    t.user.press("alt", "1")
    wait("workspace 1", lambda: all(w["visible"] for w in t.windows()))
    assert len(t.state()["workspaces"]) == 1
    step("workspaces switch; the empty one disappears")

    def raw(data):
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(5)
            s.connect(str(t.sock))
            s.sendall(data)
            return json.loads(s.makefile().readline())

    assert raw(b"nonsense\n")["error"]["code"] == -32700
    assert raw(b'{"jsonrpc":"2.0","id":7,"method":"no.such"}\n')["error"]["code"] == -32601
    assert raw(b"x" * 70000)["error"]["code"] == -32600
    bad = t.ctl("focus", "sideways", check=False)
    assert bad.returncode == 1 and "sideways" in bad.stderr, bad
    assert t.ctl("frobnicate", check=False).returncode == 2
    assert len(t.windows()) == 2
    step("malformed IPC is refused and harmless")

    def cpu():
        fields = pathlib.Path(f"/proc/{t.wm.pid}/stat").read_text().rsplit(")", 1)[1].split()
        return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")

    time.sleep(0.5)
    before = cpu()
    time.sleep(3)
    used = (cpu() - before) / 3
    assert used < 0.03, f"idle CPU {used:.1%}"
    step(f"idle CPU {used:.1%} of one core over 3 s")

    t.user.press("alt", "q")
    t.settled(1)
    step("Mod+Q closes a window and its sibling takes the space")

    t.user.press("alt", "enter")
    t.settled(2)
    # Terminals wait for SIGCHLD, which children must not inherit as blocked.
    newest = subprocess.check_output(["pgrep", "-n", "-P", str(t.wm.pid)], text=True).strip()
    status = pathlib.Path(f"/proc/{newest}/status").read_text()
    blocked = int(status.split("SigBlk:")[1].split()[0], 16)
    assert not blocked & 1 << (signal.SIGCHLD - 1), f"{blocked:x}"
    # The shell must be up before it can read this.
    time.sleep(0.5)
    t.user.type("exit")
    t.settled(1)
    step("typing exit closes the terminal")

    pid = int(subprocess.check_output(["pgrep", "-n", "-P", str(t.wm.pid)]))
    os.kill(pid, signal.SIGKILL)
    wait("killed client to vanish", lambda: not t.windows())
    assert t.wm.poll() is None
    step("a killed client is cleaned up")


if __name__ == "__main__":
    main(__doc__, scenario)
