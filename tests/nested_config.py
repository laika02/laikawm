#!/usr/bin/env python3
"""End-to-end: configuration, live reload, window rules, event subscriptions.

    tests/nested_config.py BIN_DIR [--keep DIR]

Needs sway, alacritty, grim and PyGObject with GTK 3.
"""

import json
import queue
import socket
import threading
import time

from harness import Gtk, center, main, rect_of, step, wait

CONFIG = """
include "gaps.kdl"
include "theme.kdl" optional=#true
appearance { border { width 4; focused "#00ff00"; unfocused "#0000ff"; }; }
input { keyboard { repeat-delay 100; repeat-rate 50; }; }
spawn-at-startup "touch" "started"
binds {
    Mod+T { exec "./terminal"; }
    Mod+X { workspace 7; exec "touch" "chained"; }
    Mod+Y { workspace 1; }
    Mod+R { enter-mode "resize"; }
}
mode "resize" {
    Right repeat=#true { resize "right" 5; }
    Down repeat=#true { resize "down" 5; }
    Escape { exit-mode; }
}
window-rule { match title="^main$"; floating #true; size 400 300; }
"""


def gaps(outer):
    return f"layout {{ gap-outer {outer}; gap-inner 10; }}\n"


class Events:
    def __init__(self, t):
        cmd = [t.bins / "laikactl", "--socket", t.sock, "subscribe"]
        proc = t.start("subscribe", cmd, pipes=True)
        self.lines = queue.Queue()
        self.seen = []
        threading.Thread(
            target=lambda: [self.lines.put(json.loads(line)) for line in proc.stdout], daemon=True
        ).start()
        first = self.lines.get(timeout=5)
        self.state, self.seq = first["state"], first["seq"]

    def expect(self, name, test=lambda e: True):
        end = time.monotonic() + 5
        while time.monotonic() < end:
            try:
                event = self.lines.get(timeout=0.1)
            except queue.Empty:
                continue
            self.seq += 1
            assert event["seq"] == self.seq, f"gap in events: {event}"
            self.seen.append(event["event"])
            if event["event"] == name and test(event):
                return event
        raise AssertionError(f"no {name}, only {self.seen}")


def config(t):
    [a] = t.settled(1, border=4)
    assert rect_of(a) == (20, 20, 1240, 760)
    assert t.screenshot("green")(640, 22) == (0, 255, 0)
    wait("startup program", (t.work / "started").exists)
    step("the file's gaps, border and startup program are in effect")

    t.configure(gaps(50), "gaps.kdl")
    wait("live change", lambda: t.windows()[0]["rect"]["x"] == 50)
    step("editing an included file takes effect at once")

    # The way a wallpaper picker would: written aside, then moved into place.
    theme = t.work / ".config/laikawm/theme.kdl"
    theme = theme if theme.parent.exists() else next(t.work.rglob("gaps.kdl")).with_name("theme.kdl")
    for color in ["#ff8800", "#0088ff"]:
        aside = theme.with_suffix(".new")
        aside.write_text(f'appearance {{ background "{color}"; }}')
        aside.rename(theme)
        rgb = tuple(bytes.fromhex(color[1:]))
        wait("theme", lambda: t.screenshot("theme")(5, 5) == rgb)
    theme.unlink()
    wait("no theme", lambda: t.screenshot("theme")(5, 5) != rgb)
    step("a theme file may appear, be replaced and vanish")

    bad = CONFIG + "\nlayout { gap-outer 5; nonsense 1; }\n"
    before = bad[: bad.index("nonsense")]
    place = f"{before.count(chr(10)) + 1}:{len(before) - before.rindex(chr(10))}"
    t.configure(bad)
    error = wait("reported error", lambda: t.state()["config"]["error"])
    assert f"config.kdl:{place}: unknown setting 'nonsense'" in error, error
    assert t.windows()[0]["rect"]["x"] == 50, "half of a bad file was applied"
    failed = t.ctl("reload", check=False)
    assert failed.returncode == 1 and "nonsense" in failed.stderr
    path = t.work / "laikawm" / "config.kdl"
    assert t.ctl("config", "validate", path, check=False).returncode == 1
    t.configure(CONFIG)
    wait("recovery", lambda: not t.state()["config"]["error"])
    assert "valid" in t.ctl("config", "validate", path).stdout
    step("a broken file is reported with its position and changes nothing")

    t.user.press("alt", "x")
    wait("chain", lambda: t.state()["workspaces"][-1]["id"] == 7 and (t.work / "chained").exists())
    t.user.press("alt", "y")
    wait("back", lambda: t.windows()[0]["visible"])
    t.user.press("alt", "q")
    t.user.press("alt", "2")
    time.sleep(0.2)
    assert len(t.windows()) == 1 and t.windows()[0]["visible"], "a default binding leaked in"
    # The shell got that Alt+2 and would repeat the next letter; clear it.
    t.user.press("enter")
    step("bindings run several actions, and defaults are not mixed in")
    return a["id"]


def keyboard(t, a_id):
    t.user.press("alt", "t")
    b_id = next(w["id"] for w in t.settled(2, border=4) if w["id"] != a_id)
    width = lambda: t.window(a_id)["rect"]["w"]
    start = width()
    t.user.press("alt", "r")
    wait("mode", lambda: t.state()["mode"] == "resize")
    t.user.hold("right")
    wait("repeat", lambda: width() >= start + 50)
    t.user.release("right")
    t.user.press("esc")
    stopped = width()
    time.sleep(0.2)
    assert width() == stopped and t.state()["mode"] is None
    step("a held binding repeats until released")

    # Two at once, on a floating window, which can grow both ways.
    t.ctl("focus-window", a_id)
    t.ctl("float")
    size = lambda: [t.window(a_id)["rect"][side] for side in "wh"]
    wait("floating", lambda: t.window(a_id)["kind"] == "floating")
    t.ctl("resize", "left", 200)
    t.ctl("resize", "up", 200)
    t.user.press("alt", "r")
    w, h = size()
    t.user.hold("right")
    time.sleep(0.1)
    t.user.hold("down")
    wait("both directions", lambda: size()[0] >= w + 50 and size()[1] >= h + 50)
    t.user.release("right")
    w, h = size()
    wait("the one still held", lambda: size()[1] >= h + 25)
    assert size()[0] == w, "released"
    t.user.release("down")
    after = size()
    time.sleep(0.2)
    assert size() == after
    t.user.press("esc")
    t.ctl("float")
    wait("tiled", lambda: t.window(a_id)["kind"] == "tiled")
    step("two held resize keys work together")

    # The green of the focused window's border, at its left edge.
    def bordered():
        r = t.window(a_id)["rect"]
        return t.screenshot("edge")(r["x"] + 1, r["y"] + r["h"] // 2) == (0, 255, 0)

    t.configure(CONFIG + 'window-rule { match app-id="^Alacritty$"; floating-border 0; }')
    time.sleep(0.5)
    assert bordered(), "tiled"
    t.ctl("float")
    wait("no border", lambda: not bordered())
    client = lambda: t.window(a_id)["client_size"]
    wait("all for the client", lambda: client() == dict(zip("wh", size())) or client() == size())
    t.ctl("float")
    wait("the border again", bordered)
    t.settled(2, border=4)
    step("a window can have no border only while it floats")

    t.configure(CONFIG.replace("keyboard {", 'keyboard { layout "de";') + "focus { follows-mouse #true; }")
    t.user.move(*center(t.window(b_id)))
    t.user.move(*center(t.window(a_id)))

    def hover():
        t.user.move(*center(t.window(b_id)))
        t.user.move(*center(t.window(a_id)))
        return t.focused() == a_id

    wait("focus follows mouse", hover)
    # The key labelled Y in the US types z in Germany; > is Shift+< there,
    # on a key this test does not have, so use a command without it.
    t.user.type("touch y")
    wait("German layout", (t.work / "z").exists)
    step("keyboard layout and focus-follows-mouse change live")
    t.configure(CONFIG)
    wait("restored", lambda: not t.state()["config"]["error"])


def events(t):
    e = Events(t)
    assert len(e.state["windows"]) == 2 and e.state["config"]["error"] is None

    # Subscribes and then never reads.
    stuck = socket.socket(socket.AF_UNIX)
    stuck.connect(str(t.sock))
    stuck.sendall(b'{"jsonrpc":"2.0","id":1,"method":"events.subscribe"}\n')

    app = Gtk(t)
    window = e.expect("window_opened")["window"]
    assert window["kind"] == "floating", window
    t.settled(3, border=4)
    assert rect_of(t.window(window["id"]))[2:] == (408, 308)
    step("a window rule floats a window at a given size")

    t.user.press("alt", "x")
    e.expect("window_changed", lambda x: not x["window"]["visible"])
    e.expect("workspaces_changed", lambda x: x["workspaces"][-1]["active"])
    t.user.press("alt", "y")
    e.expect("workspaces_changed")
    app.proc.kill()
    assert e.expect("window_closed")["window_id"] == window["id"]
    t.configure("oops {")
    e.expect("config_changed", lambda x: x["config"]["error"])
    t.configure(CONFIG)
    e.expect("config_changed", lambda x: not x["config"]["error"])
    step("subscribers get a snapshot, then every change without gaps")

    for i in range(400):
        t.ctl("workspace", 1 + i % 2)
    e.expect("outputs_changed", lambda x: e.lines.empty())
    stuck.settimeout(5)
    received = 0
    while chunk := stuck.recv(1 << 20):
        received += len(chunk)
    assert received > 0
    step("a subscriber that never reads is cut off; others are unaffected")


SWIPES = """
gestures {
    swipe-down fingers=3 follow=#true { exec-sh "echo down >> swiped"; }
    swipe-up fingers=3 { exec-sh "echo up >> swiped"; }
    swipe-up fingers=5 { exec-sh "echo five >> swiped"; }
    swipe-up fingers=4 follow=#true { exec-sh "echo four >> swiped"; }
}
"""


def swipes(t):
    """Vertical swipes that report how far they are. 10 units decide the
    direction, 350 more are the whole way."""
    t.configure(CONFIG + SWIPES)
    time.sleep(0.5)
    e = Events(t)
    focused = t.focused()
    swiped = lambda: (t.work / "swiped").read_text().split() if (t.work / "swiped").exists() else []
    swipe = lambda **params: t.ctl("raw", "nested.swipe", json.dumps({"fingers": 3} | params))
    near = lambda want: lambda x: abs(x["progress"] - want) < 0.001

    def update(want):
        event = e.expect("swipe", near(want))
        assert (event["phase"], event["fingers"], event["direction"]) == ("update", 3, "down"), event
        assert "meant" not in event

    def over(phase, meant, want=None):
        event = e.expect("swipe", lambda x: x["phase"] in ("end", "cancel"))
        assert (event["phase"], event["meant"]) == (phase, meant), event
        assert want is None or near(want)(event), event

    def rest():
        time.sleep(0.15)

    def begin():
        event = e.expect("swipe")
        want = {"phase": "begin", "fingers": 3, "direction": None, "progress": 0}
        assert want.items() <= event.items(), event

    # Along, back, further back than it began, and on: enough at rest.
    swipe(dy=0)
    begin()
    swipe(dy=5)
    swipe(dy=40)
    update(0.1)
    swipe(dy=140)
    update(0.5)
    swipe(dy=-70)
    update(0.3)
    swipe(dy=-200)
    update(0)
    swipe(dy=260)
    update(165 / 350)
    # Sideways now, and still the same swipe.
    swipe(dx=400)
    rest()
    assert swiped() == [], "it acts at the end only"
    swipe(end=True)
    over("end", True)
    wait("the action", lambda: swiped() == ["down"])
    step("a following swipe tells how far it is, there and back")

    swipe(dy=100)
    rest()
    swipe(end=True)
    over("end", False)
    swipe(dy=360)
    rest()
    swipe(dy=-60)
    swipe(dy=-60, end=True)
    over("end", False)
    rest()
    assert swiped() == ["down"], "too short, or thrown back"
    swipe(dy=30)
    swipe(dy=30, end=True)
    over("end", True)
    wait("a flick", lambda: swiped() == ["down"] * 2)
    swipe(dy=360)
    update(1)
    swipe(dy=30)
    swipe(cancel=True)
    over("cancel", False, 1)
    rest()
    assert swiped() == ["down"] * 2, "cancelled"
    step("only a swipe that is meant acts; short and cancelled ones do not")

    # More often than the screen refreshes, over one connection.
    quiet = len(e.seen)
    with socket.socket(socket.AF_UNIX) as fast:
        fast.connect(str(t.sock))
        start = time.monotonic()
        for _ in range(150):
            fast.sendall(b'{"jsonrpc":"2.0","method":"nested.swipe","params":{"fingers":3,"dy":2}}\n')
            time.sleep(0.002)
        update((300 - 10) / 350)
        frames = (time.monotonic() - start) * 60
    swipe(cancel=True)
    over("cancel", False)
    sent = e.seen[quiet:].count("swipe") - 2
    assert 5 < sent <= frames + 2, (sent, frames)
    step(f"fast fingers send at most one update per frame ({sent} of 150)")

    # Those that do not follow are as ever: enough after 50 units. Begun
    # with as many fingers as one that does, they are only told to be over.
    swipe(dy=-60)
    begin()
    rest()
    swipe(end=True)
    event = e.expect("swipe")
    assert (event["phase"], event["direction"], event["meant"]) == ("end", None, False), event
    wait("swipe-up", lambda: swiped()[2:] == ["up"])
    swipe(dy=-40, end=True)
    swipe(dx=200, end=True)
    before = len(e.seen)
    swipe(fingers=5, dy=-60, end=True)
    wait("five fingers", lambda: swiped()[3:] == ["five"])
    swipe(fingers=4, dy=-360, end=True)
    event = e.expect("swipe", lambda x: x["phase"] == "end" and x["fingers"] == 4)
    assert (event["direction"], event["meant"]) == ("up", True), event
    wait("four fingers", lambda: swiped()[4:] == ["four"])
    assert e.seen[before:].count("swipe") <= 7, e.seen[before:]

    # Through the start and out the other way, which then is what it does.
    swipe(fingers=4, dy=100)
    swipe(fingers=4, dy=-400)
    rest()
    swipe(fingers=4, end=True)
    event = e.expect("swipe", lambda x: x["phase"] == "end" and x["direction"] == "up")
    wait("the other way", lambda: swiped()[5:] == ["four"])
    assert t.focused() == focused
    step("swipes that do not follow act as before")


def scenario(t):
    a_id = config(t)
    keyboard(t, a_id)
    events(t)
    swipes(t)


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": CONFIG, "gaps.kdl": gaps(20)})
