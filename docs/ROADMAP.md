# Roadmap

What is left, in order. Sizes: **S** is a small change, **M** a self-contained
feature, **L** touches most of the drawing code, **XL** is several L. "Ready" means
that the pinned Smithay (`907cdaa`) has what it takes.

## Not tested yet

Written, but nobody has seen it work, or only in simulation:

- pulling the cable of a display, and closing the lid with one attached
- AMD, displays wired to NVIDIA, distributions with systemd
- `draw-ahead` at 120 Hz and above, where it matters most; it works at 60 Hz
- variable refresh rate, pointer locking, power use
- sharing single windows rather than screens
- input methods, activation, idle protocols, sandboxed programs
- window rules for workspace, maximized and fullscreen
- windows that ask to be resized from an edge, or bring their own pointer image
- night light on a display's gamma tables, swallowing on hardware
- the screen shader on several displays, its power use, and whether one that is too
  slow is switched off
- whether the causes that `profile late` names are right; the clock and limits of the
  GPU are read for Intel only
- the HDR trial (`hdr.try`, over IPC only): wide colors, smooth gradients, the
  backlight meanwhile, and what a crash leaves behind. Programs cannot send HDR

What does work is covered by the suites in [TESTING.md](TESTING.md), or confirmed on
one laptop: the screen shader, suspend and the lid with locking, touchpad swipes, drag
and drop, and screen sharing in Discord, OBS and a browser. An automatic test on a second laptop
drove 144 Hz and 75 Hz side by side, without late frames while cubes drawn by Intel
and by NVIDIA were spinning. It also covered different scales, moving windows and
workspaces across, switching displays off, and an unplugging that the driver
pretended.

## Before a public alpha

| | Size | Done when |
|---|---|---|
| External displays | tests | Pulling the cable, lid closed, suspend with one attached, dragging across |
| Two GPUs | tests | A game drawn by a second GPU |
| Late frame after a pause | tests | Switching workspaces at 144 Hz beside a slower display is on time. The fastest is drawn first now, which has yet to be tried there |
| Error on quitting | S | Displays are left as they were found; restoring them failed with two attached |
| Daily use | time | Two weeks without a crash or a lost window |
| Other machines | tests | A session on AMD, and one with systemd |
| Review of security | M | Locking (also new outputs and crashes while locked), who may use capture, input and clipboard protocols, the IPC socket, files sent by clients |
| Automatic builds | S | Formatting, Clippy, unit tests, and the nested suites under a headless host |
| Package | S | A clean install, use and removal of an AUR package |
| `laikactl doctor` | S | Says which of GPU, seat, portals and helpers is missing, without personal data |

## Before 1.0: protocols

1. **fifo and commit-timing. S, ready.** Lets programs, above all games and video
   players, wait for the display properly. A window out of sight must not block
   forever: barriers are released there too. Test: a client that waits, seen and
   unseen.
2. **wlr-foreign-toplevel-management. S.** Taskbars and docks: titles, states,
   activate, close. Sits on what the ext list already tracks. Every request goes
   through a `Command`. Minimize stays ignored.
3. **wlr-output-power-management. S.** `outputs.power`, for one output at a time.
4. **wlr-output-management. M.** kanshi, wdisplays, wlr-randr. A change applies as
   a whole or not at all, and a stale serial is refused. To decide: what a tool
   sets lasts until the configuration's `output` blocks change, as with other
   things set by hand. Test: wlr-randr nested, kanshi on hardware.
5. **wlr-screencopy. M.** Older screenshot and recording tools. Shares the drawing
   of `capture.rs`, and its rules: trusted clients only, nothing while locked.
   Last, as current tools and the portal already work without it.

## Before 1.0: gaming

After fifo and commit-timing, and mostly tests at first:

1. **What is there already:** Steam, a Proton and a native game. Pointer locking,
   fullscreen, a crash while the pointer is locked, direct scanout, explicit sync.
   The profiler history tells of the last two.
2. **VRR. S.** Written, never seen working. To add: only for
   fullscreen windows, as desktops flicker with it.
3. **Fullscreen across several outputs. M.**
4. **Tearing. M, not ready.** Smithay cannot flip without waiting, so its DRM
   backend must change first: here as a patch, or upstream. Off by default, fullscreen only, and only with direct scanout, so not with
   the screen shader.

## Before 1.0: hardware

1. **Touch screens. M, seat support ready.** Touch goes to the output it belongs
   to, rotated along with it; three fingers do as on a touchpad. The hosts of the
   nested tests have no touch device to simulate, so the logic must be testable
   without one.
2. **Drawing tablets. M, protocol ready.** Pens with pressure and tilt, mapped to
   one output; buttons of the pad go to the program. Test: Krita.
3. **Several GPUs. L, ready but far-reaching.** Everything we draw is written for
   `GlesRenderer`, not for `MultiRenderer`: windows, blur, captures.
   Try first: draw all on one GPU, and copy finished frames to displays on others.
   That leaves the drawing code alone, and is what laptops with an external
   display on their second GPU need.

## Before 1.0: color

**XL.** The most uncertain part, so it starts with a trial:

1. **Trial:** one ICC profile for one output, applied at the end of the frame:
   the scene goes to a texture, then through a
   conversion. Measure its cost. Goes on only if a 4K display holds 60 Hz.
2. **Profiles per output**, converted by an established library. Without one,
   nothing is drawn differently or slower.
3. **What programs declare**, for SDR, by color-management. Blending, blur and
   captures must agree about it.
4. **HDR** comes after 1.0. A trial switches one display for some seconds. Next is
   color-management for programs that send HDR, then tone mapping, screenshots, and
   SDR beside HDR displays.

## Not now

Titles on tabs, a window switcher, accessibility.

## Upkeep

Smithay is pinned (ADR-1). Look at its changes about once a month and before each
release, on a branch of its own, with all suites and a day of use before it lands.

## Needed to test

An AMD machine; displays on two GPUs at once, or on NVIDIA; a touch screen; a
drawing tablet; a colorimeter, or a display with a known profile. Reports from such
machines are welcome.
