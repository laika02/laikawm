#!/usr/bin/env python3
"""A bar for the tests: 30 pixels at the top of every output.

    bar.py [--workspaces]

Red, or with a button of 40 pixels for each workspace: green for the active
one, blue for others. Clicking one activates it.
"""

import os
import struct
import sys

from clients import Client

HEIGHT, BUTTON = 30, 40
RED, GREEN, BLUE = (struct.pack("I", c) for c in (0xFFFF0000, 0xFF00FF00, 0xFF0000FF))
TOP = 2
ANCHOR_TOP, ANCHOR_LEFT, ANCHOR_RIGHT = 1, 4, 8
ACTIVE, HIDDEN = 1, 4


class Strip:
    """The bar on one output."""

    def __init__(self, bar, output):
        self.bar, self.width = bar, 0
        self.surface = bar.new()
        bar.send(bar.bound["wl_compositor"], 0, struct.pack("I", self.surface))
        self.layer = bar.new(self.on_layer)
        body = struct.pack("IIIII", self.layer, self.surface, output, TOP, 4) + b"bar\0"
        bar.send(bar.bound["zwlr_layer_shell_v1"], 0, body)
        bar.send(self.layer, 0, struct.pack("II", 0, HEIGHT))
        bar.send(self.layer, 1, struct.pack("I", ANCHOR_TOP | ANCHOR_LEFT | ANCHOR_RIGHT))
        bar.send(self.layer, 2, struct.pack("i", HEIGHT))
        bar.send(self.surface, 6)

    def on_layer(self, event, body):
        if event == 0:
            serial, self.width, _ = struct.unpack("III", body)
            self.bar.send(self.layer, 6, struct.pack("I", serial))
            self.draw()
        else:  # closed: its output is gone
            self.bar.strips.remove(self)
            self.bar.send(self.layer, 7)
            self.bar.send(self.surface, 0)

    def draw(self):
        if not self.width:
            return
        bar = self.bar
        colors = [GREEN if w["state"] & ACTIVE else BLUE for w in bar.buttons()]
        row = b"".join(c * BUTTON for c in colors) + RED * self.width
        buffer, memory = bar.shm_buffer(self.width, HEIGHT, 1)
        memory[:] = row[: self.width * 4] * HEIGHT
        memory.close()
        bar.handlers[buffer] = lambda *_: bar.send(buffer, 0)  # released
        bar.send(self.surface, 1, struct.pack("Iii", buffer, 0, 0))
        bar.send(self.surface, 9, struct.pack("iiii", 0, 0, self.width, HEIGHT))
        bar.send(self.surface, 6)


class Bar(Client):
    def __init__(self, path, workspaces):
        self.outputs, self.strips, self.workspaces, self.x = [], [], {}, 0
        self.ready = False
        wanted = [("wl_compositor", 4), ("wl_shm", 1), ("zwlr_layer_shell_v1", 1)]
        if workspaces:
            wanted += [("wl_seat", 1), ("ext_workspace_manager_v1", 1)]
        super().__init__(path, *wanted)
        if workspaces:
            self.send(self.bound["wl_seat"], 0, struct.pack("I", self.new(self.on_pointer)))
        self.ready = True
        for name in self.outputs:
            self.add_strip(name)

    def on_registry(self, event, body):
        super().on_registry(event, body)
        if event == 0 and body[8:].startswith(b"wl_output\0"):
            [name] = struct.unpack_from("I", body)
            if self.ready:
                self.add_strip(name)
            else:
                self.outputs.append(name)

    def add_strip(self, name):
        self.names["wl_output"] = name
        self.strips.append(Strip(self, self.bind("wl_output", 1)))

    def on_ext_workspace_manager_v1(self, event, body):
        if event == 1:
            [ident] = struct.unpack("I", body)
            self.workspaces[ident] = {"name": "", "state": 0}
            self.handlers[ident] = lambda e, b: self.on_workspace(ident, e, b)
        elif event == 2:
            for strip in self.strips:
                strip.draw()

    def on_workspace(self, ident, event, body):
        if event == 1:
            [length] = struct.unpack_from("I", body)
            self.workspaces[ident]["name"] = body[4 : 4 + length - 1].decode()
        elif event == 3:
            [self.workspaces[ident]["state"]] = struct.unpack("I", body)
        elif event == 5:
            del self.workspaces[ident]
            self.send(ident, 0)

    def buttons(self):
        shown = [w | {"id": i} for i, w in self.workspaces.items() if not w["state"] & HIDDEN]
        return sorted(shown, key=lambda w: w["name"])

    def on_pointer(self, event, body):
        if event == 0:
            self.x = struct.unpack("IIii", body)[2] / 256
        elif event == 2:
            self.x = struct.unpack("Iii", body)[1] / 256
        elif event == 3 and struct.unpack("IIII", body)[3]:
            clicked = self.buttons()[int(self.x // BUTTON) :][:1]
            for workspace in clicked:
                self.send(workspace["id"], 1)
                self.send(self.bound["ext_workspace_manager_v1"], 0)


if __name__ == "__main__":
    socket = os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"])
    bar = Bar(socket, "--workspaces" in sys.argv[1:])
    while True:
        bar.read(None)
