//! X11 programs, through xwayland-satellite.
//!
//! laikawm owns the X11 sockets and starts the helper on the first
//! connection, so that sessions without X11 programs do not pay for it.

use std::{
    io::Write,
    os::{
        fd::{AsRawFd, OwnedFd},
        linux::net::SocketAddrExt,
        unix::{
            fs::{DirBuilderExt, OpenOptionsExt},
            net::{SocketAddr, UnixListener},
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, anyhow, bail};
use smithay::reexports::{
    calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken, generic::Generic},
    rustix::io::{FdFlags, fcntl_setfd},
};

use crate::state::State;

const PROGRAM: &str = "xwayland-satellite";
const SOCKETS: &str = "/tmp/.X11-unix";

pub struct XWayland {
    number: u32,
    listeners: Vec<UnixListener>,
    lock: PathBuf,
    waiting: Vec<RegistrationToken>,
    /// The helper's process id while it runs.
    helper: Option<u32>,
    /// How often it ended soon after starting; it is not retried forever.
    failures: u32,
}

impl Drop for XWayland {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(format!("{SOCKETS}/X{}", self.number));
        let _ = std::fs::remove_file(&self.lock);
    }
}

/// Takes the lock file of a display number, unless its owner is alive.
fn take_lock(number: u32) -> Option<PathBuf> {
    let path = PathBuf::from(format!("/tmp/.X{number}-lock"));
    for _ in 0..2 {
        let file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o444).open(&path);
        if let Ok(mut file) = file {
            // The format every X server uses.
            writeln!(file, "{:>10}", std::process::id()).ok()?;
            return Some(path);
        }
        let owner: u32 = std::fs::read_to_string(&path).ok()?.trim().parse().ok()?;
        if Path::new(&format!("/proc/{owner}")).exists() {
            return None;
        }
        std::fs::remove_file(&path).ok()?;
    }
    None
}

fn bind(number: u32) -> std::io::Result<Vec<UnixListener>> {
    let name = format!("{SOCKETS}/X{number}");
    let hidden = SocketAddr::from_abstract_name(&name)?;
    let hidden = UnixListener::bind_addr(&hidden)?;
    // We hold the lock, so this can only be left over from a dead server.
    let _ = std::fs::remove_file(&name);
    Ok(vec![UnixListener::bind(&name)?, hidden])
}

fn is_usable() -> bool {
    let probe = Command::new(PROGRAM)
        .args([":0", "--test-listenfd-support"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match probe {
        Ok(status) if status.success() => true,
        Ok(_) => {
            tracing::warn!("{PROGRAM} is too old (0.7 or later is needed): no X11 programs");
            false
        }
        Err(_) => {
            tracing::info!("{PROGRAM} is not installed: no X11 programs");
            false
        }
    }
}

impl XWayland {
    /// Reserves a display number, or returns `None` if X11 is unavailable.
    pub fn new() -> Option<Self> {
        if !is_usable() {
            return None;
        }
        let made = std::fs::DirBuilder::new().mode(0o1777).create(SOCKETS);
        if let Err(e) = made
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            tracing::warn!("{SOCKETS}: {e}");
            return None;
        }
        for number in 0..50 {
            let Some(lock) = take_lock(number) else { continue };
            match bind(number) {
                Ok(listeners) => {
                    return Some(Self {
                        number,
                        listeners,
                        lock,
                        waiting: Vec::new(),
                        helper: None,
                        failures: 0,
                    });
                }
                Err(_) => {
                    let _ = std::fs::remove_file(&lock);
                }
            }
        }
        tracing::warn!("no free X11 display");
        None
    }

    /// For `DISPLAY`.
    pub fn display(&self) -> String {
        format!(":{}", self.number)
    }

    /// Starts the helper once a program connects.
    pub fn wait(&mut self, handle: &LoopHandle<'static, State>) -> Result<()> {
        for listener in &self.listeners {
            let source = Generic::new(listener.try_clone()?, Interest::READ, Mode::Level);
            let token = handle
                .insert_source(source, |_, _, state| {
                    state.start_xwayland();
                    // `start_xwayland` removes the sources itself.
                    Ok(PostAction::Continue)
                })
                .map_err(|e| anyhow!("{e}"))?;
            self.waiting.push(token);
        }
        Ok(())
    }

    fn command(&self) -> Result<Command> {
        let mut command = Command::new(PROGRAM);
        command.arg(self.display());
        let mut inherited: Vec<OwnedFd> = Vec::new();
        for listener in &self.listeners {
            let fd: OwnedFd = listener.try_clone()?.into();
            command.args(["-listenfd".to_string(), fd.as_raw_fd().to_string()]);
            inherited.push(fd);
        }
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            command.pre_exec(move || {
                for fd in &inherited {
                    fcntl_setfd(fd, FdFlags::empty())?;
                }
                Ok(())
            });
        }
        Ok(command)
    }
}

impl State {
    fn start_xwayland(&mut self) {
        let Some(mut x) = self.xwayland.take() else { return };
        for token in x.waiting.drain(..) {
            self.loop_handle.remove(token);
        }
        let started = x.command().and_then(|command| {
            self.launch(command).with_context(|| format!("starting {PROGRAM}"))
        });
        match started {
            Ok(pid) => {
                tracing::info!("an X11 program connected; started {PROGRAM}");
                x.helper = Some(pid);
            }
            Err(e) => tracing::error!("{e:#}"),
        }
        self.xwayland = Some(x);
    }

    /// Makes X11 available again after the helper ended.
    pub fn xwayland_exited(&mut self, pid: u32) {
        let Some(x) = self.xwayland.as_mut().filter(|x| x.helper == Some(pid)) else {
            return;
        };
        x.helper = None;
        x.failures += 1;
        let result = if x.failures > 5 {
            Err(anyhow!("giving up after {} exits", x.failures))
        } else {
            tracing::warn!("{PROGRAM} ended; it restarts with the next X11 program");
            x.wait(&self.loop_handle)
        };
        if let Err(e) = result {
            tracing::error!("{PROGRAM}: {e:#}");
        }
    }

    /// Prepares X11 support according to the configuration.
    pub fn init_xwayland(&mut self) {
        if !self.settings.current.xwayland {
            return;
        }
        let ready = XWayland::new().map(|mut x| match x.wait(&self.loop_handle) {
            Ok(()) => Ok(x),
            Err(e) => bail!("X11 sockets: {e}"),
        });
        match ready {
            Some(Ok(x)) => self.xwayland = Some(x),
            Some(Err(e)) => tracing::warn!("{e:#}"),
            None => {}
        }
    }
}
