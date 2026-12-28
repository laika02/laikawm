//! Loading, applying and watching the configuration file.

use std::{
    collections::{BTreeSet, HashMap},
    ffi::OsString,
    mem::MaybeUninit,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rustix::fs::inotify;
use serde_json::json;
use smithay::{
    input::keyboard::XkbConfig,
    reexports::calloop::{
        Interest, Mode, PostAction, RegistrationToken,
        channel::{Event, channel},
        generic::Generic,
        timer::{TimeoutAction, Timer},
    },
};
use wm_config::{Binds, Config, Keyboard, ModKey};

use crate::{cursor::Cursors, state::State};

/// Editors save in several steps; wait for them to finish.
const SETTLE: Duration = Duration::from_millis(100);

pub struct Settings {
    pub path: Option<PathBuf>,
    /// From the command line; beats the file.
    pub mod_override: Option<ModKey>,
    /// The last configuration that was valid.
    pub current: Config,
    /// Why the file on disk is not in use, if it is not.
    pub error: Option<String>,
    /// Bindings with `Mod` resolved. `None` is the normal mode.
    pub binds: HashMap<Option<String>, Binds>,
    watch: Option<RegistrationToken>,
    reload_pending: bool,
    /// Counts readings of the file, for one that takes long not to win over a
    /// later one.
    readings: u64,
}

fn load(path: Option<&Path>) -> Result<Config, String> {
    match path {
        Some(path) if path.exists() => Config::load(path).map_err(|e| e.to_string()),
        _ => Ok(Config::builtin()),
    }
}

fn resolve(binds: &Binds, mod_key: ModKey) -> Binds {
    let resolve =
        |key: &wm_config::Key| wm_config::Key { mods: key.mods.normalized(mod_key), ..*key };
    binds.iter().map(|(key, bind)| (resolve(key), bind.clone())).collect()
}

pub fn xkb(keyboard: &Keyboard) -> XkbConfig<'_> {
    XkbConfig {
        layout: &keyboard.layout,
        variant: &keyboard.variant,
        options: (!keyboard.options.is_empty()).then(|| keyboard.options.clone()),
        ..XkbConfig::default()
    }
}

impl Settings {
    /// Starts with the built-in configuration if the file is unusable, so
    /// that a typo cannot lock anyone out.
    pub fn new(path: Option<PathBuf>, mod_override: Option<ModKey>) -> Self {
        let (current, error) = match load(path.as_deref()) {
            Ok(config) => (config, None),
            Err(e) => {
                tracing::error!("{e}");
                tracing::warn!("using the built-in configuration");
                (Config::builtin(), Some(e))
            }
        };
        let mut settings = Self {
            path,
            mod_override,
            current,
            error,
            binds: HashMap::new(),
            watch: None,
            reload_pending: false,
            readings: 0,
        };
        settings.resolve_binds();
        settings
    }

    pub fn mod_key(&self) -> ModKey {
        self.mod_override.unwrap_or(self.current.mod_key)
    }

    fn resolve_binds(&mut self) {
        let mod_key = self.mod_key();
        let modes = self.current.modes.iter();
        self.binds = modes.map(|(n, b)| (Some(n.clone()), resolve(b, mod_key))).collect();
        self.binds.insert(None, resolve(&self.current.binds, mod_key));
    }
}

impl State {
    /// Reads the file again. Everything changes together or, if anything is
    /// wrong, nothing does.
    pub fn reload_config(&mut self) -> Result<(), String> {
        let began = self.stopwatch();
        self.settings.readings += 1;
        let read = load(self.settings.path.as_deref());
        self.apply_config(read, began)
    }

    /// The same, but reads it in the background: that takes long enough to miss
    /// a refresh.
    fn reload_config_soon(&mut self) {
        self.settings.readings += 1;
        let (reading, path) = (self.settings.readings, self.settings.path.clone());
        let (tell, told) = channel();
        let source = self.loop_handle.insert_source(told, move |event, _, state| {
            if let Event::Msg(read) = event
                && state.settings.readings == reading
            {
                let began = state.stopwatch();
                // Reported in the log and over IPC by apply_config itself.
                let _ = state.apply_config(read, began);
            }
        });
        let read = move || drop(tell.send(load(path.as_deref())));
        let thread = std::thread::Builder::new().name("config".into());
        if source.is_err() || thread.spawn(read).is_err() {
            let _ = self.reload_config();
        }
    }

    fn apply_config(
        &mut self,
        read: Result<Config, String>,
        began: Option<Instant>,
    ) -> Result<(), String> {
        let result = read.and_then(|config| {
            let new = &config.keyboard;
            if let Some(keyboard) = self.seat.get_keyboard()
                && *new != self.settings.current.keyboard
            {
                keyboard
                    .set_xkb_config(self, xkb(new))
                    .map_err(|_| format!("no such keyboard layout: \"{}\"", new.layout))?;
                keyboard.change_repeat_info(new.repeat_rate, new.repeat_delay);
            }
            Ok(config)
        });
        match &result {
            Ok(_) => {
                tracing::info!("configuration loaded");
                self.note(began, || json!({ "event": "config-loaded" }));
            }
            Err(e) => tracing::warn!("configuration not applied: {e}"),
        }
        self.settings.error = result.as_ref().err().cloned();
        self.events_dirty = true;
        let config = result?;
        self.model.set_params(config.layout);
        self.model.set_cross_outputs(config.focus_crosses_outputs);
        self.model.set_fresh_at_end(config.fresh_workspace_at_end);
        let old = std::mem::replace(&mut self.settings.current, config);
        self.settings.resolve_binds();
        let new = &self.settings.current;
        if (&new.cursor_theme, new.cursor_size) != (&old.cursor_theme, old.cursor_size) {
            self.cursors = Cursors::new(new.cursor_theme.as_deref(), new.cursor_size);
        }
        // A new theme is no reason to look for displays, which takes a while.
        let hardware =
            (&new.outputs, &new.touchpad, &new.mouse) != (&old.outputs, &old.touchpad, &old.mouse);
        self.refresh_looks();
        self.watch_night_schedule();
        let new = &self.settings.current;
        if (new.profiler, new.profiler_panel) != (old.profiler, old.profiler_panel) {
            self.profiler_forced = None;
        }
        self.apply_materials();
        self.apply_profiler();
        self.shader_reconfigured(old.screen_shader.enabled);
        self.stop_repeat();
        if self.mode.is_some() && !self.settings.binds.contains_key(&self.mode) {
            self.mode = None;
        }
        self.watch_config();
        self.sync();
        // Either way damage tracking starts afresh, for changed styles.
        self.forget_scenes();
        if hardware {
            self.reconfigure_hardware();
        }
        if let Some(native) = self.backend.native() {
            native.redraw_fully();
        } else {
            self.arrange_nested_outputs();
        }
        Ok(())
    }

    /// Watches the directories holding the configuration files. Watching the
    /// files themselves would miss editors that replace them.
    pub fn watch_config(&mut self) {
        if let Some(old) = self.settings.watch.take() {
            self.loop_handle.remove(old);
        }
        let Some(main) = self.settings.path.clone() else { return };
        let mut files = self.settings.current.files.clone();
        files.push(main);
        // For symlinks, both the link and its target matter.
        files.extend(files.clone().iter().filter_map(|f| f.canonicalize().ok()));
        let names: BTreeSet<OsString> =
            files.iter().filter_map(|f| f.file_name()).map(Into::into).collect();
        let dirs: BTreeSet<&Path> = files.iter().filter_map(|f| f.parent()).collect();

        let flags = inotify::CreateFlags::NONBLOCK | inotify::CreateFlags::CLOEXEC;
        let fd = match inotify::init(flags) {
            Ok(fd) => fd,
            Err(e) => {
                tracing::warn!("configuration changes will not be noticed: {e}");
                return;
            }
        };
        let events = inotify::WatchFlags::CLOSE_WRITE
            | inotify::WatchFlags::MOVED_TO
            | inotify::WatchFlags::DELETE;
        for dir in dirs {
            if let Err(e) = inotify::add_watch(&fd, dir, events) {
                tracing::debug!("not watching {}: {e}", dir.display());
            }
        }
        let source = Generic::new(fd, Interest::READ, Mode::Level);
        let watch = self.loop_handle.insert_source(source, move |_, fd, state| {
            let mut buffer = [MaybeUninit::uninit(); 4096];
            let mut reader = inotify::Reader::new(&**fd, &mut buffer);
            let mut relevant = false;
            while let Ok(event) = reader.next() {
                relevant |= event.file_name().is_some_and(|name| {
                    let name = std::os::unix::ffi::OsStrExt::from_bytes(name.to_bytes());
                    names.contains::<std::ffi::OsStr>(name)
                });
            }
            if relevant {
                state.schedule_reload();
            }
            Ok(PostAction::Continue)
        });
        self.settings.watch = watch.ok();
    }

    fn schedule_reload(&mut self) {
        if self.settings.reload_pending {
            return;
        }
        let timer = Timer::from_duration(SETTLE);
        let armed = self.loop_handle.insert_source(timer, |_, _, state| {
            state.settings.reload_pending = false;
            state.reload_config_soon();
            TimeoutAction::Drop
        });
        self.settings.reload_pending = armed.is_ok();
    }
}
