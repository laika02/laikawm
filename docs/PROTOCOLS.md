# Protocols

"Exercised" means a real client used it in `tests/nested_*.py`.

| Protocol | State |
|---|---|
| wl_compositor v6, wl_subcompositor, wl_shm | Advertised; compositor exercised |
| wl_seat (keyboard, pointer) | Exercised; no touch |
| wl_output, xdg-output | Advertised; one output |
| xdg-shell | Exercised: toplevels, popups with grabs, client move, maximize, fullscreen. Client-requested resize untested; minimize ignored on purpose |
| xdg-decoration | Always server-side; the only decoration is a border |
| wlr-layer-shell | Exercised with `tests/bar.py`, awww, a launcher with exclusive keyboard access and a background-layer popup |
| linux-dmabuf (v4 feedback when a render node is found) | Advertised; not separately verified |
| fractional-scale, viewporter | Exercised at scale 1.5 and 2 |
| cursor-shape | Advertised; shapes shown by the host cursor |
| wl_data_device | Clipboard exercised; drag and drop works, checked by hand |
| primary-selection | Exercised with wl-clipboard |
| wlr- and ext-data-control | Advertised; one of them exercised with wl-clipboard |
| ext-session-lock | Exercised with a gtk-session-lock client, including its crash, and gtklock |
| ext-image-copy-capture | Output capture into SHM and linear DMA-BUFs exercised with grim and persistent recorders, SHM also across lock transitions. Window capture untested in the nested suite; sharing a screen in Discord, OBS and a browser works, checked by hand |
| ext-workspace | Exercised with `tests/bar.py`, and earlier waybar |
| virtual-keyboard | Exercised |
| X11 | Exercised through xwayland-satellite |
| ext-foreign-toplevel-list, xdg-activation, ext-idle-notify, idle-inhibit | Advertised; untested |
| keyboard-shortcuts-inhibit | Exercised, and tried with QEMU |
| pointer-constraints, relative-pointer, pointer-gestures | Advertised; need the native backend, untested |
| input-method, text-input, security-context | Advertised; untested |
| presentation-time, single-pixel-buffer, alpha-modifier, content-type | Advertised; not separately verified |
| wlr-gamma-control | Exercised with gammastep, without real gamma tables |
| linux-drm-syncobj | Native backend only; untested |

Presentation feedback and the [profiler](IPC.md#profiler) use the display's own
time of each flip when it gives one on the monotonic clock.

## Smithay coverage at the pinned revision

Available but unused: background-effect, fifo, commit-timing, tablet, touch (in
the seat), several GPUs (`renderer/multigpu`).

**Missing, needs our own glue:** wlr-output-management,
wlr-output-power-management, wlr-screencopy, wlr-foreign-toplevel-management,
tearing-control, color-management. The protocol crates have generated code for
all of them. Found by searching `src/wayland`; recheck on upgrade.

**Missing in the DRM backend:** page flips that do not wait for the display
(`PAGE_FLIP_ASYNC`), and any color property of an output.
