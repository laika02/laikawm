//! laikawm: compositor process. Only the nested backend exists so far.

mod drag;
mod handlers;
mod input;
mod ipc;
mod nested;
mod render;
mod state;

use anyhow::{Context, Result, bail};
use calloop::signals::{Signal, Signals};
use smithay::reexports::{calloop::EventLoop, wayland_server::Display};

use crate::{input::ModKey, state::State};

const USAGE: &str = "\
Usage: laikawm --nested [--mod alt|super] [-- COMMAND [ARGS...]]

  --nested   run as a window inside the current Wayland session
  --mod      modifier for key bindings (default alt, because the host
             compositor normally keeps super for itself)
  COMMAND    client to start inside laikawm

Log level: RUST_LOG (default info).";

struct Options {
    mod_key: ModKey,
    command: Vec<String>,
}

fn parse_args() -> Result<Option<Options>> {
    let mut args = std::env::args().skip(1);
    let mut options = Options {
        mod_key: ModKey::Alt,
        command: Vec::new(),
    };
    let mut nested = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--nested" => nested = true,
            "--mod" => {
                options.mod_key = match args.next().as_deref() {
                    Some("alt") => ModKey::Alt,
                    Some("super") => ModKey::Super,
                    _ => bail!("--mod needs 'alt' or 'super'"),
                }
            }
            "--" => options.command = args.by_ref().collect(),
            other => bail!("unknown argument '{other}'\n\n{USAGE}"),
        }
    }
    if !nested {
        bail!("only the nested backend exists; pass --nested\n\n{USAGE}");
    }
    Ok(Some(options))
}

fn main() -> Result<()> {
    let Some(options) = parse_args()? else {
        println!("{USAGE}");
        return Ok(());
    };
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "info,smithay=warn".into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    // Must precede any thread creation: this blocks the signals process-wide.
    let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM, Signal::SIGCHLD])
        .context("signal setup")?;

    let mut event_loop: EventLoop<State> = EventLoop::try_new().context("event loop")?;
    let display: Display<State> = Display::new().context("wayland display")?;
    let backend = nested::init(&event_loop.handle())?;
    let mut state = State::new(&event_loop, display, backend, options.mod_key)?;

    event_loop
        .handle()
        .insert_source(signals, |event, _, state: &mut State| {
            match event.signal() {
                Signal::SIGCHLD => state.reap_children(),
                _ => state.quit(),
            }
        })
        .map_err(|e| anyhow::anyhow!("signal source: {e}"))?;

    tracing::info!(
        display = ?state.socket_name,
        ipc = %state.ipc_path.display(),
        "laikawm is running"
    );
    if let Some((program, args)) = options.command.split_first() {
        state.spawn(program, args);
    }

    event_loop.run(None, &mut state, |state| {
        // Once per wakeup: replies and events queued by any handler go out here.
        if let Err(e) = state.display_handle.flush_clients() {
            tracing::warn!("flushing clients: {e}");
        }
    })?;
    tracing::info!("clean shutdown");
    Ok(())
}
