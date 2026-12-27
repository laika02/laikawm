# Contributing

laikawm is young and changes quickly. Reports from other machines help most, above
all with AMD or NVIDIA driving the displays, systemd, and several displays: see
[what is untested](docs/ROADMAP.md#not-tested-yet).

## Reporting a problem

Please say what you did, what happened, and what you expected, along with

- `laikactl version`, your distribution, GPU, and displays
- the log, `~/.local/state/laikawm/laikawm.log`. It names programs that you ran and
  may have window titles: read it before you post it
- for stutter, `laikactl profile history` from a session with `profiler counters`

Do not report security problems in public: see [SECURITY.md](SECURITY.md).

## Changing something

Ask first if it is more than a fix. A bar, plugins, an overview and minimizing are
left out on purpose.

```sh
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build && for t in tests/nested_*.py; do python3 $t target/debug; done
```

[TESTING.md](docs/TESTING.md) says what the last line needs. It does not touch your
session. [ARCHITECTURE.md](docs/ARCHITECTURE.md) and [DECISIONS.md](docs/DECISIONS.md)
explain how things fit together and why.

Contributions are under GPL-3.0-or-later, those to `crates/wm-ipc` under MIT OR
Apache-2.0.
