# Running as a session

**New, and run on two laptops so far.** Keep another way in, such as SSH, for the
first start.

## Starting

Log in on a free text console, say Ctrl+Alt+F2, and run

```sh
laikawm-session --try 60
```

`--try 60` ends it after a minute whatever happens, even if it hangs. Leave it
out once things work. The script starts a session bus if there is none, uses
the `laikawm` beside it or in `PATH`, and passes other arguments on. laikawm
refuses to start this way inside a running graphical session.

A session on another virtual terminal keeps running; Ctrl+Alt+F-keys switch.
Both share `XDG_RUNTIME_DIR`, so services that exist once per user, such as
PipeWire, should be started with a guard: `pgrep -x pipewire || pipewire`.

`dist/laikawm.desktop` is an entry for display managers
(`/usr/share/wayland-sessions`), and `dist/laikawm-portals.conf` tells
xdg-desktop-portal what to use for screen sharing. `install.sh` installs both.

## If something goes wrong

- The log is `~/.local/state/laikawm/laikawm.log`; the previous one ends in
  `.old`. `RUST_LOG=debug laikawm-session` says more.
- Black screen, but alive: Ctrl+Alt+F-key to another console, then
  `pkill laikawm`.
- No reaction at all: `pkill laikawm` over SSH, then `pkill -9 laikawm`.
- "cannot take over the seat": no elogind, systemd-logind or seatd session.
- Wrong GPU: set `LAIKAWM_DRM_DEVICE=/dev/dri/card1`. One GPU is used.

## Screen lock

Any ext-session-lock program works, such as gtklock. If it crashes, the
session stays locked and blank. From another console, start a new one:
`WAYLAND_DISPLAY=wayland-1 gtklock`, with the right number.
