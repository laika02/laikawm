# Working on laikawm

Read [README.md](README.md) and [docs/ROADMAP.md](docs/ROADMAP.md) first. If there is
a `private/` folder, it has the owner's specification (`PROJECT.md`, which you do not
rewrite) and notes. Nothing from it goes into tracked files.

## Commands

```sh
cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build && for t in tests/nested_*.py; do python3 $t target/debug; done
```

## Rules

- Never test in the owner's live session. `tests/harness.py` brings its
  own headless labwc; use it or copy its isolation.
- `wm-core` stays free of Wayland and graphics types. Every user action is a
  `wm_core::Command` through `State::apply`; do not add a second path.
- Never block the event loop.
- Check Smithay calls against the pinned revision, not docs.rs. Smithay asks
  that AI not be used to write issues or pull requests there; leave upstream
  contact to the owner.
- Do not advertise a protocol global that is not implemented and exercised.
- Local only: no pushing, publishing or hosting unless asked.
- GPL-3.0-or-later, `wm-ipc` MIT OR Apache-2.0. Do not copy in incompatible
  code; attribute what is adapted.
- The owner tests on hardware. Never start laikawm without `--nested`.
- A feature is done when it was exercised. Update docs/PROTOCOLS.md
  in the same commit, the limits in README.md, and "Not tested yet" in
  docs/ROADMAP.md.
