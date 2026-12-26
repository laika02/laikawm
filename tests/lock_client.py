#!/usr/bin/env python3
"""Locks the session behind a plain color (#rrggbb). SIGUSR1 unlocks it.

A stand-in for a screen locker, for tests: there is no password.
"""

import signal
import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
gi.require_version("GtkSessionLock", "0.1")
from gi.repository import Gdk, GLib, Gtk, GtkSessionLock

css = Gtk.CssProvider()
css.load_from_data(f"window {{ background: {sys.argv[1]}; }}".encode())
screen = Gdk.Screen.get_default()
Gtk.StyleContext.add_provider_for_screen(screen, css, Gtk.STYLE_PROVIDER_PRIORITY_USER)

lock = GtkSessionLock.prepare_lock()
lock.lock_lock()
display = Gdk.Display.get_default()
for i in range(display.get_n_monitors()):
    window = Gtk.Window(decorated=False)
    lock.new_surface(window, display.get_monitor(i))
    window.show_all()


def unlock():
    lock.unlock_and_destroy()
    display.sync()
    Gtk.main_quit()


GLib.unix_signal_add(GLib.PRIORITY_DEFAULT, signal.SIGUSR1, unlock)
Gtk.main()
