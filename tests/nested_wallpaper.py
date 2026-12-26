#!/usr/bin/env python3
"""Exercise a SHM wallpaper, a background-layer popup and display counters."""

import json
import struct

from clients import Client
from harness import main, step, wait


class Background(Client):
    def __init__(self, path):
        super().__init__(
            path, ("wl_compositor", 4), ("wl_shm", 1),
            ("xdg_wm_base", 1), ("zwlr_layer_shell_v1", 1),
        )
        self.surface = self.create_surface()
        self.layer = self.new(self.on_layer)
        namespace = b"wallpaper-test\0"
        self.send(
            self.bound["zwlr_layer_shell_v1"], 0,
            struct.pack("IIIII", self.layer, self.surface, 0, 0, len(namespace))
            + namespace.ljust(-(-len(namespace) // 4) * 4, b"\0"),
        )
        self.send(self.layer, 0, struct.pack("II", 0, 0))
        self.send(self.layer, 1, struct.pack("I", 15))
        self.send(self.layer, 2, struct.pack("i", -1))
        self.size = None
        self.send(self.surface, 6)
        self.until(lambda: self.size)

    def create_surface(self):
        surface = self.new()
        self.send(self.bound["wl_compositor"], 0, struct.pack("I", surface))
        return surface

    def on_layer(self, opcode, body):
        assert opcode == 0
        serial, width, height = struct.unpack("III", body)
        self.send(self.layer, 6, struct.pack("I", serial))
        self.size = (width, height)

    def paint(self, surface, width, height, color):
        buffer, memory = self.shm_buffer(width, height, 1)
        memory[:] = struct.pack("I", color) * (width * height)
        self.send(surface, 1, struct.pack("Iii", buffer, 0, 0))
        self.send(surface, 9, struct.pack("iiii", 0, 0, width, height))
        self.send(surface, 6)
        self.sync()
        memory.close()

    def show_popup(self, color):
        shell = self.bound["xdg_wm_base"]
        positioner = self.new()
        self.send(shell, 1, struct.pack("I", positioner))
        self.send(positioner, 1, struct.pack("ii", 64, 64))
        self.send(positioner, 2, struct.pack("iiii", 48, 48, 1, 1))
        self.send(positioner, 3, struct.pack("I", 5))  # top left
        self.send(positioner, 4, struct.pack("I", 8))  # bottom right
        self.popup_surface = self.create_surface()
        self.popup_ready = False

        def configured(opcode, body):
            assert opcode == 0
            self.send(self.popup_xdg, 4, body)
            self.popup_ready = True

        self.popup_xdg = self.new(configured)
        self.send(shell, 2, struct.pack("II", self.popup_xdg, self.popup_surface))
        self.popup = self.new()
        self.send(self.popup_xdg, 2, struct.pack("III", self.popup, 0, positioner))
        self.send(self.layer, 5, struct.pack("I", self.popup))
        self.send(self.popup_surface, 6)
        self.until(lambda: self.popup_ready)
        self.paint(self.popup_surface, 64, 64, color)

    def hide_popup(self):
        for ident in (self.popup, self.popup_xdg, self.popup_surface):
            self.send(ident, 0)
        self.sync()


def scenario(t):
    t.settled(1)
    t.ctl("workspace", 2)
    path = t.runtime / t.inner_env["WAYLAND_DISPLAY"]
    background = Background(path)
    point = (64, 64)

    def expect(name, color):
        wait(name, lambda: t.screenshot(name)(*point) == color)

    background.paint(background.surface, *background.size, 0xFF224466)
    expect("blue wallpaper", (34, 68, 102))
    background.paint(background.surface, *background.size, 0xFF225522)
    expect("green wallpaper", (34, 85, 34))
    background.show_popup(0xFFDD4400)
    expect("popup above wallpaper", (221, 68, 0))
    background.hide_popup()
    expect("wallpaper after popup", (34, 85, 34))
    background.paint(background.surface, *background.size, 0xFF664422)
    expect("wallpaper after another upload", (102, 68, 34))
    step("wallpaper uploads preserve background-layer popups")
    assert json.loads(t.ctl("profile").stdout)["outputs"]
    step("the counters-only profiler reports without a panel")


if __name__ == "__main__":
    main(__doc__, scenario, {"config.kdl": "profiler counters\nanimations { enabled #false; }\n"})
