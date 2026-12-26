# Testing

```sh
cargo test --workspace                          # model, configuration, wire format
cargo build
python3 tests/nested_smoke.py target/debug      # input, tiling, IPC, idling
python3 tests/nested_windows.py target/debug    # drags, floating, popups
python3 tests/nested_shell.py target/debug      # bar, launcher, scratchpad
python3 tests/nested_config.py target/debug     # configuration, rules, events
python3 tests/nested_outputs.py target/debug    # several outputs, hotplug
```

The end-to-end tests start a private headless Sway, run laikawm in it with
real clients, and drive it with a virtual keyboard and pointer. They need
`sway`, `alacritty`, `grim`, Python 3 and a GPU render node; the second also
PyGObject with GTK 3 and `wl-clipboard`, the third waybar, swaybg and
gtk-layer-shell, the fourth GTK 3, the
fifth GTK 3 and waybar. They are independent and may run at
the same time; each takes about 10 seconds. `tests/harness.py` has the shared
parts. `--keep DIR` saves logs and the last screenshot. They check
pixels as well as IPC state, and fail if laikawm logs an error.

They do not cover drag and drop, scaling above 1 or anything needing real
display hardware.

## Remote builds

`tools/remote.sh CARGO_ARGS...` mirrors the tree to `~/build/laikawm` on
the build host and runs cargo there, linking with mold. It never deletes remote
files. Override with `LAIKAWM_BUILD_HOST` and `LAIKAWM_BUILD_DIR`.

```sh
LAIKAWM_FETCH=1 tools/remote.sh build --workspace
python3 tests/nested_smoke.py target/remote
```

Fetched binaries run here because both machines have the same architecture
and distribution. If versions drift apart, build locally.
