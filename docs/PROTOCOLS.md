# Protocols

"Exercised" means a real client used it in `tests/nested_smoke.py`.

| Protocol | State |
|---|---|
| wl_compositor v6, wl_subcompositor, wl_shm | Advertised; compositor exercised |
| wl_seat (keyboard, pointer) | Exercised; no touch |
| wl_output, xdg-output | Advertised; one output |
| xdg-shell | Toplevels exercised; popups untested; interactive move/resize ignored, maximize/fullscreen not granted |
| xdg-decoration | Always server-side; the only decoration is a border |
| linux-dmabuf (v4 feedback when a render node is found) | Advertised; not separately verified |
| fractional-scale, viewporter | Advertised; untested above scale 1 |
| cursor-shape | Advertised; shapes shown by the host cursor |
| wl_data_device, primary-selection | Advertised; untested |

## Smithay coverage at the pinned revision

Available for later: layer-shell, session-lock, foreign-toplevel-list,
image-copy-capture, image-capture-source, background-effect, idle-notify,
idle-inhibit, drm-syncobj, data-control, text-input, input-method,
pointer-constraints, relative-pointer, presentation-time, xdg-activation.

**Missing, needs our own glue:** wlr-output-management, wlr-screencopy,
tearing-control, color-management. Found by searching `src/wayland`;
recheck on upgrade.
