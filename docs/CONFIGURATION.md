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
| `appearance` | `background`; `border { width; focused; unfocused; urgent; }`; `tabs { height; active; inactive; }`; `corner-radius`; `dim-inactive` (0-1); `shadow { radius; focused; unfocused; }`; `blur`, see below |
| `animations` | See below |
| `night-light` | `temperature` (1000-10000 K), `from "20:30"` and `to "07:00"` for a schedule |
| `screen-shader` | `enabled`, `file`, `fps` (0-240), `pointer` (`"shader"` or `"plane"`), `values`; see below |
| `focus` | `follows-mouse`; `cross-outputs`: directional focus continues on the next output |
| `workspaces` | `fresh-at-end`: where `workspace-next` and `workspace-previous` would wrap around, they first stop at a new workspace, numbered above all others. From one without windows, not counting sticky ones, they wrap. Off by default |
| `input` | `mod` (`"super"` or `"alt"`); `keyboard { layout; variant; options; repeat-delay; repeat-rate; }`; `touchpad` and `mouse`: `natural-scroll`, `middle-emulation`, `left-handed`, `accel-speed`, `accel-profile`; `touchpad` also `tap`, `tap-drag`, `disable-while-typing` |
| `output "NAME"` | `mode "1920x1080@60"`, `scale`, `position X Y`, `rotation` (0, 90, 180, 270), `vrr`, `enabled`. The name is the connector or `"make model serial"` |
| `cursor` | `theme`, `size` |
| `environment` | `NAME "value"`, for programs laikawm starts |
| `gestures` | `swipe-left fingers=3 { ... }`, also `-right`, `-up`, `-down`; the last two take `follow=#true`; `workspace-distance` (100-2000) and `speed-limit` (1-50, or 0 for none), see below |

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
- `profiler on`: see above.
- `xwayland #false`: do not offer X11.
- `draw-ahead #true`: when the GPU needs longer than a refresh for a frame, begin the
  next before that one is on the screen. This keeps the GPU busy, so that it draws all
  the frames it can and has reason to raise its clock. What is shown is up to a frame
  older then. As long as the GPU is fast enough, nothing changes. Off by default.
- `lid-close { ... }` and `lid-open { ... }`: actions, as in a binding.

## Blur

```kdl
appearance { blur { enabled #true; radius 3; passes 2; }; }
```

Blurs what is below a window where it is translucent, by its own drawing or an
`opacity` rule. Tiled windows show the wallpaper, which is blurred only once.
Floating windows show whatever is below, blurred again whenever that changes.
With `xray` they show only the wallpaper too: cheaper with, say, a video
below, but other windows underneath are not seen. Each of `passes` (1-6) doubles the reach, `radius` (0.5-20)
fine-tunes it; `brightness`, `contrast` and `saturation` (0-2) adjust the
result.

Bars, launchers and notifications get blur only by rule:

```kdl
layer-rule {
    match namespace="^waybar$"
    blur #true
    corner-radius 8   // if it draws round corners itself
}
```

Blur fills the surface's whole rectangle, also where it is fully transparent.
Namespaces are patterns like those of window rules, several `match` lines are
alternatives, and later rules win. waybar uses `waybar`, wofi `wofi`, mako
`notifications`; for others, look for `get_layer_surface` in the output of
`WAYLAND_DEBUG=1 PROGRAM`. This needs `blur` to be `enabled`.

### Materials

Experimental: what shaders may use can still change. A material is a shader that
draws the blurred background of a window, instead of just showing it. `frosted`
and `glass` are built in, and rules say what is made of them:

```kdl
appearance { corner-radius 18; blur { enabled #true; radius 2; passes 1; }; }

window-rule { match app-id="^Alacritty$"; material "glass"; }
layer-rule { match namespace="^launcher$"; material "frosted"; corner-radius 12; }

material "glass" { values { bend 0.6; tint -0.1; }; }   // optional
```

It shows where the window is translucent, so the program must be, or have an
`opacity` rule, which also makes its text fainter. How blurred the background is
follows from `blur` for all of them: `glass` is best with one pass, `frosted` with
two or three. `material "none"` in a later rule goes back to the plain blur. A
`layer-rule` with a material needs no `blur #true`.

To make your own, name a `file`:

```kdl
material "water" { file "water.frag"; fps 30; values { waves 3.0; }; }
```

```glsl
const float WAVES = 2.0;      // `values` can change such lines
uniform float time;           // seconds; leave it out if nothing moves

vec3 material(vec2 p) {
    float wave = sin(p.y / (20.0 * scale) + time * WAVES);
    return behind(p + vec2(wave * 4.0 * scale, 0.0));
}
```

That function is all there is to write, in GLSL ES 1.00. `p` is the place in the
window, in pixels from its upper left corner; the color returned is drawn there.
It can use

- `behind(p)`: what is behind the window, blurred. Beyond the window's edge it
  may just repeat the edge.
- `window`, `radius`, `scale`: its size, its corner radius, both in pixels, and
  how many of them are one at scale 1
- `edge(p, radius)`: how far inside the edge a place is
- `outward(p, radius)`: the direction to the nearest edge, of length 1
- `grain(p)`: noise from 0 to 1
- `uniform float focused;`, if it says so itself: 1 for the active window

laikawm cuts the corners round and fades it. Shaders with `time` are redrawn `fps`
times a second (30), but only while such a window is shown. Changes to the file
apply at once. If it does not compile, there is the plain blur, `laikactl get`
says why under `materials`, and the log says where.

A shader that is far too slow is not switched off by itself, unlike a screen
shader. Remove the rule from another console if it comes to that.

## Animations

```kdl
animations {
    enabled #true
    window-open { duration-ms 150; curve 0.2 0.8 0.2 1.0; }
}
```

The others are `window-close`, `window-move`, `window-resize` and
`workspace-switch`. For resizing with held keys, a `"linear"` curve that takes
as long as one repetition (1000 / `repeat-rate` ms) is the smoothest. `curve` takes `"linear"`, `"ease"`, `"ease-in"`,
`"ease-out"`, `"ease-in-out"` or the numbers of a CSS `cubic-bezier()`. A
duration of 0 turns one off.

Instead of both, `spring 0.8 800` takes a damping (0.2-1; 1 does not swing) and
a stiffness (50-5000; more is faster), and lasts until it is at rest. For
`workspace-switch`, a spring goes on at the speed that the workspaces have: that of the fingers letting go, or of a switch that was
still under way.

Only the picture is animated: focus, clicks and IPC go by the final places at
once. When a window changes size its contents are not stretched; the edge moves over them. Dragging is never animated.

## Swipes

With animations on, a left or right swipe whose only action changes the
workspace (`workspace-next`, `workspace-previous`, `workspace`,
`workspace-back-and-forth`) moves it in along with the fingers. Letting go after a
third of the way, or with a flick, switches; otherwise it slides back.
`workspace-distance` is how far fingers go for all of the way, 350 by default;
with more, workspaces move less for the same movement. `speed-limit` is how
many workspaces may go by in a second at most, both under the fingers and, with a
`spring`, after they let go; there is none by default. Going back by some
millimetres at the end calls a swipe off; the small bounce of fingers lifted in a
hurry does not. The
next workspace always comes from the right and the previous one from the left:
bind `workspace-next` to `swipe-left` for a picture that goes with the fingers,
or to `swipe-right` for one that goes against them. All other swipes act once, at the end.

With `follow=#true`, a swipe up or down also reports how far it is while the
fingers move, for a program that listens to do something with, such as a menu
that comes along:

```kdl
gestures {
    swipe-down fingers=3 follow=#true { exec "qs" "ipc" "call" "launcher" "swipe"; }
}
```

laikawm itself shows nothing. The action still runs at the end, and by the same
measure as for workspaces: after a third of the way, or with a flick. Without
`follow`, 50 units of the touchpad are enough. A swipe that turns around past
its start becomes one the other way, if that is followed too. What is reported
is in [IPC.md](IPC.md).

## Night light

The `night-light` action, `laikactl night-light` or the schedule switch it.
What is set by hand lasts until the schedule next changes. Programs such as
gammastep work too and have precedence on the outputs they control. Quitting
or switching to another console takes the tint off. Nested sessions keep track of it but show no difference.

## Screen shader

```kdl
screen-shader {
    enabled #true
    values { lines 0.5; glow 0; }
}
binds { Mod+Shift+T { screen-shader "toggle"; }; }
```

Shows everything through a fragment shader. The built-in one looks like an old
tube; its `values` are `lines`, `apart`, `drift`, `curve`, `mask`, `glow`, `band`
and `round`, explained in [crt.frag](../config/shaders/crt.frag). What is switched
by the action or `laikactl screen-shader` lasts until `enabled` is changed.

`file "my.frag"` is another shader, next to the configuration file, and applied
again whenever it is saved. It is GLSL ES 1.00 with these inputs; `values` replace
constants declared as `const float NAME = 1.0;`, in capitals or not:

| Input | |
|---|---|
| `uniform sampler2D tex`, `varying vec2 v_coords` | The picture, and the place in it; the top left is 0, 0 |
| `uniform vec2 size`, `uniform float scale` | Of the output, in pixels |
| `uniform float time` | In seconds. With it, the screen is drawn `fps` times a second, even if nothing else changes, which takes power. With `fps 0` it stays 0 |

A line `//_DEFINES_` after `#version 100` is needed. Any change draws the whole
output again, and direct scanout is not possible. The pointer goes through the
shader too, unless `pointer "plane"` leaves it to the display: good for shaders
that move nothing, but with a curved picture it is beside what it points at.

Screenshots, recordings and the lock screen are without the shader. A shader that
does not compile is refused and the last one stays; `laikactl get` says why under
`screen_shader`. One that takes over 100 ms for each of five frames is switched
off. If a session ends badly within the first 60 frames of a shader, the next one
starts without it. Neither can help if the GPU itself hangs.

## Profiler

`profiler on` (or `off`, the default) shows a panel in the lower right corner
of each screen, about the last 240 frames. `profiler counters` collects the
same timings and per-output/capture counters for `laikactl profile` without
drawing the panel overlay (avoiding extra rendering and direct-scanout
interference):

- The large number is how long a frame took to make, CPU and GPU time together,
  on average over the last second in which something was drawn. After it is the
  time between two refreshes. The two times partly overlap, so a frame can still
  be on time when their sum is longer.
- **CPU**, **GPU**: time per frame, average and longest. **Blur** is the part
  of the GPU time spent on live blur, without the shared blur of the wallpaper.
  Times longer than a refresh are red.
- **late**: native frames that were on the screen more than 1.5 refresh
  intervals after they were begun. Nested sessions do not measure this and use one
  panel for all their outputs.
- The graph shows the CPU and GPU time of the last 120 frames. The dashed line
  is the time between two refreshes; frames above it or late are red.

The `profiler` action, such as `Mod+Shift+P { profiler "toggle"; }`, and
`laikactl profiler toggle` show and hide the panel. With `profiler on` or
`counters`, measuring goes on while it is hidden.

`laikactl profile` also reports p50, p95 and p99 timings, `prepare_ms`, the
part of the CPU time spent before drawing, and `fps`, the frames in that second:
nothing is drawn while nothing changes, so a low number is normal. The panel changes at most twice
a second and only when something else is drawn too. It costs a little itself,
and is visible in screenshots. GPU times need `GL_EXT_disjoint_timer_query`.

`laikactl profile history` and `profile follow` print every frame by itself,
with the programs that caused it, and what happened in between; see
[IPC.md](IPC.md#profiler).

## Hooks

```kdl
hook event="output-connected" { exec "my-monitor-script"; }
hook event="window-opened" app-id="^mpv$" { exec-sh "makoctl mode -a quiet"; }
```

The program gets one line of JSON on standard input, with `event` and:

| Event | Also has |
|---|---|
| `window-opened`, `window-closed`, `window-focused` | `window`, as in `state.get` |
| `workspace-switched` | `workspace`, `previous`: numbers |
| `output-connected`, `output-disconnected` | `output` |
| `mode-changed`, `config-changed` | `mode`, `config` |
| `locked`, `unlocked` | |

`LAIKAWM_EVENT` holds the event's name. `app-id` limits window events to
matching windows. Outputs present at startup cause no event. While locked,
only `locked` runs; the rest follows after unlocking. Hooks are stopped after
30 seconds. At most 16 run at once and 60 start within 3 seconds; more are
skipped with a warning, which usually means a hook causes its own event.

## Default keys

The modifier is Alt when nested, because the host usually keeps Super;
`--mod super` changes it.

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
| Mod+Escape | Take the shortcuts back from a virtual machine, or return them |
| Mod+Shift+E | Quit |

Mod+left drag moves a window. Over another tile, its outer parts insert
against that edge and its centre swaps; the screen edge inserts along the
whole workspace. A highlight shows the result, and Escape cancels. Switching
workspace mid-drag carries the tile along. Mod+right drag resizes.

Resize keys move the *divider*: Right always moves it right, whichever side
of it is focused.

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

Virtual machines and remote desktops may ask for all keys, as QEMU does once it has
grabbed the keyboard. While such a window has the focus, no binding works except the
one with `shortcuts-inhibit-toggle`, and Mod with the mouse is the window's, too.
Have one bound: bindings are not merged with the default ones.

| Action | Argument |
|---|---|
| `focus`, `move`, `swap` | `"left"`, `"right"`, `"up"`, `"down"`. In the `manual` layout, `move` follows Sway |
| `resize` | direction and pixels |
| `split` | `"horizontal"`, `"vertical"`, `"toggle"`, `"none"`; how the focused tile is split by new windows, until changed |
| `workspace`, `move-to-workspace` | number |
| `join-tabs` | `"left"`, `"right"`, `"up"`, `"down"` |
| `detach-tab`, `ungroup-tabs`, `next-tab`, `previous-tab` | |
| `workspace-back-and-forth`, `workspace-next`, `workspace-previous` | |
| `float` | `#true` or `#false` |
| `power-outputs` | `"on"` or `"off"` |
| `night-light` | `"on"`, `"off"`, `"auto"` (by schedule), `"toggle"` |
| `screen-shader` | `"on"`, `"off"`, `"toggle"` |
| `profiler` | `"on"`, `"off"`, `"toggle"`: shows or hides its panel |
| `focus-output`, `move-to-output`, `move-workspace-to-output`, `swap-outputs` | `"left"`, `"right"`, `"up"`, `"down"` |
| `float-toggle`, `focus-layer-toggle`, `sticky-toggle` | |
| `maximize-toggle`, `fullscreen-toggle` | |
| `scratchpad-toggle`, `move-to-scratchpad` | |
| `window-close` | |
| `exec` | program and arguments |
| `exec-sh` | a command line for `sh` |
| `enter-mode`, `exit-mode` | mode name; none |
| `reload-config` | |
| `shortcuts-inhibit-toggle` | Takes the shortcuts back from a window that asked for them, or gives them to it again |
| `quit` | `confirm=#true` asks on screen first: Enter quits, any other key or a click cancels |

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
`maximized`, `fullscreen`, `sticky`, `border` (width),
`floating-border` (the same, only while it floats), `keep-centered` (`#true`: a
floating window that changes its own size does so around its centre, not from the
top left corner, and stays inside the usable area if it was), `opacity` (0-1), `dim`
(`#false` exempts from `dim-inactive`), `blur` (`#false`: none behind it), `material` (see [Materials](#materials)),
`swallow` (see below). Rules apply when a window opens; later
title changes have no effect. Changed `border`, `floating-border`, `keep-centered`, `opacity`, `dim`, `blur` and `material` rules also
reach open windows when the configuration is reloaded. `laikactl get windows` shows app ids and titles.

### Swallowing

```kdl
window-rule { match app-id="^Alacritty$"; swallow #true; }
window-rule { match app-id="^org\\.example\\.Viewer$"; swallow #false; }
```

`swallow #true` marks terminals: a program started from one takes its exact
place, be that a tile, a tab or a floating window. The terminal is hidden
until the program closes, and then returns to wherever the program was. With
`#false`, a program always opens beside its terminal.

What counts is that the program's process descends from the terminal's, not
its name or title. So these open normally: detached programs, dialogs and
floating windows, windows with a `workspace` rule, X11 programs (they all
belong to xwayland-satellite), a second window of the same program, and
anything from a terminal whose process has several windows, as with
`alacritty msg create-window` or `foot --server`.
