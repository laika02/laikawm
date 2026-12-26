# laikawm

A minimal Wayland compositor in Rust with a persistent dwindle layout.

**Status: early development.** It runs as a window inside another Wayland
session and tiles real clients. It cannot yet drive a display itself, so it is
not usable as a desktop. [STATUS.md](STATUS.md) says exactly what works.

## Try it

Needs Rust 1.95+, a C toolchain, pkg-config, Mesa (EGL/GLES), libdrm,
libxkbcommon and wayland. From inside a Wayland session:

```sh
cargo run -p laikawm -- --nested -- alacritty
```

Your session is untouched: laikawm has its own Wayland and IPC sockets and
does not change the host's environment or D-Bus.

## Keys

The modifier is Alt when nested, because the host usually keeps Super;
`--mod super` changes it. Bindings are fixed until configuration arrives (M3).

| Key | Action |
|---|---|
| Mod+Return | Terminal (`$TERMINAL`, else alacritty) |
| Mod+Q | Close window |
| Mod+H/J/K/L or arrows | Focus left/down/up/right |
| Mod+Shift+direction | Move: reinsert beyond the neighbour |
| Mod+Ctrl+direction | Swap with the neighbour |
| Mod+B / Mod+V | Next window splits side by side / stacked |
| Mod+R, then directions | Resize mode; Escape or Return leaves |
| Mod+1..0 | Workspace 1..10 |
| Mod+Shift+1..0 | Send window to workspace |
| Mod+Shift+E | Quit |

Resize keys move the *divider*: Right always moves it right, whichever side
of it is focused.

## Scripting

Clients started by laikawm inherit `LAIKAWM_SOCKET`, so from a terminal inside:

```sh
laikactl get windows
laikactl resize right 20
```

## Documentation

[Architecture](docs/ARCHITECTURE.md) · [IPC](docs/IPC.md) ·
[Protocols](docs/PROTOCOLS.md) · [Testing](docs/TESTING.md) ·
[Decisions](docs/DECISIONS.md) · [Roadmap](docs/ROADMAP.md) ·
[Specification](PROJECT.md)

No license has been chosen yet.
