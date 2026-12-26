# Decisions

## ADR-1: Smithay from git, pinned

Smithay `907cdaa` (master, 2026-12-22) rather than release 0.7.1. Window
capture (`image_copy_capture`, `image_capture_source`) and
`background_effect` exist only on master, and the specification needs them.
Cost: no semver; upgrades are deliberate and need the full test run.
`backend_drm` is enabled already because `EGLDevice` hides its render-node
query behind it. The nested backend pulls in a winit beta (0.31.0-beta.5).

## ADR-2: Resize moves dividers

From PROJECT.md §4.3. For direction D: use the innermost divider bounding the
focused tile on side D; if none, the one on the opposite side; if none, report
"unchanged". Resizing an outer divider scales the splits inside it. No tile
is resized below 48 logical pixels.

## ADR-3: Move goes beyond the neighbour

"Move right" reinserts the window on the *far* side of its right neighbour.
Inserting on the near side would leave `A|B` unchanged. With no neighbour in
that direction, nothing happens.

That is for `dwindle`. In `manual` mode, moving follows i3 and Sway: past the
next tile of the row, into the next column beside the window used last there,
out of a column, or, when nothing runs in that direction, to a side of its own.
At the edge the window goes to the next output. Unlike in Sway, it enters there
like a new window, not at the near edge.

## ADR-4: Commands are the wire format

`Command`'s serde form is the JSON-RPC method and params, so keyboard and IPC
cannot drift apart. Renaming a variant's method is a protocol change.

## ADR-5: Nested modifier is Alt

The host compositor sees keys first and usually binds Super. Winit offers no
shortcut inhibition that we use, so Alt is the default and `--mod` overrides.

## ADR-6: Tests bring their own host

The end-to-end test runs in a headless Sway with a private `XDG_RUNTIME_DIR`
and no session bus. It cannot disturb a real session, and the host can take
screenshots without any capture support in laikawm.

## ADR-7: Fullscreen yields only to the user

A new tile opens behind a fullscreen window without taking focus. A new
floating window, normally the application's own dialog, does appear above it,
and is hidden again once it loses focus. Focusing a hidden tile ends the zoom.
A client on a hidden workspace cannot bring itself forward by going
fullscreen.

## ADR-8: What floats by default

Toplevels with a parent and toplevels whose minimum and maximum size are
equal. Everything else tiles; window rules override this.

## ADR-9: Bindings are not merged with the defaults

Settings fall back to the built-in values one by one, but a configuration file
brings its own bindings. Merging would need a way to unbind, and a new default
could take over a key someone relies on.

## ADR-10: Events are differences between snapshots

Once per event-loop iteration, subscribers get the difference between the
state they know and the current one. No code path can forget to send an event,
and intermediate states never leak. The cost is one snapshot per change, only
while someone is subscribed.

## ADR-11: The active workspace survives hotplug

Unplugging the focused output brings its visible workspace up on the
remaining one, instead of leaving the user in front of something else. The
same holds when plugging in.

## ADR-12: A floating window belongs to one output

The one its middle is on. It is drawn wherever it reaches, except over a
fullscreen window on another output.

## ADR-13: Tabs only on request

Only `tabs.join` creates or extends a group. New windows split beside it, and
dropping on a tile's centre swaps. Closing the active tab shows the tab used
before it, rather than moving focus to another tile.

## ADR-14: GPL-3.0-or-later, with a permissive IPC crate

The owner's choice. It permits adapting code from other GPL compositors, with
attribution. `wm-ipc` is MIT OR Apache-2.0, so any program may use it to talk
to laikawm. Dependencies are all permissive.

## ADR-15: X11 through xwayland-satellite

It turns X11 windows into ordinary Wayland clients, so the window model needs
no X11 cases. It is started when the first X11 program connects, and is an
optional dependency. The cost: X11 programs cannot place their own windows.

## ADR-16: Capture through ext-image-copy-capture only

grim and xdg-desktop-portal-wlr support it, and Smithay implements it.
Privileged protocols such as this are hidden from sandboxed clients.

## ADR-17: The lock fails closed

Only the lock program's own unlock request opens the session. If it dies, the
screen stays blank and another lock program may take over. IPC is refused.

## ADR-18: Animations and blur stay out of the model

Animations interpolate from the last drawn rectangle while the model, clients
and input are already at the end. A closing window leaves a picture made of
its last textures. A swipe shows the next workspace the same way: the model
changes only when the fingers let go.

Blur copies what has been drawn below an element, through Smithay's
framebuffer effects, so it is redone only when something below changes. That is
for floating windows, bars and launchers. Tiled windows have only the wallpaper
below them, so they share one blurred copy of it per output, as in Hyprland and
SwayFX; `xray` makes floating windows use that too. Windows that are opaque all
over get no blur. While tiles pass over each other in an animation, the
wallpaper shows through rather than the other tile.

## ADR-19: Hooks only run programs

They cannot trigger actions directly, are never waited for, and are limited in
number and time, so that a hook causing its own event does no harm.

## Open

- Several GPUs, and whether to add wlr-screencopy for older tools.
