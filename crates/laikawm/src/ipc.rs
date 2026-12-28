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
use smithay::reexports::calloop::{Interest, LoopHandle, Mode, PostAction, generic::Generic};
use wm_config::{NightMode, ScreenShader, Switch};
use wm_core::{Command, WindowId};
use wm_ipc::{MAX_REQUEST, PROTOCOL_VERSION, RpcError};

use crate::state::{State, identity};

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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NestedParams {
    numbers: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PowerParams {
    on: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HdrParams {
    /// 0 ends it before its time.
    seconds: Option<u64>,
    white: Option<f64>,
    picture: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShaderParams {
    /// None ends it before its time.
    path: Option<std::path::PathBuf>,
    seconds: Option<u64>,
    /// Leave the pointer on its hardware plane, out of the shader.
    #[serde(default)]
    plane: bool,
    /// How often one that moves by itself does so in a second.
    fps: Option<f64>,
    /// For constants of the shader.
    #[serde(default)]
    values: std::collections::BTreeMap<String, f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchParams {
    mode: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NightParams {
    mode: String,
    temperature: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwipeParams {
    fingers: u32,
    #[serde(default)]
    dx: f64,
    #[serde(default)]
    dy: f64,
    /// Whether the fingers let go afterwards.
    #[serde(default)]
    end: bool,
    /// Whether the touchpad gives up on it.
    #[serde(default)]
    cancel: bool,
}

/// More would only be a mistake.
const MAX_BATCH: usize = 256;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BatchParams {
    commands: Vec<Value>,
    /// Refuse if anything has changed since this revision.
    expected_revision: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CloseParams {
    window_id: Option<WindowId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HistoryParams {
    /// The last entry known already.
    #[serde(default)]
    since: u64,
}

/// What subscribers have been told so far.
#[derive(Default)]
pub struct Published {
    seq: u64,
    state: Value,
}

/// Whether two descriptions of a window are the same but for the fields that
/// change on every frame of a resize and that no subscriber should be woken for.
fn alike(a: &Value, b: &Value) -> bool {
    let (Some(a), Some(b)) = (a.as_object(), b.as_object()) else { return a == b };
    let fields =
        |w: &'_ serde_json::Map<String, Value>| w.len() - w.contains_key("client_size") as usize;
    fields(a) == fields(b) && a.iter().all(|(k, v)| k == "client_size" || b.get(k) == Some(v))
}

/// Describes the difference between two snapshots as events.
fn changes(old: &Value, new: &Value) -> Vec<Value> {
    fn list(state: &Value) -> &[Value] {
        state["windows"].as_array().map_or(&[], Vec::as_slice)
    }
    fn find<'a>(list: &'a [Value], id: &Value) -> Option<&'a Value> {
        list.iter().find(|w| w["id"] == *id)
    }
    let (before, after) = (list(old), list(new));
    let mut events = Vec::new();
    for window in before {
        if find(after, &window["id"]).is_none() {
            events.push(json!({ "event": "window_closed", "window_id": window["id"] }));
        }
    }
    for window in after {
        match find(before, &window["id"]) {
            None => events.push(json!({ "event": "window_opened", "window": window })),
            Some(old) if !alike(old, window) => {
                events.push(json!({ "event": "window_changed", "window": window }));
            }
            Some(_) => {}
        }
    }
    for part in
        ["workspaces", "outputs", "mode", "config", "night_light", "screen_shader", "materials"]
    {
        if old[part] != new[part] {
            events.push(json!({ "event": format!("{part}_changed"), part: new[part] }));
        }
    }
    events
}

impl State {
    /// Tells subscribers what changed since the last call. Runs once per
    /// event-loop iteration, so they only ever see settled states.
    pub fn publish_events(&mut self) {
        // What happens behind the lock is told once it is open again.
        if self.lock.is_active() {
            return;
        }
        if !std::mem::take(&mut self.events_dirty) {
            return;
        }
        if self.subscribers.is_empty() && !self.has_hooks() {
            self.published.state = Value::Null;
            return;
        }
        let state = self.snapshot();
        if self.published.state.is_null() {
            // Nobody has been following: start from here.
            self.published.state = state;
            return;
        }
        if self.has_hooks() {
            let old = std::mem::take(&mut self.published.state);
            self.run_hooks_between(&old, &state);
            self.published.state = old;
        }
        let events = changes(&self.published.state, &state);
        self.published.state = state;
        self.send_events(events);
    }

    /// Numbers events and sends them to all subscribers.
    pub fn send_events(&mut self, events: Vec<Value>) {
        if self.subscribers.is_empty() || self.lock.is_active() {
            return;
        }
        let mut text = String::new();
        for mut event in events {
            self.published.seq += 1;
            event["seq"] = self.published.seq.into();
            event["revision"] = self.model.revision().into();
            let message = json!({ "jsonrpc": "2.0", "method": "event", "params": event });
            text.push_str(&format!("{message}\n"));
        }
        if text.is_empty() {
            return;
        }
        // A subscriber that has stopped reading is cut off, not waited for.
        // It can reconnect and start again from a fresh snapshot.
        self.subscribers.retain_mut(|stream| {
            let sent = stream.write_all(text.as_bytes()).is_ok();
            if !sent {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
            sent
        });
    }

    /// Registers a subscriber and returns the state its events build on.
    fn subscribe(&mut self, stream: &UnixStream) -> Result<Value, RpcError> {
        let stream = stream.try_clone().map_err(|e| RpcError::failed(e.to_string()))?;
        self.events_dirty = true;
        self.publish_events();
        self.published.state = self.snapshot();
        self.subscribers.push(stream);
        Ok(json!({ "seq": self.published.seq, "state": self.published.state }))
    }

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
            if let Some(reply) = self.answer(&line, stream) {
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

    fn answer(&mut self, line: &[u8], stream: &UnixStream) -> Option<String> {
        match wm_ipc::parse_request(line) {
            Ok(request) => {
                let harmless = ["system.version", "outputs.power"];
                let result =
                    if self.lock.is_active() && !harmless.contains(&request.method.as_str()) {
                        Err(RpcError::failed("the session is locked"))
                    } else if request.method == "events.subscribe" {
                        self.subscribe(stream)
                    } else {
                        self.dispatch(&request.method, request.params)
                    };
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
            "outputs.power" => {
                let params: PowerParams = serde_json::from_value(params)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                self.power_outputs(params.on);
                Ok(json!({ "outcome": "changed" }))
            }
            "night_light.set" => {
                let params: NightParams = serde_json::from_value(params)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                let mode = match params.mode.as_str() {
                    "on" => NightMode::On,
                    "off" => NightMode::Off,
                    "auto" => NightMode::Auto,
                    "toggle" => NightMode::Toggle,
                    _ => return Err(RpcError::invalid_params("mode: on, off, auto or toggle")),
                };
                if params.temperature.is_some_and(|t| !(1000..=10000).contains(&t)) {
                    return Err(RpcError::invalid_params("temperature: 1000 to 10000"));
                }
                self.set_night_light(mode, params.temperature);
                Ok(json!({ "outcome": "changed" }))
            }
            "screen_shader.set" | "profiler.show" => {
                let params: SwitchParams = serde_json::from_value(params)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                let switch = match params.mode.as_str() {
                    "on" => Switch::On,
                    "off" => Switch::Off,
                    "toggle" => Switch::Toggle,
                    _ => return Err(RpcError::invalid_params("mode: on, off or toggle")),
                };
                if method == "profiler.show" {
                    self.switch_profiler(switch);
                } else {
                    self.switch_shader(switch).map_err(RpcError::failed)?;
                }
                Ok(json!({ "outcome": "changed" }))
            }
            "screen_shader.try" => {
                let params: ShaderParams = serde_json::from_value(params)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                let Some(path) = params.path else {
                    self.end_trial();
                    return Ok(json!({ "outcome": "changed" }));
                };
                let time =
                    std::time::Duration::from_secs(params.seconds.unwrap_or(20).clamp(1, 600));
                let wanted = ScreenShader {
                    enabled: true,
                    file: Some(path),
                    fps: params.fps.unwrap_or(30.0).clamp(0.0, 240.0),
                    pointer_plane: params.plane,
                    values: params.values.into_iter().collect(),
                };
                self.try_shader(&wanted, time).map_err(|e| RpcError::failed(format!("{e:#}")))?;
                Ok(json!({ "outcome": "changed" }))
            }
            "hdr.get" => Ok(self.hdr_report()),
            "hdr.try" => {
                let params: HdrParams = serde_json::from_value(params)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                let seconds = params.seconds.unwrap_or(15);
                if seconds == 0 {
                    self.end_trial();
                    return Ok(json!({ "outcome": "changed" }));
                }
                let time = std::time::Duration::from_secs(seconds.min(600));
                let white = params.white.unwrap_or(200.0).clamp(50.0, 1000.0);
                self.try_hdr(time, white, params.picture.unwrap_or(true))
                    .map_err(|e| RpcError::failed(format!("{e:#}")))?;
                Ok(json!({ "outcome": "changed" }))
            }
            "profiler.get" => {
                let off = || RpcError::failed("it is off: put 'profiler on' in the configuration");
                self.profiler.as_ref().map(|p| p.report()).ok_or_else(off)
            }
            "profiler.history" => {
                let params: HistoryParams = serde_json::from_value(params)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                let off = || RpcError::failed("it is off: put 'profiler on' in the configuration");
                let profiler = self.profiler.as_mut().ok_or_else(off)?;
                Ok(profiler.history(self.backend.renderer(), params.since))
            }
            "layout.batch" => self.apply_batch(params),
            "state.get" => Ok(self.snapshot()),
            "config.reload" => {
                self.reload_config().map_err(RpcError::failed)?;
                Ok(json!({ "outcome": "changed" }))
            }
            // Only the nested backend can simulate plugging in outputs.
            "nested.set_outputs" => {
                let params: NestedParams = serde_json::from_value(params)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                self.set_nested_outputs(params.numbers).map_err(RpcError::failed)?;
                Ok(json!({ "outcome": "changed" }))
            }
            // Neither do hosts pass on swipes.
            "nested.swipe" => {
                let params: SwipeParams = serde_json::from_value(params)
                    .map_err(|e| RpcError::invalid_params(e.to_string()))?;
                if self.backend.nested().is_none() {
                    return Err(RpcError::failed("not a nested session"));
                }
                if self.swipe.is_none() {
                    self.swipe_begin(params.fingers);
                }
                self.swipe_update((params.dx, params.dy).into(), self.clock.now().into());
                if params.end || params.cancel {
                    self.swipe_end(params.cancel);
                }
                Ok(json!({ "outcome": "changed" }))
            }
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

    /// Performs several commands as one change, or none of them.
    fn apply_batch(&mut self, params: Value) -> Result<Value, RpcError> {
        let params: BatchParams =
            serde_json::from_value(params).map_err(|e| RpcError::invalid_params(e.to_string()))?;
        if params.commands.len() > MAX_BATCH {
            return Err(RpcError::invalid_params(format!("at most {MAX_BATCH} commands")));
        }
        let mut commands = Vec::new();
        for (i, mut command) in params.commands.into_iter().enumerate() {
            if let Some(fields) = command.as_object_mut() {
                fields.entry("params").or_insert_with(|| json!({}));
            }
            let command: Command = serde_json::from_value(command)
                .map_err(|e| RpcError::invalid_params(format!("command {}: {e}", i + 1)))?;
            commands.push(command);
        }
        let revision = self.model.revision();
        if params.expected_revision.is_some_and(|expected| expected != revision) {
            return Err(RpcError::failed(format!("the revision is {revision} by now")));
        }
        let outcome = self
            .apply_together(&commands)
            .map_err(|(i, e)| RpcError::failed(format!("command {}: {e}", i + 1)))?;
        Ok(json!({ "outcome": outcome, "revision": self.model.revision() }))
    }

    fn snapshot(&self) -> Value {
        let focused = self.model.focused();
        let windows: Vec<_> = self
            .windows
            .iter()
            .map(|(id, m)| {
                let size = m.window.geometry().size;
                let (app_id, title) = m.window.toplevel().map(identity).unwrap_or_default();
                json!({
                    "id": id,
                    "app_id": app_id,
                    "title": title,
                    "workspace": self.model.workspace_of(*id),
                    "focused": focused == Some(*id),
                    "visible": m.visible,
                    "urgent": self.urgent.contains(id),
                    "sticky": self.model.is_sticky(*id),
                    "scratchpad": self.model.is_in_scratchpad(*id),
                    // Hidden while a program started from it has its place.
                    "swallowed": self.model.is_swallowed(*id),
                    // Windows sharing its tile, itself included.
                    "tabs": self.model.tabs_of(*id).map(|t| &t.windows),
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
            .map(|(id, output, tree, floating)| {
                let active = id == self.model.active_workspace();
                let visible = self.model.outputs().any(|o| o.workspace == id);
                json!({ "id": id, "output": output, "visible": visible, "active": active, "tree": tree, "floating": floating.iter().map(|(w, _)| w).collect::<Vec<_>>() })
            })
            .collect();
        let model = &self.model;
        let outputs: Vec<_> = model
            .outputs()
            .map(|o| {
                let output = self.screen(o.id).map(|s| &s.output);
                let mode = output.and_then(|o| o.current_mode());
                json!({
                    "id": o.id,
                    "name": o.name,
                    "focused": o.id == model.focused_output(),
                    "workspace": o.workspace,
                    // Global logical pixels; `usable` leaves out bars.
                    "rect": o.rect,
                    "usable": o.usable,
                    "mode": mode.map(|m| {
                        json!({ "w": m.size.w, "h": m.size.h, "refresh": m.refresh as f64 / 1000.0 })
                    }),
                    "make": output.map(|o| o.physical_properties().make),
                    "model": output.map(|o| o.physical_properties().model),
                    // By a program such as gammastep, instead of the night light.
                    "gamma_controlled": self.gamma_is_controlled(&o.name),
                    "scale": output.map(|o| o.current_scale().fractional_scale()),
                })
            })
            .collect();
        json!({
            "revision": self.model.revision(),
            "mode": self.mode,
            "config": {
                "path": self.settings.path,
                "error": self.settings.error,
            },
            "night_light": {
                "on": self.night_is_on(),
                "mode": self.night_mode(),
                "temperature": self.night_temperature(),
            },
            "screen_shader": self.shader_state(),
            "materials": self.material_state(),
            "outputs": outputs,
            "workspaces": workspaces,
            "windows": windows,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How it was done before, on copies. Must stay as it is.
    fn essence(window: &Value) -> Value {
        let mut window = window.clone();
        if let Some(fields) = window.as_object_mut() {
            fields.remove("client_size");
        }
        window
    }

    #[test]
    fn alike_ignores_only_the_client_size() {
        let mut all = vec![json!(null), json!(1), json!({}), json!([])];
        for title in ["a", "b"] {
            for rect in [json!({ "x": 1 }), json!({ "x": 2 }), json!(null)] {
                all.push(json!({ "id": 1, "title": title, "rect": rect }));
                for size in [json!([1, 2]), json!([3, 4]), json!(null)] {
                    all.push(json!({ "id": 1, "title": title, "rect": rect, "client_size": size }));
                }
            }
        }
        all.push(json!({ "id": 1, "title": "a", "other": null }));
        all.push(json!({ "id": 1, "title": "a", "client_size": null }));
        for (a, b) in all.iter().flat_map(|a| all.iter().map(move |b| (a, b))) {
            assert_eq!(alike(a, b), essence(a) == essence(b), "{a} {b}");
        }
    }

    #[test]
    fn changes_are_told() {
        let state = |windows: Value| json!({ "windows": windows, "mode": "default" });
        let old =
            state(json!([{ "id": 1, "title": "a" }, { "id": 2 }, { "id": 4, "client_size": 1 }]));
        let mut new =
            state(json!([{ "id": 4, "client_size": 2 }, { "id": 1, "title": "b" }, { "id": 3 }]));
        new["mode"] = json!("resize");
        let told: Vec<_> = changes(&old, &new).iter().map(|e| e["event"].clone()).collect();
        assert_eq!(told, ["window_closed", "window_changed", "window_opened", "mode_changed"]);
        assert!(changes(&new, &new).is_empty());
    }
}
