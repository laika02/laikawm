//! IPC server. Runs on the compositor's event loop and never blocks it.

use std::{
    ffi::OsStr,
    fs::DirBuilder,
    io::{ErrorKind, Read, Write},
    os::unix::{
        fs::DirBuilderExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use serde_json::{Value, json};
use smithay::{
    reexports::calloop::{Interest, LoopHandle, Mode, PostAction, generic::Generic},
    wayland::{compositor::with_states, shell::xdg::XdgToplevelSurfaceData},
};
use wm_core::{Command, WindowId};
use wm_ipc::{MAX_REQUEST, PROTOCOL_VERSION, RpcError};

use crate::state::State;

/// Creates `$XDG_RUNTIME_DIR/laikawm/<wayland socket>/ipc.sock`.
pub fn listen(handle: &LoopHandle<'static, State>, display: &OsStr) -> Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let dir = Path::new(&runtime).join("laikawm").join(display);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    let path = dir.join("ipc.sock");
    // We hold the lock on this Wayland socket name, so a leftover file can
    // only belong to an instance that died.
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e).context("stale IPC socket"),
        _ => {}
    }
    let listener = UnixListener::bind(&path).context("binding the IPC socket")?;
    listener.set_nonblocking(true)?;

    let source = Generic::new(listener, Interest::READ, Mode::Level);
    handle
        .insert_source(source, |_, listener, state| {
            loop {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if let Err(e) = state.add_ipc_client(stream) {
                            tracing::warn!("IPC client: {e:#}");
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(e) => {
                        tracing::warn!("IPC accept: {e}");
                        break;
                    }
                }
            }
            Ok(PostAction::Continue)
        })
        .map_err(|e| anyhow!("IPC source: {e}"))?;
    Ok(path)
}

pub fn remove_socket(path: &Path) {
    let _ = std::fs::remove_file(path);
    if let Some(dir) = path.parent() {
        let _ = std::fs::remove_dir(dir);
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseParams {
    window_id: Option<WindowId>,
}

impl State {
    fn add_ipc_client(&mut self, stream: UnixStream) -> Result<()> {
        stream.set_nonblocking(true)?;
        let mut buffer = Vec::new();
        self.loop_handle
            .insert_source(
                Generic::new(stream, Interest::READ, Mode::Level),
                move |_, stream, state| {
                    Ok(match state.serve(stream, &mut buffer) {
                        Ok(()) => PostAction::Continue,
                        Err(e) => {
                            tracing::debug!("IPC client dropped: {e}");
                            PostAction::Remove
                        }
                    })
                },
            )
            .map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }

    /// Reads one chunk and answers every complete line. An error drops the
    /// client: end of stream, an oversized request, or a peer so slow that
    /// its replies no longer fit the socket buffer.
    fn serve(&mut self, mut stream: &UnixStream, buffer: &mut Vec<u8>) -> std::io::Result<()> {
        let mut chunk = [0; 8192];
        let n = match stream.read(&mut chunk) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => n,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        buffer.extend_from_slice(&chunk[..n]);
        while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = buffer.drain(..=end).collect();
            if line.trim_ascii().is_empty() {
                continue;
            }
            if let Some(reply) = self.answer(&line) {
                stream.write_all(reply.as_bytes())?;
            }
        }
        if buffer.len() > MAX_REQUEST {
            let error = RpcError::invalid_request("request too long");
            stream.write_all(wm_ipc::response(&Value::Null, Err(error)).as_bytes())?;
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn answer(&mut self, line: &[u8]) -> Option<String> {
        match wm_ipc::parse_request(line) {
            Ok(request) => {
                let result = self.dispatch(&request.method, request.params);
                request.id.map(|id| wm_ipc::response(&id, result))
            }
            Err((id, error)) => Some(wm_ipc::response(&id, Err(error))),
        }
    }

    fn dispatch(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            "system.version" => Ok(json!({
                "compositor": env!("CARGO_PKG_VERSION"),
                "protocol": PROTOCOL_VERSION,
            })),
            "system.quit" => {
                self.quit();
                Ok(json!({ "outcome": "changed" }))
            }
            "state.get" => Ok(self.snapshot()),
            "window.close" => {
                let params: CloseParams = serde_json::from_value(params)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                let id = params
                    .window_id
                    .or(self.model.focused())
                    .ok_or_else(|| RpcError::failed("no focused window"))?;
                if !self.close_window(id) {
                    return Err(RpcError::failed(format!("no window with id {}", id.0)));
                }
                // The client decides whether and when to actually close.
                Ok(json!({ "outcome": "requested" }))
            }
            _ if Command::METHODS.contains(&method) => {
                let command = json!({ "method": method, "params": params });
                let command: Command = serde_json::from_value(command)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                let outcome = self.apply(&command).map_err(|e| RpcError::failed(e.to_string()))?;
                Ok(json!({ "outcome": outcome, "revision": self.model.revision() }))
            }
            _ => Err(RpcError::method_not_found(method)),
        }
    }

    fn snapshot(&self) -> Value {
        let focused = self.model.focused();
        let mut ids: Vec<_> = self.windows.keys().copied().collect();
        ids.sort();
        let windows: Vec<_> = ids
            .iter()
            .map(|id| {
                let m = &self.windows[id];
                let size = m.window.geometry().size;
                let (app_id, title) = m
                    .window
                    .toplevel()
                    .and_then(|t| {
                        with_states(t.wl_surface(), |states| {
                            let data = states.data_map.get::<XdgToplevelSurfaceData>()?;
                            let data = data.lock().ok()?;
                            Some((data.app_id.clone(), data.title.clone()))
                        })
                    })
                    .unwrap_or_default();
                json!({
                    "id": id,
                    "app_id": app_id,
                    "title": title,
                    "workspace": self.model.workspace_of(*id),
                    "focused": focused == Some(*id),
                    "visible": m.visible,
                    "sticky": self.model.is_sticky(*id),
                    "scratchpad": self.model.is_in_scratchpad(*id),
                    "kind": m.kind,
                    // Target, border included; global logical pixels.
                    "rect": m.rect,
                    // What the client has actually drawn so far.
                    "client_size": { "w": size.w, "h": size.h },
                })
            })
            .collect();
        let workspaces: Vec<_> = self
            .model
            .workspaces()
            .map(|(id, tree, floating)| {
                let active = id == self.model.active_workspace();
                json!({ "id": id, "active": active, "tree": tree, "floating": floating.iter().map(|(w, _)| w).collect::<Vec<_>>() })
            })
            .collect();
        let mode = self.output.current_mode().map(|m| json!({ "w": m.size.w, "h": m.size.h }));
        json!({
            "revision": self.model.revision(),
            "output": {
                "name": self.output.name(),
                "mode": mode,
                "scale": self.output.current_scale().fractional_scale(),
            },
            "workspaces": workspaces,
            "windows": windows,
        })
    }
}
