# laikawm

A tiling Wayland compositor in Rust, built on [Smithay](https://github.com/Smithay/smithay).

**Early development.** It is one person's daily desktop, on one laptop with Intel
graphics, and was tried on a second. [Much is untested elsewhere](docs/ROADMAP.md#not-tested-yet).

![Tiled terminals over a night sky, with a floating picture on top](docs/screenshot.webp)

The bar and the wallpaper are programs of their own, not part of laikawm.

## What is different

**Tiles go where you drop them.** Drag one over another and a preview shows the
result: the outer parts insert beside it, the centre swaps, the edge of the screen
spans the workspace. Switch workspace while dragging and the tile comes along.

**Resizing moves the divider, not "the window".** Right always moves it right,
whichever side of it has the focus. Two keys at once resize diagonally.

**Swipes your bar can follow.** Workspaces stick to your fingers, and other swipes
can report their progress as events, so that a menu in Quickshell, or any other
program, opens under your fingers, too.

**Programs take the place of their terminal.** Open a video from a shell and it gets
the exact tile, tab or floating spot; the terminal returns when it closes. One rule
names your terminal. What it starts is found by its process, so there is no list of
programs to keep.

**It shows what was behind a late frame.** With `profiler on`, `laikactl profile
follow` prints every frame: CPU and GPU time, when it reached the screen, which
programs asked for it, and what happened in between. There is an overlay, too.

```sh
laikactl profile follow 20 | jq -c 'select(.late)'
```

**Scripts change the layout in one step.** A batch happens completely or not at all,
and on request only if the layout is still the one you looked at. Key bindings and scripts go
through the same commands, so whatever a key does to a window, a script can do.

```sh
laikactl batch 'focus-window 3' 'resize right 100' 'swap left'
```

**A mistake in the configuration changes nothing.** Files apply when saved; one with
an error is refused as a whole, and the session goes on with the last good one.

There is no bar, launcher or wallpaper inside, no plugins and no overview, and that
is meant to stay so. An empty screen and Super+Enter is all you get.

## Known limits

- One GPU drives all displays. AMD, and displays wired to NVIDIA, are untested.
  Programs drawn by NVIDIA and shown by Intel work.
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

## Install

On Arch Linux and distributions based on it, as yourself:

```sh
./install.sh --check    # what is missing; changes nothing
./install.sh            # builds, shows what goes where, and asks
```

The installer includes Alacritty and DejaVu fonts so Super+Enter can open a
terminal on a fresh system. Set `TERMINAL` in your session environment to use a
different terminal with the default binding.

`--uninstall` takes it off again. Elsewhere, install Rust 1.95+, a C compiler,
pkg-config, Mesa (EGL/GLES, GBM), libdrm, libinput, libseat, libudev,
libdisplay-info, libxkbcommon and wayland, then `cargo build --release --locked`.
`dist/` has the files for login managers and portals.

X11 programs need `xwayland-satellite`.

## Try it

In a window, from another Wayland session, which it leaves alone:

```sh
cargo run --release -p laikawm -- --nested -- alacritty
```

The modifier is Alt there, not Super. On a text console, for one minute:

```sh
laikawm-session --try 60
```

[Default keys](docs/CONFIGURATION.md#default-keys) · [More about sessions](docs/SESSION.md)

## Documentation

For using it: [Configuration](docs/CONFIGURATION.md) · [Session](docs/SESSION.md) ·
[IPC](docs/IPC.md) · [Roadmap](docs/ROADMAP.md) · [Changes](CHANGELOG.md)

For working on it: [Architecture](docs/ARCHITECTURE.md) ·
[Decisions](docs/DECISIONS.md) · [Protocols](docs/PROTOCOLS.md) ·
[Testing](docs/TESTING.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md)

GPL-3.0-or-later, see [LICENSE](LICENSE). The `wm-ipc` crate, meant for
programs that talk to laikawm, is MIT OR Apache-2.0.
