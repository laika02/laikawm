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

## Settings

| Block | Settings |
|---|---|
| `layout` | `gap-inner`, `gap-outer` (0-500), `split-ratio` (0.1-0.9, for new splits) |
| `appearance` | `background`; `border { width; focused; unfocused; }`; `tabs { height; active; inactive; }` |
| `focus` | `follows-mouse`; `cross-outputs`: directional focus continues on the next output |
| `input` | `mod` (`"super"` or `"alt"`); `keyboard { layout; variant; options; repeat-delay; repeat-rate; }` |

Colors are `"#rrggbb"` or `"#rrggbbaa"`. In nested sessions `Mod` is Alt
whatever `mod` says, unless `--mod` is given.

At the top level there are also:

- `include "file.kdl"`: relative to the including file; `~/` works. Read in
  place, so later settings win. The same key bound twice is an error.
- `spawn-at-startup "program" "argument"`: no shell is involved.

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

| Action | Argument |
|---|---|
| `focus`, `move`, `swap` | `"left"`, `"right"`, `"up"`, `"down"` |
| `resize` | direction and pixels |
| `split` | `"horizontal"`, `"vertical"`, `"none"` |
| `workspace`, `move-to-workspace` | number |
| `join-tabs` | `"left"`, `"right"`, `"up"`, `"down"` |
| `detach-tab`, `ungroup-tabs`, `next-tab`, `previous-tab` | |
| `workspace-back-and-forth` | |
| `focus-output`, `move-to-output`, `move-workspace-to-output`, `swap-outputs` | `"left"`, `"right"`, `"up"`, `"down"` |
| `float-toggle`, `focus-layer-toggle`, `sticky-toggle` | |
| `maximize-toggle`, `fullscreen-toggle` | |
| `scratchpad-toggle`, `move-to-scratchpad` | |
| `window-close` | |
| `exec` | program and arguments |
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
`maximized`, `fullscreen`. Rules apply when a window opens; later title
changes have no effect. `laikactl get windows` shows app ids and titles.
