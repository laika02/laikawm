"""A GTK window that takes commands on stdin and reports events on stdout."""

import os
import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402


def say(*words):
    print(*words, flush=True)


window = Gtk.Window(title="main")
window.set_default_size(500, 400)
area = Gtk.EventBox()
area.add_events(Gdk.EventMask.SCROLL_MASK | Gdk.EventMask.SMOOTH_SCROLL_MASK | Gdk.EventMask.BUTTON_PRESS_MASK)
window.add(area)
dialogs = []

menu = Gtk.Menu()
for label in ("first", "second"):
    item = Gtk.MenuItem(label=label)
    item.connect("activate", lambda _, name: say("item", name), label)
    menu.append(item)
menu.show_all()
menu.connect("map", lambda _: say("menu shown"))
menu.connect("unmap", lambda _: say("menu hidden"))


def pressed(_, event):
    if event.button == 3:
        menu.popup_at_pointer(event)
    return True


def dialog():
    d = Gtk.Dialog(title="dialog", transient_for=window)
    d.set_default_size(300, 200)
    d.show_all()
    dialogs.append(d)


def readable(*_):
    # Unbuffered: lines left in a buffer would not wake the main loop.
    lines = os.read(0, 4096).decode().splitlines()
    for line in lines:
        command(line)
    if not lines:
        Gtk.main_quit()
    return bool(lines)


def command(name):
    actions = {
        "dialog": dialog,
        "grow": lambda: dialogs[-1].resize(420, 310),
        "close-dialog": lambda: dialogs.pop().destroy(),
        "fullscreen": window.fullscreen,
        "unfullscreen": window.unfullscreen,
        "maximize": window.maximize,
        "unmaximize": window.unmaximize,
        "hide": window.hide,
        "show": window.show_all,
        "paste": lambda: say(
            "clipboard", Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).wait_for_text()
        ),
    }
    actions[name]()


area.connect("button-press-event", pressed)
area.connect("scroll-event", lambda *_: say("scrolled") or True)
window.connect("destroy", Gtk.main_quit)
window.connect(
    "window-state-event",
    lambda _, e: say(
        "state",
        "fullscreen" if e.new_window_state & Gdk.WindowState.FULLSCREEN else "-",
        "maximized" if e.new_window_state & Gdk.WindowState.MAXIMIZED else "-",
    ),
)
GLib.io_add_watch(sys.stdin, GLib.IO_IN | GLib.IO_HUP, readable)
window.show_all()
Gtk.main()
