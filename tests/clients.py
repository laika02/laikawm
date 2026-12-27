"""Small Wayland clients that do exactly what they are told, for bench.py and
nested_capture.py. They speak the wire protocol themselves."""

import array
import ctypes
import mmap
import os
import select
import socket
import struct


class Client:
    def __init__(self, path, *globals):
        self.sock = socket.socket(socket.AF_UNIX)
        self.sock.connect(str(path))
        # The display is 1. Ids must be given out without gaps.
        self.data, self.last, self.names, self.synced = b"", 1, {}, 0
        self.handlers = {}
        self.registry = self.new(self.on_registry)
        self.send(1, 1, struct.pack("I", self.registry))
        self.sync()
        self.bound = {name: self.bind(name, version) for name, version in globals}

    def new(self, handler=None):
        self.last += 1
        self.handlers[self.last] = handler
        return self.last

    def on_registry(self, event, body):
        if event == 0:
            name, length = struct.unpack_from("II", body)
            self.names[body[8 : 8 + length - 1].decode()] = name

    def bind(self, interface, version):
        raw = interface.encode() + b"\0"
        body = struct.pack("II", self.names[interface], len(raw))
        body += raw.ljust(-(-len(raw) // 4) * 4, b"\0")
        ident = self.new(getattr(self, "on_" + interface, None))
        self.send(self.registry, 0, body + struct.pack("II", version, ident))
        return ident

    def send(self, obj, opcode, body=b"", fd=None):
        rights = [] if fd is None else [array.array("i", [fd])]
        extra = [(socket.SOL_SOCKET, socket.SCM_RIGHTS, fds) for fds in rights]
        self.sock.sendmsg([struct.pack("II", obj, (len(body) + 8) << 16 | opcode) + body], extra)

    def read(self, timeout=5):
        """Handles what has arrived; without a timeout, only that."""
        if not select.select([self.sock], [], [], timeout)[0]:
            assert not timeout, "no answer from laikawm"
            return
        data = self.sock.recv(65536)
        assert data, "laikawm hung up"
        self.data += data
        while len(self.data) >= 8:
            obj, word = struct.unpack_from("II", self.data)
            if len(self.data) < word >> 16:
                break
            body, self.data = self.data[8 : word >> 16], self.data[word >> 16 :]
            assert (obj, word & 0xFFFF) != (1, 0), f"protocol error: {body!r}"
            if handler := self.handlers.get(obj):
                handler(word & 0xFFFF, body)

    def until(self, done):
        while not done():
            self.read()

    def sync(self):
        before = self.synced
        self.send(1, 0, struct.pack("I", self.new(self.on_sync)))
        self.until(lambda: self.synced > before)

    def on_sync(self, event, body):
        self.synced += 1

    def shm_buffer(self, w, h, format):
        """A buffer and its memory."""
        size = w * h * 4
        fd = os.memfd_create("pixels")
        os.ftruncate(fd, size)
        pool, buffer = self.new(), self.new()
        self.send(self.bound["wl_shm"], 0, struct.pack("Ii", pool, size), fd)
        self.send(pool, 0, struct.pack("IiiiiI", buffer, 0, w, h, w * 4, format))
        memory = mmap.mmap(fd, size)
        os.close(fd)
        return buffer, memory


class Painter(Client):
    """One window in shared memory, drawing when told to."""

    def __init__(self, path, alpha=False, color=0x80203040):
        super().__init__(path, ("wl_compositor", 4), ("wl_shm", 1), ("xdg_wm_base", 1))
        self.size, self.configured, self.done = (0, 0), False, 0
        self.surface = self.new()
        self.send(self.bound["wl_compositor"], 0, struct.pack("I", self.surface))
        self.xdg = self.new(self.on_xdg)
        self.send(self.bound["xdg_wm_base"], 2, struct.pack("II", self.xdg, self.surface))
        self.toplevel = self.new(self.on_toplevel)
        self.send(self.xdg, 1, struct.pack("I", self.toplevel))
        self.send(self.surface, 6)
        self.until(lambda: self.configured)
        # Half transparent, or opaque because the format says so.
        self.buffer, self.memory = self.shm_buffer(*self.size, 0 if alpha else 1)
        self.extent = self.size
        self.paint(color)
        self.commit()
        self.callback = None

    def on_xdg(self, event, body):
        self.configured = True
        self.send(self.xdg, 4, body)

    def on_toplevel(self, event, body):
        if event == 0:
            self.size = struct.unpack_from("ii", body)

    def on_xdg_wm_base(self, event, body):
        self.send(self.bound["xdg_wm_base"], 3, body)

    def on_done(self, event, body):
        self.done += 1

    def paint(self, color, x=0, y=0, w=None, h=None):
        width, height = self.extent
        w, h = w or width, h or height
        for row in range(y, y + h):
            at = 4 * (row * width + x)
            self.memory[at : at + 4 * w] = struct.pack("I", color) * w

    def commit(self, size=None, at=(0, 0), callback=False):
        self.read(0)
        self.send(self.surface, 1, struct.pack("Iii", self.buffer, 0, 0))
        self.send(self.surface, 9, struct.pack("iiii", *at, *(size or self.extent)))
        if callback:
            # The server has let go of the id when it says that it is done.
            self.callback = self.callback or self.new(self.on_done)
            self.send(self.surface, 3, struct.pack("I", self.callback))
        self.send(self.surface, 6)

    def frames(self, count, size=None):
        """Draws like a video: a frame whenever the last one was answered."""
        for _ in range(count):
            before = self.done
            self.commit(size, callback=True)
            self.until(lambda: self.done > before)


class Grabber(Painter):
    """A window that asks for the shortcuts, like a virtual machine."""

    def __init__(self, path):
        super().__init__(path)
        self.active, self.keys = None, []
        self.seat = self.bind("wl_seat", 5)
        self.send(self.seat, 1, struct.pack("I", self.new(self.on_keyboard)))
        self.manager = self.bind("zwp_keyboard_shortcuts_inhibit_manager_v1", 1)

    def on_keyboard(self, event, body):
        if event == 3:
            _, _, key, pressed = struct.unpack("IIII", body)
            self.keys += [key] if pressed else []

    def on_inhibitor(self, event, body):
        self.active = event == 0

    def grab(self):
        self.inhibitor = self.new(self.on_inhibitor)
        self.send(self.manager, 1, struct.pack("III", self.inhibitor, self.surface, self.seat))
        self.sync()

    def let_go(self):
        self.send(self.inhibitor, 0)
        self.sync()

    def pressed(self):
        """The keys since the last time."""
        self.sync()
        keys, self.keys = self.keys, []
        return keys


class Recorder(Client):
    """Copies an output into shared memory again and again, in one session."""

    SOURCES = "ext_output_image_capture_source_manager_v1"
    MANAGER = "ext_image_copy_capture_manager_v1"

    def __init__(self, path):
        super().__init__(path, ("wl_shm", 1), ("wl_output", 1), (self.SOURCES, 1), (self.MANAGER, 1))
        self.size, self.settled, self.ready, self.failed = None, False, 0, 0
        source, self.session = self.new(), self.new(self.on_session)
        output = self.bound["wl_output"]
        self.send(self.bound[self.SOURCES], 0, struct.pack("II", source, output))
        self.send(self.bound[self.MANAGER], 0, struct.pack("III", self.session, source, 0))
        self.until(lambda: self.settled)
        self.buffer, self.memory = self.shm_buffer(*self.size, 1)

    def on_session(self, event, body):
        if event == 0:
            self.size = struct.unpack("II", body)
        self.settled |= event == 4

    def on_frame(self, event, body):
        self.ready += event == 3
        self.failed += event == 4

    def ask(self):
        frame = self.new(self.on_frame)
        self.asked = self.ready + self.failed
        self.send(self.session, 0, struct.pack("I", frame))
        self.send(frame, 1, struct.pack("I", self.buffer))
        self.send(frame, 2, struct.pack("iiii", 0, 0, *self.size))
        self.send(frame, 3)
        self.frame = frame

    def wait(self):
        """Whether the frame asked for was delivered."""
        failed = self.failed
        self.until(lambda: self.ready + self.failed > self.asked)
        self.send(self.frame, 0)
        return self.failed == failed

    def record(self):
        self.ask()
        assert self.wait()
        return bytes(self.memory)


class GpuRecorder(Recorder):
    """The same into a buffer on the GPU, like OBS. Its memory is read back."""

    def __init__(self, path):
        self.modifiers = []
        super().__init__(path)
        gbm = self.gbm = ctypes.CDLL("libgbm.so.1")
        for name in ("create_device", "bo_create_with_modifiers", "bo_map"):
            getattr(gbm, "gbm_" + name).restype = ctypes.c_void_p
        gbm.gbm_bo_get_modifier.restype = ctypes.c_uint64
        node = next(
            f"/dev/dri/{name}"
            for name in os.listdir("/dev/dri")
            if name.startswith("render") and os.stat(f"/dev/dri/{name}").st_rdev == self.device
        )
        self.node = os.open(node, os.O_RDWR | os.O_CLOEXEC)
        device = ctypes.c_void_p(gbm.gbm_create_device(self.node))
        # Linear, as reading back others gives their raw or compressed contents.
        assert 0 in self.modifiers, self.modifiers
        usable = (ctypes.c_uint64 * 1)(0)
        w, h = self.size
        self.bo = gbm.gbm_bo_create_with_modifiers(device, w, h, self.XRGB, usable, len(usable))
        assert self.bo, "no buffer"
        self.bo = ctypes.c_void_p(self.bo)
        dmabuf, params, self.buffer = self.bind("zwp_linux_dmabuf_v1", 3), self.new(), self.new()
        self.send(dmabuf, 1, struct.pack("I", params))
        modifier = gbm.gbm_bo_get_modifier(self.bo)
        for plane in range(gbm.gbm_bo_get_plane_count(self.bo)):
            offset = gbm.gbm_bo_get_offset(self.bo, plane)
            stride = gbm.gbm_bo_get_stride_for_plane(self.bo, plane)
            fd = gbm.gbm_bo_get_fd_for_plane(self.bo, plane)
            layout = (plane, offset, stride, modifier >> 32, modifier & 0xFFFFFFFF)
            self.send(params, 1, struct.pack("IIIII", *layout), fd)
            self.fd = fd
        self.send(params, 3, struct.pack("IiiII", self.buffer, w, h, self.XRGB, 0))
        self.sync()

    XRGB = int.from_bytes(b"XR24", "little")

    def on_session(self, event, body):
        if event == 2:
            self.device = struct.unpack_from("Q", body, 4)[0]
        if event == 3 and struct.unpack_from("I", body)[0] == self.XRGB:
            length = struct.unpack_from("I", body, 4)[0]
            self.modifiers = list(struct.unpack_from(f"{length // 8}Q", body, 8))
        super().on_session(event, body)

    def record(self):
        self.ask()
        assert self.wait()
        # Readable once nothing on the GPU is still writing to it.
        assert select.select([self.fd], [], [], 0)[0], "told before the GPU was done"
        w, h = self.size
        stride, data = ctypes.c_uint32(), ctypes.c_void_p()
        at = self.gbm.gbm_bo_map(self.bo, 0, 0, w, h, 1, ctypes.byref(stride), ctypes.byref(data))
        assert at, "cannot read the buffer"
        rows = [ctypes.string_at(at + y * stride.value, w * 4) for y in range(h)]
        self.gbm.gbm_bo_unmap(self.bo, data)
        return b"".join(rows)


class Aspect(Client):
    """A window that is always two thirds as high as it is wide, whatever it
    is asked for. It answers when told to, and then only the last request."""

    def __init__(self, path, app_id="aspect"):
        super().__init__(path, ("wl_compositor", 4), ("wl_shm", 1), ("xdg_wm_base", 1))
        self.size, self.asked, self.serial = (0, 0), None, None
        self.surface = self.new()
        self.send(self.bound["wl_compositor"], 0, struct.pack("I", self.surface))
        self.xdg = self.new(self.on_xdg)
        self.send(self.bound["xdg_wm_base"], 2, struct.pack("II", self.xdg, self.surface))
        self.toplevel = self.new(self.on_toplevel)
        self.send(self.xdg, 1, struct.pack("I", self.toplevel))
        name = app_id.encode() + b"\0"
        padded = name.ljust(-(-len(name) // 4) * 4, b"\0")
        self.send(self.toplevel, 3, struct.pack("I", len(name)) + padded)
        self.send(self.surface, 6)
        self.until(lambda: self.serial)
        self.answer()

    def on_xdg(self, event, body):
        self.serial = body

    def on_toplevel(self, event, body):
        if event == 0:
            self.asked = struct.unpack_from("ii", body)

    def on_xdg_wm_base(self, event, body):
        self.send(self.bound["xdg_wm_base"], 3, body)

    def answer(self):
        """Commits a new size if there was a request. Returns whether."""
        self.sync()
        if not self.serial:
            return False
        w = self.asked[0] or 600
        self.show(w, w * 2 // 3)
        return True

    def show(self, w, h):
        """Commits any size, as its own idea if there was no request."""
        self.size = (w, h)
        if self.serial:
            self.send(self.xdg, 4, self.serial)
            self.serial = None
        buffer, memory = self.shm_buffer(*self.size, 1)
        memory.close()
        self.handlers[buffer] = lambda *_: self.send(buffer, 0)  # released
        self.send(self.surface, 1, struct.pack("Iii", buffer, 0, 0))
        self.send(self.surface, 9, struct.pack("iiii", 0, 0, *self.size))
        self.send(self.surface, 6)
        self.sync()
