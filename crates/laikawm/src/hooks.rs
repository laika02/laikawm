//! Runs the configured programs when something happens.
//!
//! They get the event as JSON on standard input. Nothing waits for them.

use std::{
    os::unix::process::CommandExt,
    time::{Duration, Instant},
};

use nix::{
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use serde_json::{Value, json};
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};

use crate::state::State;

/// Hooks are for short work; what takes longer is stopped.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How many may run at once.
const AT_ONCE: usize = 16;
/// How many may start within [`WINDOW`]. A hook that causes the event it
/// waits for must not run away.
const BURST: usize = 60;
const WINDOW: Duration = Duration::from_secs(3);

#[derive(Default)]
pub struct Running {
    pids: Vec<u32>,
    starts: Vec<Instant>,
    /// Told the user already that some were left out.
    warned: bool,
}

impl State {
    pub fn has_hooks(&self) -> bool {
        !self.settings.current.hooks.is_empty()
    }

    /// Runs the hooks for an event. `details` are added to the JSON.
    pub fn run_hooks(&mut self, event: &str, details: Value) {
        let app_id = details["window"]["app_id"].as_str();
        let hooks = self.settings.current.hooks.iter();
        let commands: Vec<_> = hooks
            .filter(|hook| hook.matches(event, app_id))
            .flat_map(|hook| hook.commands.iter().cloned())
            .collect();
        let mut message = json!({ "event": event });
        if let (Some(message), Value::Object(details)) = (message.as_object_mut(), details) {
            message.extend(details);
        }
        for words in commands {
            self.run_hook(event, &words, format!("{message}\n"));
        }
    }

    fn run_hook(&mut self, event: &str, words: &[String], message: String) {
        let mut pids = std::mem::take(&mut self.hooks.pids);
        pids.retain(|pid| self.is_running(*pid));
        self.hooks.pids = pids;
        let now = Instant::now();
        self.hooks.starts.retain(|start| now - *start < WINDOW);
        if self.hooks.pids.len() >= AT_ONCE || self.hooks.starts.len() >= BURST {
            if !std::mem::replace(&mut self.hooks.warned, true) {
                tracing::warn!("too many hooks are running, skipping some; do they cause events?");
            }
            return;
        }
        self.hooks.warned = false;
        let mut command = self.prepare(&words[0], &words[1..]);
        // A group of its own, so that stopping it also stops its children.
        command.env("LAIKAWM_EVENT", event).process_group(0);
        let pid = match self.launch_with_input(command, message) {
            Ok(pid) => pid,
            Err(e) => {
                tracing::error!("hook '{}': {e}", words[0]);
                return;
            }
        };
        self.hooks.pids.push(pid);
        self.hooks.starts.push(now);
        let name = words.join(" ");
        let timer = Timer::from_duration(TIMEOUT);
        let armed = self.loop_handle.insert_source(timer, move |_, _, state| {
            // Until we reap it, its id cannot belong to anything else.
            if state.is_running(pid) {
                tracing::warn!("stopping a hook that takes too long: {name}");
                let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGTERM);
            }
            TimeoutAction::Drop
        });
        if let Err(e) = armed {
            tracing::warn!("hook without a time limit: {e}");
        }
    }

    /// Finds the events hooks can wait for in the difference between two
    /// snapshots.
    pub fn run_hooks_between(&mut self, old: &Value, new: &Value) {
        let list = |state: &Value, part: &str| state[part].as_array().cloned().unwrap_or_default();
        let missing = |from: &[Value], item: &Value, key: &str| {
            !from.iter().any(|other| other[key] == item[key])
        };
        let mut found: Vec<(&str, Value)> = Vec::new();

        let (before, after) = (list(old, "outputs"), list(new, "outputs"));
        for output in before.iter().filter(|o| missing(&after, o, "name")) {
            found.push(("output-disconnected", json!({ "output": output })));
        }
        for output in after.iter().filter(|o| missing(&before, o, "name")) {
            found.push(("output-connected", json!({ "output": output })));
        }
        let (before, after) = (list(old, "windows"), list(new, "windows"));
        for window in before.iter().filter(|w| missing(&after, w, "id")) {
            found.push(("window-closed", json!({ "window": window })));
        }
        for window in after.iter().filter(|w| missing(&before, w, "id")) {
            found.push(("window-opened", json!({ "window": window })));
        }
        let focused = |windows: &[Value]| windows.iter().find(|w| w["focused"] == true).cloned();
        let (was, is) = (focused(&before), focused(&after));
        if let Some(window) = is.filter(|w| was.is_none_or(|old| old["id"] != w["id"])) {
            found.push(("window-focused", json!({ "window": window })));
        }
        let active =
            |state: &Value| list(state, "workspaces").into_iter().find(|w| w["active"] == true);
        let (was, is) = (active(old), active(new));
        let id = |w: &Option<Value>| w.as_ref().map(|w| w["id"].clone());
        if id(&was) != id(&is) {
            let details = json!({ "workspace": id(&is), "previous": id(&was) });
            found.push(("workspace-switched", details));
        }
        for (part, event) in [("mode", "mode-changed"), ("config", "config-changed")] {
            if old[part] != new[part] {
                found.push((event, json!({ part: new[part] })));
            }
        }
        for (event, details) in found {
            self.run_hooks(event, details);
        }
    }
}
