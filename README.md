# laikawm

A tiling Wayland compositor in Rust. Windows split the space between them, and
you rearrange them with keys or by dragging.

**Status: early development.** It is one person's daily desktop, on one laptop
with Intel graphics. Expect rough edges elsewhere; see
[what is untested](docs/ROADMAP.md#not-tested-yet).

## What it does

- **Tiling** by shape, or by hand as in i3 and Sway; tab groups, floating and
  sticky windows, a scratchpad, programs that take the place of their terminal.
- **Dragging** a tile anywhere, with a preview of where it will land.
- **Workspaces** on several displays, which return after replugging. Touchpad
  swipes follow the fingers.
- **Appearance:** rounded corners, shadows, dimming, opacity, blur, animations,
  night light. All of it can be switched off, and idle means idle: nothing is
  drawn while nothing changes.
- **Configuration** in one KDL file, applied when you save it, with window rules,
  key modes and hooks.
- **Scripting** through `laikactl`: requests, changes of several windows at once,
  and a stream of events.
- **Desktop programs:** bars, launchers, wallpapers, lock screens, screenshots,
  screen sharing through the portal, X11 programs through xwayland-satellite.
- **A profiler** that says what each frame cost.

It has no bar, launcher or wallpaper of its own, no plugins, no overview, and no
minimizing. That is meant to stay so.

## Known limits

- One GPU drives all displays. NVIDIA and AMD are untested.
- No touch screens, drawing tablets, color management, HDR, or tearing.
- kanshi, wdisplays, wlroots-style taskbars, and older screenshot tools do not work
  yet: their protocols are missing. [PROTOCOLS.md](docs/PROTOCOLS.md) has the list.
- Tabs show no titles.
- While a floating window is resized from its left or top edge, its content can
  lag the border by a frame or more.
- A floating window that had to shift to fit a smaller output does not shift back
  when its own returns.
- Workspaces return to outputs by connector name, not by display.
- Blur behind a bar fills its whole rectangle, also fully transparent parts.
- Animated cursors stand still.

[The roadmap](docs/ROADMAP.md) says what comes next.

## Build

Needs Rust 1.95+, a C toolchain, pkg-config, Mesa (EGL/GLES, GBM), libdrm,
libinput, libseat, libudev, libdisplay-info, libxkbcommon and wayland. X11
programs also need `xwayland-satellite`.

```sh
cargo build --release --locked
```

## Try it in a window

From inside a Wayland session:

```sh
cargo run --release -p laikawm -- --nested -- alacritty
```

`--outputs 2` simulates two screens side by side; `laikactl nested-outputs 1`
unplugs the second, `laikactl nested-outputs 1 2` plugs it in again.

Your session is untouched: laikawm has its own Wayland and IPC sockets and
does not change the host's environment or D-Bus.

## On a text console

See [docs/SESSION.md](docs/SESSION.md). In short, with the binaries next to
`dist/laikawm-session`, or in `PATH`:

```sh
laikawm-session --try 60      # ends by itself after a minute
```

## Keys

The modifier is Alt when nested, because the host usually keeps Super;
`--mod super` changes it. These are the default bindings;
[docs/CONFIGURATION.md](docs/CONFIGURATION.md) explains how to change them.

| Key | Action |
|---|---|
| Mod+Return | Terminal (`$TERMINAL`, else alacritty) |
| Mod+Q | Close window |
| Mod+H/J/K/L or arrows | Focus left/down/up/right |
| Mod+Shift+direction | Move: reinsert beyond the neighbour |
| Mod+Ctrl+direction | Swap with the neighbour |
| Mod+B / Mod+V | Next window splits side by side / stacked |
| Mod+R, then directions | Resize mode; Escape or Return leaves |
| Mod+T, then direction | Share a tile with that neighbour, as tabs |
| Mod+T, then D / U | Detach the tab / dissolve the group |
| Mod+N / Mod+P, or click the strip | Next / previous tab |
| Mod+M / Mod+F | Maximize / fullscreen |
| Mod+Shift+Space | Toggle floating |
| Mod+Space | Focus floating or tiled windows |
| Mod+S | Sticky: keep a floating window on every workspace |
| Mod+Shift+Minus / Mod+Minus | Hide in / show from the scratchpad |
| Mod+1..0 | Workspace 1..10 |
| Mod+Shift+1..0 | Send window to workspace |
| Mod+Tab | Previously active workspace |
| Mod+Comma / Mod+Period | Focus the output to the left / right |
| ... with Shift / Ctrl | Send the window / the workspace there |
| Ctrl+Alt+F1..F12 | Switch virtual terminal (text console only) |
| Mod+Shift+R | Reload the configuration |
| Mod+Shift+E | Quit |

Mod+left drag moves a window. Over another tile, its outer parts insert
against that edge and its centre swaps; the screen edge inserts along the
whole workspace. A highlight shows the result, and Escape cancels. Switching
workspace mid-drag carries the tile along. Mod+right drag resizes.

Resize keys move the *divider*: Right always moves it right, whichever side
of it is focused.

## Scripting

Clients started by laikawm inherit `LAIKAWM_SOCKET`, so from a terminal inside:

```sh
laikactl get windows
laikactl resize right 20
laikactl subscribe          # one JSON event per line
```

## Documentation

For using it: [Configuration](docs/CONFIGURATION.md) · [Session](docs/SESSION.md) ·
[IPC](docs/IPC.md) · [Roadmap](docs/ROADMAP.md) · [Changes](CHANGELOG.md)

For working on it: [Architecture](docs/ARCHITECTURE.md) ·
[Decisions](docs/DECISIONS.md) · [Protocols](docs/PROTOCOLS.md) ·
[Testing](docs/TESTING.md)

GPL-3.0-or-later, see [LICENSE](LICENSE). The `wm-ipc` crate, meant for
programs that talk to laikawm, is MIT OR Apache-2.0.
