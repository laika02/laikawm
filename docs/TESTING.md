# Testing

```sh
cargo test --workspace                          # model, configuration, wire format
cargo build
python3 tests/nested_smoke.py target/debug      # input, tiling, IPC, idling
python3 tests/nested_windows.py target/debug    # drags, floating, popups
python3 tests/nested_shell.py target/debug      # bar, launcher, scratchpad
python3 tests/nested_config.py target/debug     # configuration, rules, events
python3 tests/nested_outputs.py target/debug    # several outputs, hotplug
python3 tests/nested_desktop.py target/debug    # lock, capture, effects
python3 tests/nested_effects.py target/debug    # batches, hooks, night light, animations, blur
python3 tests/nested_quickshell.py target/debug # run menu that follows swipes; needs the owner's QML
python3 tests/nested_scale.py target/debug      # scale 2 and 1.5
python3 tests/nested_wallpaper.py target/debug # wallpaper uploads, layer popup, profiler counters
python3 tests/nested_x11.py target/debug        # X11 programs
python3 tests/nested_swallow.py target/debug    # terminals and what they start
python3 tests/nested_capture.py target/debug    # recordings, frame after frame
```

The end-to-end tests start a private headless labwc, run laikawm in it with
real clients, and drive it with a virtual keyboard and pointer. They need
`labwc`, `wlr-randr`, `alacritty`, `grim`, Python 3 and a GPU render node; the desktop one
also gtk-session-lock, the X11 one xwayland-satellite and tkinter; the second
PyGObject with GTK 3 and `wl-clipboard`, the third awww and
gtk-layer-shell, the fourth and
fifth GTK 3. `tests/bar.py` is the bar they use. They are independent and may run at
the same time; each takes about 10 seconds. `tests/harness.py` has the shared
parts. `--keep DIR` saves logs and the last screenshot. They check
pixels as well as IPC state, and fail if laikawm logs an error.

`tests/bench.py` measures what fixed amounts of work cost a release build, in
the same isolation, and compares several builds:

```sh
python3 tests/bench.py target/perf-base/release target/release --rounds 5
```

`tests/bench_wallpaper.py` does the same for 4K wallpaper transitions by awww.

In a running session, `laikactl profile follow SECONDS` records every frame and
what happened around it; see [IPC.md](IPC.md#profiler).

The suites do not cover drag and drop, or anything in `native.rs`: displays, mode
setting, libinput devices, gestures, the lid and console switching. That needs
a person at a text console; see [SESSION.md](SESSION.md).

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
