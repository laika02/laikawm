# Protocols

"Exercised" means a real client used it in `tests/nested_*.py`.

| Protocol | State |
|---|---|
| wl_compositor v6, wl_subcompositor, wl_shm | Advertised; compositor exercised |
| wl_seat (keyboard, pointer) | Exercised; no touch |
| wl_output, xdg-output | Advertised; one output |
| xdg-shell | Exercised: toplevels, popups with grabs, client move, maximize, fullscreen. Client-requested resize untested; minimize ignored on purpose |
| xdg-decoration | Always server-side; the only decoration is a border |
| wlr-layer-shell | Exercised with waybar, awww, a launcher with exclusive keyboard access and a background-layer popup |
| linux-dmabuf (v4 feedback when a render node is found) | Advertised; not separately verified |
| fractional-scale, viewporter | Exercised at scale 1.5 and 2 |
| cursor-shape | Advertised; shapes shown by the host cursor |
| wl_data_device | Clipboard exercised; drag and drop untested |
| primary-selection | Exercised with wl-clipboard |
| wlr- and ext-data-control | Advertised; one of them exercised with wl-clipboard |
| ext-session-lock | Exercised with a gtk-session-lock client, including its crash, and gtklock |
| ext-image-copy-capture | Output SHM capture exercised with grim and a persistent recorder across lock transitions. Window and DMA-BUF capture untested in the nested suite |
| ext-workspace | Exercised with waybar |
| virtual-keyboard | Exercised |
| X11 | Exercised through xwayland-satellite |
| ext-foreign-toplevel-list, xdg-activation, ext-idle-notify, idle-inhibit | Advertised; untested |
| pointer-constraints, relative-pointer, pointer-gestures | Advertised; need the native backend, untested |
| input-method, text-input, security-context | Advertised; untested |
| presentation-time, single-pixel-buffer, alpha-modifier, content-type | Advertised; not separately verified |
| wlr-gamma-control | Exercised with gammastep, without real gamma tables |
| linux-drm-syncobj | Native backend only; untested |

The native backend uses monotonic DRM flip timestamps for presentation
feedback when they are available. The [profiler IPC](IPC.md#profiler) also
reports how long late flip events took to reach the event loop.

## Smithay coverage at the pinned revision

Available but unused: background-effect.

**Missing, needs our own glue:** wlr-output-management, wlr-screencopy,
tearing-control, color-management. Found by searching `src/wayland`;
recheck on upgrade.
