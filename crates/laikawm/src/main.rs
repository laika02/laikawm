//! laikawm: compositor process.

mod animation;
mod backend;
mod blur;
mod canvas;
mod capture;
mod config;
mod cursor;
mod drag;
mod effects;
mod flights;
mod handlers;
mod hardware;
mod hdr;
mod history;
mod hooks;
mod input;
mod ipc;
mod layers;
mod lock;
mod material;
mod native;
mod nested;
mod night;
mod outputs;
mod profiler;
mod prompt;
mod protocols;
mod render;
mod shader;
mod state;
mod swallow;
mod swipe;
mod wallpaper;
mod workspaces;
mod xwayland;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use calloop::signals::{Signal, Signals};
use smithay::reexports::{calloop::EventLoop, wayland_server::Display};

use wm_config::ModKey;

use crate::{backend::Backend, config::Settings, state::State};

const USAGE: &str = "\
Usage: laikawm [--nested] [--outputs N] [--config FILE] [--mod alt|super] [-- COMMAND [ARGS...]]

Without --nested, laikawm takes over the display; start it from a text
console, best through laikawm-session. Ctrl+Alt+F1 to F12 switch consoles.

  --nested   run as a window inside the current Wayland session
  --outputs  nested only: simulate this many outputs side by side
  --config   configuration file (default ~/.config/laikawm/config.kdl)
  --mod      what Mod means in key bindings, whatever the configuration
             says (default alt when nested, because the host compositor
             normally keeps super for itself)
  COMMAND    client to start inside laikawm

Log level: RUST_LOG (default info).";

struct Options {
    /// Nested, with this many outputs.
    nested: Option<u32>,
    config: Option<PathBuf>,
    mod_key: Option<ModKey>,
    command: Vec<String>,
}

fn parse_args() -> Result<Option<Options>> {
    let mut args = std::env::args().skip(1);
    let mut options = Options {
        nested: None,
        config: wm_config::default_path(),
        mod_key: None,
        command: Vec::new(),
    };
    let (mut nested, mut outputs) = (false, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(None),
            "--nested" => nested = true,
            "--config" => {
                let path = args.next().map(PathBuf::from).context("--config needs a file")?;
                if !path.exists() {
                    bail!("{} does not exist", path.display());
                }
                options.config = Some(path);
            }
            "--outputs" => {
                let number = args.next().and_then(|n| n.parse().ok());
                let number = number
                    .filter(|n| (1..=nested::MAX_OUTPUTS).contains(n))
                    .with_context(|| format!("--outputs needs 1 to {}", nested::MAX_OUTPUTS))?;
                outputs = Some(number);
            }
            "--mod" => {
                options.mod_key = match args.next().as_deref() {
                    Some("alt") => Some(ModKey::Alt),
                    Some("super") => Some(ModKey::Super),
                    _ => bail!("--mod needs 'alt' or 'super'"),
                }
            }
            "--" => options.command = args.by_ref().collect(),
            other => bail!("unknown argument '{other}'\n\n{USAGE}"),
        }
    }
    if nested {
        options.nested = Some(outputs.unwrap_or(1));
        options.mod_key = options.mod_key.or(Some(ModKey::Alt));
    } else if outputs.is_some() {
        bail!("--outputs only makes sense with --nested\n\n{USAGE}");
    } else if std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some()
    {
        // The seat is taken; failing here is clearer than what would follow.
        bail!("a graphical session is running here; pass --nested, or use a text console");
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
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();

    // Must precede any thread creation: this blocks the signals process-wide.
    let signals = Signals::new(&[Signal::SIGINT, Signal::SIGTERM, Signal::SIGCHLD])
        .context("signal setup")?;

    let mut event_loop: EventLoop<State> = EventLoop::try_new().context("event loop")?;
    let display: Display<State> = Display::new().context("wayland display")?;
    let handle = event_loop.handle();
    let backend = match options.nested {
        Some(outputs) => Backend::Nested(Box::new(nested::init(&handle, outputs)?)),
        None => Backend::Native(Box::new(native::init(&handle)?)),
    };
    let settings = Settings::new(options.config, options.mod_key);
    let mut state = State::new(&event_loop, display, backend, settings)?;
    state.init_xwayland();
    state.watch_night_schedule();
    state.apply_profiler();
    state.apply_materials();
    state.start_shader();
    state.watch_config();

    event_loop
        .handle()
        .insert_source(signals, |event, _, state: &mut State| match event.signal() {
            Signal::SIGCHLD => state.reap_children(),
            _ => state.quit(),
        })
        .map_err(|e| anyhow::anyhow!("signal source: {e}"))?;

    tracing::info!(
        display = ?state.socket_name,
        ipc = %state.ipc_path.display(),
        "laikawm is running"
    );
    if state.backend.is_native() {
        state.export_environment();
    }
    if let Some((program, args)) = options.command.split_first() {
        state.spawn(program, args);
    }

    for command in state.settings.current.startup.clone() {
        state.spawn(&command[0], &command[1..]);
    }

    event_loop.run(None, &mut state, State::after_events)?;
    // It is not what ended this session.
    state.drop_shader();
    tracing::info!("clean shutdown");
    Ok(())
}
