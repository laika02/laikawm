# Configuration

laikawm reads `$XDG_CONFIG_HOME/laikawm/config.kdl`, normally
`~/.config/laikawm/config.kdl`, or the file given with `--config`. The format
is [KDL 2](https://kdl.dev): booleans are `#true` and `#false`.

```sh
mkdir -p ~/.config/laikawm
laikactl config default > ~/.config/laikawm/config.kdl   # overwrites!
laikactl config validate                                 # works without laikawm
```

[`config/default.kdl`](../config/default.kdl) is the built-in configuration
and lists every general setting with its default. Without a file, it applies.
Settings a file leaves out keep those defaults, but **bindings are not
merged**: once a file exists, only its own `binds` and `mode` blocks count.

## Reloading

Saving any of the files applies it. `laikactl reload` and the `reload-config`
action do the same. A file with a mistake is not applied at all: the previous
configuration stays, and the position of the mistake is logged and shown in
`state.get` under `config.error`. If the file is already broken when laikawm
starts, the built-in configuration is used.

`spawn-at-startup` runs only at startup.

## Themes from other programs

Let the program write a file of its own and include it last, so that it wins:

```kdl
include "theme.kdl" optional=#true
```

```kdl
appearance {
    background "#101418"
    border { focused "#89aabb"; unfocused "#353c46"; urgent "#e0af68"; }
    tabs { active "#89aabb"; inactive "#353c46"; }
}
```

Write it under another name in the same directory and rename it into place;
otherwise a half-written file may be read. Changes show about 0.1 s later. A
file with a mistake leaves the old colors; `laikactl config validate` finds it.

## Settings

| Block | Settings |
|---|---|
| `layout` | `mode` (`"dwindle"` or `"manual"`: rows and columns that only turn where `split` says so), `gap-inner`, `gap-outer` (0-500), `split-ratio` (0.1-0.9, for new splits) |
| `appearance` | `background`; `border { width; focused; unfocused; urgent; }`; `tabs { height; active; inactive; }`; `corner-radius`; `dim-inactive` (0-1); `shadow { radius; focused; unfocused; }` |
| `focus` | `follows-mouse`; `cross-outputs`: directional focus continues on the next output |
| `input` | `mod` (`"super"` or `"alt"`); `keyboard { layout; variant; options; repeat-delay; repeat-rate; }`; `touchpad` and `mouse`: `natural-scroll`, `middle-emulation`, `left-handed`, `accel-speed`, `accel-profile`; `touchpad` also `tap`, `tap-drag`, `disable-while-typing` |
| `output "NAME"` | `mode "1920x1080@60"`, `scale`, `position X Y`, `rotation` (0, 90, 180, 270), `vrr`, `enabled`. The name is the connector or `"make model serial"` |
| `cursor` | `theme`, `size` |
| `environment` | `NAME "value"`, for programs laikawm starts |
| `gestures` | `swipe-left fingers=3 { ... }`, also `-right`, `-up`, `-down` |

`output`, `touchpad`, `mouse` and swipes have no effect when nested.

Colors are `"#rrggbb"` or `"#rrggbbaa"`. In nested sessions `Mod` is Alt
whatever `mod` says, unless `--mod` is given.

At the top level there are also:

- `include "theme.kdl" optional=#true`: like the next, but the file may be
  missing. It counts as soon as it appears.
- `include "file.kdl"`: relative to the including file; `~/` works. Read in
  place, so later settings win. The same key bound twice is an error.
- `spawn-at-startup "program" "argument"`: no shell is involved.
- `spawn-sh-at-startup "command line"`: run by `sh`.
- `xwayland #false`: do not offer X11.
- `lid-close { ... }` and `lid-open { ... }`: actions, as in a binding.

## Bindings

```kdl
binds {
    Mod+T { exec "alacritty"; }
    Mod+X { workspace 7; exec "firefox"; }   // several actions, in order
}
mode "resize" {
    Right repeat=#true { resize "right" 20; }
    Escape { exit-mode; }
}
```

Modifiers are `Mod`, `Shift`, `Ctrl`, `Alt` and `Super`. The key is the xkb
name of what the key produces *without* Shift: `Shift+1`, not `exclam`. On
layouts without Latin letters, the Latin letter of the key counts. In a mode,
unbound keys do nothing, and `Mod` may still be held from entering it.
`repeat=#true` repeats while held; `when-locked=#true` also works while the
session is locked.

| Action | Argument |
|---|---|
| `focus`, `move`, `swap` | `"left"`, `"right"`, `"up"`, `"down"` |
| `resize` | direction and pixels |
| `split` | `"horizontal"`, `"vertical"`, `"toggle"`, `"none"`; how the focused tile is split by new windows, until changed |
| `workspace`, `move-to-workspace` | number |
| `join-tabs` | `"left"`, `"right"`, `"up"`, `"down"` |
| `detach-tab`, `ungroup-tabs`, `next-tab`, `previous-tab` | |
| `workspace-back-and-forth`, `workspace-next`, `workspace-previous` | |
| `float` | `#true` or `#false` |
| `power-outputs` | `"on"` or `"off"` |
| `focus-output`, `move-to-output`, `move-workspace-to-output`, `swap-outputs` | `"left"`, `"right"`, `"up"`, `"down"` |
| `float-toggle`, `focus-layer-toggle`, `sticky-toggle` | |
| `maximize-toggle`, `fullscreen-toggle` | |
| `scratchpad-toggle`, `move-to-scratchpad` | |
| `window-close` | |
| `exec` | program and arguments |
| `exec-sh` | a command line for `sh` |
| `enter-mode`, `exit-mode` | mode name; none |
| `reload-config`, `quit` | |

## Window rules

```kdl
window-rule {
    match app-id="^org\\.example\\.Mixer$"
    match title="^Volume"
    floating #true
    size 900 650
}
```

A rule applies if any `match` does; within one `match`, `app-id` and `title`
must both fit. Patterns are regular expressions and match anywhere unless
anchored. If several rules apply, later ones win setting by setting.

Settings: `floating`, `size` (content, floating windows only), `workspace`,
`maximized`, `fullscreen`, `sticky`, `border` (width), `opacity` (0-1), `dim`
(`#false` exempts from `dim-inactive`). Rules apply when a window opens; later
title changes have no effect. Changed `border`, `opacity` and `dim` rules also
reach open windows when the configuration is reloaded. `laikactl get windows` shows app ids and titles.
