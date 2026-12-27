#!/usr/bin/env python3
"""End-to-end: layout batches, hooks, night light, animations and blur.

    tests/nested_effects.py BIN_DIR [--keep DIR]

Like nested_windows.py. Also needs awww, and uses gammastep if it is there.
"""

import json
import shutil
import struct
import time
import zlib

from harness import FOCUSED, UNFOCUSED, center, main, rect_of, step, wait

HOOKS = """
hook event="window-opened" app-id="^Alacritty$" { exec-sh "cat >> opened"; }
hook event="window-opened" app-id="^other$" { exec-sh "cat >> wrong"; }
hook event="window-closed" { exec-sh "cat >> closed; echo $LAIKAWM_EVENT >> closed"; }
hook event="workspace-switched" { exec-sh "cat >> switched"; }
"""
SLOW = """
animations {
    enabled #true
    window-open { duration-ms 1500; curve "linear"; }
    window-close { duration-ms 1500; curve "linear"; }
    window-move { duration-ms 1500; curve "linear"; }
    window-resize { duration-ms 1500; curve "linear"; }
    workspace-switch { duration-ms 1500; curve "linear"; }
}
"""
STRIPE = 8
# Files bring their own bindings; the built-in ones are gone with them.
BINDS = """binds { Mod+Return { exec "sh" "-c" "exec $TERMINAL"; }; }
"""


def configure(t, text):
    t.configure(BINDS + text)
    time.sleep(0.5)


def batches(t):
    a, b = (w["id"] for w in t.settled(2))
    before = t.state()
    widths = lambda: {w["id"]: w["rect"]["w"] for w in t.windows()}
    failed = t.ctl("batch", "resize right 100", "swap left", "focus-window 99", check=False)
    assert failed.returncode == 1 and "command 3" in failed.stderr, failed
    assert t.state()["revision"] == before["revision"] and t.windows() == before["windows"]

    t.ctl("batch", "resize right 100", "swap left", f"focus-window {a}")
    after = t.state()
    assert after["revision"] == before["revision"] + 1 and t.focused() == a
    assert t.window(b)["rect"]["x"] < t.window(a)["rect"]["x"] and len(set(widths().values())) == 2
    stale = {"commands": [], "expected_revision": before["revision"]}
    failed = t.ctl("raw", "layout.batch", json.dumps(stale), check=False)
    assert failed.returncode == 1 and "revision" in failed.stderr, failed
    assert t.ctl("batch", "quit", check=False).returncode == 1, "only layout commands"
    step("batches happen as one change or not at all")


def hooks(t):
    configure(t, HOOKS)
    read = lambda name: [json.loads(line) for line in (t.work / name).read_text().splitlines()]
    t.user.press("alt", "enter")
    new = t.settled(3)[-1]["id"]
    [opened] = wait("the opening hook", lambda: read("opened"))
    assert opened["event"] == "window-opened" and opened["window"]["id"] == new, opened
    t.ctl("workspace", 2)
    [switched] = wait("the workspace hook", lambda: read("switched"))
    assert (switched["workspace"], switched["previous"]) == (2, 1), switched
    t.ctl("workspace", 1)
    t.ctl("close", new)
    lines = wait("the closing hook", lambda: (t.work / "closed").read_text().splitlines()[1:] and
                 (t.work / "closed").read_text().splitlines())
    assert json.loads(lines[0])["window"]["id"] == new and lines[1] == "window-closed", lines
    assert not (t.work / "wrong").exists()
    t.settled(2)
    step("hooks run for their events only, and are told what happened")

    configure(t, 'hook event="workspace-switched" { exec-sh "echo >> loops; '
                '$BIN --socket $SOCK back-and-forth"; }'
                .replace("$BIN", str(t.bins / "laikactl")).replace("$SOCK", str(t.sock)))
    t.ctl("workspace", 2)
    time.sleep(2)
    loops = len((t.work / "loops").read_text().splitlines())
    assert 2 < loops <= 60, loops
    configure(t, "")
    t.ctl("workspace", 1)
    step(f"a hook that triggers itself is held back ({loops} runs)")


def night(t):
    light = lambda: t.state()["night_light"]
    controlled = lambda: t.state()["outputs"][0]["gamma_controlled"]
    assert light() == {"on": False, "mode": "auto", "temperature": 4000}, light()
    t.ctl("night-light", "toggle")
    assert light()["on"] and light()["mode"] == "on"
    t.ctl("night-light", "auto")
    configure(t, 'night-light { temperature 3000; from "00:00"; to "23:59"; }')
    wait("the schedule", lambda: light() == {"on": True, "mode": "auto", "temperature": 3000})
    t.ctl("night-light", "off")
    assert not light()["on"]
    configure(t, "")
    assert not controlled()
    if shutil.which("gammastep"):
        proc = t.start("gammastep", ["gammastep", "-m", "wayland", "-O", "3500"], **t.inner_env)
        wait("gammastep in control", controlled)
        proc.terminate()
        wait("gammastep gone", lambda: not controlled())
        step("the night light follows commands and its schedule; gammastep works")
    else:
        step("the night light follows commands and its schedule (no gammastep here)")


def animations(t):
    configure(t, SLOW)
    a, b = sorted(t.windows(), key=lambda w: w["rect"]["x"])
    t.ctl("focus-window", a["id"])
    x, y, w, h = rect_of(a)
    probe = (x + 1, y + h // 2)
    assert t.screenshot("rest")(*probe) == FOCUSED
    t.ctl("swap", "right")
    target = rect_of(t.window(a["id"]))
    time.sleep(0.4)
    middle = t.screenshot("moving")
    there = (target[0] + 1, y + h // 2)
    row = [i for i in range(1280) if middle(i, y + h // 2) == FOCUSED]
    assert middle(*there) != FOCUSED and row and x + 50 < row[0] < target[0] - 50, (row, target)
    wait("arrival", lambda: t.screenshot("moved")(*there) == FOCUSED, 4)
    step("a swapped window travels, and arrives where the model says")

    # The window on the left now; its prompt is at the top left.
    t.ctl("focus-window", b["id"])
    time.sleep(1.6)
    x, y, w, h = rect_of(t.window(b["id"]))
    text = lambda pixel: [pixel(i, j) for i in range(x + 4, x + 104) for j in range(y + 4, y + 24)]
    still = text(t.screenshot("text"))
    assert len(set(still)) > 2, "no text to look at"
    for direction in ("right", "left"):
        t.ctl("resize", direction, 200)
        for _ in range(3):
            time.sleep(0.25)
            assert text(t.screenshot("resizing")) == still, f"text moved on the way {direction}"
        time.sleep(1.2)
    t.ctl("focus-window", a["id"])
    step("contents keep still while their window changes size")

    where = center(t.window(a["id"]))
    background = t.screenshot("before")(1, 1)
    t.ctl("workspace", 2)
    assert t.screenshot("sliding")(*where) != background, "gone at once"
    wait("an empty workspace", lambda: t.screenshot("empty")(*where) == background, 4)
    t.ctl("workspace", 1)
    wait("back", lambda: t.screenshot("back")(*there) == FOCUSED, 4)
    t.user.press("alt", "enter")
    new = t.settled(3)[-1]
    time.sleep(1.8)
    where = center(new)
    t.ctl("close", new["id"])
    t.settled(2)
    t.user.click(*where)
    assert t.focused() != new["id"] and t.focused(), "closing windows take no clicks"
    time.sleep(1.8)

    stat = lambda: (lambda f: int(f[11]) + int(f[12]))(
        open(f"/proc/{t.wm.pid}/stat").read().rsplit(")", 1)[1].split())
    before = stat()
    time.sleep(2)
    used = (stat() - before) / 200
    assert used < 0.03, f"{used:.1%} CPU after animations"
    step("workspaces slide, closing windows fade, and then nothing is drawn")


def swipes(t):
    """Continues with SLOW animations. Window `a` fills workspace 1 with `b`."""
    configure(t, SLOW.replace("workspace-switch { duration-ms 1500", "workspace-switch { duration-ms 300")
              + '''gestures {
        swipe-right fingers=3 { workspace-next; }
        swipe-left fingers=3 { workspace-previous; }
    }''')
    swipe = lambda **params: t.ctl("raw", "nested.swipe", json.dumps({"fingers": 3} | params))
    active = lambda: next(w["id"] for w in t.state()["workspaces"] if w["active"])
    a = t.focused()
    t.ctl("move-to-workspace", 2)
    t.ctl("workspace", 2)
    time.sleep(0.5)
    t.ctl("workspace", 1)
    [b] = [w for w in t.windows() if w["visible"]]
    time.sleep(1.8)
    left, middle = 9, 400
    assert t.screenshot("still")(left, middle) == FOCUSED

    # The next workspace comes from the right. The first movement only takes
    # hold; then 105 of 350 units are 30% of the width.
    for _ in range(4):
        swipe(dx=35)

    borders = lambda pixel: [x for x in range(1280) if pixel(x, middle) in (FOCUSED, UNFOCUSED)]
    edges = lambda name: borders(t.screenshot(name))

    seen = wait("the picture to follow", lambda: (e := edges("tracked")) and 1280 - 384 + 9 in e and e)
    assert active() == 1 and any(870 < x < 896 for x in seen), seen
    swipe(dx=-35)
    wait("the picture to follow back", lambda: 1280 - 256 + 9 in edges("reversed"))
    time.sleep(0.1)
    swipe(dx=0)
    time.sleep(0.1)
    swipe(end=True)
    assert active() == 1, "let go too early"
    wait("return", lambda: t.screenshot("returned")(left, middle) == FOCUSED, 3)

    for _ in range(5):
        swipe(dx=35)
    swipe(end=True)
    assert active() == 2 and t.focused() == a
    wait("arrival", lambda: t.screenshot("arrived")(left, middle) == FOCUSED, 3)
    for _ in range(5):
        swipe(dx=-35)
    swipe(end=True)
    assert active() == 1 and t.focused() == b["id"]
    time.sleep(0.5)

    # Taken hold of again while still on the way: nothing jumps, and the
    # workspaces stay side by side, with two gaps and borders between them.
    configure(t, SLOW + """gestures {
        swipe-right fingers=3 { workspace-next; }
        swipe-left fingers=3 { workspace-previous; }
    }""")
    seams = lambda e: [x for x in e if x + 18 in e and 0 < x < 1262]
    for back in (True, False):
        home = active()
        for _ in range(3):
            swipe(dx=40)
        swipe(end=True)
        assert active() != home, "a flick"
        time.sleep(0.25)
        # It goes on while the picture is taken, but not while that is read.
        since = time.monotonic()
        picture = t.screenshot("on the way")
        swipe(dx=-12 if back else 12)
        slid = 1280 * (time.monotonic() - since) / 1.5
        before = seams(borders(picture))
        held = wait("being held", lambda: (e := edges("held")) == edges("held") and e)
        assert before and seams(held), ("torn apart", back, before, held)
        jump = seams(held)[0] - before[0]
        assert -slid - 20 < jump <= 2, ("a jump", back, before, seams(held), slid)
        print(f"    held after {-jump} of at most {slid:.0f} pixels", flush=True)
        # On from there, without a jump either.
        swipe(dx=-7 if back else 7)
        # What is left of the way, 1280 less or more of it, in 350 parts.
        time.sleep(0.1)
        moved = seams(edges("moved on"))[0] - seams(held)[0]
        assert (0 < moved < 40) if back else (-60 < moved < 0), ("moved", back, moved)
        swipe(dx=0)
        time.sleep(0.1)
        swipe(end=True)
        t.settled(2)
        time.sleep(1.6)
        assert edges("at rest")[0] in (8, 9), "not back in place"
    # All the way: it is there already, and letting go moves nothing.
    home = active()
    for _ in range(12):
        swipe(dx=40)
    there = wait("all the way", lambda: (e := edges("all the way"))[0] in (8, 9) and e)
    swipe(end=True)
    assert active() != home
    for _ in range(6):
        assert edges("let go") == there, "it moves again after letting go"
    t.ctl("workspace", 1)
    t.settled(2)
    time.sleep(1.6)
    step("swipes and switches in quick succession move the workspaces as one")

    # Bound the other way around, it still does.
    configure(t, SLOW + "gestures {\n swipe-left fingers=3 { workspace-next; }\n}")
    for _ in range(4):
        swipe(dx=-35)
    wait("the other fingers", lambda: 1280 - 384 + 9 in edges("mirrored"))
    swipe(dx=35)
    time.sleep(0.1)
    swipe(dx=0)
    swipe(end=True)
    assert active() == 1
    t.ctl("workspace", 2)
    t.ctl("move-to-workspace", 1)
    t.ctl("workspace", 1)
    t.settled(2)
    step("swipes carry the workspace along, back, and over")

    # Where it would wrap around, a fresh workspace comes first.
    numbers = lambda: sorted(w["id"] for w in t.state()["workspaces"])
    configure(t, SLOW + """workspaces { fresh-at-end #true; }
    gestures {
        swipe-right fingers=3 { workspace-next; }
        swipe-left fingers=3 { workspace-previous; }
    }""")
    time.sleep(1.8)
    assert active() == 1 and numbers() == [1], numbers()
    still = edges("before the fresh one")
    for way in (1, -1):
        # The next one comes from the right and pushes these to the left, the
        # previous one the other way. Nothing is on it.
        pushed = [x - way * 384 for x in still if 0 <= x - way * 384 < 1280]
        # A window that loses focus on the way keeps its border's place.
        beside = lambda e: len(e) == len(pushed) and all(abs(a - b) < 12 for a, b in zip(e, pushed))
        for _ in range(4):
            swipe(dx=35 * way)
        wait("the fresh workspace", lambda: beside(edges("fresh")))
        assert active() == 1 and numbers() == [1], "only once let go"
        # Taken back.
        for _ in range(3):
            swipe(dx=-35 * way)
        time.sleep(0.1)
        swipe(dx=0)
        time.sleep(0.1)
        swipe(end=True)
        wait("return", lambda: edges("taken back") == still, 3)
        assert active() == 1 and numbers() == [1], numbers()
        # Over to it, and on around to the first, which comes from the same side.
        for _ in range(5):
            swipe(dx=35 * way)
        swipe(end=True)
        assert active() == 2 and numbers() == [1, 2], numbers()
        wait("an empty screen", lambda: not edges("empty"), 3)
        for _ in range(4):
            swipe(dx=35 * way)
        back = [x + way * 896 for x in still if 0 <= x + way * 896 < 1280]
        wait("the first again", lambda: (e := edges("around")) and len(e) == len(back)
             and all(abs(a - b) < 12 for a, b in zip(e, back)))
        swipe(dx=35 * way)
        swipe(end=True)
        assert active() == 1 and numbers() == [1], numbers()
        wait("arrival", lambda: edges("around again") == still, 3)
    step("a swipe past the end leads to a fresh workspace, and leaves none behind")

    # A slow spring that swings: five radians a second.
    configure(t, SLOW.rstrip().removesuffix("}") + """workspace-switch { spring 0.2 50; }
    }
    workspaces { fresh-at-end #true; }
    gestures {
        swipe-right fingers=3 { workspace-next; }
        swipe-left fingers=3 { workspace-previous; }
    }""")
    time.sleep(0.3)

    def place(e):
        """How far off the workspace is, by all the borders in sight."""
        for off in {x - known for x in e for known in still}:
            if [x + off for x in still if 0 <= x + off < 1280] == e:
                return off

    def let_go(pause):
        """Pulls the workspace to the left by a third and lets go. Where it is
        then, until it is at rest."""
        # Over a few frames, as a touchpad reports it.
        for _ in range(14):
            swipe(dx=10)
            time.sleep(0.008)
        for _ in range(4 if pause else 0):
            time.sleep(0.03)
            swipe(dx=0)
        wait("the fingers' place", lambda: not pause or place(edges("held")) == -475)
        swipe(cancel=True)
        seen = []
        time.sleep(0.1)
        for _ in range(60):
            seen.append(place(edges("swinging")))
            if len(seen) > 12 and seen[-4:] == [0] * 4:
                return [off for off in seen if off is not None]
        raise AssertionError(f"it does not come to rest: {seen}")

    # 130 of 350 units are 475 of 1280 pixels.
    resting, thrown = let_go(True), let_go(False)
    print(f"    let go at rest: {resting[:9]}\n    thrown: {thrown[:9]}", flush=True)
    assert 20 < max(resting) < 400, "it swings past its place"
    assert thrown[0] < resting[0] - 50, "it first goes on the way it was thrown"
    # With nothing left of the way, there is nothing to swing.
    for _ in range(12):
        swipe(dx=40)
    wait("all of it", lambda: not edges("all of it"))
    swipe(end=True)
    assert active() == 2
    for _ in range(6):
        assert not edges("let go"), "it swings though it was there already"
    t.ctl("workspace", 1)
    wait("rest", lambda: edges("rest") == still, 8)
    step("springs go on at the speed of the fingers, swing, and come to rest")

    # One workspace in a second at most, under the fingers and after them.
    configure(t, """animations { enabled #true; workspace-switch { spring 0.8 800; }; }
    workspaces { fresh-at-end #true; }
    gestures {
        speed-limit 1
        swipe-right fingers=3 { workspace-next; }
        swipe-left fingers=3 { workspace-previous; }
    }""")
    time.sleep(0.3)
    began = time.monotonic()
    for _ in range(12):
        swipe(dx=40)
        time.sleep(0.008)
    at = [place(edges("limited"))]
    took = time.monotonic() - began
    assert at[0] is not None and -1280 * took - 30 < at[0] < 0, (at, took)
    swipe(end=True)
    assert active() == 2
    wait("arrival", lambda: not edges("limited"), 3)
    assert time.monotonic() - began > 0.9, "faster than it may"
    t.ctl("workspace", 1)
    wait("the first again", lambda: edges("limited") == still, 3)
    assert numbers() == [1]

    # Fingers lifted in a hurry bounce back a little. That is no way back.
    for back, there in ((-8, 2), (-60, 1)):
        configure(t, SLOW + """workspaces { fresh-at-end #true; }
        gestures { swipe-right fingers=3 { workspace-next; }; }""")
        for _ in range(9):
            swipe(dx=40)
            time.sleep(0.008)
        for _ in range(3):
            swipe(dx=back)
            time.sleep(0.004)
        swipe(end=True)
        assert active() == there, (back, active())
        t.ctl("workspace", 1)
        time.sleep(1.7)
    step("swipes keep to a speed limit, and a bounce at the end does not undo them")


def sticky(t):
    """One stays in front of the workspaces sliding past."""
    configure(t, SLOW + """gestures {
        swipe-right fingers=3 { workspace-next; }
    }""")
    first, second = (w["id"] for w in t.windows())
    t.ctl("focus-window", second)
    t.ctl("move-to-workspace", 2)
    t.ctl("workspace", 1)
    t.user.press("alt", "enter")
    pinned = wait("a third", lambda: next(w["id"] for w in t.windows() if w["id"] not in (first, second)))
    t.ctl("focus-window", pinned)
    t.ctl("float")
    t.ctl("sticky")
    time.sleep(2)
    x, y, w, h = rect_of(t.window(pinned))

    def in_front(name):
        """Its whole left and top border, which nothing else has there."""
        pixel = t.screenshot(name)
        spots = [(x, y + h * i // 8) for i in range(1, 8)] + [(x + w * i // 8, y) for i in range(1, 8)]
        return all(pixel(*spot) in (FOCUSED, UNFOCUSED) for spot in spots)

    assert in_front("sticky at rest")
    for target in (2, 1):
        t.ctl("workspace", target)
        for _ in range(5):
            assert in_front("sticky sliding"), f"covered on the way to {target}"
            time.sleep(0.15)
        time.sleep(1.6)
    swipe = lambda **params: t.ctl("raw", "nested.swipe", json.dumps({"fingers": 3} | params))
    for _ in range(9):
        swipe(dx=35)
        assert in_front("sticky swiped"), "covered by what the fingers pull in"
    swipe(end=True)
    for _ in range(5):
        assert in_front("sticky let go"), "covered after letting go"
    time.sleep(1.6)
    t.ctl("close", pinned)
    t.ctl("focus-window", second)
    t.ctl("move-to-workspace", 1)
    t.ctl("workspace", 1)
    time.sleep(1.6)
    t.settled(2)
    step("a sticky window stays in front while workspaces slide")


def history(t):
    """Every frame, and what happened in between."""
    read = lambda *args: [json.loads(line) for line in t.ctl("profile", *args).stdout.splitlines()]
    # More than one page.
    for i in range(150):
        t.ctl("resize", "left" if i % 2 else "right", 20)
    entries = read("history")
    assert len(entries) > 200 and [e["id"] for e in entries] == list(range(1, len(entries) + 1))
    done = [e for e in entries if e["event"] == "commands"]
    assert done[-1]["commands"][0]["method"] == "layout.resize" and done[-1]["took_ms"] > 0, done[-1]
    frames = [e for e in entries if e["event"] == "frame"]
    assert all(f["cpu_ms"] >= f["prepare_ms"] > 0 for f in frames)
    assert any("Alacritty" in f["updates"] for f in frames), frames[-1]
    assert any(f["waited_ms"] for f in frames)
    assert not frames[-1]["animating"], "resizing with keys does not"
    # A nested session never learns when a frame is on the screen.
    native = ("late", "shown_ms", "fence_ms", "told_ms", "vblank", "cause", "since_vblank_ms", "deadline_ms")
    assert all(f[key] is None for f in frames for key in native)
    power = [e for e in entries if e["event"] == "power"]
    assert power and power[0]["battery"] in (True, False, None), power
    # What the GPU's own clock says has to fit ours.
    told = [f for f in frames if f["gpu_done_ms"] is not None]
    if any(f["gpu_ms"] for f in frames):
        assert len(told) > len(frames) * 0.9, (len(told), len(frames))
        for f in told:
            assert abs(f["gpu_done_ms"] - f["gpu_began_ms"] - f["gpu_ms"]) < 0.01, f
            assert -0.2 < f["gpu_began_ms"] < 100, f
    if power[0]["gpu_fastest_mhz"]:
        clocks = [f["gpu_mhz"] for f in frames if f["gpu_mhz"]]
        assert len(clocks) > len(frames) / 2, (len(clocks), len(frames))
        assert max(clocks) <= power[0]["gpu_fastest_mhz"] * 1.1, max(clocks)
    summary = json.loads(t.ctl("profile", "late").stdout)
    assert summary["power_now"]["event"] == "power" and summary["outputs"] == {}, summary
    assert all(0 <= time.monotonic() * 1e3 - e["at_ms"] < 60000 for e in entries)

    # Animations are off in the harness unless asked for.
    configure(t, "profiler on\nanimations { enabled #true; }\n")
    follow = t.start("follow", [t.bins / "laikactl", "--socket", t.sock, "profile", "follow", "2"], pipes=True, **t.inner_env)
    time.sleep(0.5)
    t.user.press("alt", "enter")
    opened = lambda: next(w for w in t.windows() if w["focused"])
    before = t.focused()
    wait("another window", lambda: t.focused() != before)
    t.ctl("close", opened()["id"])
    followed = [json.loads(line) for line in follow.communicate(timeout=10)[0].splitlines()]
    assert followed[0]["id"] > entries[-1]["id"], "only what is new"
    assert any(e["event"] == "frame" and e["animating"] for e in followed), "opening does"
    seen = [e["app_id"] for e in followed if e["event"] in ("window-opened", "window-closed")]
    assert seen == ["Alacritty"] * 2, seen
    step("the profiler tells of each frame, what caused it, and what else happened")


def profile(t, config):
    """While something blurred is shown."""
    # On a white stripe, inside the panel.
    corner = (1280 - 24, 800 - 12 - 4)
    before = t.screenshot("unprofiled")(*corner)
    assert t.ctl("profile", check=False).returncode == 1, "off"
    configure(t, "profiler on\n" + config)
    for i in range(20):
        t.ctl("resize", "left" if i % 2 else "right", 20)
        time.sleep(0.05)
    [report] = json.loads(t.ctl("profile").stdout)["outputs"]
    assert report["frames"] > 10 and 0 < report["cpu_ms"]["average"] < 1000, report
    assert 0 < report["prepare_ms"]["average"] < report["cpu_ms"]["average"], report
    if report["gpu_ms"]:
        assert 0 < report["blur_gpu_ms"]["max"] <= report["gpu_ms"]["max"], report
        # The pauses between these frames are longer: they must not count.
        assert report["gpu_ms"]["average"] < 25, report
    history(t)
    assert t.screenshot("profiler")(*corner) != before, "no panel"
    stat = lambda: sum(map(int, open(f"/proc/{t.wm.pid}/stat").read().rsplit(")", 1)[1].split()[11:13]))
    ticks = stat()
    time.sleep(2)
    assert (stat() - ticks) / 200 < 0.03, "the profiler keeps drawing by itself"
    configure(t, config)
    assert t.ctl("profile", check=False).returncode == 1
    wait("no panel", lambda: t.screenshot("unprofiled")(*corner) == before)
    gpu = report["gpu_ms"] and report["gpu_ms"]["average"]
    step(f"the profiler measures and shows frames (CPU {report['cpu_ms']['average']} ms, GPU {gpu} ms)")


def live_blur(t, config, wanted, action, *amount):
    """Whether anything is blurred anew while the focused window changes."""
    configure(t, "profiler on\n" + config)
    for i in range(20):
        t.ctl(action, "left" if i % 2 else "right", *amount)
        time.sleep(0.05)
    [report] = json.loads(t.ctl("profile").stdout)["outputs"]
    if report["gpu_ms"]:
        assert (report["blur_gpu_ms"]["max"] > 0) == wanted, report
    configure(t, config)


def striped(path):
    row = b"\0" + b"".join((b"\xff" if x // STRIPE % 2 else b"\0") * 3 for x in range(1280))
    part = lambda kind, data: (struct.pack(">I", len(data)) + kind + data
                               + struct.pack(">I", zlib.crc32(kind + data)))
    head = struct.pack(">IIBBBBB", 1280, 800, 8, 2, 0, 0, 0)
    path.write_bytes(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", head)
                     + part(b"IDAT", zlib.compress(row * 800)) + part(b"IEND", b""))


def blur(t):
    def config(extra=""):
        return ("layout { gap-outer 40; }\nappearance { blur { enabled #true; radius 5; passes 3; }; }\n"
                f'window-rule {{ match app-id="Alacritty"; opacity 0.5; {extra} }}\n')

    striped(t.work / "stripes.png")
    t.wallpaper("img", "--resize", "no", "--transition-type", "none", t.work / "stripes.png")

    def contrast(pixel, x, y):
        values = [pixel(x + i, y)[0] for i in range(4 * STRIPE)]
        return max(values) - min(values)

    configure(t, config())
    wait("wallpaper", lambda: contrast(t.screenshot("wallpaper"), 400, 10) == 255)
    x, y, w, h = rect_of(t.settled(2)[0])
    inside = (x + w // 2, y + h - 40)

    def smooth():
        pixel = t.screenshot("blurred")
        return contrast(pixel, *inside) < 12 and 40 < pixel(*inside)[0] < 200 and pixel

    pixel = wait("blur", smooth)
    assert contrast(pixel, 400, 10) == 255, "the wallpaper itself stays sharp"
    live_blur(t, config(), False, "resize", 20)
    step("tiled windows share one blurred wallpaper")

    # A floating window over the stripes and an opaque tile's edge.
    def over(extra):
        return ("layout { gap-outer 40; }\nappearance { blur { enabled #true; radius 5; passes 3; "
                f"{extra} }}; }}\n"
                'window-rule { match title="^glass$"; floating #true; size 500 300; opacity 0.5; }\n')

    configure(t, over(""))
    title = "import sys; sys.stdout.write(chr(27) + ']0;glass' + chr(7)); sys.stdout.flush(); input()"
    t.start("glass", ["alacritty", "--config-file", "/dev/null", "-T", "glass", "-e", "python3", "-c",
                      title], **t.inner_env)
    glass = t.settled(3)[-1]
    x, y, w, h = rect_of(glass)
    # The tiles are dark; the wallpaper behind them would be a medium grey.
    spot = (x + w // 4, y + h - 30)
    wait("tiles through glass", lambda: max(t.screenshot("glass")(*spot)) < 40)
    profile(t, over(""))
    live_blur(t, over(""), True, "move")
    # Resizing would leave a gap until the program has caught up.
    live_blur(t, over("").replace("opacity 0.5", "opacity 1.0"), False, "move")
    step("opaque windows are not blurred behind")
    configure(t, over("xray #true;"))
    wait("only the wallpaper", lambda: 40 < t.screenshot("xray")(*spot)[0] < 200)
    t.ctl("close", glass["id"])
    t.settled(2)
    step("floating windows blur what is really below them, or with xray the wallpaper")

    configure(t, config("blur #false;"))
    wait("no blur by rule", lambda: contrast(t.screenshot("sharp"), *inside) > 100)
    step("translucent windows blur the wallpaper, unless a rule says no")


def scenario(t):
    t.settled(1)

    def typed():
        t.user.type("echo ok >typed")
        time.sleep(0.2)
        return (t.work / "typed").exists()

    wait("typed text to reach the shell", typed)
    t.user.press("alt", "enter")
    batches(t)
    hooks(t)
    night(t)
    animations(t)
    swipes(t)
    sticky(t)
    blur(t)


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": BINDS})
