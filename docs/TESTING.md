# Testing

```sh
cargo test --workspace                          # model, wire format
cargo build && python3 tests/nested_smoke.py target/debug
```

The smoke test starts a private headless Sway, runs laikawm in it with real
Alacritty windows, and drives it with a virtual keyboard and pointer. It needs
`sway`, `alacritty`, `grim`, Python 3 and a GPU render node, and takes about
10 seconds. `--keep DIR` saves logs and the last screenshot. It checks pixels
as well as IPC state, and fails if laikawm logs an error.

It does not cover popups, clipboard, scaling above 1 or anything needing real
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
