# laikawm

A minimal Wayland compositor in Rust with a persistent dwindle layout.

**Status: early development.** It runs as a window inside another Wayland
session, where it is tested, and on a text console, where it is new and has
run on **one laptop** so far. [STATUS.md](STATUS.md) says exactly what works.

## Try it

Needs Rust 1.95+, a C toolchain, pkg-config, Mesa (EGL/GLES, GBM), libdrm,
libinput, libseat, libudev, libdisplay-info, libxkbcommon and wayland. X11
programs also need `xwayland-satellite`. From inside a Wayland session:

```sh
cargo run -p laikawm -- --nested -- alacritty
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

[Configuration](docs/CONFIGURATION.md) · [Session](docs/SESSION.md) ·
[Architecture](docs/ARCHITECTURE.md) · [IPC](docs/IPC.md) ·
[Protocols](docs/PROTOCOLS.md) · [Testing](docs/TESTING.md) ·
[Performance optimization](docs/PERFORMANCE.md) ·
[Performance results](docs/PERFORMANCE-RESULTS.md) ·
[Decisions](docs/DECISIONS.md) · [Roadmap](docs/ROADMAP.md) ·
[Specification](PROJECT.md)

GPL-3.0-or-later, see [LICENSE](LICENSE). The `wm-ipc` crate, meant for
programs that talk to laikawm, is MIT OR Apache-2.0.
